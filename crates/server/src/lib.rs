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
//! # Scope
//!
//! The first goal is a connection a real client completes, because that proves
//! the handshake, the key derivation and the packet codec are wired the right way
//! round. Everything above that — the world state, permissions, channels,
//! ServerQuery — is built on top of [`Handshake`] once it is proven.

pub mod commands;
pub mod handshake;
pub mod licence;
pub mod session;
pub mod socket;
pub mod wire;
pub mod world;

pub use handshake::{Handshake, HandshakeError, HandshakeResult};
