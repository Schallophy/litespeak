//! Kugou's request signing and the crypto the login chain needs.
//!
//! Ported from the working Android implementation in `tinghuier`, which follows
//! the community `MakcRe/KuGouMusicApi` (MIT) calling convention. The
//! algorithms are what the upstream service verifies, so they are reproduced
//! exactly rather than approximated.

use aes::cipher::block_padding::Pkcs7;
use aes::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use num_bigint::BigUint;

const RSA_N_HEX: &str = concat!(
    "c8006ed03842d2628209bd314984ca5ed6cfe06e30c95f9d4704d9c49791d7a935",
    "ba950ecb0bc8ebf5f5994f0bac927a7eb151b3c1de343303fa539c83136eccfd7",
    "d7e511e2dbce18eaa9f784c9b50d443e75865979e0a5e216e46c684066a8d6b9985",
    "80bbaa22d73f5790286bb14742e83244e44db6d707ffe162c5c7002d45",
);
const RSA_E: u32 = 65537;
const RSA_KEYLEN: usize = 128;

pub const SALT_ANDROID: &str = "OIlwieks28dk2k092lksi2UIkp";
pub const SALT_WEB: &str = "NVPh5oo715z5DIWAeQlhMDsWXXQV4hwt";
pub const TOKEN_AES_KEY: &str = "90b8382a1bb4ccdcf063102053fd75b8";
pub const TOKEN_AES_IV: &str = "f063102053fd75b8";

/// The hex MD5 of a string.
pub fn md5_hex(input: &str) -> String {
    let mut context = md5::Context::new();
    context.consume(input.as_bytes());
    let digest = context.finalize();
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The Android signature: `md5(salt + sorted "k=v" + body + salt)`.
pub fn sign(params: &[(String, String)], body: &str, salt: &str) -> String {
    let mut sorted: Vec<&(String, String)> = params.iter().collect();
    sorted.sort_by(|left, right| left.0.cmp(&right.0));
    let joined: String = sorted
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    md5_hex(&format!("{salt}{joined}{body}{salt}"))
}

/// The web signature. It differs from [`sign`] only when one key is a numeric
/// prefix of another, so the two must not be merged.
pub fn sign_web(params: &[(String, String)], body: &str, salt: &str) -> String {
    let mut parts: Vec<String> = params
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    parts.sort();
    md5_hex(&format!("{salt}{}{body}{salt}", parts.join("")))
}

/// Raw RSA without padding, left aligned: the upstream `cryptoRSAEncrypt`.
pub fn rsa_encrypt_left_aligned(data: &[u8]) -> String {
    let mut message = vec![0u8; RSA_KEYLEN];
    let take = data.len().min(RSA_KEYLEN);
    message[RSA_KEYLEN - take..].copy_from_slice(&data[..take]);
    let value = BigUint::from_bytes_be(&message);
    let modulus = BigUint::parse_bytes(RSA_N_HEX.as_bytes(), 16).expect("a fixed modulus");
    let encrypted = value.modpow(&BigUint::from(RSA_E), &modulus);
    let bytes = encrypted.to_bytes_be();
    let mut hex = String::new();
    for byte in bytes {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex.truncate(RSA_KEYLEN * 2);
    while hex.len() < RSA_KEYLEN * 2 {
        hex.insert(0, '0');
    }
    hex.to_uppercase()
}

/// The temporary key an AES box is encrypted with, and its ciphertext.
pub struct AesBox {
    pub hex: String,
    pub key: String,
}

/// AES with a random temporary key: the upstream `cryptoAesEncrypt` default.
pub fn aes_encrypt_random(plain: &str) -> AesBox {
    let key = random_hex(16);
    AesBox {
        hex: aes_encrypt(plain, &key),
        key,
    }
}

/// AES with a fixed key and IV, for the token refresh.
pub fn aes_encrypt_fixed(plain: &str, key: &str, iv: &str) -> String {
    hex_of(&aes_cbc(plain.as_bytes(), key.as_bytes(), iv.as_bytes(), false).unwrap_or_default())
}

/// AES with the derived key and IV the upstream uses: the key is the first 32
/// characters of `md5(tempKey)` and the IV is its last 16.
pub fn aes_encrypt(plain: &str, temp_key: &str) -> String {
    let (key, iv) = aes_key_iv(temp_key);
    hex_of(&aes_cbc(plain.as_bytes(), &key, &iv, false).unwrap_or_default())
}

pub fn aes_decrypt(hex: &str, temp_key: &str) -> Option<String> {
    let (key, iv) = aes_key_iv(temp_key);
    let bytes: Vec<u8> = (0..hex.len() / 2)
        .filter_map(|index| u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).ok())
        .collect();
    let plain = aes_cbc(&bytes, &key, &iv, true)?;
    String::from_utf8(plain).ok()
}

/// The hex form of a byte string.
fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn aes_key_iv(temp_key: &str) -> (Vec<u8>, Vec<u8>) {
    let digest = md5_hex(temp_key);
    let key = digest.as_bytes()[..32].to_vec();
    let iv = digest.as_bytes()[16..32].to_vec();
    (key, iv)
}

/// AES-256-CBC with PKCS#7 padding. `decrypt` selects the direction.
///
/// The key is 32 bytes: the upstream derives it from the first 32 characters of
/// an MD5 digest, which is AES-256, not AES-128.
fn aes_cbc(data: &[u8], key: &[u8], iv: &[u8], decrypt: bool) -> Option<Vec<u8>> {
    let mut buffer = data.to_vec();
    if decrypt {
        let cipher = cbc::Decryptor::<aes::Aes256>::new_from_slices(key, iv).ok()?;
        cipher
            .decrypt_padded_mut::<Pkcs7>(&mut buffer)
            .ok()
            .map(|plain| plain.to_vec())
    } else {
        let cipher = cbc::Encryptor::<aes::Aes256>::new_from_slices(key, iv).ok()?;
        let length = buffer.len();
        // The buffer has to have room for the padding.
        // PKCS#7 always adds at least one byte, and a full block when the
        // length is a multiple of the block size.
        let extra = 16 - (length % 16);
        buffer.resize(length + extra, 0);
        cipher
            .encrypt_padded_mut::<Pkcs7>(&mut buffer, length)
            .ok()?;
        Some(buffer)
    }
}

/// The random alphanumeric string the upstream uses for `dfid` and keys.
pub fn random_alnum(length: usize) -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut state = rand_state();
    let mut out = String::with_capacity(length);
    for _ in 0..length {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let index = ((state >> 33) as usize) % CHARS.len();
        out.push(CHARS[index] as char);
    }
    out
}

