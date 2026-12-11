//! Plugin interface and the context a plugin sees.
//!
//! A plugin owns its own state and receives events, ticks and commands through
//! this small interface. It never owns the session; replies and audio go through
//! the context so the core can keep the one event loop in control.

use std::time::{Duration, Instant};

use litespeak_client::{QueuedEvent, Snapshot};
use serde_json::json;

use crate::command::{CommandSpec, Invocation, ReplyTarget};
use crate::config::Config;
use crate::permissions::Grants;
use crate::session::BotSession;

pub struct Context<'a> {
    pub session: &'a dyn BotSession,
    pub snapshot: &'a Snapshot,
    pub config: &'a Config,
    pub commands: &'a [CommandSpec],
    pub grants: Grants,
    pub target: ReplyTarget,
    pub uptime: Duration,
}

impl Context<'_> {
    /// Sends a plain text reply to the target the command came from.
    pub fn reply(&self, text: &str) {
        self.send(self.target, text);
    }

    /// Sends a message to the bot's current channel. Used for asynchronous
    /// playback errors that have no command target anymore.
    pub fn say_channel(&self, text: &str) {
        self.send(ReplyTarget::Channel, text);
    }

    pub fn send(&self, target: ReplyTarget, text: &str) {
        let message = truncate(text, 900);
        let args = match target {
            ReplyTarget::Server => json!({ "target": "server", "message": message }),
            ReplyTarget::Channel => json!({ "target": "channel", "message": message }),
            ReplyTarget::Client(client_id) => {
                json!({ "target": "client", "clientId": client_id, "message": message })
            }
        };
        let error = self.session.exec("send_text", &args.to_string());
        if !error.is_empty() {
            log::warn!("could not send bot reply: {error}");
        }
    }

    pub fn find_channel(&self, needle: &str) -> Option<i64> {
        let needle = needle.trim();
        if needle.is_empty() {
            return None;
        }
        if let Ok(id) = needle.parse::<i64>() {
            return self
                .snapshot
                .channels
                .iter()
                .find(|channel| channel.id == id)
                .map(|channel| channel.id);
        }
        self.snapshot
            .channels
            .iter()
            .find(|channel| channel.name.eq_ignore_ascii_case(needle))
            .map(|channel| channel.id)
    }
}

pub trait Plugin: Send {
    fn name(&self) -> &'static str;
    fn commands(&self) -> &'static [CommandSpec];

    fn on_connected(&mut self, _ctx: &Context) {}

    fn on_event(&mut self, _ctx: &Context, _event: &QueuedEvent) {}

    fn on_tick(&mut self, _ctx: &Context, _now: Instant) {}

    fn on_command(&mut self, ctx: &Context, command: &Invocation);

    fn on_reload(&mut self, _config: &Config) {}
}

fn truncate(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_replies_end_on_a_character_boundary() {
        let text = "你好".repeat(400);
        let cut = truncate(&text, 900);
        assert!(cut.len() <= 900 + '…'.len_utf8());
        assert!(cut.ends_with('…'));
    }
}
