//! Local notification sounds for server sessions.

use std::sync::{OnceLock, mpsc};

use litespeak_client::{QueuedEvent, Snapshot, Value};

use crate::i18n::Language;

include!(concat!(env!("OUT_DIR"), "/notification_audio.rs"));

impl crate::app::Desktop {
    pub(crate) fn notification_language(&self, cx: &gpui::App) -> Language {
        let interface = cx
            .try_global::<crate::LanguagePreference>()
            .map_or(self.language, |preference| preference.0);
        self.voice_preferences
            .notification_language
            .resolve(interface)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cue {
    name: &'static str,
    background: bool,
}

impl Cue {
    fn foreground(name: &'static str) -> Self {
        Self {
            name,
            background: false,
        }
    }

    fn important(name: &'static str) -> Self {
        Self {
            name,
            background: true,
        }
    }

    pub(crate) fn play(self, language: Language, active: bool, device: Option<&str>) {
        if active || self.background {
            play(self.name, language, device);
        }
    }
}

struct PlaybackRequest {
    pcm: &'static [u8],
    device: Option<String>,
}

fn lookup(clips: &'static [(&'static str, &'static [u8])], name: &str) -> Option<&'static [u8]> {
    clips
        .binary_search_by_key(&name, |&(key, _)| key)
        .ok()
        .map(|index| clips[index].1)
}

pub(crate) fn clip(language: Language, name: &str) -> Option<&'static [u8]> {
    let speech = match language {
        Language::ZhHans => ZH_HANS_SPEECH,
        Language::En => EN_SPEECH,
    };
    lookup(SHORT_CUES, name).or_else(|| lookup(speech, name))
}

pub(crate) fn play(name: &str, language: Language, device: Option<&str>) {
    let Some(pcm) = clip(language, name) else {
        return;
    };
    static PLAYER: OnceLock<Option<mpsc::SyncSender<PlaybackRequest>>> = OnceLock::new();
    let player = PLAYER.get_or_init(|| {
        let (sender, receiver) = mpsc::sync_channel::<PlaybackRequest>(8);
        std::thread::Builder::new()
            .name("notification-audio".into())
            .spawn(move || {
                while let Ok(request) = receiver.recv() {
                    if let Err(error) =
                        crate::audio::play_notification(request.pcm, request.device.as_deref())
                    {
                        log::warn!("Notification audio: {error}");
                    }
                }
            })
            .ok()?;
        Some(sender)
    });
    if let Some(player) = player {
        let _ = player.try_send(PlaybackRequest {
            pcm,
            device: device.map(str::to_owned),
        });
    }
}

pub(crate) fn event_cue(
    event: &QueuedEvent,
    snapshot: &Snapshot,
    was_connected: bool,
    ended: bool,
    joining: bool,
) -> Option<Cue> {
    let foreground = Cue::foreground;
    let important = Cue::important;
    let kind = match event.kind.as_str() {
        "connected" => return Some(important("connected")),
        "disconnected" if was_connected && !ended && snapshot.connected => {
            return Some(important("disconnected"));
        }
        "reconnecting" if snapshot.connected => return Some(important("connection_lost")),
        "error" if flag(event, "terminal") => {
            let name = match text(event, "kind") {
                "kicked" => "you_kicked_server",
                "banned" => "you_were_banned",
                _ if was_connected => "connection_lost",
                _ => "error",
            };
            return Some(important(name));
        }
        "poked" => return Some(important("you_were_poked")),
        "text_message" => {
            let name = if flag(event, "from_self") {
                "chat_message_outbound"
            } else {
                "chat_message_inbound"
            };
            return Some(
                if !flag(event, "from_self") && text(event, "target") == "client" {
                    important(name)
                } else {
                    foreground(name)
                },
            );
        }
        "command_error"
            if number(event, "code") == Some(2568)
                || !text(event, "missing_permission").is_empty() =>
        {
            "insufficient_permissions"
        }
        "user_joined" | "user_left" | "user_moved" if !joining && !ended && snapshot.connected => {
            return presence(event, snapshot).map(foreground);
        }
        _ => return None,
    };
    Some(foreground(kind))
}

fn presence(event: &QueuedEvent, snapshot: &Snapshot) -> Option<&'static str> {
    let client = number(event, "client_id")? as i32;
    let own_channel = snapshot.own_channel_id?;
    let reason = text(event, "reason");
    let target = number(event, "channel_id");
    let source = number(event, "old_channel_id");
    let kind = event.kind.as_str();

    if Some(client) == snapshot.own_client_id {
        return match (kind, reason) {
            ("user_moved", "moved") => Some("you_were_moved"),
            ("user_moved", "kick_channel") => Some("you_kicked_channel"),
            ("user_moved", "switch") => Some("channel_switched"),
            _ => None,
        };
    }

    let enters = target == Some(own_channel);
    let leaves = source == Some(own_channel);
    match (kind, reason, enters, leaves) {
        ("user_joined", "join", true, _) => Some("neutral_connection_connected_currentchannel"),
        ("user_joined" | "user_moved", "switch", true, _) => {
            Some("neutral_switched_tocurrentchannel")
        }
        ("user_joined" | "user_moved", "moved", true, _) => Some("neutral_moved_tocurrentchannel"),
        ("user_joined" | "user_moved", "kick_channel", true, _) => {
            Some("neutral_kicked_channel_tocurrentchannel")
        }
        ("user_left" | "user_moved", "switch", _, true) => {
            Some("neutral_switched_awayfromcurrentchannel")
        }
        ("user_left" | "user_moved", "moved", _, true) => {
            Some("neutral_moved_awayfromcurrentchannel")
        }
        ("user_left" | "user_moved", "kick_channel", _, true) => {
            Some("neutral_kicked_channel_awayfromcurrentchannel")
        }
        ("user_left", "kick_server", _, true) => Some("neutral_kicked_server_currentchannel"),
        ("user_left", "ban", _, true) => Some("neutral_banned_server_currentchannel"),
        ("user_left", "lost", _, true) => Some("neutral_connection_connectionlost_currentchannel"),
        ("user_left", "leave", _, true) => Some("neutral_connection_disconnected_currentchannel"),
        _ => None,
    }
}

pub(crate) fn self_status_cues(old: &Snapshot, new: &Snapshot) -> impl Iterator<Item = Cue> {
    [
        (
            old.input_muted,
            new.input_muted,
            "mic_muted",
            "mic_activated",
        ),
        (
            old.output_muted,
            new.output_muted,
            "sound_muted",
            "sound_resumed",
        ),
        (old.away, new.away, "away_activated", "away_deactivated"),
    ]
    .into_iter()
    .filter_map(|(old, new, enabled, disabled)| {
        (old != new).then(|| Cue::foreground(if new { enabled } else { disabled }))
    })
}

pub(crate) fn transfer_cue(success: bool) -> Cue {
    Cue::foreground(if success {
        "filetransfer_complete"
    } else {
        "filetransfer_failed"
    })
}

fn field<'a>(event: &'a QueuedEvent, key: &str) -> Option<&'a Value> {
    event
        .data
        .iter()
        .find_map(|(name, value)| (name == key).then_some(value))
}