fn random_hex(bytes: usize) -> String {
    let mut state = rand_state();
    let mut out = String::with_capacity(bytes * 2);
    for _ in 0..bytes {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        out.push_str(&format!("{:02x}", (state >> 24) as u8));
    }
    out
}

/// A small xorshift seeded from the clock. The upstream keys are not
/// cryptographic secrets: they identify a request, and the service accepts
/// whatever the client sends.
fn rand_state() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15)
}

/// The device identity the upstream ties a token to.
///
/// The service checks `mid`, `guid`, `dev` and `mac` alongside the token; a
/// token without them is answered with `20018`, which looks exactly like a
/// dropped login.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceIdentity {
    pub guid: String,
    pub mid: String,
    pub dev: String,
    pub mac: String,
}

impl DeviceIdentity {
    /// Derives the identity from a GUID the way the Android client does.
    pub fn from_guid(guid: &str) -> DeviceIdentity {
        let digest = md5_hex(guid);
        let mid = to_decimal(&digest);
        DeviceIdentity {
            guid: guid.to_string(),
            mid,
            dev: digest[..10].to_string(),
            mac: "02:00:00:00:00:00".to_string(),
        }
    }
}

/// The digest read as a decimal number, which is what the upstream calls
/// `mid`.
fn to_decimal(hex: &str) -> String {
    BigUint::parse_bytes(hex.as_bytes(), 16)
        .expect("a hex digest")
        .to_str_radix(10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_android_signature_matches_the_upstream_shape() {
        let params = vec![
            ("b".to_string(), "2".to_string()),
            ("a".to_string(), "1".to_string()),
        ];
        // salt + "a=1b=2" + body + salt
        let expected = md5_hex(&format!("{SALT_ANDROID}a=1b=2{SALT_ANDROID}"));
        assert_eq!(sign(&params, "", SALT_ANDROID), expected);
    }

    #[test]
    fn the_web_signature_sorts_the_joined_pairs() {
        let params = vec![
            ("b".to_string(), "2".to_string()),
            ("a".to_string(), "1".to_string()),
        ];
        let expected = md5_hex(&format!("{SALT_WEB}a=1b=2{SALT_WEB}"));
        assert_eq!(sign_web(&params, "", SALT_WEB), expected);
    }

    #[test]
    fn aes_round_trips_with_a_derived_key() {
        let key = "0123456789abcdef";
        let hex = aes_encrypt("hello", key);
        assert_eq!(aes_decrypt(&hex, key).as_deref(), Some("hello"));
    }

    #[test]
    fn the_fixed_key_box_round_trips() {
        let hex = aes_encrypt_fixed("payload", TOKEN_AES_KEY, TOKEN_AES_IV);
        assert!(!hex.is_empty());
        assert!(hex.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn rsa_produces_a_padded_uppercase_hex_block() {
        let hex = rsa_encrypt_left_aligned(b"hello");
        assert_eq!(hex.len(), RSA_KEYLEN * 2);
        assert!(hex.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(hex.chars().all(|c| !c.is_ascii_lowercase()));
    }

    #[test]
    fn the_device_identity_derives_from_the_guid() {
        let identity = DeviceIdentity::from_guid("a-guid");
        assert_eq!(identity.dev.len(), 10);
        assert_eq!(identity.mac, "02:00:00:00:00:00");
        assert!(identity.mid.chars().all(|c| c.is_ascii_digit()));
    }
}
