//! The client state, account side and protocol session.
//!
//! These modules do not own a connection runtime. They provide the snapshot,
//! the event queue, the account engine, the folded upstream protocol session
//! and the shared [`handle::Inner`] the runtime drives.

pub mod account;
pub mod command;
pub mod events;
pub mod files;
pub mod handle;
pub mod icons;
pub mod session;
pub mod state;
pub mod version;

/// The key part is the *obfuscated* encoding, not the plain base64 DER. Both
/// parse (upstream `EccKeyPrivP256::import_str` tries plain first, then
/// obfuscated), but the obfuscated form is what the real client writes into its
/// settings database, so a string produced here can be pasted into a running
/// client's `unique_identity` and vice versa. Verified byte-for-byte against two
/// live identities: decode → re-encode reproduces the stored string exactly.
pub fn identity_to_ts_str(identity: &session::Identity) -> String {
    format!(
        "{}V{}",
        identity.counter(),
        identity.key().to_ts_obfuscated()
    )
}
