//! The small session seam the bot talks to.
//!
//! A real shell links [`litespeak_client::Session`]. Tests use a fake that
//! scripts events and records commands/audio, so the bot core is exercised
//! without a network or a server.

use litespeak_client::{QueuedEvent, Session, SessionConfig, Snapshot};

use crate::config::Config;

pub trait BotSession {
    fn drain_events(&self) -> Vec<QueuedEvent>;
    fn snapshot(&self) -> Snapshot;
    fn exec(&self, name: &str, args_json: &str) -> String;
    fn audio_write(&self, samples: &[i16]) -> usize;
    fn audio_reset(&self);
    fn disconnect(&self);
    fn identity_ts_str(&self) -> Option<String>;
}

pub struct LiveSession {
    session: Session,
}

impl LiveSession {
    pub fn connect(config: &Config, identity: &str) -> Result<LiveSession, String> {
        let session = Session::connect(SessionConfig {
            address: config.bot.address.clone(),
            nickname: config.bot.nickname.clone(),
            identity: identity.to_string(),
            server_password: config.bot.server_password.clone(),
            channel: config.bot.channel.clone(),
            channel_password: config.bot.channel_password.clone(),
            privilege_key: config.bot.privilege_key.clone(),
            hardware_id: config.bot.hardware_id.clone(),
            ..SessionConfig::default()
        })?;
        Ok(LiveSession { session })
    }
}

impl BotSession for LiveSession {
    fn drain_events(&self) -> Vec<QueuedEvent> {
        self.session.drain_events()
    }

    fn snapshot(&self) -> Snapshot {
        self.session.snapshot()
    }

    fn exec(&self, name: &str, args_json: &str) -> String {
        self.session.exec(name, args_json)
    }

    fn audio_write(&self, samples: &[i16]) -> usize {
        self.session.audio_write(samples)
    }

    fn audio_reset(&self) {
        self.session.audio_reset();
    }

    fn disconnect(&self) {
        self.session.disconnect();
    }

    fn identity_ts_str(&self) -> Option<String> {
        self.session.identity_ts_str()
    }
}
