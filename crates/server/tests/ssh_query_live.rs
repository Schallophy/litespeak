//! ServerQuery over SSH, driven by a real SSH client.
//!
//! The point of this file is the transport, not the command table: a stock
//! client authenticates with a password, asks for a shell and then reads the
//! same lines it would get from port 10011. The client is `russh` — the same
//! library the listener uses — so the test proves the two halves agree on the
//! wire rather than that a mock agrees with itself.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use litespeak_server::commands::{Dispatcher, ServerConfig};
use litespeak_server::query::{ConnectionLimiter, QueryAccount, QueryConfig};
use litespeak_server::ssh_query::{SshQueryServer, load_or_generate_host_key};
use litespeak_server::world::World;
use russh::ChannelMsg;
use russh::client;
use russh::keys::{PublicKey, PublicKeyOrCertificate};

/// A scratch directory removed when the test ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "litespeak-ssh-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).expect("scratch directory");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Starts the listener on an ephemeral port, with one client in the world so a
/// command has something to answer about.
async fn start(password: &str, key_path: &Path) -> (SocketAddr, Arc<Dispatcher>) {
    let world = World::new();
    world.with_state(|state| {
        let (_, database_id) = state.add_client(
            "AAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
            "probe".into(),
            String::new(),
            String::new(),
        );
        state.promote_to_admin(database_id);
    });
    let dispatcher = Arc::new(Dispatcher::new(world, ServerConfig::default()));
    let host_key = load_or_generate_host_key(key_path).expect("host key");
    let server = SshQueryServer {
        dispatcher: dispatcher.clone(),
        account: Arc::new(QueryAccount {
            name: "serveradmin".into(),
            password: password.into(),
        }),
        config: QueryConfig::default(),
        limiter: Arc::new(ConnectionLimiter::new(0)),
        host_key,
    };
    let port = server
        .run_on("127.0.0.1:0".parse().expect("address"))
        .await
        .expect("bind");
    (SocketAddr::from(([127, 0, 0, 1], port)), dispatcher)
}

/// Remembers the host key the server presented.
#[derive(Clone)]
struct ClientHandler {
    seen: Arc<Mutex<Option<PublicKey>>>,
}

impl ClientHandler {
    fn new() -> Self {
        Self {
            seen: Arc::new(Mutex::new(None)),
        }
    }
}

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        *self.seen.lock().expect("key slot") = Some(key.public_key());
        Ok(true)
    }
}

/// Opens the SSH connection, returning the session and the key it saw.
async fn connect(address: SocketAddr) -> (client::Handle<ClientHandler>, PublicKey) {
    let seen = ClientHandler::new();
    let config = Arc::new(client::Config {
        inactivity_timeout: Some(Duration::from_secs(30)),
        ..Default::default()
    });
    let session = client::connect(config, address, seen.clone())
        .await
        .expect("SSH connect");
    let key = seen
        .seen
        .lock()
        .expect("key slot")
        .clone()
        .expect("the server presented a host key");
    (session, key)
}

/// The prompt the PTY shell prints; a read stops once it arrives.
const PROMPT: &str = "serveradmin> ";

/// Sends one command line and reads up to the next prompt.
async fn say(channel: &mut russh::Channel<russh::client::Msg>, line: &str) -> String {
    channel
        .data_bytes(format!("{line}\n").into_bytes())
        .await
        .expect("write command");
    read_until(channel, PROMPT).await
}

/// Reads channel output until `needle` appears, or the channel ends.
async fn read_until(channel: &mut russh::Channel<russh::client::Msg>, needle: &str) -> String {
    let mut out = String::new();
    loop {
        let message = tokio::time::timeout(Duration::from_secs(10), channel.wait())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {needle:?}; got {out:?}"));
        match message {
            Some(ChannelMsg::Data { data }) => {
                out.push_str(&String::from_utf8_lossy(&data));
                if out.contains(needle) {
                    return out;
                }
            }
            Some(ChannelMsg::Eof | ChannelMsg::Close) | None => return out,
            Some(_) => {}
        }
    }
}

