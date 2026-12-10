//! Handshake, join ordering and wire-contract checks.
//!
//! The files are modules so the whole group compiles and links as one test
//! binary. `autotests` is off in `Cargo.toml`; the suite list there is the
//! authoritative target set.

#[path = "command_coverage.rs"]
mod command_coverage;
#[path = "error_contract.rs"]
mod error_contract;
#[path = "fresh_join_reads.rs"]
mod fresh_join_reads;
#[path = "handshake_live.rs"]
mod handshake_live;
#[path = "permissions_contract.rs"]
mod permissions_contract;
#[path = "reply_contract.rs"]
mod reply_contract;
