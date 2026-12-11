//! Runtime configuration.
//!
//! Secrets live in this file or an environment file, never in a log line. The
//! `Debug` impls below deliberately redact the server/channel passwords and the
//! privilege key: a service that logs its config must not leak them.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    pub bot: BotConfig,
    pub permissions: PermissionsConfig,
    pub plugins: PluginsConfig,
    pub music: MusicConfig,
    #[serde(skip)]
    pub path: PathBuf,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            bot: BotConfig::default(),
            permissions: PermissionsConfig::default(),
            plugins: PluginsConfig::default(),
            music: MusicConfig::default(),
            path: PathBuf::new(),
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Config, String> {
        let text = fs::read_to_string(path)
            .map_err(|error| format!("could not read {}: {error}", path.display()))?;
        let mut config: Config = toml::from_str(&text)
            .map_err(|error| format!("could not parse {}: {error}", path.display()))?;
        config.path = path.to_path_buf();
        let base = path.parent().unwrap_or_else(|| Path::new("."));
        if !config.bot.identity_file.is_absolute() {
            config.bot.identity_file = base.join(&config.bot.identity_file);
        }
        if let Some(media_dir) = config.music.media_dir.as_mut() {
            if !media_dir.is_absolute() {
                *media_dir = base.join(&*media_dir);
            }
        }
        if !config.music.login_file.is_absolute() {
            config.music.login_file = base.join(&config.music.login_file);
        }
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.bot.address.trim().is_empty() {
            return Err("bot.address is required".to_string());
        }
        if self.bot.nickname.trim().is_empty() {
            return Err("bot.nickname must not be empty".to_string());
        }
        if self.bot.command_prefix.is_empty() {
            return Err("bot.command_prefix must not be empty".to_string());
        }
        if self
            .bot
            .channel
            .as_deref()
            .is_some_and(|value| value.trim().is_empty())
        {
            return Err("bot.channel must not be empty when set".to_string());
        }
        self.bot
            .log_level
            .parse::<log::LevelFilter>()
            .map_err(|_| format!("invalid bot.log_level {:?}", self.bot.log_level))?;
        if self.bot.reconnect_min_secs == 0 {
            return Err("bot.reconnect_min_secs must be at least 1".to_string());
        }
        if self.bot.reconnect_max_secs < self.bot.reconnect_min_secs {
            return Err("bot.reconnect_max_secs must be >= reconnect_min_secs".to_string());
        }
        if self.plugins.music {
            if self
                .music
                .channel
                .as_deref()
                .is_some_and(|value| value.trim().is_empty())
            {
                return Err("music.channel must not be empty when set".to_string());
            }
            if self
                .music
                .idle_channel
                .as_deref()
                .is_some_and(|value| value.trim().is_empty())
            {
                return Err("music.idle_channel must not be empty when set".to_string());
            }
            if self.music.max_queue == 0 {
                return Err("music.max_queue must be at least 1".to_string());
            }
            if self.music.max_track_seconds == 0 {
                return Err("music.max_track_seconds must be at least 1".to_string());
            }
            if self.music.volume > 100 {
                return Err("music.volume must be between 0 and 100".to_string());
            }
        }
        if self.plugins.moderation
            && self.permissions.mode == PermissionMode::AllowAll
            && !self.permissions.allow_all_moderation
        {
            return Err("moderation needs permissions.mode = \"groups\" or \
                 permissions.allow_all_moderation = true"
                .to_string());
        }
        Ok(())
    }

    pub fn permission_mode(&self) -> &'static str {
        match self.permissions.mode {
            PermissionMode::AllowAll => "allow-all",
            PermissionMode::Groups => "groups",
        }
    }
}

#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct BotConfig {
    pub address: String,
    pub nickname: String,
    pub identity_file: PathBuf,
    pub command_prefix: String,
    pub log_level: String,
    pub server_password: Option<String>,
    pub channel: Option<String>,
    pub channel_password: Option<String>,
    pub privilege_key: String,
    pub hardware_id: Option<String>,
    pub reconnect_min_secs: u64,
    pub reconnect_max_secs: u64,
    pub connect_timeout_secs: u64,
    /// How long the session may report `connected = false` before the bot drops
    /// it and opens a fresh one. The client has its own short reconnect window;
    /// this is the outer bound.
    pub disconnect_grace_secs: u64,
}

impl Default for BotConfig {
    fn default() -> Self {
        BotConfig {
            address: String::new(),
            nickname: "LiteBot".to_string(),
            identity_file: PathBuf::from("bot.identity"),
            command_prefix: "!".to_string(),
            log_level: "info".to_string(),
            server_password: None,
            channel: None,
            channel_password: None,
            privilege_key: String::new(),
            hardware_id: None,
            reconnect_min_secs: 1,
            reconnect_max_secs: 60,
            connect_timeout_secs: 20,
            disconnect_grace_secs: 5,
        }
    }
}

