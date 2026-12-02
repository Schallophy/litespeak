//! Every command the protocol declares is handled by the server.
//!
//! The dispatch table is a `match` on byte strings, and a missing arm is silent:
//! the client gets `command not found` and a feature quietly does not work. An
//! earlier audit counted the arms but never compared them to the protocol, so a
//! command could be absent and nobody noticed.
//!
//! This starts from the generated parser — the list of client-to-server commands
//! the vendored tables actually define — and requires each one to reach a real
//! handler. A name that is in the protocol but not in the table fails here, and
//! so does a name in the exception list that the protocol no longer has.
//!
//! The exceptions are not "not implemented": they are commands another layer
//! owns, and each one is named with the layer that handles it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use litespeak_server::commands::{Dispatcher, ServerConfig};
use litespeak_server::world::World;

/// The generated parser for this build.
///
/// Cargo keeps one directory per dependency hash, and a stale one would make the
/// audit read a table that is not the one compiled in. The newest wins.
fn c2s_table() -> PathBuf {
    let build = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/build");
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(&build)
        .unwrap_or_else(|e| panic!("target/debug/build is missing ({e}); build first"))
        .flatten()
    {
        let table = entry.path().join("out/c2s_messages.rs");
        if !table.is_file() {
            continue;
        }
        if let Ok(modified) = std::fs::metadata(&table).and_then(|m| m.modified()) {
            found.push((modified, table));
        }
    }
    found.sort_by_key(|(when, _)| *when);
    found
        .pop()
        .map(|(_, path)| path)
        .expect("no c2s_messages.rs under target/debug/build")
}

/// The command names the generated parser accepts.
fn declared_commands() -> BTreeSet<String> {
    let text = std::fs::read_to_string(c2s_table()).expect("read the parser");
    let lines: Vec<&str> = text.lines().collect();
    let mut names = BTreeSet::new();
    // An arm is `b"name" => {` followed by `Ok(InMessage::X(...))` on the next
    // line. Pairing them is what distinguishes a command from the bare
    // attribute names the same file matches inside each message's parser.
    for (i, line) in lines.iter().enumerate() {
        let Some(rest) = line.trim().strip_prefix("b\"") else {
            continue;
        };
        let Some((name, _)) = rest.split_once('"') else {
            continue;
        };
        if lines
            .get(i + 1)
            .is_some_and(|next| next.contains("InMessage::"))
        {
            names.insert(name.to_string());
        }
    }
    names
}

/// Commands that are deliberately not in the dispatch table.
///
/// Each is handled before or outside it. Nothing here is unimplemented.
fn handled_elsewhere() -> BTreeSet<&'static str> {
    [
        // The handshake loop in `session.rs` owns these: it has the client's
        // key and answers with `initserver` or a refusal.
        "clientinit",
        "clientinitiv",
        // The session loop treats it as "this connection is over".
        "clientdisconnect",
        // ServerQuery session commands, answered in `query.rs`.
        "login",
        "logout",
        "use",
        "quit",
    ]
    .into_iter()
    .collect()
}

#[test]
fn every_declared_command_is_handled() {
    let declared = declared_commands();
    assert!(
        declared.len() > 100,
        "the parser only yielded {} commands; the extraction is wrong",
        declared.len()
    );

    let elsewhere = handled_elsewhere();
    let dispatcher = Dispatcher::new(World::new(), ServerConfig::default());

    let mut unhandled = Vec::new();
    for name in &declared {
        if elsewhere.contains(name.as_str()) {
            continue;
        }
        // A real body: the handler answers with something other than
        // `command not found`. The arguments are missing, which most handlers
        // report as `missing required parameter` — that still proves the arm
        // exists. `command not found` is the one answer that means "no arm".
        let packets = dispatcher.handle(0, name.as_bytes());
        let answered = packets.iter().any(|packet| {
            let body = String::from_utf8_lossy(packet.content());
            body.contains("error id=") && !body.contains("error id=256 ")
        });
        if !answered {
            unhandled.push(name.clone());
        }
    }
    assert!(
        unhandled.is_empty(),
        "{} declared command(s) have no handler: {unhandled:?}",
        unhandled.len()
    );

    // The exception list must not name a command the protocol dropped.
    for name in &elsewhere {
        assert!(
            declared.contains(*name),
            "`{name}` is listed as handled elsewhere but the protocol no longer declares it"
        );
    }
}

/// No dispatch arm is a bare `=> 0`.
///
/// A silent success is indistinguishable from a working command, so a feature
/// that was never written looks finished. Commands that legitimately need no
/// work name the layer that does it, in a comment.
#[test]
fn no_dispatch_arm_is_a_silent_success() {
    let source =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/commands.rs"))
            .expect("read commands.rs");

    let start = source.find("fn dispatch(").expect("the dispatch fn");
    let end = source[start..]
        .find("ERROR_COMMAND_NOT_FOUND")
        .map(|i| start + i)
        .expect("the fallback arm");
    let body = &source[start..end];

    let lines: Vec<&str> = body.lines().collect();
    let mut bare = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let line = line.trim();
        if !line.starts_with("b\"") || !line.contains("=> 0") {
            continue;
        }
        // `=> 0,` with nothing after it is the silent form. A trailing comment
        // that names the owner, or a comment block immediately above the arm,
        // is the documented form.
        let after = line.split("=> 0").nth(1).unwrap_or("");
        let comment_above = i
            .checked_sub(1)
            .and_then(|j| lines.get(j))
            .is_some_and(|prev| prev.trim_start().starts_with("//"));
        if !(after.contains("//") || line.contains("//") || comment_above) {
            bare.push(line.to_string());
        }
    }
    assert!(
        bare.is_empty(),
        "these arms answer `ok` without doing anything: {bare:?}"
    );
}
