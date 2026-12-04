//! Building the licence a server sends as `l` in `initivexpand2`.
//!
//! The client verifies two things before it will talk to a server:
//!
//! 1. `proof` is the server's long-term key's ECDSA signature over `l`.
//! 2. The ephemeral key derived from `l` is the one the client used to compute
//!    the shared IV.
//!
//! The second is the subtle one. A licence block stores a *public* key, and the
//! key that actually comes out of a chain is
//!
//! ```text
//! derived_pub = block_pub * hash_key + parent_pub
//! ```
//!
//! where `hash_key = sha512(block[1..])` clamped like an Ed25519 scalar. The
//! server therefore cannot simply put its ephemeral public key in the block and
//! keep the matching private key: the derived point would be
//! `ephemeral * hash + root`, not `ephemeral`.
//!
//! What it does instead is the same thing TeamSpeak does: the block carries a
//! seed public key, and the private key that belongs to the derived point is
//!
//! ```text
//! derived_priv = seed_priv * hash_key + root_priv
//! ```
//!
//! which is exactly the private half of the point the client computes. The
//! server has `seed_priv` and `root_priv`, so it can compute it; the client only
//! needs the public keys, which are in the chain.

use tsproto::license::{LicenseBlockType, Licenses};
use tsproto_types::crypto::{EccKeyPrivEd25519, EccKeyPubEd25519};

/// The licence chain this server issues, and the key it derives to.
pub struct ServerLicence {
    /// The chain, as the bytes that go into `l`.
    pub bytes: Vec<u8>,
    /// The private key of the point the chain derives to.
    ///
    /// This is what the server uses for the shared secret. The client computes
    /// the matching public point from the chain alone.
    pub derived: EccKeyPrivEd25519,
    /// The root public key the chain starts from.
    ///
    /// Sent as `root`, so the client does not assume TeamSpeak's.
    pub root: EccKeyPubEd25519,
}

/// Builds a licence chain under `root` and returns the key it derives to.
///
/// The chain is one intermediate block, which is the shortest the format allows.
/// `max_clients` is set because a server block without it is refused by some
/// clients, and the times are wide enough that a day of clock skew is harmless.
pub fn build(root: &EccKeyPrivEd25519) -> ServerLicence {
    let seed = EccKeyPrivEd25519::create();
    let server = EccKeyPrivEd25519::create();
    let now = time::OffsetDateTime::now_utc();

    // A live 3.13.9 sends a Server block followed by an Ephemeral block (not
    // Intermediate + Server): the official client rejects any other shape with
    // "certificate index out of range" or "certificate invalid".
    let mut licences = Licenses::new()
        .build(|mut builder| {
            let mut block = builder.add_block(LicenseBlockType::Server);
            block
                .public_key(&seed.to_pub())
                .not_valid_before(now - time::Duration::days(1))
                .not_valid_after(now + time::Duration::days(3650))
                .server_license_type(tsproto_types::LicenseType::Default)
                .max_clients(32);
            let mut block = builder.add_block(LicenseBlockType::Ephemeral);
            block
                .public_key(&server.to_pub())
                .not_valid_before(now - time::Duration::days(1))
                .not_valid_after(now + time::Duration::days(3650));
        })
        .expect("two well-formed blocks are valid");

    // The builder has no issuer setter for TS3 blocks; the official client
    // requires one. Both real blocks carry the issuer at the end of the block
    // (the Server block only; Ephemeral has no issuer).
    // Server block: type at min, four max-client bytes, then a placeholder NUL
    // where the issuer starts. Replace that placeholder with "Anonymous" and
    // leave the parser's terminator in place.
    let issuer_at = 1 + 42 + 5;
    licences.data.splice(issuer_at..issuer_at, b"Anonymous".to_vec());
    licences = Licenses::parse(licences.data).expect("the chain with issuer parses");

    // The chain derives `derived = block_pub * hash + parent`, so the private
    // half is `server * h2 + (seed * h1 + root)`.
    let first = &licences.blocks[0];
    let first_data = &licences.data[1..1 + first.len];
    let first_derived = seed.0 * first.get_hash_key(first_data) + root.0;
    let second = &licences.blocks[1];
    let second_data = &licences.data[1 + first.len..1 + first.len + second.len];
    let derived = EccKeyPrivEd25519(server.0 * second.get_hash_key(second_data) + first_derived);

    ServerLicence {
        bytes: licences.data,
        derived,
        root: root.to_pub(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The client's derivation and the server's must land on the same point.
    ///
    /// This is the one invariant the whole handshake rests on: if they differ,
    /// every packet after `initivexpand2` fails its MAC and the connection dies
    /// with a message about the wrong mac, which points nowhere near the licence.
    #[test]
    fn the_derived_public_key_matches_the_derived_private_key() {
        let root = EccKeyPrivEd25519::create();
        let licence = build(&root);

        // What the client computes: walk the chain from the root public key.
        let parsed = Licenses::parse(licence.bytes.clone()).expect("the chain parses");
        let derived_pub = parsed
            .derive_public_key(licence.root)
            .expect("the chain derives");

        // What the server has: the derived private key's public half.
        assert_eq!(derived_pub.compress().0, licence.derived.to_pub().0 .0);
    }
}
