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

/// The default server version a TeamSpeak client parses.
///
/// The protocol and command surface are what matter, not the fact that the
/// binary is this project, so the stock 3.13.9 text stays the default: a
/// client that gates features on the server version keeps working.
pub const SERVER_VERSION: &str = "3.13.9 [Build: 1794240694]";

/// The version string this process reports, including `[Build: N]`.
///
/// `LITESPEAK_SERVER_VERSION` can replace it for branding. The replacement
/// should keep the `x.y.z [Build: N]` shape; a client parses that text.
pub fn server_version() -> &'static str {
    use std::sync::OnceLock;
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION
        .get_or_init(|| {
            std::env::var("LITESPEAK_SERVER_VERSION")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| SERVER_VERSION.to_string())
        })
        .as_str()
}

/// Split `x.y.z [Build: N]` into the name and the build number.
fn version_parts(version: &str) -> (&str, u64) {
    let name = version.split(" [Build:").next().unwrap_or(version);
    let build = version
        .split("[Build:")
        .nth(1)
        .and_then(|rest| rest.split(']').next())
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(1_794_240_694);
    (name, build)
}

/// The part of [`server_version`] before the build suffix.
pub fn server_version_name() -> &'static str {
    version_parts(server_version()).0
}

/// The build number after `[Build: N]`, or the stock 3.13.9 build.
pub fn server_build() -> u64 {
    version_parts(server_version()).1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stock_version_splits_into_name_and_build() {
        let (name, build) = version_parts(SERVER_VERSION);
        assert_eq!(name, "3.13.9");
        assert_eq!(build, 1_794_240_694);
    }

    #[test]
    fn a_branded_version_splits_the_same_way() {
        let (name, build) = version_parts("0.1.0-alpha.2 [Build: 1796500000]");
        assert_eq!(name, "0.1.0-alpha.2");
        assert_eq!(build, 1_796_500_000);
    }

    #[test]
    fn a_version_without_a_build_keeps_the_stock_build() {
        let (name, build) = version_parts("0.1.0-alpha.2");
        assert_eq!(name, "0.1.0-alpha.2");
        assert_eq!(build, 1_794_240_694);
    }
}

