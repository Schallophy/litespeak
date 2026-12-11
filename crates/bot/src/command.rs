//! Command metadata, parsing and the event-to-invocation adapter.

use litespeak_client::{QueuedEvent, Snapshot, Value};

use crate::permissions::{Caller, Capability};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Anywhere,
    /// Music commands only make sense from the channel the bot is in.
    Channel,
}

#[derive(Debug, Clone, Copy)]
pub struct CommandSpec {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub capability: Capability,
    pub scope: Scope,
    pub usage: &'static str,
    pub help: &'static str,
}

impl CommandSpec {
    pub fn matches(&self, name: &str) -> bool {
        self.name == name || self.aliases.contains(&name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyTarget {
    Server,
    Channel,
    Client(i32),
}

impl ReplyTarget {
    pub fn from_text_event(event: &QueuedEvent, from_id: i32) -> ReplyTarget {
        match event.data.iter().find(|(key, _)| key == "target").and_then(
            |(_, value)| match value {
                Value::Str(target) => Some(target.as_str()),
                _ => None,
            },
        ) {
            Some("server") => ReplyTarget::Server,
            Some("client") => ReplyTarget::Client(from_id),
            _ => ReplyTarget::Channel,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub name: String,
    pub args: Vec<String>,
    pub target: ReplyTarget,
    pub caller: Caller,
}

impl Invocation {
    pub fn from_event(
        event: &QueuedEvent,
        snapshot: &Snapshot,
        prefix: &str,
    ) -> Option<Invocation> {
        if event.kind != "text_message" {
            return None;
        }
        if bool_field(event, "from_self") == Some(true) {
            return None;
        }
        let from_id = int_field(event, "from_id")?;
        let message = str_field(event, "message")?;
        let (name, args) = parse(message, prefix)?;
        let caller = snapshot
            .users
            .iter()
            .find(|user| user.id == from_id)
            .map(|user| {
                Caller::new(
                    user.id,
                    user.uid.clone(),
                    user.nickname.clone(),
                    user.channel_id,
                    user.server_groups.clone(),
                    user.channel_group,
                )
            })
            .unwrap_or_else(|| {
                Caller::new(
                    from_id,
                    str_field(event, "from_uid").unwrap_or(""),
                    str_field(event, "from_name").unwrap_or("?"),
                    0,
                    Vec::new(),
                    0,
                )
            });
        Some(Invocation {
            name,
            args,
            target: ReplyTarget::from_text_event(event, from_id),
            caller,
        })
    }
}

fn parse(message: &str, prefix: &str) -> Option<(String, Vec<String>)> {
    let rest = message.trim_start().strip_prefix(prefix)?.trim();
    if rest.is_empty() {
        return None;
    }
    let mut parts = split_args(rest).into_iter();
    let name = parts.next()?.to_ascii_lowercase();
    Some((name, parts.collect()))
}

fn split_args(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    for character in input.chars() {
        match quote {
            Some(delimiter) if character == delimiter => quote = None,
            Some(_) => current.push(character),
            None if character == '"' || character == '\'' => quote = Some(character),
            None if character.is_whitespace() => {
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            None => current.push(character),
        }
    }
    if !current.is_empty() {
        args.push(current);
    }
    args
}

fn str_field<'a>(event: &'a QueuedEvent, key: &str) -> Option<&'a str> {
    event
        .data
        .iter()
        .find(|(name, _)| name == key)
        .and_then(|(_, value)| match value {
            Value::Str(value) => Some(value.as_str()),
            _ => None,
        })
}

fn int_field(event: &QueuedEvent, key: &str) -> Option<i32> {
    event
        .data
        .iter()
        .find(|(name, _)| name == key)
        .and_then(|(_, value)| match value {
            Value::Int(value) => Some(*value),
            Value::Long(value) => i32::try_from(*value).ok(),
            _ => None,
        })
}

fn bool_field(event: &QueuedEvent, key: &str) -> Option<bool> {
    event
        .data
        .iter()
        .find(|(name, _)| name == key)
        .and_then(|(_, value)| match value {
            Value::Bool(value) => Some(*value),
            _ => None,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_keep_quotes_together() {
        assert_eq!(
            split_args(r#"play "a song.mp3" second"#),
            vec!["play", "a song.mp3", "second"]
        );
        assert_eq!(
            split_args(r#"say 'one two' three"#),
            vec!["say", "one two", "three"]
        );
        assert_eq!(
            split_args(r#"path C:\Music\a.mp3"#),
            vec!["path", r#"C:\Music\a.mp3"#]
        );
    }

    #[test]
    fn prefix_is_required_and_names_are_case_insensitive() {
        assert_eq!(
            parse("!PLAY x", "!").expect("command"),
            ("play".to_string(), vec!["x".to_string()])
        );
        assert!(parse("hello", "!").is_none());
        assert!(parse("!", "!").is_none());
    }

    #[test]
    fn text_event_becomes_an_invocation() {
        let event = QueuedEvent::new("text_message")
            .str("target", "channel")
            .int("from_id", 7)
            .str("from_name", "Alice")
            .str("from_uid", "uid-1")
            .str("message", "!play song.mp3")
            .bool("from_self", false);
        let snapshot = Snapshot::default();
        let invocation = Invocation::from_event(&event, &snapshot, "!").expect("invocation");
        assert_eq!(invocation.name, "play");
        assert_eq!(invocation.args, vec!["song.mp3"]);
        assert_eq!(invocation.target, ReplyTarget::Channel);
        assert_eq!(invocation.caller.uid, "uid-1");
        assert_eq!(invocation.caller.nickname, "Alice");
    }

    #[test]
    fn own_messages_are_ignored() {
        let event = QueuedEvent::new("text_message")
            .int("from_id", 7)
            .str("message", "!play x")
            .bool("from_self", true);
        assert!(Invocation::from_event(&event, &Snapshot::default(), "!").is_none());
    }
}
