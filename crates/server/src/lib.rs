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

pub use litespeak_server_core::{
    admission, files, handshake, licence, live, logs as log, metrics, mytsid, official,
    official_ids, perm, permissions, settings, snapshot, stock_groups, store, transfer, wire,
    world,
};

pub use litespeak_server_commands as commands;
pub mod capture;
pub mod diagnostics;
pub mod handover;
pub mod query;
pub mod sessions;
pub use litespeak_server_commands::registry;
pub mod session;
pub mod socket;
pub mod ssh_query;
pub mod webquery;

pub use litespeak_server_core::{
    Handshake, HandshakeError, HandshakeResult, SERVER_VERSION, World, server_build,
    server_version, server_version_name,
};

#[cfg(test)]
mod command_tests;
