//! A TeamSpeak 3 server.
//!
//! This is the other end of the protocol `litespeak-client` speaks. It reuses the
//! protocol engine in `tsproto` — the packet codec, the resender, the encryption
//! and the licence code — because that engine is direction-agnostic:
//! `Connection::new(is_client, ...)` drives either side, and `packets.rs` already
//! constructs `Init1` and `Init3` from the server's point of view.
//!
//! What is *not* reused is `tsclientlib`: its `Connection` is a client session
//! (connect, follow the book, send commands). A server needs the opposite, so the
//! session lives here.
//!
//! # The pieces
//!
//! - [`handshake`] — the server half of the init exchange: the RSA puzzle, the
//!   licence chain, and the shared IV. It is the part that proves the two sides
//!   agree on a key neither sent.
//! - [`licence`] — the chain `initivexpand2` carries, and the private key it
//!   derives to. The client verifies the chain from a root public key, so the
//!   server has to build a chain it can also derive the private half of.
//! - [`session`] — one accepted connection: handshake, then the command loop.
//! - [`world`] — channels, clients and groups, shared behind one lock.
//! - [`commands`] — what a client's commands mean, and the replies and
//!   broadcasts they produce.
//! - [`socket`] — routing one bound UDP port to many sessions.
//! - [`wire`] — writing command bodies, including the nameless replies a client
//!   matches by the name it asked for.
//!
//! # Scope
//!
//! A client can connect, see the server and its members, list and join channels,
//! create and edit them, change its nickname and mute state, and chat. What is
//! not here yet: permissions (every client is treated as an administrator),
//! voice forwarding, file transfer and ServerQuery. Those are built on the world
//! state rather than beside it, which is why the state is one shared struct.

/// The default server version a TeamSpeak client parses.
///
/// The protocol and command surface are what matter, not the fact that the
/// binary is this project, so the stock 3.13.9 text stays the default: a
/// client that gates features on the server version keeps working.
pub const SERVER_VERSION: &str = "3.13.9 [Build: 1794240694]";

/// The version string this process reports, including `[Build: N]`.
///
/// `LITESPEAK_SERVER_VERSION` can replace it for branding. The replacement
/// should keep the `x.y.z [Build: N]` shape; a client parses that text.
pub fn server_version() -> &'static str {
    use std::sync::OnceLock;
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION
        .get_or_init(|| {
            std::env::var("LITESPEAK_SERVER_VERSION")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| SERVER_VERSION.to_string())
        })
        .as_str()
}

/// Split `x.y.z [Build: N]` into the name and the build number.
fn version_parts(version: &str) -> (&str, u64) {
    let name = version.split(" [Build:").next().unwrap_or(version);
    let build = version
        .split("[Build:")
        .nth(1)
        .and_then(|rest| rest.split(']').next())
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(1_794_240_694);
    (name, build)
}

/// The part of [`server_version`] before the build suffix.
pub fn server_version_name() -> &'static str {
    version_parts(server_version()).0
}

/// The build number after `[Build: N]`, or the stock 3.13.9 build.
pub fn server_build() -> u64 {
    version_parts(server_version()).1
}

pub mod admission;
pub mod commands;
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
pub mod query;
pub mod registry;
pub mod session;
pub mod settings;
pub mod snapshot;
pub mod socket;
pub mod ssh_query;
pub mod stock_groups;
pub mod store;
pub mod transfer;
pub mod webquery;
pub mod wire;
pub mod world;

pub use handshake::{Handshake, HandshakeError, HandshakeResult};
pub use world::World;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stock_version_splits_into_name_and_build() {
        let (name, build) = version_parts(SERVER_VERSION);
        assert_eq!(name, "3.13.9");
        assert_eq!(build, 1_794_240_694);
    }

    #[test]
    fn a_branded_version_splits_the_same_way() {
        let (name, build) = version_parts("0.1.0-alpha.2 [Build: 1796500000]");
        assert_eq!(name, "0.1.0-alpha.2");
        assert_eq!(build, 1_796_500_000);
    }

    #[test]
    fn a_version_without_a_build_keeps_the_stock_build() {
        let (name, build) = version_parts("0.1.0-alpha.2");
        assert_eq!(name, "0.1.0-alpha.2");
        assert_eq!(build, 1_794_240_694);
    }
}
