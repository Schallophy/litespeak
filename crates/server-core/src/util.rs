//! Process-level helpers shared by the configuration and the dispatcher.

use std::sync::OnceLock;

/// Unix seconds when this process started, for `instance_uptime`.
///
/// The binary marks it at startup; a test or embedder that never marks it gets
/// "now" on the first read, which is still a truthful lower bound.
static INSTANCE_STARTED: OnceLock<i64> = OnceLock::new();

/// How a stock server names its host OS in `virtualserver_platform`.
///
/// Rust says `macos`, `linux` and `windows`; the 3.x servers say `OS X`,
/// `Linux` and `Windows`. A client shows this string verbatim.
pub fn platform_name() -> &'static str {
    match std::env::consts::OS {
        "macos" => "OS X",
        "linux" => "Linux",
        "windows" => "Windows",
        other => other,
    }
}

pub fn mark_instance_start() {
    let _ = INSTANCE_STARTED.set(time::OffsetDateTime::now_utc().unix_timestamp());
}

pub fn instance_started_at() -> i64 {
    *INSTANCE_STARTED.get_or_init(|| time::OffsetDateTime::now_utc().unix_timestamp())
}

/// A random privilege key: 20 bytes, base64, no padding — the shape the client
/// expects to paste.
pub fn random_token() -> String {
    use base64::prelude::*;
    use rand::RngExt;
    let bytes: [u8; 20] = rand::rng().random();
    BASE64_STANDARD
        .encode(bytes)
        .trim_end_matches('=')
        .to_string()
}
