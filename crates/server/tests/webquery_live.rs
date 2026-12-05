//! WebQuery against a real HTTP client.
//!
//! These tests speak raw HTTP over TCP, the way a browser or `curl` does. They
//! check the transport: the key can arrive in a header or the query string, the
//! JSON error shape, the paths that select a virtual server, and that the
//! dispatcher's command bodies become JSON strings. The commands themselves are
//! already covered by the query and command tests; here the wire is the subject.

use std::io::{BufRead, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use litespeak_server::commands::Dispatcher;
use litespeak_server::query::{ConnectionLimiter, QueryConfig};
use litespeak_server::registry::Registry;
use litespeak_server::store::{Stored, StoredApiKey};
use litespeak_server::transfer::Transfers;
use litespeak_server::webquery;

const VOICE_PORT: u16 = 9987;

struct Fixture {
    address: SocketAddr,
    read_key: String,
    write_key: String,
    manage_key: String,
    dispatcher: Arc<Dispatcher>,
}

/// A dispatcher with two live clients and three keys, all owned by db id 1.
async fn fixture(max_connections: u32) -> Fixture {
    let registry = Registry::with_initial(Stored::fresh(VOICE_PORT));
    let server = registry.default_server().expect("one server");
    server.world.with_state(|state| {
        state.add_client(
            "AAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
            "first".into(),
            String::new(),
            String::new(),
        );
        state.add_client(
            "dWlkLTEAAAAAAAAAAAAAAAAAAAA=".into(),
            "second".into(),
            String::new(),
            String::new(),
        );
    });
    let dispatcher = Arc::new(Dispatcher::for_server(
        registry.clone(),
        server.id,
        server.world.clone(),
        server.config(VOICE_PORT),
        std::path::PathBuf::from("files"),
        Transfers::new(30033, std::path::PathBuf::from("files")),
    ));

    let read_key = "read-key".to_string();
    let write_key = "write-key".to_string();
    let manage_key = "manage-key".to_string();
    server.world.with_state(|state| {
        for (id, (scope, bits, key)) in [
            (1, ("read", webquery::SCOPE_READ, &read_key)),
            (2, ("write", webquery::SCOPE_WRITE, &write_key)),
            (3, ("manage", webquery::SCOPE_MANAGE, &manage_key)),
        ] {
            state.api_keys.push(StoredApiKey {
                id,
                owner: 1,
                scope: scope.to_string(),
                scope_bits: bits,
                hash: webquery::hash_api_key(key),
                created_at: 0,
                expires_at: 0,
            });
        }
        state.next_api_key_id = 4;
    });

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = listener.local_addr().expect("address");
    let config = QueryConfig {
        max_connections_per_ip: max_connections,
        ..Default::default()
    };
    let limiter = Arc::new(ConnectionLimiter::new(max_connections));
    let served = dispatcher.clone();
    tokio::spawn(async move {
        let _ = webquery::serve(listener, served, config, limiter).await;
    });

    Fixture {
        address,
        read_key,
        write_key,
        manage_key,
        dispatcher,
    }
}

struct HttpResponse {
    status: u16,
    body: String,
}

fn request(
    address: SocketAddr,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> HttpResponse {
    let mut stream = TcpStream::connect(address).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    let mut request =
        format!("{method} {target} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n");
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = body {
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    request.push_str("\r\n");
    if let Some(body) = body {
        request.push_str(body);
    }
    stream.write_all(request.as_bytes()).expect("write");
    stream.flush().expect("flush");

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read");
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text
        .split_once("\r\n\r\n")
        .expect("an HTTP response with a body");
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .expect("a status code");
    HttpResponse {
        status,
        body: body.to_string(),
    }
}

fn key_header(key: &str) -> Vec<(&str, &str)> {
    vec![("x-api-key", key)]
}

fn json_body(response: &HttpResponse) -> Value {
    serde_json::from_str(&response.body).expect("a JSON answer")
}

fn status_code(response: &HttpResponse) -> u64 {
    json_body(response)["status"]["code"]
        .as_u64()
        .expect("a numeric status code")
}

fn get(address: SocketAddr, target: &str, key: &str) -> HttpResponse {
    request(address, "GET", target, &key_header(key), None)
}

fn post(address: SocketAddr, target: &str, key: &str, body: &str) -> HttpResponse {
    request(address, "POST", target, &key_header(key), Some(body))
}

/// `/version` is the smallest answer: a JSON object with a status and a body
/// whose values are all strings.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn version_has_the_webquery_shape() {
    let fixture = fixture(0).await;
    let response = get(fixture.address, "/version", &fixture.manage_key);
    assert_eq!(response.status, 200, "{}", response.body);
    let answer = json_body(&response);
    assert_eq!(answer["status"]["code"], 0);
    assert_eq!(answer["status"]["message"], "ok");
    let row = answer["body"][0].as_object().expect("a body row");
    assert!(
        row.values().all(Value::is_string),
        "body values must be strings: {row:?}"
    );
    assert!(row.contains_key("version"), "got {row:?}");
}

/// The key may come from `X-API-KEY` (any case) or `?api-key=`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn header_and_query_keys_are_both_accepted() {
    let fixture = fixture(0).await;
    let header = request(
        fixture.address,
        "GET",
        "/version",
        &[("X-API-KEY", fixture.read_key.as_str())],
        None,
    );
    assert_eq!(header.status, 200, "{}", header.body);
    assert_eq!(status_code(&header), 0);

    let query = request(
        fixture.address,
        "GET",
        &format!("/version?api-key={}", fixture.read_key),
        &[],
        None,
    );
    assert_eq!(query.status, 200, "{}", query.body);
    assert_eq!(status_code(&query), 0);
}

/// Supplying both a header and a query parameter is the official duplicate
/// refusal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn specifying_the_key_twice_is_refused() {
    let fixture = fixture(0).await;
    let response = request(
        fixture.address,
        "GET",
        &format!("/version?api-key={}", fixture.read_key),
        &[("x-api-key", fixture.read_key.as_str())],
        None,
    );
    assert_eq!(response.status, 400, "{}", response.body);
    let answer = json_body(&response);
    assert_eq!(answer["status"]["code"], 5123, "{}", response.body);
    assert!(
        answer["status"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("api key has been specified more then once")),
        "{}",
        response.body
    );
}

