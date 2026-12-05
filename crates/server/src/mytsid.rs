//! Verify the myTeamSpeak `authSign` a stock client sends in `clientinit`.
//!
//! The client signs a per-connection challenge with the account's Ed25519 key:
//!
//! ```text
//! C = SHA256("30 08 00 00 00 00" || sharedIV)
//! M = C || "MyTeamSpeakID"           // 45 bytes, no NUL
//! authSign = Ed25519(userPubKey).sign(M)
//! ```
//!
//! The server does not need TeamSpeak's accounting service for this: the
//! signature is checked locally with the public key the client also sends. Only
//! revocation-list checking is external, and skipping it makes the server more
//! permissive, not less correct.

use sha2::{Digest, Sha256, Sha512};

const CHALLENGE_PREFIX: [u8; 6] = [0x30, 0x08, 0x00, 0x00, 0x00, 0x00];
const LITERAL: &str = "MyTeamSpeakID";

/// `C = SHA256(prefix || sharedIV)`.
pub fn challenge(shared_iv: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(CHALLENGE_PREFIX);
    hasher.update(shared_iv);
    hasher.finalize().into()
}

/// The signed message: `C || "MyTeamSpeakID"`.
pub fn message(shared_iv: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(32 + LITERAL.len());
    out.extend_from_slice(&challenge(shared_iv));
    out.extend_from_slice(LITERAL.as_bytes());
    out
}

/// The standard Ed25519 verification equation `S·B == R + k·A`.
pub fn verify(public_key: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
    use curve25519_dalek_ng::edwards::CompressedEdwardsY;
    use curve25519_dalek_ng::scalar::Scalar;

    let mut r = [0u8; 32];
    let mut s = [0u8; 32];
    r.copy_from_slice(&signature[..32]);
    s.copy_from_slice(&signature[32..]);

    let Some(a_point) = CompressedEdwardsY(*public_key).decompress() else {
        return false;
    };
    let Some(r_point) = CompressedEdwardsY(r).decompress() else {
        return false;
    };
    let s_scalar = Scalar::from_bytes_mod_order(s);

    let mut k_hasher = Sha512::new();
    k_hasher.update(r);
    k_hasher.update(*public_key);
    k_hasher.update(message);
    let k_wide: [u8; 64] = k_hasher.finalize().into();
    let k = Scalar::from_bytes_mod_order_wide(&k_wide);

    let left = &curve25519_dalek_ng::constants::ED25519_BASEPOINT_TABLE * &s_scalar;
    let right = r_point + a_point * k;
    left == right
}

/// Verifies the base64 `authSign` over `shared_iv` with the base64 `userPubKey`.
pub fn verify_auth_sign(shared_iv: &[u8], user_pub_key: &str, auth_sign: &str) -> bool {
    use base64::prelude::BASE64_STANDARD;
    use base64::Engine;

    let Ok(public_key) = BASE64_STANDARD.decode(user_pub_key) else {
        return false;
    };
    let Ok(signature) = BASE64_STANDARD.decode(auth_sign) else {
        return false;
    };
    let Ok(public_key) = <[u8; 32]>::try_from(public_key.as_slice()) else {
        return false;
    };
    let Ok(signature) = <[u8; 64]>::try_from(signature.as_slice()) else {
        return false;
    };
    verify(&public_key, &message(shared_iv), &signature)
}

#[cfg(test)]
mod tests {
    use super::*;
    use curve25519_dalek_ng::constants::ED25519_BASEPOINT_TABLE;
    use curve25519_dalek_ng::scalar::Scalar;

    /// A fixed scalar and its signature over the shared IV, so the verifier is
    /// exercised by a computation rather than a claim.
    #[test]
    fn a_valid_signature_over_the_challenge_passes() {
        let scalar = Scalar::from_bytes_mod_order([7u8; 32]);
        let public = (&ED25519_BASEPOINT_TABLE * &scalar).compress().to_bytes();
        let shared = [9u8; 64];
        let signed = message(&shared);

        let mut nonce = Sha512::new();
        nonce.update(scalar.to_bytes());
        nonce.update(&signed);
        let r = Scalar::from_bytes_mod_order_wide(&nonce.finalize().into());
        let r_encoded = (&ED25519_BASEPOINT_TABLE * &r).compress().to_bytes();
        let mut k_hasher = Sha512::new();
        k_hasher.update(r_encoded);
        k_hasher.update(public);
        k_hasher.update(&signed);
        let k = Scalar::from_bytes_mod_order_wide(&k_hasher.finalize().into());
        let s = r + k * scalar;

        let mut signature = [0u8; 64];
        signature[..32].copy_from_slice(&r_encoded);
        signature[32..].copy_from_slice(&s.to_bytes());
        assert!(verify(&public, &signed, &signature));
        assert!(!verify(&public, &message(&[8u8; 64]), &signature));
    }
}