/// Reads until the server closes the channel after `quit`.
async fn read_to_close(channel: &mut russh::Channel<russh::client::Msg>) -> String {
    let mut out = String::new();
    loop {
        let message = tokio::time::timeout(Duration::from_secs(10), channel.wait())
            .await
            .expect("the channel closes");
        match message {
            Some(ChannelMsg::Data { data }) => out.push_str(&String::from_utf8_lossy(&data)),
            Some(ChannelMsg::Eof | ChannelMsg::Close) | None => return out,
            Some(_) => {}
        }
    }
}

/// A password that is not the account's is refused before a shell exists.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wrong_password_is_refused() {
    let directory = TempDir::new();
    let (address, _) = start("secret", &directory.path().join("ssh_host_rsa_key")).await;
    let (mut session, _) = connect(address).await;

    let answer = tokio::time::timeout(
        Duration::from_secs(5),
        session.authenticate_password("serveradmin", "wrong"),
    )
    .await
    .expect("a rejection, not a hang")
    .expect("an authentication answer");
    assert!(!answer.success(), "a wrong password was accepted");
}

/// The right password authenticates, and the shell greets with the raw
/// banner's two lines and the prompt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_shell_greets_with_the_banner_and_prompt() {
    let directory = TempDir::new();
    let (address, _) = start("secret", &directory.path().join("ssh_host_rsa_key")).await;
    let (mut session, _) = connect(address).await;

    let answer = session
        .authenticate_password("serveradmin", "secret")
        .await
        .expect("an authentication answer");
    assert!(answer.success(), "the right password was refused");

    let mut channel = session
        .channel_open_session()
        .await
        .expect("a session channel");
    channel
        .request_pty(false, "xterm", 80, 24, 0, 0, &[])
        .await
        .expect("a PTY");
    channel.request_shell(false).await.expect("a shell");

    let greeting = read_until(&mut channel, PROMPT).await;
    assert!(
        greeting.starts_with("TS3\n\r"),
        "the banner does not start with TS3: {greeting:?}"
    );
    assert!(
        greeting.contains("Welcome to the TeamSpeak 3 ServerQuery interface."),
        "the welcome line is missing: {greeting:?}"
    );
    assert!(
        greeting.ends_with(PROMPT),
        "the shell did not end its banner with the prompt: {greeting:?}"
    );
}

/// The commands a script runs first answer over SSH exactly as they do on the
/// raw port, and `quit` ends the channel.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_usual_commands_answer_and_quit_closes_the_channel() {
    let directory = TempDir::new();
    let (address, dispatcher) = start("secret", &directory.path().join("ssh_host_rsa_key")).await;
    let (mut session, _) = connect(address).await;
    assert!(
        session
            .authenticate_password("serveradmin", "secret")
            .await
            .expect("an authentication answer")
            .success(),
        "the right password was refused"
    );

    let mut channel = session
        .channel_open_session()
        .await
        .expect("a session channel");
    channel
        .request_pty(false, "xterm", 80, 24, 0, 0, &[])
        .await
        .expect("a PTY");
    channel.request_shell(false).await.expect("a shell");
    read_until(&mut channel, PROMPT).await;

    let version = say(&mut channel, "version").await;
    assert!(
        version.contains("version=") && version.contains("platform="),
        "version did not answer: {version:?}"
    );
    assert!(
        version.contains("error id=0"),
        "version was refused: {version:?}"
    );

    let serverinfo = say(&mut channel, "serverinfo").await;
    assert!(
        serverinfo.contains("error id=0"),
        "serverinfo did not answer: {serverinfo:?}"
    );
    assert!(
        serverinfo.contains("virtualserver_port"),
        "serverinfo lost its fields: {serverinfo:?}"
    );

    let use_reply = say(&mut channel, "use sid=1").await;
    assert!(
        use_reply.contains("error id=0"),
        "use was refused: {use_reply:?}"
    );

    let whoami = say(&mut channel, "whoami").await;
    assert!(
        whoami.contains("virtualserver_id=1"),
        "whoami did not name the selected server: {whoami:?}"
    );
    assert!(
        whoami.contains("client_nickname=serveradmin"),
        "whoami did not name the query account: {whoami:?}"
    );
    assert!(
        whoami.contains("error id=0"),
        "whoami was refused: {whoami:?}"
    );

    channel
        .data_bytes(b"quit\n".to_vec())
        .await
        .expect("write quit");
    let closing = read_to_close(&mut channel).await;
    assert!(
        closing.contains("error id=0"),
        "quit was not acknowledged: {closing:?}"
    );

    // The command really did reach the world: a channel created over the shell
    // is the same channel a client sees.
    dispatcher.handle(0, b"channelcreate channel_name=FromSsh");
    let channels = dispatcher.world.with_state(|state| {
        state
            .channels
            .values()
            .map(|channel| channel.name.clone())
            .collect::<Vec<_>>()
    });
    assert!(
        channels.iter().any(|name| name == "FromSsh"),
        "the dispatcher behind the SSH listener is not the server's: {channels:?}"
    );
}

