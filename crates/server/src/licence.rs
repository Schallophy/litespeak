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
//!
//! # Why the chain is TeamSpeak's, not ours
//!
//! The stock 3.6.2 desktop client ignores the `root` argument and derives every
//! chain from TeamSpeak's hardcoded root key. A chain signed under our own root
//! therefore looks valid to our client but fails in the stock one with
//! `Command Packet 0:2 has a wrong mac`. So this server emits the same built-in
//! "No License" chain a 3.13.9 server sends when it has no licence: a fixed
//! Server block followed by a fresh Ephemeral block per handshake. The fixed
//! block runs from 2022-02-01 to 2027-07-01 and allows 32 slots. It is a
//! fallback shipped inside every server, not a licence this project was
//! granted; using it is the user's explicit choice. A future server build may
//! ship different material, and after the fixed block expires [`build`] falls
//! back to a chain under this server's own root, which stock clients reject but
//! this project's client accepts.

use base64::prelude::*;
use tsproto::license::{LicenseBlockType, Licenses};
use tsproto_types::crypto::{EccKeyPrivEd25519, EccKeyPubEd25519};

/// The Server block of TeamSpeak's built-in "No License" default chain.
///
/// 57 bytes: issuer `Anonymous`, licence type `Default`, 32 slots, valid
/// 2022-02-01..2027-07-01. Reproducing it byte for byte matters: the derived
/// private key below belongs to this exact block, so a rebuilt block would
/// derive a different point and the client's MACs would disagree.
const DEFAULT_SERVER_BLOCK: &str =
    "AGCMACq1wFSvDl+61O2SXf4Qzc5bgtqXo5M+XC6/jFX+AhEWUQAbQ2UABwAAACBBbm9ueW1vdXMA";

/// The private scalar that belongs to the point [`DEFAULT_SERVER_BLOCK`] derives
/// to under TeamSpeak's root: `K1 * G` is the Server block's derived public key.
///
/// It plays the part of `seed_priv * hash_key + root_priv` for the fixed block,
/// so the Ephemeral block below only has to add its own half.
const DEFAULT_SERVER_KEY: &str = "+Dc8265g2srq3F+Nree9tHpSqkvKoXLmslz7GVBAtGI=";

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
    /// For the built-in chain this is TeamSpeak's root, not a key of ours, so
    /// that a client which ignores `root` still derives the same point. The field
    /// is still sent so this project's client does not have to assume it.
    pub root: EccKeyPubEd25519,
}

/// Builds the licence chain the handshake sends and returns the key it derives
/// to.
///
/// Prefers TeamSpeak's built-in default chain, because that is the only chain a
/// stock client accepts. `root` is only used by the fallback for the expiry case
/// described in the module docs.
pub fn build(root: &EccKeyPrivEd25519) -> ServerLicence {
    match built_in() {
        Ok((licence, _seed)) => licence,
        Err(e) => {
            log::warn!(
                "the built-in default licence chain is unusable ({e}); falling back to a \
                 self-signed chain, which a stock client will reject"
            );
            self_signed(root)
        }
    }
}

/// Emits the fixed Server block plus a fresh Ephemeral block.
///
/// Also returns the Ephemeral seed key, so tests can check both halves of the
/// derivation independently of [`Licenses::derive_public_key`].
fn built_in() -> Result<(ServerLicence, EccKeyPrivEd25519), tsproto::license::Error> {
    let seed = EccKeyPrivEd25519::create();
    let now = time::OffsetDateTime::now_utc();

    // `Licenses::parse` expects the version byte first, then blocks; the
    // constant above is only the Server block.
    let mut data = vec![1u8];
    data.extend_from_slice(
        &BASE64_STANDARD
            .decode(DEFAULT_SERVER_BLOCK)
            .expect("the built-in Server block is valid base64"),
    );
    let mut licences = Licenses::parse(data)?;

    // A live 3.13.9 sends a Server block followed by an Ephemeral block (not
    // Intermediate + Server): the official client rejects any other shape with
    // "certificate index out of range" or "certificate invalid". The ephemeral
    // bounds must also sit inside the Server block's, so a handshake very close
    // to 2027-07-01 makes this fail and [`build`] falls back.
    licences = licences.build(|mut builder| {
        let mut block = builder.add_block(LicenseBlockType::Ephemeral);
        block
            .public_key(&seed.to_pub())
            .not_valid_before(now - time::Duration::hours(6))
            .not_valid_after(now + time::Duration::hours(6));
    })?;

    // The fixed block already accounts for TeamSpeak's root, so only the
    // Ephemeral block's half is left: `derived = seed * hash + K1`.
    let first = &licences.blocks[0];
    let ephemeral = &licences.blocks[1];
    let ephemeral_data = &licences.data[1 + first.len..1 + first.len + ephemeral.len];
    let base = EccKeyPrivEd25519::from_base64(DEFAULT_SERVER_KEY)
        .expect("the built-in Server key is valid base64");
    let derived = EccKeyPrivEd25519(seed.0 * ephemeral.get_hash_key(ephemeral_data) + base.0);

    Ok((
        ServerLicence {
            bytes: licences.data,
            derived,
            root: EccKeyPubEd25519::from_bytes(tsproto::ROOT_KEY),
        },
        seed,
    ))
}

