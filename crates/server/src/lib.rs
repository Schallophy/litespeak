//! A TeamSpeak 3 server.
//!
//! This is the other end of the protocol `litespeak-core` speaks. It reuses the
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

/// The server version a TeamSpeak client parses. It is the stock 3.13.9 text a
/// client expects; the protocol and command surface are what matter, not the
/// fact that the binary is this project.
pub const SERVER_VERSION: &str = "3.13.9 [Build: 1794240694]";

pub mod admission;
pub mod commands;
pub mod files;
pub mod handshake;
pub mod stock_groups;
pub mod metrics;
pub mod mytsid;
pub mod licence;
pub mod official;
pub mod official_ids;
pub mod log;
pub mod perm;
pub mod permissions;
pub mod query;
pub mod registry;
pub mod session;
pub mod settings;
pub mod snapshot;
pub mod socket;
pub mod ssh_query;
pub mod store;
pub mod transfer;
pub mod webquery;
pub mod wire;
pub mod world;

pub use handshake::{Handshake, HandshakeError, HandshakeResult};
pub use world::World;
