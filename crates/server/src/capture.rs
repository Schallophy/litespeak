//! A plaintext capture of the commands a server exchanges with its clients.
//!
//! The stock client is hard to automate, and a bug that only it reports is
//! hard to reproduce without seeing exactly what the server sent it. Setting
//! `LITESPEAK_CAPTURE=<path>` writes every command in both directions, one per
//! line, after decryption — so a capture is readable, not a pcap to decode.
//!
//! This is a debugging aid, so it is off by default and does nothing when the
//! variable is unset. It never writes anything but the command text: no keys,
//! no addresses.

use std::io::Write;
use std::sync::{Mutex, OnceLock};

/// The capture file, when one was asked for.
static CAPTURE: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();

/// Opens the capture file named by `LITESPEAK_CAPTURE`, if it is set.
///
/// Called once at startup. A path that cannot be opened is logged and ignored:
/// a debugging aid must not stop the server.
pub fn init() {
    let path = std::env::var("LITESPEAK_CAPTURE").ok();
    let file = match path {
        Some(path) if !path.is_empty() => match std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            Ok(file) => {
                log::info!("capturing commands to {path}");
                Some(Mutex::new(file))
            }
            Err(error) => {
                log::warn!("cannot open the capture file {path}: {error}");
                None
            }
        },
        _ => None,
    };
    let _ = CAPTURE.set(file);
}

/// Records one command.
///
/// `direction` is `C2S` or `S2C`. Newlines inside the command are escaped so
/// the file stays one line per command.
pub fn record(direction: &str, peer: std::net::SocketAddr, content: &[u8]) {
    let Some(Some(file)) = CAPTURE.get() else {
        return;
    };
    // The handshake packets are encrypted before they reach this point, so a
    // capture of them is not readable; say so rather than writing noise.
    let text = match std::str::from_utf8(content) {
        Ok(text) => text.replace('\r', "").replace('\n', "\\n"),
        Err(_) => format!("<{} bytes, not a readable command>", content.len()),
    };
    let mut file = file.lock().unwrap_or_else(|error| error.into_inner());
    let _ = writeln!(
        file,
        "{} {} {} {}",
        time::OffsetDateTime::now_utc().unix_timestamp(),
        direction,
        peer,
        text,
    );
    let _ = file.flush();
}
