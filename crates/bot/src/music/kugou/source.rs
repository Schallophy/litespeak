//! The Kugou source: search, play and the login state that makes playback work.

use std::sync::Arc;

use super::client::{Client, Failure, LoginState, Song};
use super::crypto::DeviceIdentity;
use crate::config::MusicConfig;
use crate::music::decoder::Decoder;
use crate::music::source::{PlayError, Source, SourceKind, Stream, Track};

/// The Kugou source.
///
/// The client is shared behind a mutex: the bot's event loop and the decoder
/// worker both reach it, and the upstream is not happy with concurrent
/// requests from one account.
pub struct KugouSource {
    client: Arc<std::sync::Mutex<Client>>,
    config: MusicConfig,
}

/// The provider handle of a track: the song hash and the album audio id the
/// authorisation chain needs. The upstream needs both, and a listener never
/// sees either.
fn handle_of(song: &Song) -> String {
    format!("{}:{}", song.hash, song.album_audio_id)
}

fn song_of(track: &Track) -> Option<Song> {
    let (hash, album_audio_id) = track.id.split_once(':')?;
    let album_audio_id = album_audio_id.parse().ok()?;
    Some(Song {
        hash: hash.to_string(),
        name: track.title.clone(),
        singer: track.artist.clone(),
        album: String::new(),
        album_audio_id,
        duration_seconds: track.duration_seconds.unwrap_or_default(),
        hash_320: String::new(),
        hash_flac: String::new(),
    })
}

impl KugouSource {
    pub fn new(config: MusicConfig, login: LoginState) -> KugouSource {
        KugouSource {
            client: Arc::new(std::sync::Mutex::new(Client::new(login))),
            config,
        }
    }

    pub fn login_state(&self) -> LoginState {
        self.client
            .lock()
            .map(|client| client.login_state().clone())
            .unwrap_or_default()
    }

    pub fn set_login_state(&self, login: LoginState) {
        if let Ok(mut client) = self.client.lock() {
            client.set_login_state(login);
        }
    }

    /// Asks the upstream to send a login code. The number is not kept.
    pub fn request_login_code(&self, mobile: &str) -> Result<(), String> {
        let client = self.client.lock().map_err(|_| "the source is poisoned")?;
        match client.send_sms_code(mobile) {
            Ok(()) => Ok(()),
            Err(Failure::Transport(message)) => Err(message),
            Err(Failure::Refused { message, .. }) => {
                if message.contains("20015") || message.contains("条数") {
                    Err("该号码今天的短信条数已用完，请明天再试".to_string())
                } else {
                    Err(format!("验证码发送失败：{message}"))
                }
            }
            Err(other) => Err(format!("{other:?}")),
        }
    }

    /// Completes the login with the code the phone received.
    pub fn complete_login(&self, mobile: &str, code: &str) -> Result<LoginState, String> {
        let mut client = self.client.lock().map_err(|_| "the source is poisoned")?;
        match client.login_by_sms(mobile, code) {
            Ok(()) => Ok(client.login_state().clone()),
            Err(Failure::Refused { message, .. }) => {
                Err(format!("登录失败：{message}（验证码可能已过期）"))
            }
            Err(Failure::AuthDead) | Err(Failure::NeedsLogin) => {
                Err("登录失败：登录态无效".to_string())
            }
            Err(Failure::Transport(message)) => Err(format!("登录失败：{message}")),
            Err(Failure::NeedsVip) => Err("登录失败：接口返回了权限错误".to_string()),
        }
    }

    /// Renews the token. A failure is not fatal: the current token still works
    /// until it really expires.
    pub fn refresh_login(&self) -> Result<LoginState, String> {
        let mut client = self.client.lock().map_err(|_| "the source is poisoned")?;
        match client.refresh_login() {
            Ok(()) => Ok(client.login_state().clone()),
            Err(Failure::AuthDead) | Err(Failure::NeedsLogin) => Err("登录态已失效".to_string()),
            Err(Failure::Transport(message)) => Err(message),
            Err(Failure::Refused { message, .. }) => Err(message),
            Err(Failure::NeedsVip) => Err("接口返回了权限错误".to_string()),
        }
    }

    /// Forgets the login. The device identity stays, so the next login is the
    /// same device.
    pub fn logout(&self) {
        if let Ok(mut client) = self.client.lock() {
            client.logout();
        }
    }
}

/// Builds the device identity for a fresh installation.
pub fn new_device_identity() -> DeviceIdentity {
    let guid = crate::music::kugou::crypto::random_alnum(32);
    DeviceIdentity::from_guid(&guid)
}

impl Source for KugouSource {
    fn name(&self) -> &'static str {
        "kugou"
    }

    fn search(&self, query: &str, limit: usize) -> Result<Vec<Track>, String> {
        let client = self.client.lock().map_err(|_| "the source is poisoned")?;
        let songs = client.search(query, 1)?;
        Ok(songs.into_iter().take(limit).map(track_of).collect())
    }

    fn play(&self, track: &Track) -> Result<Box<dyn Stream>, PlayError> {
        let song = song_of(track)
            .ok_or_else(|| PlayError::Refused("this track carries no usable handle".to_string()))?;
        let url = {
            let client = self
                .client
                .lock()
                .map_err(|_| PlayError::Refused("the source is poisoned".to_string()))?;
            match client.resolve_play_url(&song) {
                Ok(url) => url,
                Err(Failure::NeedsVip) => return Err(PlayError::NeedsVip),
                Err(Failure::AuthDead) | Err(Failure::NeedsLogin) => {
                    return Err(PlayError::NeedsLogin);
                }
                Err(Failure::Refused { message, .. }) => {
                    return Err(PlayError::Refused(message));
                }
                Err(Failure::Transport(message)) => return Err(PlayError::Refused(message)),
            }
        };
        let program = if self.config.ffmpeg.is_empty() {
            "ffmpeg".to_string()
        } else {
            self.config.ffmpeg.clone()
        };
        let args = crate::music::decoder::ffmpeg_args(&url.url, self.config.max_track_seconds, &[]);
        let decoder = Decoder::spawn(&program, &args).map_err(PlayError::Refused)?;
        Ok(Box::new(DecoderStream { decoder }))
    }
}

/// The [`Stream`] a [`Decoder`] presents.
struct DecoderStream {
    decoder: Decoder,
}

impl Stream for DecoderStream {
    fn next_block(&mut self) -> Option<Vec<i16>> {
        self.decoder.try_next()
    }

    fn cancel(&mut self) {
        self.decoder.cancel();
    }
}

fn track_of(song: Song) -> Track {
    let handle = handle_of(&song);
    Track {
        title: song.name,
        artist: song.singer,
        duration_seconds: Some(song.duration_seconds),
        source: SourceKind::Kugou,
        quality: None,
        id: handle,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song() -> Song {
        Song {
            hash: "hash-1".to_string(),
            name: "晴天".to_string(),
            singer: "周杰伦".to_string(),
            album: "叶惠美".to_string(),
            album_audio_id: 32100650,
            duration_seconds: 269,
            hash_320: String::new(),
            hash_flac: String::new(),
        }
    }

    #[test]
    fn the_handle_carries_what_the_authorisation_needs() {
        let track = track_of(song());
        let back = song_of(&track).expect("a song");
        assert_eq!(back.hash, "hash-1");
        assert_eq!(back.album_audio_id, 32100650);
    }

    #[test]
    fn a_fresh_device_identity_is_derived_from_a_new_guid() {
        let first = new_device_identity();
        let second = new_device_identity();
        assert_ne!(first.guid, second.guid);
        assert_eq!(first.dev.len(), 10);
    }
}