/// A missing or wrong key is 401 with the official TeamSpeak codes, and the
/// JSON body is never a source of authentication.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_and_wrong_keys_are_401() {
    let fixture = fixture(0).await;
    let missing = get(fixture.address, "/version", "");
    assert_eq!(missing.status, 401, "{}", missing.body);
    assert_eq!(status_code(&missing), 5124, "{}", missing.body);

    let wrong = get(fixture.address, "/version", "not-a-key");
    assert_eq!(wrong.status, 401, "{}", wrong.body);
    assert_eq!(status_code(&wrong), 5122, "{}", wrong.body);

    let body_key = post(
        fixture.address,
        "/version",
        "",
        &format!(r#"{{"api-key":"{}"}}"#, fixture.manage_key),
    );
    assert_eq!(body_key.status, 401, "{}", body_key.body);
    assert_eq!(status_code(&body_key), 5124, "{}", body_key.body);
}

/// `whoami` is built from the key owner; a WebQuery request has no live client
/// whose id the dispatcher could otherwise use.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whoami_reports_the_key_owner() {
    let fixture = fixture(0).await;
    let response = get(fixture.address, "/1/whoami", &fixture.read_key);
    assert_eq!(response.status, 200, "{}", response.body);
    let answer = json_body(&response);
    assert_eq!(answer["status"]["code"], 0);
    let row = answer["body"][0].as_object().expect("a body row");
    assert_eq!(row["client_database_id"], "1", "{}", response.body);
    assert_eq!(row["virtualserver_id"], "1", "{}", response.body);
    assert!(
        row.values().all(Value::is_string),
        "body values must be strings: {row:?}"
    );
}

/// A port path selects the one server advertised on that port.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn byport_selects_the_server() {
    let fixture = fixture(0).await;
    let response = get(
        fixture.address,
        &format!("/byport/{VOICE_PORT}/channellist"),
        &fixture.read_key,
    );
    assert_eq!(response.status, 200, "{}", response.body);
    let answer = json_body(&response);
    assert_eq!(answer["status"]["code"], 0, "{}", response.body);
    assert_eq!(
        answer["body"].as_array().map(Vec::len),
        Some(1),
        "{}",
        response.body
    );
}

/// Unknown paths and commands are the WebQuery invalid-parameter code, and a
/// bad JSON body cannot be smuggled into a command.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_paths_and_bad_json_are_1538() {
    let fixture = fixture(0).await;
    let unknown = get(fixture.address, "/not-a-command", &fixture.manage_key);
    assert_eq!(unknown.status, 400, "{}", unknown.body);
    assert_eq!(status_code(&unknown), 1538, "{}", unknown.body);

    let unknown_server = get(fixture.address, "/99/serverinfo", &fixture.manage_key);
    assert_eq!(unknown_server.status, 400, "{}", unknown_server.body);
    assert_eq!(
        status_code(&unknown_server),
        1538,
        "{}",
        unknown_server.body
    );

    let bad_json = post(fixture.address, "/1/channellist", &fixture.read_key, "{");
    assert_eq!(bad_json.status, 400, "{}", bad_json.body);
    assert_eq!(status_code(&bad_json), 1538, "{}", bad_json.body);
}

