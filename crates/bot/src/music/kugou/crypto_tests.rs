//! The Kugou crypto against the values the Android implementation produces.
//!
//! The upstream verifies every request against these signatures, so a
//! difference is a broken login rather than a slightly wrong hash. The
//! expected values below were produced by running the reference Java
//! implementation of the same algorithms.

use super::crypto::{
    SALT_ANDROID, SALT_WEB, TOKEN_AES_IV, TOKEN_AES_KEY, aes_decrypt, aes_encrypt,
    aes_encrypt_fixed, md5_hex, rsa_encrypt_left_aligned, sign, sign_web,
};

#[test]
fn the_md5_matches_the_reference() {
    assert_eq!(md5_hex(""), "d41d8cd98f00b204e9800998ecf8427e");
    assert_eq!(md5_hex("abc"), "900150983cd24fb0d6963f7d28e17f72");
}

#[test]
fn the_android_signature_matches_the_reference() {
    let params = vec![
        ("b".to_string(), "2".to_string()),
        ("a".to_string(), "1".to_string()),
        ("c".to_string(), "3".to_string()),
    ];
    assert_eq!(
        sign(&params, "BODY", SALT_ANDROID),
        "dd9542515d49d5acb71a8e579c3cc718"
    );
}

#[test]
fn the_web_signature_matches_the_reference() {
    let params = vec![
        ("b".to_string(), "2".to_string()),
        ("a".to_string(), "1".to_string()),
        ("c".to_string(), "3".to_string()),
    ];
    assert_eq!(
        sign_web(&params, "BODY", SALT_WEB),
        "54f91da2fd61154c0c5cbafa0cb53d90"
    );
}

#[test]
fn the_rsa_step_matches_the_reference() {
    let hex = rsa_encrypt_left_aligned(b"hello world");
    assert_eq!(
        hex,
        "486FFE635093CB7624DCFC87A588138A9EE86BED9B6619164E971A14CBF39CDF0A93535DB3F153157E7131B50DA9C1991D584D3DFB8441BB8481E2E74DEA613EABBE3B1B133F2F958A3DA1977647BB9E35CB5B764D53CFC2F4106DF386586756E3241422ADE4F358B34A458A4ED103FC302F9D9740B1FDFDF39E654EDBDEDE0B"
    );
}

#[test]
fn the_fixed_key_box_matches_the_reference() {
    assert_eq!(
        aes_encrypt_fixed(
            "{\"clienttime\":1700000000,\"token\":\"tok\"}",
            TOKEN_AES_KEY,
            TOKEN_AES_IV
        ),
        "cf1ffdcaf302f47f92991dacab717818ce992a540dbcf00e8a73b2c42dadfb9f1e36902792d220ffd0333a7c886c2827"
    );
}

#[test]
fn the_random_key_box_matches_the_reference() {
    assert_eq!(
        aes_encrypt(
            "{\"mobile\":\"13800000000\",\"code\":\"123456\"}",
            "abcdef1234567890"
        ),
        "c2fe7858a4658966d668e6f9413a0c5e0845cab31b6a9bc22e1b27f8ca7bceb708209d8e2e85e2c8115f238e9c7418da"
    );
}

#[test]
fn the_box_round_trips() {
    let key = "abcdef1234567890";
    let hex = aes_encrypt("round trip", key);
    assert_eq!(aes_decrypt(&hex, key).as_deref(), Some("round trip"));
}
