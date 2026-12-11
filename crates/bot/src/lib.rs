//! A resident TeamSpeak bot.
//!
//! The core polls one [`BotSession`], dispatches text commands through a
//! capability check, and gives each plugin a tick. The real binary connects the
//! session, persists the identity, handles signals and reconnects; the core is
//! testable with a fake session.
//!
//! See `docs/bot.md` for the config, commands and service setup.

pub mod bot;
pub mod command;
pub mod config;
pub mod music;
pub mod permissions;
pub mod plugin;
pub mod plugins;
pub mod session;

pub use bot::BotCore;
pub use config::Config;
pub use permissions::{Capabilities, Capability, Grants, Role};
pub use plugin::{Context, Plugin};
pub use session::{BotSession, LiveSession};
