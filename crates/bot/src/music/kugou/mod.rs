//! The Kugou music source.
//!
//! The protocol is the one the working Android client uses; see
//! [`client`] for the details.

pub mod client;
pub mod crypto;
pub mod source;

#[cfg(test)]
mod crypto_tests;

pub use client::{Client, Failure, LEVELS, LoginState, PlayUrl, Song, quality_label};
pub use crypto::DeviceIdentity;
pub use source::{KugouSource, new_device_identity};
