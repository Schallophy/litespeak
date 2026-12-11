//! The event loop core: one snapshot, one batch of events, one tick.

use std::collections::HashMap;
use std::time::Instant;

use litespeak_client::Snapshot;

use crate::command::{CommandSpec, Invocation, ReplyTarget, Scope};
use crate::config::{Config, PermissionMode};
use crate::permissions::{AllowAll, Authorizer, Grants, Groups};
use crate::plugin::{Context, Plugin};
use crate::plugins::info::InfoPlugin;
use crate::plugins::moderation::ModerationPlugin;
use crate::plugins::music::MusicPlugin;
use crate::session::BotSession;

struct Route {
    plugin: usize,
    spec: CommandSpec,
}

pub struct BotCore {
    config: Config,
    session: Box<dyn BotSession>,
    plugins: Vec<Box<dyn Plugin>>,
    authorizer: Box<dyn Authorizer>,
    commands: Vec<CommandSpec>,
    routes: HashMap<String, Route>,
    started: Instant,
    was_connected: bool,
}

impl BotCore {
    pub fn new(config: Config, session: Box<dyn BotSession>) -> Result<BotCore, String> {
        config.validate()?;
        let mut plugins: Vec<Box<dyn Plugin>> = Vec::new();
        if config.plugins.info {
            plugins.push(Box::new(InfoPlugin));
        }
        if config.plugins.music {
            plugins.push(Box::new(MusicPlugin::new(
                config.music.clone(),
                config.music.login_file.clone(),
            )));
        }
        if config.plugins.moderation {
            plugins.push(Box::new(ModerationPlugin));
        }

        let mut commands = Vec::new();
        let mut routes = HashMap::new();
        for (index, plugin) in plugins.iter().enumerate() {
            for spec in plugin.commands() {
                for name in std::iter::once(spec.name).chain(spec.aliases.iter().copied()) {
                    if routes
                        .insert(
                            name.to_string(),
                            Route {
                                plugin: index,
                                spec: *spec,
                            },
                        )
                        .is_some()
                    {
                        return Err(format!("duplicate command name or alias {name:?}"));
                    }
                }
                commands.push(*spec);
            }
        }

        let authorizer = build_authorizer(&config);
        Ok(BotCore {
            config,
            session,
            plugins,
            authorizer,
            commands,
            routes,
            started: Instant::now(),
            was_connected: false,
        })
    }

    pub fn step(&mut self, now: Instant) {
        let snapshot = self.session.snapshot();
        if snapshot.connected && !self.was_connected {
            let uptime = self.started.elapsed();
            let context = Context {
                session: self.session.as_ref(),
                snapshot: &snapshot,
                config: &self.config,
                commands: &self.commands,
                grants: Grants::allow_all(),
                target: ReplyTarget::Channel,
                uptime,
            };
            for plugin in &mut self.plugins {
                plugin.on_connected(&context);
            }
        }
        self.was_connected = snapshot.connected;

        let events = self.session.drain_events();
        for event in events {
            if event.kind == "text_message" {
                if let Some(invocation) =
                    Invocation::from_event(&event, &snapshot, &self.config.bot.command_prefix)
                {
                    self.dispatch(&snapshot, invocation);
                }
                continue;
            }
            let uptime = self.started.elapsed();
            let context = Context {
                session: self.session.as_ref(),
                snapshot: &snapshot,
                config: &self.config,
                commands: &self.commands,
                grants: Grants::allow_all(),
                target: ReplyTarget::Channel,
                uptime,
            };
            for plugin in &mut self.plugins {
                plugin.on_event(&context, &event);
            }
        }

        let uptime = self.started.elapsed();
        let context = Context {
            session: self.session.as_ref(),
            snapshot: &snapshot,
            config: &self.config,
            commands: &self.commands,
            grants: Grants::allow_all(),
            target: ReplyTarget::Channel,
            uptime,
        };
        for plugin in &mut self.plugins {
            plugin.on_tick(&context, now);
        }
    }

    fn dispatch(&mut self, snapshot: &Snapshot, invocation: Invocation) {
        let route = self
            .routes
            .get(&invocation.name)
            .map(|route| (route.plugin, route.spec));
        let Some((plugin, spec)) = route else {
            let uptime = self.started.elapsed();
            let context = Context {
                session: self.session.as_ref(),
                snapshot,
                config: &self.config,
                commands: &self.commands,
                grants: Grants::allow_all(),
                target: invocation.target,
                uptime,
            };
            context.reply("未知命令。用 !help 查看命令。");
            return;
        };
        let grants = self
            .authorizer
            .grants(&invocation.caller, snapshot.own_channel_id);
        if !grants.has(spec.capability) {
            let uptime = self.started.elapsed();
            let context = Context {
                session: self.session.as_ref(),
                snapshot,
                config: &self.config,
                commands: &self.commands,
                grants,
                target: invocation.target,
                uptime,
            };
            context.reply("权限不足。");
            return;
        }
        if spec.scope == Scope::Channel && invocation.target != ReplyTarget::Channel {
            let uptime = self.started.elapsed();
            let context = Context {
                session: self.session.as_ref(),
                snapshot,
                config: &self.config,
                commands: &self.commands,
                grants,
                target: invocation.target,
                uptime,
            };
            context.reply("请在 bot 所在频道使用这个命令。");
            return;
        }
        let uptime = self.started.elapsed();
        let context = Context {
            session: self.session.as_ref(),
            snapshot,
            config: &self.config,
            commands: &self.commands,
            grants,
            target: invocation.target,
            uptime,
        };
        self.plugins[plugin].on_command(&context, &invocation);
    }

