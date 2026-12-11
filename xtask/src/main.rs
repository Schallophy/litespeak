//! Repository maintenance commands.
//!
//! Cargo has one `[workspace.package] version`, so the server and client
//! groups pin their versions explicitly. These commands change a whole group
//! in one step and reject a group whose members have drifted apart.
//!
//! ```text
//! cargo run -p xtask -- check-versions
//! cargo run -p xtask -- set-version server 0.3.0
//! cargo run -p xtask -- set-version client 0.3.0
//! ```

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

const SERVER: &[&str] = &[
    "crates/server",
    "crates/server-core",
    "crates/server-commands",
];
const CLIENT: &[&str] = &[
    "crates/client",
    "crates/client-base",
    "crates/c",
    "crates/jni",
];
const INTERNAL: &[&str] = &[
    "crates/cli",
    "crates/account-demo",
    "crates/web-demo",
    "crates/music-bot",
];

#[derive(Debug)]
struct Package {
    name: String,
    version: String,
    pinned: bool,
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives under the repository root")
        .to_path_buf()
}

fn table<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let header = format!("[{name}]");
    let mut start = None;
    let mut end = text.len();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        let line_start = offset;
        offset += line.len();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if start.is_some() {
                end = line_start;
                break;
            }
            if trimmed == header {
                start = Some(offset);
            }
        }
    }
    start.map(|start| &text[start..end])
}

fn string_field(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let line = line.split('#').next()?.trim();
        let (name, value) = line.split_once('=')?;
        if name.trim() != key {
            return None;
        }
        let value = value.trim();
        value
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
            .map(str::to_string)
    })
}

fn package(path: &str, workspace_version: &str) -> Result<Package, String> {
    let manifest = root().join(path).join("Cargo.toml");
    let text = fs::read_to_string(&manifest)
        .map_err(|error| format!("could not read {}: {error}", manifest.display()))?;
    let package = table(&text, "package")
        .ok_or_else(|| format!("{} has no [package] table", manifest.display()))?;
    let name = string_field(package, "name")
        .ok_or_else(|| format!("{} has no package name", manifest.display()))?;
    let inherits = package
        .lines()
        .any(|line| line.trim() == "version.workspace = true");
    let version = match (string_field(package, "version"), inherits) {
        (Some(version), _) => (version, true),
        (None, true) => (workspace_version.to_string(), false),
        (None, false) => {
            return Err(format!(
                "{} has neither a version nor version.workspace",
                manifest.display()
            ));
        }
    };
    Ok(Package {
        name,
        version: version.0,
        pinned: version.1,
    })
}

fn workspace_version() -> Result<String, String> {
    let manifest = root().join("Cargo.toml");
    let text = fs::read_to_string(&manifest)
        .map_err(|error| format!("could not read {}: {error}", manifest.display()))?;
    let workspace = table(&text, "workspace.package")
        .ok_or_else(|| format!("{} has no [workspace.package] table", manifest.display()))?;
    string_field(workspace, "version")
        .ok_or_else(|| format!("{} has no workspace version", manifest.display()))
}

fn check_group(label: &str, paths: &[&str], workspace_version: &str) -> (String, Vec<String>) {
    let mut packages = Vec::new();
    let mut errors = Vec::new();
    for path in paths {
        match package(path, workspace_version) {
            Ok(package) if !package.pinned => {
                errors.push(format!(
                    "{path} inherits the workspace version; pin it explicitly"
                ));
            }
            Ok(package) => packages.push(package),
            Err(error) => errors.push(error),
        }
    }
    if packages.is_empty() {
        return (String::new(), errors);
    }
    let mut versions: Vec<(String, Vec<String>)> = Vec::new();
    for package in packages {
        match versions
            .iter_mut()
            .find(|(version, _)| version == &package.version)
        {
            Some((_, names)) => names.push(package.name),
            None => versions.push((package.version, vec![package.name])),
        }
    }
    if versions.len() != 1 {
        errors.push(format!("{label} versions disagree: {versions:?}"));
        return (String::new(), errors);
    }
    let (version, names) = versions.pop().expect("one version");
    println!("{label}: {version} ({})", names.join(", "));
    (version, errors)
}

