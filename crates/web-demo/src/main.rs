//! A local web page to try the session window's layout against a real server.
//!
//! ```text
//! cargo run -p litespeak-web-demo -- 127.0.0.1:9987 "nickname"   # http://127.0.0.1:8788
//! ```
//!
//! Why a web page and not the app itself: the *content* of the window — three
//! columns, the rows, the spacing, the empty states — is the part that is
//! expensive to change and easy to judge wrong in a compiled language. A page
//! is a page: it reloads in a second and it can be opened next to the desktop
//! client for comparison.
//!
//! **The title bar is not in it.** The traffic lights, the title bar and the
//! Liquid Glass band are drawn by macOS, and a web page has no such thing.
//! Whatever this page shows about the top of the window is a *guess*; the
//! system decides. So the page starts the content below the title bar, and
//! the top of the window is drawn by the app, not by this.
//!
//! Four deliberate choices:
//!
//! * **A real session.** The page links `litespeak-core` exactly the way a
//!   shell does and reads the same snapshot and the same events, so what it
//!   shows is what the app would show — not a mockup that drifts from the
//!   data.
//! * **Loopback only, and origin-checked.** The password travels over
//!   `127.0.0.1`, never leaves the machine, and is not logged. The server
//!   refuses any `Host` that is not a loopback form and any request whose
//!   `Origin` is not this page, so another tab cannot drive the session.
//! * **The same commands.** A button in the page sends the same `exec` call
//!   the app sends, so a command that works here works there.
//! * **No audio.** The page has no microphone and no speakers; voice is the
//!   app's business and not the layout's.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use litespeak_core::{Session, SessionConfig};
use serde_json::{json, Value};

const PAGE: &str = include_str!("page.html");

/// How long a request body may be.
const MAX_BODY: usize = 64 * 1024;

struct App {
    session: Mutex<Option<Session>>,
    port: u16,
}

fn main() {
    let mut args = std::env::args().skip(1);
    let address = args.next().unwrap_or_else(|| {
        eprintln!("usage: litespeak-web-demo <host[:port]> [nickname] [--port N]");
        std::process::exit(2);
    });
    let nickname = args.next().unwrap_or_else(|| "web-demo".to_string());
    let mut port = 8788;
    while let Some(arg) = args.next() {
        if arg == "--port" {
            if let Some(value) = args.next() {
                if let Ok(parsed) = value.parse::<u16>() {
                    port = parsed;
                }
            }
        }
    }

    let config = SessionConfig {
        address: address.clone(),
        nickname,
        ..SessionConfig::default()
    };

    println!("connecting to {address}…");
    let session = match Session::connect(config) {
        Ok(session) => session,
        Err(error) => {
            eprintln!("could not connect: {error}");
            std::process::exit(1);
        }
    };
    println!("connected; the page is on http://127.0.0.1:{port}");

    let app = Arc::new(App {
        session: Mutex::new(Some(session)),
        port,
    });

    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("could not listen on 127.0.0.1:{port}: {error}");
            std::process::exit(1);
        }
    };

    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let app = Arc::clone(&app);
        std::thread::spawn(move || {
            if let Err(error) = handle(&app, stream) {
                eprintln!("request failed: {error}");
            }
        });
    }
}

/// Answers one request.
fn handle(app: &Arc<App>, stream: TcpStream) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let Some(request_line) = read_line(&mut reader)? else {
        return Ok(());
    };

    let mut parts = request_line.split_whitespace();
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
        return reply(stream, 400, "text/plain", b"bad request");
    };

    let mut headers = Vec::new();
    loop {
        let Some(line) = read_line(&mut reader)? else {
            break;
        };
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_lowercase(), value.trim().to_string()));
        }
    }

    let header = |name: &str| {
        headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    };

    // The Host guard is what stops DNS rebinding: a remote name that resolves
    // to 127.0.0.1 arrives here with the attacker's name in `Host`, and the
    // only thing that distinguishes it from a real local load is this check.
    if !is_loopback_host(header("host").unwrap_or_default()) {
        return reply(stream, 403, "text/plain", b"not a loopback host");
    }

    // A cross-origin page must not be able to drive the session. The `Origin`
    // header is present on every request a browser makes for anything but a
    // plain navigation, and this page is the only one allowed to.
    if let Some(origin) = header("origin") {
        if !origin_matches(origin, app.port) {
            return reply(stream, 403, "text/plain", b"bad origin");
        }
    }

    if method == "GET" {
        if target.starts_with("/api/snapshot") {
            let body = snapshot_json(app);
            return reply(stream, 200, "application/json", body.as_bytes());
        }
        if target.starts_with("/api/events") {
            let body = events_json(app);
            return reply(stream, 200, "application/json", body.as_bytes());
        }
        return reply(stream, 200, "text/html; charset=utf-8", PAGE.as_bytes());
    }

    if method == "POST" {
        let length: usize = header("content-length")
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        if length > MAX_BODY {
            return reply(stream, 413, "text/plain", b"body too large");
        }
        let mut body = vec![0u8; length];
        reader.read_exact(&mut body)?;

        let path = target.split('?').next().unwrap_or("");
        if path == "/api/exec" {
            let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let name = request.get("name").and_then(Value::as_str).unwrap_or("");
            let args = request.get("args").cloned().unwrap_or_else(|| json!({}));
            let result = exec(app, name, &args);
            let body = json!({ "result": result }).to_string();
            return reply(stream, 200, "application/json", body.as_bytes());
        }
        return reply(stream, 404, "text/plain", b"not found");
    }

    reply(stream, 404, "text/plain", b"not found")
}