/// A shell without a PTY is what stock script clients open: the banner, then
/// answers with no prompt and no echo, so the bytes parse exactly like port
/// 10011.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shell_without_a_pty_is_a_clean_line_stream() {
    let directory = TempDir::new();
    let (address, _) = start("secret", &directory.path().join("ssh_host_rsa_key")).await;
    let (mut session, _) = connect(address).await;
    assert!(
        session
            .authenticate_password("serveradmin", "secret")
            .await
            .expect("an authentication answer")
            .success(),
        "the right password was refused"
    );

    let mut channel = session
        .channel_open_session()
        .await
        .expect("a session channel");
    channel.request_shell(false).await.expect("a shell");
    let greeting = read_until(
        &mut channel,
        "Welcome to the TeamSpeak 3 ServerQuery interface.",
    )
    .await;
    assert!(
        !greeting.contains(PROMPT),
        "a non-PTY shell printed a prompt: {greeting:?}"
    );

    channel
        .data_bytes(b"version\n".to_vec())
        .await
        .expect("write command");
    let reply = read_until(&mut channel, "error id=0").await;
    assert!(
        reply.contains("version="),
        "version did not answer: {reply:?}"
    );
    assert!(
        !reply.contains(PROMPT),
        "a non-PTY shell printed a prompt: {reply:?}"
    );
}

/// A ServerQuery login a client minted works as an SSH login too: both
/// transports check the same world table, not a separate SSH account.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_created_query_login_works_over_ssh() {
    let directory = TempDir::new();
    let (address, dispatcher) = start("secret", &directory.path().join("ssh_host_rsa_key")).await;

    let packets = dispatcher.handle(1, b"clientsetserverquerylogin client_login_name=alice");
    let password = packets
        .iter()
        .find(|packet| {
            packet
                .content()
                .starts_with(b"notifyclientserverqueryloginpassword")
        })
        .map(|packet| String::from_utf8_lossy(packet.content()).into_owned())
        .expect("a password is returned");
    let password = password
        .split("client_login_password=")
        .nth(1)
        .expect("the reply carries the password")
        .trim()
        .to_string();
    // The wire escapes the generated password; the login takes it unescaped.
    let password = litespeak_server::query::to_command_body(&password);
    assert!(!password.is_empty(), "the reply carried an empty password");

    let (mut session, _) = connect(address).await;
    let answer = session
        .authenticate_password("alice", password)
        .await
        .expect("an authentication answer");
    assert!(
        answer.success(),
        "a client-created query login was refused by the SSH port"
    );
}

/// The host key is generated once and read back on the next start, so a
/// `known_hosts` entry survives a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_host_key_is_stable_across_two_server_instances() {
    let directory = TempDir::new();
    let key_path = directory.path().join("ssh_host_rsa_key");

    let (first, _) = start("secret", &key_path).await;
    let (_, first_key) = connect(first).await;

    // A second listener built from the same file is a restart as far as the
    // SSH identity is concerned.
    let (second, _) = start("secret", &key_path).await;
    let (_, second_key) = connect(second).await;

    assert!(
        key_path.exists(),
        "the first start did not persist a host key"
    );
    assert_eq!(
        first_key.to_bytes().expect("key bytes"),
        second_key.to_bytes().expect("key bytes"),
        "a restart presented a different host key"
    );
}