    pub fn snapshot(&self) -> Snapshot {
        self.session.snapshot()
    }

    pub fn identity_ts_str(&self) -> Option<String> {
        self.session.identity_ts_str()
    }

    pub fn disconnect(&self) {
        self.session.disconnect();
    }

    pub fn reload(&mut self, config: Config) -> Result<(), String> {
        if config.plugins.music != self.config.plugins.music
            || config.plugins.info != self.config.plugins.info
            || config.plugins.moderation != self.config.plugins.moderation
        {
            return Err("plugin selection changed; restart the service to apply it".to_string());
        }
        let authorizer = build_authorizer(&config);
        self.authorizer = authorizer;
        self.config = config;
        let config = self.config.clone();
        for plugin in &mut self.plugins {
            plugin.on_reload(&config);
        }
        Ok(())
    }

    #[cfg(test)]
    fn grant_preview(&self, caller: &crate::permissions::Caller) -> Grants {
        let snapshot = self.session.snapshot();
        self.authorizer.grants(caller, snapshot.own_channel_id)
    }
}

fn build_authorizer(config: &Config) -> Box<dyn Authorizer> {
    match config.permissions.mode {
        PermissionMode::AllowAll => Box::new(AllowAll),
        PermissionMode::Groups => Box::new(Groups::new(config.permissions.clone())),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use litespeak_client::state::GroupEntry;
    use litespeak_client::{ChannelEntry, QueuedEvent, ServerEntry, UserEntry};

    use super::*;
    use crate::permissions::{Caller, Capability};

    #[derive(Default)]
    struct FakeState {
        events: std::collections::VecDeque<QueuedEvent>,
        exec: Vec<(String, String)>,
        audio: Vec<i16>,
    }

    struct FakeSession {
        snapshot: Snapshot,
        state: Arc<Mutex<FakeState>>,
    }

    struct FakeHandle {
        state: Arc<Mutex<FakeState>>,
    }

    impl FakeSession {
        fn new(snapshot: Snapshot) -> (FakeSession, FakeHandle) {
            let state = Arc::new(Mutex::new(FakeState::default()));
            (
                FakeSession {
                    snapshot,
                    state: Arc::clone(&state),
                },
                FakeHandle { state },
            )
        }
    }

    impl FakeHandle {
        fn event(&self, event: QueuedEvent) {
            self.state.lock().expect("state").events.push_back(event);
        }

        fn messages(&self) -> Vec<String> {
            self.state
                .lock()
                .expect("state")
                .exec
                .iter()
                .filter(|(name, _)| name == "send_text")
                .map(|(_, args)| {
                    serde_json::from_str::<serde_json::Value>(args)
                        .ok()
                        .and_then(|value| {
                            value
                                .get("message")
                                .and_then(|v| v.as_str())
                                .map(str::to_string)
                        })
                        .unwrap_or_default()
                })
                .collect()
        }
    }

    impl BotSession for FakeSession {
        fn drain_events(&self) -> Vec<QueuedEvent> {
            self.state.lock().expect("state").events.drain(..).collect()
        }

        fn snapshot(&self) -> Snapshot {
            self.snapshot.clone()
        }

        fn exec(&self, name: &str, args_json: &str) -> String {
            self.state
                .lock()
                .expect("state")
                .exec
                .push((name.to_string(), args_json.to_string()));
            String::new()
        }

        fn audio_write(&self, samples: &[i16]) -> usize {
            self.state
                .lock()
                .expect("state")
                .audio
                .extend_from_slice(samples);
            samples.len()
        }

        fn audio_reset(&self) {}

        fn disconnect(&self) {}

        fn identity_ts_str(&self) -> Option<String> {
            Some("identity-test".to_string())
        }
    }

    fn snapshot() -> Snapshot {
        let mut snapshot = Snapshot::default();
        snapshot.connected = true;
        snapshot.own_client_id = Some(1);
        snapshot.own_channel_id = Some(100);
        snapshot.nickname = "LiteBot".to_string();
        snapshot.server = ServerEntry {
            name: "Example".to_string(),
            ..ServerEntry::default()
        };
        snapshot.channels.push(ChannelEntry {
            id: 100,
            name: "Lobby".to_string(),
            ..ChannelEntry::default()
        });
        snapshot.users.push(UserEntry {
            id: 1,
            uid: "uid-bot".to_string(),
            nickname: "LiteBot".to_string(),
            channel_id: 100,
            ..UserEntry::default()
        });
        snapshot.users.push(UserEntry {
            id: 2,
            uid: "uid-1".to_string(),
            nickname: "Alice".to_string(),
            channel_id: 100,
            server_groups: vec![10],
            channel_group: 20,
            ..UserEntry::default()
        });
        snapshot.server_groups.push(GroupEntry {
            id: 10,
            name: "Admin".to_string(),
            ..GroupEntry::default()
        });
        snapshot
    }

    fn config(text: &str) -> Config {
        let mut config: Config = toml::from_str(text).expect("config");
        config.path = std::path::PathBuf::from("/tmp/bot.toml");
        config
    }

    fn text_event(message: &str) -> QueuedEvent {
        QueuedEvent::new("text_message")
            .str("target", "channel")
            .int("from_id", 2)
            .str("from_name", "Alice")
            .str("from_uid", "uid-1")
            .str("message", message)
            .bool("from_self", false)
    }

    #[test]
    fn a_ping_replies_and_an_unknown_command_is_reported() {
        let config = config("[bot]\naddress = \"127.0.0.1:9987\"\n");
        let (session, handle) = FakeSession::new(snapshot());
        handle.event(text_event("!ping"));
        handle.event(text_event("!nope"));
        let mut bot = BotCore::new(config, Box::new(session)).expect("bot");
        bot.step(Instant::now());
        let messages = handle.messages();
        assert!(messages.iter().any(|message| message.contains("pong")));
        assert!(messages.iter().any(|message| message.contains("未知命令")));
    }

    #[test]
    fn groups_deny_music_control_to_a_plain_user() {
        let config = config(
            "[bot]\naddress = \"127.0.0.1:9987\"\n\
             [permissions]\nmode = \"groups\"\n\
             [permissions.server_groups]\ndj = [11]\n",
        );
        let (session, _handle) = FakeSession::new(snapshot());
        let caller = Caller::new(2, "uid-1", "Alice", 100, vec![10], 20);
        let bot = BotCore::new(config, Box::new(session)).expect("bot");
        let grants = bot.grant_preview(&caller);
        assert!(!grants.has(Capability::MusicControl));
        assert!(grants.has(Capability::Info));
    }

    #[test]
    fn a_channel_only_command_is_refused_in_a_private_message() {
        let config = config("[bot]\naddress = \"127.0.0.1:9987\"\n");
        let (session, handle) = FakeSession::new(snapshot());
        handle.event(
            QueuedEvent::new("text_message")
                .str("target", "client")
                .int("from_id", 2)
                .str("from_name", "Alice")
                .str("from_uid", "uid-1")
                .str("message", "!play song.mp3")
                .bool("from_self", false),
        );
        let mut bot = BotCore::new(config, Box::new(session)).expect("bot");
        bot.step(Instant::now());
        assert!(
            handle
                .messages()
                .iter()
                .any(|message| message.contains("频道"))
        );
    }

    #[test]
    fn help_is_filtered_by_the_callers_capabilities() {
        let config = config(
            "[bot]\naddress = \"127.0.0.1:9987\"\n\
             [permissions]\nmode = \"groups\"\n\
             [permissions.server_groups]\ndj = [11]\n",
        );
        let (session, handle) = FakeSession::new(snapshot());
        handle.event(text_event("!help"));
        let mut bot = BotCore::new(config, Box::new(session)).expect("bot");
        bot.step(Instant::now());
        let message = handle
            .messages()
            .into_iter()
            .find(|message| message.contains("命令"))
            .expect("help reply");
        assert!(message.contains("!play"));
        assert!(!message.contains("!stop"));
        assert!(!message.contains("!kick"));
    }

    #[test]
    fn the_music_commands_are_registered_when_the_plugin_is_on() {
        let config = config("[bot]\naddress = \"127.0.0.1:9987\"\n");
        let (session, handle) = FakeSession::new(snapshot());
        handle.event(text_event("!play 晴天 周杰伦"));
        let mut bot = BotCore::new(config, Box::new(session)).expect("bot");
        bot.step(Instant::now());
        // Without a login the source cannot play, and the reply says so rather
        // than failing silently.
        let messages = handle.messages();
        assert!(
            messages.iter().any(|message| message.contains("无法播放")),
            "{messages:?}"
        );
    }

    #[test]
    fn a_logout_is_a_music_command_and_not_a_disconnect() {
        let config = config("[bot]\naddress = \"127.0.0.1:9987\"\n");
        let (session, handle) = FakeSession::new(snapshot());
        handle.event(text_event("!logout"));
        let mut bot = BotCore::new(config, Box::new(session)).expect("bot");
        bot.step(Instant::now());
        let messages = handle.messages();
        assert!(
            messages
                .iter()
                .any(|message| message.contains("已退出酷狗登录")),
            "{messages:?}"
        );
    }

    #[test]
    fn moderation_is_not_registered_until_it_is_enabled() {
        let config = config("[bot]\naddress = \"127.0.0.1:9987\"\n");
        let (session, handle) = FakeSession::new(snapshot());
        handle.event(text_event("!kick Alice"));
        let mut bot = BotCore::new(config, Box::new(session)).expect("bot");
        bot.step(Instant::now());
        assert!(
            handle
                .messages()
                .iter()
                .any(|message| message.contains("未知命令"))
        );
    }
}