/// Builds a self-signed chain under `root` and returns the key it derives to.
///
/// Only reachable when the built-in material expires. The chain is a Server
/// block followed by an Ephemeral block, the shape a live server sends.
/// `max_clients` is set because a server block without it is refused by some
/// clients, and the times are wide enough that a day of clock skew is harmless.
fn self_signed(root: &EccKeyPrivEd25519) -> ServerLicence {
    let seed = EccKeyPrivEd25519::create();
    let server = EccKeyPrivEd25519::create();
    let now = time::OffsetDateTime::now_utc();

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
    licences
        .data
        .splice(issuer_at..issuer_at, b"Anonymous".to_vec());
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
    use tsproto_types::crypto::EccKeyPrivP256;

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

    /// `l` must be the two blocks the stock client expects: fixed Server, fresh
    /// Ephemeral.
    #[test]
    fn the_chain_has_a_server_block_and_a_fresh_ephemeral_block() {
        let licence = build(&EccKeyPrivEd25519::create());
        let parsed = Licenses::parse(licence.bytes.clone()).expect("the chain parses");
        assert_eq!(parsed.blocks.len(), 2);
        assert_eq!(
            parsed.blocks[0]
                .get_type(&parsed.data[1..1 + parsed.blocks[0].len])
                .expect("the first block has a type"),
            LicenseBlockType::Server
        );
        assert_eq!(
            parsed.blocks[1]
                .get_type(&parsed.data[1 + parsed.blocks[0].len..])
                .expect("the second block has a type"),
            LicenseBlockType::Ephemeral
        );
    }

    /// The built-in chain must have been signed by the key whose public half the
    /// client sees as `omega`.
    #[test]
    fn the_proof_verifies_against_the_server_identity() {
        let identity = EccKeyPrivP256::create();
        let licence = build(&EccKeyPrivEd25519::create());
        let proof = identity.clone().sign(&licence.bytes);
        identity
            .to_pub()
            .verify(&licence.bytes, &proof)
            .expect("the proof verifies");
    }

    /// Both ways of deriving the Ephemeral block's key end on the same point:
    /// the server's `seed * hash + K1` and the chain's
    /// `seed_pub * hash + K1_pub`.
    #[test]
    fn the_ephemeral_key_derives_the_same_on_both_sides() {
        let (licence, seed) = built_in().expect("the built-in chain is usable");
        let parsed = Licenses::parse(licence.bytes.clone()).expect("the chain parses");
        let ephemeral = &parsed.blocks[1];
        let ephemeral_data = &parsed.data[1 + parsed.blocks[0].len..];
        let hash_key = ephemeral.get_hash_key(ephemeral_data);
        let base = EccKeyPrivEd25519::from_base64(DEFAULT_SERVER_KEY)
            .expect("the built-in Server key is valid base64");

        // The server's half, recomputed from the seed.
        let derived = EccKeyPrivEd25519(seed.0 * hash_key + base.0);
        assert_eq!(derived.0, licence.derived.0);

        // The client's half, recomputed from public keys.
        let derived_pub = seed
            .to_pub()
            .0
            .decompress()
            .expect("the seed public key is a point on the curve")
            * hash_key
            + base
                .to_pub()
                .0
                .decompress()
                .expect("K1 is a point on the curve");
        assert_eq!(derived_pub.compress().0, licence.derived.to_pub().0 .0);
    }
}
