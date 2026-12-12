//! The model, persistence and protocol helpers a server is built on.
//!
//! These modules do not know about sessions or the command dispatcher. The
//! runtime (`litespeak-server`) and the dispatcher depend on them, never the
//! other way around.

pub mod live;
pub mod admission;
pub mod config;
pub mod file_errors;
pub mod files;
pub mod handshake;
pub mod licence;
pub mod logs;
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
pub use util::{
    SERVER_VERSION, instance_started_at, mark_instance_start, platform_name, random_token,
    server_build, server_version, server_version_name,
};
pub use world::World;