fn number(event: &QueuedEvent, key: &str) -> Option<i64> {
    match field(event, key) {
        Some(Value::Int(value)) => Some(i64::from(*value)),
        Some(Value::Long(value)) => Some(*value),
        _ => None,
    }
}

fn text<'a>(event: &'a QueuedEvent, key: &str) -> &'a str {
    match field(event, key) {
        Some(Value::Str(value)) => value,
        _ => "",
    }
}

fn flag(event: &QueuedEvent, key: &str) -> bool {
    matches!(field(event, key), Some(Value::Bool(true)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_official_move_reasons_and_filters_subscription_noise() {
        let mut snapshot = Snapshot::default();
        snapshot.connected = true;
        snapshot.own_client_id = Some(1);
        snapshot.own_channel_id = Some(7);
        let movement = |id, reason| {
            QueuedEvent::new("user_moved")
                .int("client_id", id)
                .long("old_channel_id", 7)
                .long("channel_id", 9)
                .str("reason", reason)
        };
        let cue = |event| event_cue(&event, &snapshot, true, false, false);
        assert_eq!(
            cue(movement(1, "switch")),
            Some(Cue::foreground("channel_switched"))
        );
        assert_eq!(
            cue(movement(1, "moved")),
            Some(Cue::foreground("you_were_moved"))
        );
        assert_eq!(
            cue(movement(1, "kick_channel")),
            Some(Cue::foreground("you_kicked_channel"))
        );
        assert_eq!(
            cue(movement(2, "moved")),
            Some(Cue::foreground("neutral_moved_awayfromcurrentchannel"))
        );
        assert_eq!(cue(movement(2, "")), None);
        assert_eq!(
            event_cue(&movement(2, "switch"), &snapshot, true, false, true),
            None
        );
    }

    #[test]
    fn a_kick_has_its_own_cue_without_a_followup_disconnect() {
        let mut snapshot = Snapshot::default();
        snapshot.connected = true;
        let kick = QueuedEvent::new("error")
            .str("kind", "kicked")
            .bool("terminal", true);
        assert_eq!(
            event_cue(&kick, &snapshot, true, false, false),
            Some(Cue::important("you_kicked_server"))
        );
        let disconnect = QueuedEvent::new("disconnected");
        assert_eq!(event_cue(&disconnect, &snapshot, true, true, false), None);
    }

    #[test]
    fn short_cues_are_shared_and_embedded() {
        for key in [
            "chat_message_inbound",
            "chat_message_outbound",
            "stop_talking",
        ] {
            let chinese = clip(Language::ZhHans, key).expect("shared cue is embedded");
            let english = clip(Language::En, key).expect("shared cue is embedded");
            assert_eq!(chinese, english);
            assert_eq!(chinese.as_ptr(), english.as_ptr());
            assert_eq!(chinese.len() % 2, 0);
            assert!(chinese.iter().any(|&byte| byte != 0));
        }
        assert!(
            clip(Language::En, "chat_message_inbound").unwrap().len()
                > clip(Language::En, "chat_message_outbound").unwrap().len()
        );
    }

    fn manifest_rows(manifest: &'static str) -> Vec<(&'static str, &'static str)> {
        manifest
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| line.split_once('\t').expect("speech line has a tab"))
            .collect()
    }

    #[test]
    fn every_speech_line_is_embedded_in_both_languages() {
        let english_rows = manifest_rows(include_str!("../assets/notifications/speech.tsv"));
        let chinese_rows =
            manifest_rows(include_str!("../assets/notifications/speech.zh-Hans.tsv"));
        let english_keys: Vec<_> = english_rows.iter().map(|&(key, _)| key).collect();
        let chinese_keys: Vec<_> = chinese_rows.iter().map(|&(key, _)| key).collect();
        assert_eq!(english_keys.len(), 30);
        assert_eq!(english_keys, chinese_keys);

        for (language, rows) in [
            (Language::En, english_rows.as_slice()),
            (Language::ZhHans, chinese_rows.as_slice()),
        ] {
            for &(name, text) in rows {
                assert!(!text.trim().is_empty(), "{name}: missing speech text");
                let bytes = clip(language, name)
                    .unwrap_or_else(|| panic!("{name}: {language:?} speech clip is not embedded"));
                assert!(
                    !bytes.is_empty() && bytes.len() % 2 == 0,
                    "{name}: invalid PCM"
                );
                // 1,200 frames is 50 ms at 24 kHz. Check activity above about -60 dBFS.
                let starts_promptly = bytes
                    .chunks_exact(2)
                    .take(1_200)
                    .any(|sample| i16::from_le_bytes([sample[0], sample[1]]).unsigned_abs() >= 32);
                assert!(starts_promptly, "{name}: excessive leading silence");
            }
        }
        for key in english_keys {
            assert_ne!(
                clip(Language::ZhHans, key).unwrap(),
                clip(Language::En, key).unwrap(),
                "{key}: language packs must not share the same speech clip"
            );
        }
        assert!(SHORT_CUES.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert!(EN_SPEECH.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert!(ZH_HANS_SPEECH.windows(2).all(|pair| pair[0].0 < pair[1].0));
    }

    #[gpui::test]
    fn next_notification_uses_the_language_selected_in_the_ui(cx: &mut gpui::TestAppContext) {
        use crate::voice::NotificationLanguage;
        use gpui::BorrowAppContext;

        cx.update(|cx| {
            cx.set_global(crate::LanguagePreference(Language::ZhHans));
            let next_clip = |cx: &gpui::App, preference: NotificationLanguage| {
                let language = preference.resolve(cx.global::<crate::LanguagePreference>().0);
                clip(language, "you_were_poked").unwrap()
            };
            let follow = NotificationLanguage::FollowInterface;
            let chinese = next_clip(cx, follow);
            assert_eq!(chinese, clip(Language::ZhHans, "you_were_poked").unwrap());

            cx.update_global::<crate::LanguagePreference, _>(|preference, _| {
                preference.0 = Language::En;
            });
            let english = next_clip(cx, follow);
            assert_eq!(english, clip(Language::En, "you_were_poked").unwrap());
            assert_ne!(english, chinese);
            assert_eq!(next_clip(cx, NotificationLanguage::ZhHans), chinese);

            cx.update_global::<crate::LanguagePreference, _>(|preference, _| {
                preference.0 = Language::ZhHans;
            });
            assert_eq!(next_clip(cx, follow), chinese);
            assert_eq!(next_clip(cx, NotificationLanguage::En), english);
        });
    }
}