impl std::fmt::Debug for BotConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BotConfig")
            .field("address", &self.address)
            .field("nickname", &self.nickname)
            .field("identity_file", &self.identity_file)
            .field("command_prefix", &self.command_prefix)
            .field("log_level", &self.log_level)
            .field("has_server_password", &self.server_password.is_some())
            .field("channel", &self.channel)
            .field("has_channel_password", &self.channel_password.is_some())
            .field("has_privilege_key", &!self.privilege_key.is_empty())
            .field("has_hardware_id", &self.hardware_id.is_some())
            .field("reconnect_min_secs", &self.reconnect_min_secs)
            .field("reconnect_max_secs", &self.reconnect_max_secs)
            .field("connect_timeout_secs", &self.connect_timeout_secs)
            .field("disconnect_grace_secs", &self.disconnect_grace_secs)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionMode {
    #[default]
    AllowAll,
    Groups,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct PermissionsConfig {
    pub mode: PermissionMode,
    /// TeamSpeak UIDs that always hold every capability. This is deliberately
    /// separate from server groups: a server administrator can edit groups, but
    /// cannot take the bot's owner UID away from it.
    pub owners: Vec<String>,
    /// Explicit acknowledgement for `allow-all` + moderation. Without it a
    /// resident bot refuses to expose kick/ban to every client.
    pub allow_all_moderation: bool,
    pub server_groups: ServerGroupRoles,
    pub channel_groups: ChannelGroupRoles,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ServerGroupRoles {
    pub admin: Vec<i64>,
    pub dj: Vec<i64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ChannelGroupRoles {
    pub dj: Vec<i64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct PluginsConfig {
    pub music: bool,
    pub info: bool,
    pub moderation: bool,
}

impl Default for PluginsConfig {
    fn default() -> Self {
        PluginsConfig {
            music: true,
            info: true,
            moderation: false,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct MusicConfig {
    /// Join this channel on connect. Empty keeps the client in the server's
    /// default channel.
    pub channel: Option<String>,
    /// Move here for `!leave`. Empty makes `!leave` an error.
    pub idle_channel: Option<String>,
    pub max_queue: usize,
    pub max_track_seconds: u64,
    pub volume: u8,
    /// Refuse `http(s)://` sources unless this is enabled. A resident service
    /// fetching arbitrary URLs is an SSRF surface, so it is opt-in.
    pub allow_urls: bool,
    /// If set, local files must resolve inside this directory. Relative paths
    /// are resolved against the config file.
    pub media_dir: Option<PathBuf>,
    /// The `ffmpeg` executable. Empty means the one on `PATH`.
    pub ffmpeg: String,
    /// Where the music account's login state is kept. Relative paths resolve
    /// against the config file.
    pub login_file: PathBuf,
}

impl Default for MusicConfig {
    fn default() -> Self {
        MusicConfig {
            channel: None,
            idle_channel: None,
            max_queue: 20,
            max_track_seconds: 600,
            volume: 100,
            allow_urls: false,
            media_dir: None,
            ffmpeg: String::new(),
            login_file: PathBuf::from("bot-login.json"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Config {
        let mut config: Config = toml::from_str(text).expect("config");
        config.path = PathBuf::from("/tmp/bot.toml");
        config
    }

    #[test]
    fn defaults_are_safe() {
        let config = parse("[bot]\naddress = \"127.0.0.1:9987\"\n");
        assert_eq!(config.permission_mode(), "allow-all");
        assert!(config.plugins.music);
        assert!(config.plugins.info);
        assert!(!config.plugins.moderation);
        assert!(!config.music.allow_urls);
        config.validate().expect("valid");
    }

    #[test]
    fn moderation_needs_an_explicit_policy() {
        let config = parse("[bot]\naddress = \"127.0.0.1:9987\"\n[plugins]\nmoderation = true\n");
        assert!(config.validate().is_err());

        let config = parse(
            "[bot]\naddress = \"127.0.0.1:9987\"\n\
             [plugins]\nmoderation = true\n\
             [permissions]\nallow_all_moderation = true\n",
        );
        config.validate().expect("explicit allow-all moderation");
    }

    #[test]
    fn group_mode_does_not_need_the_unsafe_flag() {
        let config = parse(
            "[bot]\naddress = \"127.0.0.1:9987\"\n\
             [plugins]\nmoderation = true\n\
             [permissions]\nmode = \"groups\"\n\
             [permissions.server_groups]\nadmin = [10]\n",
        );
        config.validate().expect("valid");
    }

    #[test]
    fn secrets_are_not_in_the_debug_output() {
        let config = parse(
            "[bot]\naddress = \"127.0.0.1:9987\"\n\
             server_password = \"secret-a\"\n\
             channel_password = \"secret-b\"\n\
             privilege_key = \"secret-c\"\n",
        );
        let text = format!("{:?}", config.bot);
        assert!(!text.contains("secret-a"));
        assert!(!text.contains("secret-b"));
        assert!(!text.contains("secret-c"));
        assert!(text.contains("has_server_password: true"));
    }
}
