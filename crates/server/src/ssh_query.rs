//! ServerQuery over SSH: the port stock clients dial instead of raw TCP.
//!
//! The official server exposes the same line protocol on a second transport:
//! SSH-2.0 with password authentication, then an interactive shell whose
//! answers are exactly the text the raw query port produces. This module is
//! that transport and nothing more — the commands, the session, the flood gate
//! and the permission checks all live in [`crate::query`] and are shared with
//! the raw port.
//!
//! # What the transport adds
//!
//! Only what SSH itself provides: the password is checked before a shell
//! exists, so the connection is encrypted from the first byte, and a
//! successful login is the ServerQuery login — the shell starts as the query
//! account. A client that does not ask for a PTY gets the raw banner and
//! answers without prompts, so a script can read the stream as it would from
//! port 10011; a client with a PTY also gets the `serveradmin> ` prompt.
//!
//! # Host key
//!
//! The official server ships an RSA host key beside its database and keeps it
//! across restarts. This one does the same: [`host_key_path`] points at
//! `LITESPEAK_SSH_KEY` when set, otherwise `<state dir>/ssh_host_rsa_key`, and
//! [`load_or_generate_host_key`] reads an existing key (OpenSSH or PKCS#1 PEM,
//! so an official key file works) or generates one once and writes it back.
//! Regenerating per start would change the server's identity on every restart
//! and break every `known_hosts` entry.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use russh::keys::PrivateKey;
use russh::server::{Auth, ChannelOpenHandle, Handle, Handler, Msg, Session as SshSession};
use russh::{Channel, ChannelId, MethodKind, MethodSet, Pty};
use tokio::net::{TcpListener, TcpStream};

use crate::commands::Dispatcher;
use crate::query::{
    ConnectionLimiter, ConnectionSlot, QueryAccount, QueryConfig, Session, GREETING,
};

/// The prompt the official SSH shell shows. It is printed only when the
/// client asked for a PTY: a non-interactive shell must stay a clean line
/// stream, or the prompt would prefix the next answer.
const PROMPT: &[u8] = b"serveradmin> ";

/// The banner the stock 3.13.9 SSH port presents.
const BANNER: &str = "SSH-2.0-libssh_0.8.4";

/// The SSH ServerQuery listener around one instance's dispatcher.
pub struct SshQueryServer {
    pub dispatcher: Arc<Dispatcher>,
    pub account: Arc<QueryAccount>,
    /// The same rules the raw and WebQuery ports use.
    pub config: QueryConfig,
    /// The per-address cap, shared with the other query listeners rather than
    /// counted separately: five connections is five connections.
    pub limiter: Arc<ConnectionLimiter>,
    pub host_key: PrivateKey,
}

impl SshQueryServer {
    /// Binds `address` and serves until the listener fails.
    pub async fn run(self, address: SocketAddr) -> std::io::Result<()> {
        let listener = TcpListener::bind(address).await?;
        let state = Arc::new(ListenerState::new(self));
        serve(listener, state).await
    }

    /// Binds `address` and returns the port actually bound, then serves.
    ///
    /// Port `0` asks the OS for one; the caller prints that value for a
    /// supervisor or test, never the requested zero.
    pub async fn run_on(self, address: SocketAddr) -> std::io::Result<u16> {
        let listener = TcpListener::bind(address).await?;
        let port = listener.local_addr()?.port();
        let state = Arc::new(ListenerState::new(self));
        tokio::spawn(async move {
            if let Err(e) = serve(listener, state).await {
                log::error!("SSH ServerQuery listener stopped: {e}");
            }
        });
        Ok(port)
    }
}

/// The host key the listener should use.
///
/// `LITESPEAK_SSH_KEY` names a key file directly; otherwise the key sits next
/// to the state, where an official installation keeps `ssh_host_rsa_key`.
pub fn host_key_path(state_path: &Path) -> PathBuf {
    if let Some(path) = std::env::var("LITESPEAK_SSH_KEY")
        .ok()
        .filter(|path| !path.is_empty())
    {
        return PathBuf::from(path);
    }
    let directory = state_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    directory.join("ssh_host_rsa_key")
}

/// Reads the SSH host key at `path`, creating it once when it does not exist.
///
/// An existing key is read in the format the official server ships (PKCS#1
/// `BEGIN RSA PRIVATE KEY`) as well as the OpenSSH format this writes. A
/// generated key is 2048-bit RSA: the handshake and the signature algorithms
/// are the same as the official 4096-bit key, and generation stays fast enough
/// that a first start is not a minute of silence.
pub fn load_or_generate_host_key(path: &Path) -> std::io::Result<PrivateKey> {
    match std::fs::read_to_string(path) {
        Ok(pem) => russh::keys::decode_secret_key(&pem, None)
            .map_err(|error| std::io::Error::other(format!("{}: {error}", path.display()))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // `PrivateKey::random` uses a 4096-bit default; a 2048-bit key is
            // the same RSA host key to a client and generates several times
            // faster, so a first start is not a long silence.
            let keypair = russh::keys::ssh_key::private::RsaKeypair::random(&mut rand::rng(), 2048)
                .map_err(|error| {
                    std::io::Error::other(format!("could not generate an SSH host key: {error}"))
                })?;
            let key = PrivateKey::from(keypair);
            write_host_key(path, &key)?;
            Ok(key)
        }
        Err(error) => Err(error),
    }
}

