//! The model, persistence and protocol helpers a server is built on.
//!
//! These modules do not know about sessions or the command dispatcher. The
//! runtime (`litespeak-server`) and the dispatcher depend on them, never the
//! other way around.

pub mod admission;
pub mod config;
pub mod file_errors;
pub mod files;
pub mod handshake;
pub mod licence;
pub mod log;
pub mod metrics;
pub mod mytsid;
pub mod official;
pub mod official_ids;
pub mod perm;
pub mod permissions;
pub mod settings;
pub mod snapshot;
pub mod stock_groups;
pub mod store;
pub mod transfer;
pub mod util;
pub mod wire;
pub mod world;

pub use config::ServerConfig;
pub use handshake::{Handshake, HandshakeError, HandshakeResult};
pub use util::{instance_started_at, mark_instance_start, platform_name, random_token};
pub use world::World;