/// Scope is enforced before the dispatcher: read may inspect the server but not
/// edit it; write may edit; manage may manage keys.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scopes_split_read_write_and_manage() {
    let fixture = fixture(0).await;

    let read_info = get(fixture.address, "/1/serverinfo", &fixture.read_key);
    assert_eq!(read_info.status, 200, "{}", read_info.body);
    assert_eq!(status_code(&read_info), 0, "{}", read_info.body);

    let read_edit = get(
        fixture.address,
        "/1/serveredit?virtualserver_name=Read%20Tried",
        &fixture.read_key,
    );
    assert_eq!(read_edit.status, 403, "{}", read_edit.body);
    assert_eq!(status_code(&read_edit), 5120, "{}", read_edit.body);
    assert!(
        json_body(&read_edit)["status"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("command not in api key scope")),
        "{}",
        read_edit.body
    );

    let write_edit = get(
        fixture.address,
        "/1/serveredit?virtualserver_name=Write%20Worked",
        &fixture.write_key,
    );
    assert_eq!(write_edit.status, 200, "{}", write_edit.body);
    assert_eq!(status_code(&write_edit), 0, "{}", write_edit.body);
    let name = fixture
        .dispatcher
        .world
        .with_state(|state| state.name.clone());
    assert_eq!(name, "Write Worked");

    let write_keys = get(fixture.address, "/apikeylist", &fixture.write_key);
    assert_eq!(write_keys.status, 403, "{}", write_keys.body);
    assert_eq!(status_code(&write_keys), 5120, "{}", write_keys.body);

    let manage_keys = get(fixture.address, "/apikeylist", &fixture.manage_key);
    assert_eq!(manage_keys.status, 200, "{}", manage_keys.body);
    let answer = json_body(&manage_keys);
    assert_eq!(answer["status"]["code"], 0, "{}", manage_keys.body);
    assert!(
        answer["body"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty()),
        "a manage key lists its keys: {}",
        manage_keys.body
    );
}

/// Every value in `body` is a JSON string, exactly as the query line carries it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn all_body_values_are_strings() {
    let fixture = fixture(0).await;
    let response = get(fixture.address, "/1/serverinfo", &fixture.read_key);
    let answer = json_body(&response);
    let rows = answer["body"].as_array().expect("body rows");
    for row in rows {
        let row = row.as_object().expect("a row object");
        for (field, value) in row {
            assert!(value.is_string(), "`{field}` was not a string: {value:?}");
        }
    }
}

/// `-topic` is a flag, in the query string and in JSON, and an array value
/// becomes the wire's repeated argument.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn flags_and_array_parameters_reach_the_command() {
    let fixture = fixture(0).await;
    let list = get(
        fixture.address,
        "/1/channellist?-topic&-icon",
        &fixture.read_key,
    );
    assert_eq!(list.status, 200, "{}", list.body);
    let answer = json_body(&list);
    assert_eq!(answer["status"]["code"], 0, "{}", list.body);
    let row = answer["body"][0].as_object().expect("a channel row");
    assert!(row.contains_key("channel_topic"), "got {row:?}");
    assert!(row.contains_key("channel_icon_id"), "got {row:?}");

    let clients = post(
        fixture.address,
        "/1/clientinfo",
        &fixture.read_key,
        r#"{"clid":[1,2]}"#,
    );
    assert_eq!(clients.status, 200, "{}", clients.body);
    let answer = json_body(&clients);
    assert_eq!(
        answer["body"].as_array().map(Vec::len),
        Some(2),
        "a repeated clid must answer both clients: {}",
        clients.body
    );

    // A JSON array of objects is several commands, one per object.
    let channels = post(
        fixture.address,
        "/1/channelinfo",
        &fixture.read_key,
        r#"[{"cid":"1"},{"cid":"1"}]"#,
    );
    assert_eq!(channels.status, 200, "{}", channels.body);
    let answer = json_body(&channels);
    assert_eq!(
        answer["body"].as_array().map(Vec::len),
        Some(2),
        "two objects must be two commands: {}",
        channels.body
    );
}

/// The native binary binds WebQuery on the requested ephemeral port, prints
/// that port, and mints the first API key when the state has none.
#[test]
fn the_binary_reports_the_http_port_and_mints_a_key() {
    let dir =
        std::env::temp_dir().join(format!("litespeak-webquery-{}-binary", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let state = dir.join("server.json");

    let mut child = Command::new(env!("CARGO_BIN_EXE_litespeak-server"))
        .arg("127.0.0.1:0")
        .env("LITESPEAK_SERVER_STATE", &state)
        .env("LITESPEAK_FT_PORT", "0")
        .env("LITESPEAK_QUERY_PORT", "0")
        .env("LITESPEAK_HTTP_PORT", "0")
        .env("LITESPEAK_FILES_DIR", dir.join("files"))
        .env("RUST_LOG", "warn")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("the server binary starts");

    let stdout = child.stdout.take().expect("stdout");
    let mut lines = std::io::BufReader::new(stdout).lines();
    let mut http_port = None;
    let mut api_key = None;
    while http_port.is_none() || api_key.is_none() {
        let line = lines
            .next()
            .expect("the server reported its ports")
            .expect("a line");
        if let Some(port) = line.strip_prefix("litespeak-http-port ") {
            http_port = Some(port.parse::<u16>().expect("a port"));
        }
        if let Some(key) = line.strip_prefix("litespeak-api-key ") {
            api_key = Some(key.to_string());
        }
    }
    let address: SocketAddr = format!("127.0.0.1:{}", http_port.expect("a port"))
        .parse()
        .expect("address");
    // Keep draining stdout so the child never blocks on a full pipe.
    std::thread::spawn(move || for _ in lines {});

    let response = get(address, "/version", &api_key.expect("an API key"));
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(status_code(&response), 0, "{}", response.body);

    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&dir);
}