/// Writes a private key where the next start reads it, owner-only.
fn write_host_key(path: &Path, key: &PrivateKey) -> std::io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let pem = key
        .to_openssh(russh::keys::ssh_key::LineEnding::LF)
        .map_err(|error| {
            std::io::Error::other(format!("could not encode the SSH host key: {error}"))
        })?;
    // Write beside the target and rename, so a crash mid-write leaves no
    // half-key that the next start would refuse.
    let staging = path.with_extension("key.new");
    std::fs::write(&staging, pem.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&staging, path)?;
    Ok(())
}

/// Everything the accept loop and the per-connection handlers share.
struct ListenerState {
    dispatcher: Arc<Dispatcher>,
    account: Arc<QueryAccount>,
    query_config: QueryConfig,
    limiter: Arc<ConnectionLimiter>,
    ssh_config: Arc<russh::server::Config>,
}

impl ListenerState {
    fn new(server: SshQueryServer) -> Self {
        let config = russh::server::Config {
            server_id: russh::SshId::Standard(std::borrow::Cow::Borrowed(BANNER)),
            // The official port accepts a password, not keys. Advertising
            // publickey or keyboard-interactive would promise an auth path
            // that always rejects.
            methods: MethodSet::from(&[MethodKind::Password][..]),
            keys: vec![server.host_key],
            // A wrong password waits like the official server's; the initial
            // "none" probe OpenSSH sends must not add a second wait to every
            // successful login.
            auth_rejection_time: Duration::from_secs(1),
            auth_rejection_time_initial: Some(Duration::ZERO),
            // A query connection may sit idle for as long as its operator
            // wants, as on the raw port.
            inactivity_timeout: None,
            ..Default::default()
        };
        Self {
            dispatcher: server.dispatcher,
            account: server.account,
            query_config: server.config,
            limiter: server.limiter,
            ssh_config: Arc::new(config),
        }
    }

    fn handler(&self) -> QueryHandler {
        QueryHandler {
            dispatcher: self.dispatcher.clone(),
            account: self.account.clone(),
            config: self.query_config.clone(),
            pty: false,
            shell: None,
        }
    }
}

/// Accepts SSH connections, applying the query IP rules and the shared cap.
async fn serve(listener: TcpListener, state: Arc<ListenerState>) -> std::io::Result<()> {
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                log::warn!("SSH query accept failed: {error}");
                continue;
            }
        };
        if !state.query_config.allows(peer.ip()) {
            log::warn!("SSH query connection from {peer} refused by the IP allow/deny list");
            continue;
        }
        let Some(slot) = state.limiter.acquire(peer.ip()) else {
            log::warn!(
                "SSH query connection from {peer} refused: {} connections from that address already open",
                state.query_config.max_connections_per_ip
            );
            continue;
        };
        let state = state.clone();
        tokio::spawn(async move {
            // Held for the session's lifetime; dropping it releases the slot
            // even when the handshake fails.
            let _slot: ConnectionSlot = slot;
            run_connection(stream, peer, state).await;
        });
    }
}

async fn run_connection(stream: TcpStream, peer: SocketAddr, state: Arc<ListenerState>) {
    let handler = state.handler();
    match russh::server::run_stream(state.ssh_config.clone(), stream, handler).await {
        Ok(session) => {
            if let Err(error) = session.await {
                log::debug!("SSH query connection from {peer} ended: {error}");
            }
        }
        Err(error) => log::debug!("SSH query handshake from {peer} failed: {error}"),
    }
}

/// One client's handler. After authentication it owns at most one shell.
struct QueryHandler {
    dispatcher: Arc<Dispatcher>,
    account: Arc<QueryAccount>,
    config: QueryConfig,
    /// Whether the client asked for a PTY, and so gets a prompt.
    pty: bool,
    shell: Option<Shell>,
}

struct Shell {
    channel: ChannelId,
    /// Lines typed on the channel. Dropping the sender ends the shell task.
    input: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
}

impl Handler for QueryHandler {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        if crate::query::login_matches(&self.dispatcher, &self.account, user, password) {
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    async fn channel_open_session(
        &mut self,
        _channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut SshSession,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        _col_width: u32,
        _row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(Pty, u32)],
        session: &mut SshSession,
    ) -> Result<(), Self::Error> {
        self.pty = true;
        session.channel_success(channel)?;
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut SshSession,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        if self.shell.is_some() {
            return Ok(());
        }
        let (input, input_rx) = tokio::sync::mpsc::unbounded_channel();
        self.shell = Some(Shell { channel, input });
        let handle = session.handle();
        let dispatcher = self.dispatcher.clone();
        let account = self.account.clone();
        let config = self.config.clone();
        let pty = self.pty;
        tokio::spawn(async move {
            run_shell(handle, channel, input_rx, dispatcher, account, config, pty).await;
        });
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        _session: &mut SshSession,
    ) -> Result<(), Self::Error> {
        if let Some(shell) = self.shell.as_ref().filter(|shell| shell.channel == channel) {
            // A shell whose task has already ended (after `quit`) has nothing
            // left to read; the channel is closing anyway.
            let _ = shell.input.send(data.to_vec());
        }
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        _session: &mut SshSession,
    ) -> Result<(), Self::Error> {
        self.end_shell(channel);
        Ok(())
    }