fn check_versions() -> Result<(), Vec<String>> {
    let workspace_version = workspace_version().map_err(|error| vec![error])?;
    let mut errors = Vec::new();
    if workspace_version != "0.0.0" {
        errors.push(format!(
            "the workspace version is the internal-tools placeholder and must stay 0.0.0, \
             found {workspace_version}"
        ));
    } else {
        println!("workspace internal version: 0.0.0");
    }

    let (server_version, server_errors) = check_group("server", SERVER, &workspace_version);
    let (client_version, client_errors) = check_group("client", CLIENT, &workspace_version);
    errors.extend(server_errors);
    errors.extend(client_errors);

    for path in INTERNAL {
        match package(path, &workspace_version) {
            Ok(package) if package.version == "0.0.0" => {}
            Ok(package) => errors.push(format!(
                "internal tool {} carries version {}; keep it 0.0.0",
                package.name, package.version
            )),
            Err(error) => errors.push(error),
        }
    }
    println!("internal tools: 0.0.0");

    let android = fs::read_to_string(root().join("shells/android/app/build.gradle.kts"))
        .map_err(|error| vec![format!("could not read the Android build file: {error}")])?;
    let version_name = android
        .lines()
        .find_map(|line| line.trim().strip_prefix("versionName = "))
        .and_then(|value| value.strip_prefix('"'))
        .and_then(|value| value.strip_suffix('"'));
    let version_code = android
        .lines()
        .find_map(|line| line.trim().strip_prefix("versionCode = "))
        .and_then(|value| value.parse::<u64>().ok());
    match (version_name, version_code) {
        (Some(name), Some(code)) if code > 0 => {
            println!("android: {name} (versionCode {code})");
        }
        (Some(name), _) => errors.push(format!("android versionName {name} has no versionCode")),
        _ => errors.push("android has no usable versionName/versionCode".to_string()),
    }

    if root().join("shells/desktop/Cargo.toml").exists() {
        match package("shells/desktop", &workspace_version) {
            Ok(package) => println!("desktop: {}", package.version),
            Err(error) => errors.push(error),
        }
    }

    if !server_version.is_empty() && !client_version.is_empty() {
        let relation = if server_version == client_version {
            "same number"
        } else {
            "independent"
        };
        println!("server {server_version}, client {client_version}: {relation}");
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn valid_version(version: &str) -> bool {
    let (core, suffix) = match version.split_once('-') {
        Some((core, suffix)) => (core, Some(suffix)),
        None => (version, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 || parts.iter().any(|part| part.parse::<u64>().is_err()) {
        return false;
    }
    suffix.is_none_or(|suffix| {
        !suffix.is_empty()
            && suffix
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '.' || ch == '-')
    })
}

fn replace_package_version(text: &str, version: &str) -> Option<String> {
    let mut in_package = false;
    let mut replaced = false;
    let mut out = String::new();
    for line in text.split_inclusive('\n') {
        let ending = if line.ends_with("\r\n") {
            "\r\n"
        } else if line.ends_with('\n') {
            "\n"
        } else {
            ""
        };
        let content = line.trim_end_matches(['\r', '\n']);
        let trimmed = content.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_package = trimmed == "[package]";
        } else if in_package && !replaced && trimmed.starts_with("version = ") {
            let indent = &content[..content.len() - content.trim_start().len()];
            out.push_str(&format!("{indent}version = \"{version}\"{ending}"));
            replaced = true;
            continue;
        }
        out.push_str(line);
    }
    replaced.then_some(out)
}

fn set_version(group: &str, version: &str) -> Result<(), String> {
    if !valid_version(version) {
        return Err(format!("{version:?} is not a plain version"));
    }
    let paths = match group {
        "server" => SERVER,
        "client" => CLIENT,
        other => {
            return Err(format!(
                "unknown version group {other:?}; use server or client"
            ));
        }
    };
    for path in paths {
        let manifest = root().join(path).join("Cargo.toml");
        let text = fs::read_to_string(&manifest)
            .map_err(|error| format!("could not read {}: {error}", manifest.display()))?;
        let replaced = replace_package_version(&text, version).ok_or_else(|| {
            format!(
                "{} has no explicit package version to replace",
                manifest.display()
            )
        })?;
        fs::write(&manifest, replaced)
            .map_err(|error| format!("could not write {}: {error}", manifest.display()))?;
        println!("{path}/Cargo.toml: {version}");
    }

    let status = Command::new("cargo")
        .args(["metadata", "--format-version", "1"])
        .current_dir(root())
        .stdout(Stdio::null())
        .status()
        .map_err(|error| format!("could not run cargo metadata: {error}"))?;
    if !status.success() {
        return Err("cargo metadata failed after the version change".to_string());
    }
    Ok(())
}

fn usage() -> String {
    "usage:\n  cargo run -p xtask -- check-versions\n  \
     cargo run -p xtask -- set-version <server|client> <version>"
        .to_string()
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = match args.as_slice() {
        [command] if command == "check-versions" => check_versions(),
        [command, group, version] if command == "set-version" => {
            set_version(group, version).map_err(|error| vec![error])
        }
        _ => {
            println!("{}", usage());
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(errors) => {
            for error in errors {
                eprintln!("error: {error}");
            }
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_plain_or_pre_release() {
        assert!(valid_version("0.2.5"));
        assert!(valid_version("0.3.0-beta.1"));
        assert!(!valid_version("0.2"));
        assert!(!valid_version("0.2.5."));
        assert!(!valid_version("v0.2.5"));
    }

    #[test]
    fn only_the_package_version_is_replaced() {
        let text = "\
[package]
name = \"demo\"
version = \"0.1.0\"

[dependencies]
demo-core = { path = \"../demo-core\", version = \"0.1.0\" }
";
        let replaced = replace_package_version(text, "0.2.0").expect("a package version");
        assert!(replaced.contains("version = \"0.2.0\"\n\n[dependencies]"));
        assert!(replaced.contains("version = \"0.1.0\" }\n"));
    }
}