/// The snapshot, as the app reads it.
fn snapshot_json(app: &Arc<App>) -> String {
    let guard = app.session.lock().unwrap();
    match guard.as_ref() {
        Some(session) => session.snapshot_json(),
        None => "{}".to_string(),
    }
}

/// The events since the last call, in the shape the app's event reader expects.
fn events_json(app: &Arc<App>) -> String {
    let guard = app.session.lock().unwrap();
    let Some(session) = guard.as_ref() else {
        return "[]".to_string();
    };
    let events: Vec<Value> = session
        .drain_events()
        .into_iter()
        .map(|event| {
            // Flat, with the kind under `type`: the same shape the app's event
            // reader expects, so the page and the app agree on what an event
            // is.
            let mut object = serde_json::Map::new();
            object.insert("type".to_string(), Value::String(event.kind));
            for (key, value) in event.data {
                object.insert(key, to_json(value));
            }
            Value::Object(object)
        })
        .collect();
    serde_json::to_string(&events).unwrap_or_else(|_| "[]".to_string())
}

/// Runs one command, the way the app does.
fn exec(app: &Arc<App>, name: &str, args: &Value) -> Value {
    let guard = app.session.lock().unwrap();
    let Some(session) = guard.as_ref() else {
        return json!({ "error": "no session" });
    };
    let body = serde_json::to_string(args).unwrap_or_else(|_| "{}".to_string());
    let result = session.exec(name, &body);
    // The core answers with a JSON document; a command that fails answers with
    // a sentence, and that is worth showing as it is.
    serde_json::from_str(&result).unwrap_or_else(|_| json!({ "message": result }))
}

/// The core's small value type, as JSON.
fn to_json(value: litespeak_core::Value) -> Value {
    match value {
        litespeak_core::Value::Str(text) => Value::String(text),
        litespeak_core::Value::Int(number) => Value::from(number),
        litespeak_core::Value::Long(number) => Value::from(number),
        litespeak_core::Value::Bool(flag) => Value::Bool(flag),
    }
}

/// Whether a `Host` header names this machine.
fn is_loopback_host(host: &str) -> bool {
    // A bracketed IPv6 address carries its own colons, so the port is split
    // off the *end* and the brackets are stripped — not with a plain
    // `rsplit_once`, which would cut `::1` in half.
    let host = host.trim();
    let name = if host.starts_with('[') {
        match host.split_once(']') {
            Some((left, rest)) if rest.is_empty() || rest.starts_with(':') => {
                left.trim_start_matches('[').to_string()
            }
            _ => host.to_string(),
        }
    } else if host.chars().filter(|c| *c == ':').count() > 1 {
        // More than one colon and no brackets: a bare IPv6 address, which has
        // no port to split off.
        host.to_string()
    } else {
        match host.rsplit_once(':') {
            Some((left, right))
                if !left.is_empty() && right.chars().all(|c| c.is_ascii_digit()) =>
            {
                left.to_string()
            }
            _ => host.to_string(),
        }
    };
    matches!(name.as_str(), "127.0.0.1" | "localhost" | "::1")
}

/// Whether an `Origin` header names this page.
fn origin_matches(origin: &str, port: u16) -> bool {
    let origin = origin.trim().trim_end_matches('/');
    let allowed = [
        format!("http://127.0.0.1:{port}"),
        format!("http://localhost:{port}"),
        format!("http://[::1]:{port}"),
    ];
    allowed.iter().any(|candidate| candidate == origin)
}

fn read_line(reader: &mut BufReader<TcpStream>) -> std::io::Result<Option<String>> {
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    Ok(Some(line.trim_end_matches(['\r', '\n']).to_string()))
}

fn reply(
    mut stream: TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        413 => "Payload Too Large",
        _ => "Error",
    };
    // No caching: a page that re-renders a snapshot must never be served from a
    // browser cache after the session changed.
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\n\
         Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Host guard is what stops DNS rebinding: a remote name that resolves
    /// to 127.0.0.1 arrives here with the attacker's name in `Host`, and the
    /// only thing that distinguishes it from a real local load is this check.
    #[test]
    fn only_loopback_hosts_are_accepted() {
        for good in [
            "127.0.0.1",
            "127.0.0.1:8788",
            "localhost",
            "localhost:8788",
            "[::1]",
            "[::1]:8788",
            "::1",
        ] {
            assert!(is_loopback_host(good), "{good} should be allowed");
        }
        for bad in [
            "evil.example",
            "evil.example:8788",
            "0.0.0.0",
            "example.com:8788",
        ] {
            assert!(!is_loopback_host(bad), "{bad} should be refused");
        }
    }

    #[test]
    fn only_this_page_may_drive_the_session() {
        assert!(origin_matches("http://127.0.0.1:8788", 8788));
        assert!(origin_matches("http://localhost:8788/", 8788));
        assert!(!origin_matches("http://evil.example", 8788));
        assert!(!origin_matches("http://127.0.0.1:9999", 8788));
    }
}