    async fn channel_close(
        &mut self,
        channel: ChannelId,
        _session: &mut SshSession,
    ) -> Result<(), Self::Error> {
        self.end_shell(channel);
        Ok(())
    }
}

impl QueryHandler {
    /// Drops the shell's input end, which lets its task finish and unsubscribe
    /// from the world.
    fn end_shell(&mut self, channel: ChannelId) {
        if self
            .shell
            .as_ref()
            .is_some_and(|shell| shell.channel == channel)
        {
            self.shell = None;
        }
    }
}

/// Runs one shell: the greeting, then the same lines and notifications the
/// raw port serves.
async fn run_shell(
    handle: Handle,
    channel: ChannelId,
    mut input: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
    dispatcher: Arc<Dispatcher>,
    account: Arc<QueryAccount>,
    config: QueryConfig,
    pty: bool,
) {
    let (mut session, mut notifications) = Session::new();
    // SSH authenticated before the shell opened, so there is no `login` step
    // left; `use`, `whoami` and every write already see the query account.
    session.mark_logged_in();
    session.attach_client(&dispatcher, &account.name);

    if write(&handle, channel, GREETING).await.is_err() {
        return;
    }
    if pty && write(&handle, channel, PROMPT).await.is_err() {
        return;
    }

    let mut line = Vec::new();
    // A client may send CRLF; one newline must not submit the line twice.
    let mut last_was_cr = false;

    loop {
        tokio::select! {
            incoming = input.recv() => {
                let Some(bytes) = incoming else { break };
                for byte in bytes {
                    match byte {
                        // A PTY echoes what the operator typed, as a terminal
                        // would. A non-PTY shell stays silent: stock clients
                        // read it as a pure line stream and would take an echo
                        // for an answer.
                        b'\r' => {
                            last_was_cr = true;
                            if pty && write(&handle, channel, b"\r\n").await.is_err() {
                                break;
                            }
                            if !answer_line(
                                &handle, channel, std::mem::take(&mut line),
                                &mut session, &dispatcher, &account, &config, pty,
                            ).await
                            {
                                return;
                            }
                        }
                        b'\n' if last_was_cr => {
                            last_was_cr = false;
                        }
                        b'\n' => {
                            last_was_cr = false;
                            if pty && write(&handle, channel, b"\r\n").await.is_err() {
                                break;
                            }
                            if !answer_line(
                                &handle, channel, std::mem::take(&mut line),
                                &mut session, &dispatcher, &account, &config, pty,
                            ).await
                            {
                                return;
                            }
                        }
                        0x08 | 0x7f => {
                            last_was_cr = false;
                            if line.pop().is_some() && pty
                                && write(&handle, channel, b"\x08 \x08").await.is_err()
                            {
                                break;
                            }
                        }
                        other => {
                            last_was_cr = false;
                            line.push(other);
                            if pty && write(&handle, channel, &[other]).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            }
            packet = notifications.recv() => {
                let Some(packet) = packet else { break };
                let mut body = packet.content().to_vec();
                body.extend_from_slice(b"\n\r");
                if write(&handle, channel, &body).await.is_err() {
                    return;
                }
                if pty && write(&handle, channel, PROMPT).await.is_err() {
                    return;
                }
            }
        }
    }

    session.unsubscribe();
}

/// Answers one submitted line and returns whether the shell stays open.
///
/// The reply is the raw query's reply verbatim — rows, then the `error` line.
/// A PTY gets the prompt back so the operator can type again.
#[allow(clippy::too_many_arguments)]
async fn answer_line(
    handle: &Handle,
    channel: ChannelId,
    line: Vec<u8>,
    session: &mut Session,
    dispatcher: &Dispatcher,
    account: &QueryAccount,
    config: &QueryConfig,
    pty: bool,
) -> bool {
    let text = String::from_utf8_lossy(&line);
    let line = text.trim_end_matches(['\r', '\n']);
    if line.is_empty() {
        // An empty line is not a command; the official port answers nothing.
        if pty && write(handle, channel, PROMPT).await.is_err() {
            return false;
        }
        return true;
    }
    let (reply, keep_open) = session.handle_line(line, dispatcher, account, config);
    if write(handle, channel, reply.as_bytes()).await.is_err() {
        return false;
    }
    if !keep_open {
        let _ = handle.close(channel).await;
        return false;
    }
    if pty && write(handle, channel, PROMPT).await.is_err() {
        return false;
    }
    true
}

/// Writes bytes to the channel, mapping a closed channel to a unit error.
async fn write(handle: &Handle, channel: ChannelId, bytes: &[u8]) -> Result<(), ()> {
    handle.data(channel, bytes.to_vec()).await.map_err(|_| ())
}
