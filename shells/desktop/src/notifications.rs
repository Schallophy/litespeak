//! Local notification sounds for server sessions.

use std::sync::{OnceLock, mpsc};

use litespeak_client::{QueuedEvent, Snapshot, Value};

include!(concat!(env!("OUT_DIR"), "/notification_audio.rs"));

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

    pub(crate) fn play(self, active: bool, device: Option<&str>) {
        if active || self.background {
            play(self.name, device);
        }
    }
}

struct PlaybackRequest {
    pcm: &'static [u8],
    device: Option<String>,
}

pub(crate) fn play(name: &str, device: Option<&str>) {
    let Ok(index) = CLIPS.binary_search_by_key(&name, |&(name, _)| name) else {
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
            pcm: CLIPS[index].1,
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
    fn short_cues_are_embedded_as_distinct_pcm_clips() {
        let clip = |key| CLIPS.iter().find(|(name, _)| *name == key).unwrap().1;
        for key in [
            "chat_message_inbound",
            "chat_message_outbound",
            "stop_talking",
        ] {
            let bytes = clip(key);
            assert_eq!(bytes.len() % 2, 0);
            assert!(bytes.iter().any(|&byte| byte != 0));
        }
        assert!(clip("chat_message_inbound").len() > clip("chat_message_outbound").len());
    }

    #[test]
    fn every_speech_line_is_embedded_as_pcm() {
        let manifest = include_str!("../assets/notifications/speech.tsv");
        let mut rows = 0;
        for line in manifest.lines().filter(|line| !line.trim().is_empty()) {
            let (name, text) = line.split_once('\t').expect("speech line has a tab");
            assert!(!text.trim().is_empty(), "{name}: missing speech text");
            let (_, bytes) = CLIPS
                .iter()
                .find(|(key, _)| *key == name)
                .unwrap_or_else(|| panic!("{name}: clip is not embedded"));
            assert!(!bytes.is_empty() && bytes.len() % 2 == 0, "{name}: invalid PCM");
            rows += 1;
        }
        assert_eq!(rows, 30);
        assert!(CLIPS.windows(2).all(|pair| pair[0].0 < pair[1].0));
    }
}
