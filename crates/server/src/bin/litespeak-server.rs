//! Runs a server until interrupted.
//!
//! Everything interesting is in the library; this is the wiring that turns it
//! into a process: read the state file, bind the port, accept peers, and write
//! the state back when something changes.
//!
//! ```text
//! cargo run -p litespeak-server --bin litespeak-server -- 0.0.0.0:9987
//! ```
//!
//! The state file defaults to `litespeak-server.json` in the working directory;
//! `LITESPEAK_SERVER_STATE` overrides it. It is created on first start and
//! rewritten whenever the world changes, so a restart is the same server: the
//! identity, the channels and the client database all survive.

use std::sync::Arc;

use tokio::net::UdpSocket;

use litespeak_server::commands::Dispatcher;
use litespeak_server::query::{QueryAccount, QueryServer};
use litespeak_server::registry::Registry;
use litespeak_server::store::{Store, Stored};
use litespeak_server::transfer::Transfers;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    litespeak_server::commands::mark_instance_start();
    let process_started = std::time::Instant::now();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    // A plaintext command capture, when one was asked for.
    litespeak_server::capture::init();

    // `--config <ts3server.ini>` makes this server read an official config and,
    // when its own state is still missing, import the official SQLite database
    // once. The positional argument stays the voice address, as before.
    let mut positional = None;
    let mut config_path = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--config" {
            config_path = args.next();
        } else if let Some(value) = arg.strip_prefix("--config=") {
            config_path = Some(value.to_string());
        } else if arg == "--help" || arg == "-h" {
            println!("usage: litespeak-server [--config ts3server.ini] [address]");
            return Ok(());
        } else {
            positional = Some(arg);
        }
    }
    let official = match &config_path {
        Some(path) => Some(litespeak_server::official::read_ini(std::path::Path::new(
            path,
        ))?),
        None => None,
    };
    let config_dir = config_path.as_ref().and_then(|path| {
        std::path::Path::new(path)
            .parent()
            .map(std::path::Path::to_path_buf)
    });

    let state_path = std::env::var("LITESPEAK_SERVER_STATE").unwrap_or_else(|_| {
        config_dir
            .as_ref()
            .map(|dir| dir.join("litespeak-server.json").display().to_string())
            .unwrap_or_else(|| "litespeak-server.json".to_string())
    });
    let database = official.as_ref().and_then(|config| config.db_path.clone());
    let store = match &database {
        Some(database) => {
            if !database.exists() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!(
                        "official database {} does not exist; pass a ts3server.ini that points at it",
                        database.display()
                    ),
                ));
            }
            // A read-only database accepts the load but rejects every save;
            // continuing would serve edits the next restart loses.
            litespeak_server::store::check_writable(database).map_err(|error| {
                std::io::Error::new(
                    error.kind(),
                    format!(
                        "official database {} is not writable: {error}",
                        database.display()
                    ),
                )
            })?;
            log::info!(
                "using official database {} as the live state",
                database.display()
            );
            Arc::new(Store::official(database.clone(), &state_path))
        }
        None => Arc::new(Store::new(&state_path)),
    };

    // A process that was started to take over another's sessions receives
    // them here, before it reads the database: the state it is given is newer
    // than the file, because the old process writes the file on its way out.
    let handover_path = std::env::var("LITESPEAK_HANDOVER_SOCKET").ok();
    // The variable is only meant for this one start. Leaving it in the
    // environment would make a restart by the service manager wait forever
    // for a handover that is never coming.
    if handover_path.is_some() {
        // SAFETY: startup, before any other thread reads the environment.
        unsafe {
            std::env::remove_var("LITESPEAK_HANDOVER_SOCKET");
        }
    }
    // A handover is Unix-only: it passes the socket as a file descriptor
    // through `SCM_RIGHTS`, which Windows does not have.
    #[cfg(unix)]
    let mut taken_over: Option<(litespeak_server::handover::Handover, std::net::UdpSocket)> = None;
    // The members and the sessions a handover brought, kept for after the
    // registry is built: the world is rebuilt from the stored state, and then
    // the members are put back into it.
    #[cfg(unix)]
    let mut taken_members: Vec<litespeak_server::live::LiveClient> = Vec::new();
    #[cfg(unix)]
    let mut taken_sessions: Vec<litespeak_server::handover::SessionHandover> = Vec::new();

    #[cfg(unix)]
    let stored = if let Some(path) = &handover_path {
        let socket_path = std::path::PathBuf::from(path);
        let receiver = litespeak_server::handover::Receiver::bind(&socket_path)?;
        // Receiving blocks until the old process sends, which happens while it
        // is being replaced. Nothing else is running yet.
        let handover_path = socket_path.clone();
        let (handover, socket) = tokio::task::spawn_blocking(move || {
            let received = receiver.receive();
            // The path must not outlive this handover: the next one would
            // connect to a listener nobody is behind.
            receiver.cleanup(&handover_path);
            received
        })
        .await
        .map_err(std::io::Error::other)??;
        log::info!(
            "taking over {} sessions from another process",
            handover.sessions.len()
        );
        let stored = handover.world.clone();
        taken_members = handover.members.clone();
        taken_sessions = handover.sessions.clone();
        taken_over = Some((handover, socket));
        stored
    } else {
        load_stored(&store, &state_path)?
    };
    #[cfg(not(unix))]
    let stored = load_stored(&store, &state_path)?;

    // The bootstrap key. A server whose administrator identity is gone — a
    // fresh install, or a restored backup — has no way to be administered: the
    // "first client becomes admin" rule only fires once, and the client database
    // remembers who that was. A real server prints a privilege key on first
    // start for exactly this; so does this one, and it is single-use.
    // Licence presence and weblist reporting are both external dependencies.
    // Report their state honestly instead of pretending to use them: a paid
    // `licensekey.dat` needs the TeamSpeak accounting service and its signed
    // chain, and the public weblist has been offline since 2022.
    let license_path = std::env::var("LITESPEAK_LICENSE_FILE")
        .ok()
        .map(std::path::PathBuf::from)
        .or_else(|| config_dir.as_ref().map(|dir| dir.join("licensekey.dat")));
    match license_path {
        Some(path) if path.exists() => log::info!(
            "found {}; paid-licence parsing is not implemented, running on the built-in fallback chain",
            path.display()
        ),
        _ => log::info!(
            "no licensekey.dat; unlicensed fallback: 32 slots and the built-in licence chain"
        ),
    }
    if stored.settings.weblist_enabled {
        log::warn!(
            "weblist reporting is enabled but the public weblist service is offline; nothing is sent"
        );
    }

    // The registry owns every virtual server. The one read from the file is the
    // first; `servercreate` adds more at runtime.
    let registry = Registry::from_stored(&stored);
    let world = registry
        .default_server()
        .expect("a registry starts with one server")
        .world
        .clone();
    // A handover brings the members that are connected: the stored state holds
    // their accounts, not their sessions, and without them the permission
    // check would refuse every command.
    #[cfg(unix)]
    if !taken_members.is_empty() {
        world.with_state(|state| {
            for member in &taken_members {
                state.restore_member(member);
            }
        });
        log::info!("put {} handed-over members back", taken_members.len());
    }
    let bootstrap = world.with_state(|state| {
        let admin = state.admin_group();
        if state.has_admin() || state.tokens.iter().any(|t| t.group == admin) {
            None
        } else {
            Some(state.issue_token(admin, "serveradmin bootstrap"))
        }
    });
    if let Some(token) = &bootstrap {
        println!("litespeak-admin-token {token}");
        log::info!("no Server Admin exists; printed a one-use bootstrap key");
    }
    // The WebQuery API key. A fresh state has no keys, and an API key cannot be
    // created without a query login the operator may not have set up yet. Mint
    // the first one here, for the server admin, and print the plaintext once —
    // only its hash is stored.
    if let Some(key) = litespeak_server::webquery::mint_bootstrap_key(&world) {
        println!("litespeak-api-key {key}");
        log::info!("no WebQuery API key existed; printed a one-use bootstrap key");
    }
    let voice_port = std::env::var("LITESPEAK_VOICE_PORT")
        .ok()
        .and_then(|port| port.parse::<u16>().ok())
        .or_else(|| official.as_ref().and_then(|config| config.voice_port))
        .unwrap_or(9987);
    let address = positional.unwrap_or_else(|| format!("0.0.0.0:{voice_port}"));
    #[cfg(unix)]
    let socket = match taken_over {
        Some((_, received)) => {
            // The socket a handover passed on is already bound; the clients
            // are talking to it, so it must not be rebound. The descriptor is
            // taken out of the value it arrived in, so it is closed once.
            use std::os::fd::{FromRawFd, IntoRawFd};
            let raw = received.into_raw_fd();
            let std_socket = unsafe { std::net::UdpSocket::from_raw_fd(raw) };
            std_socket.set_nonblocking(true)?;
            Arc::new(UdpSocket::from_std(std_socket)?)
        }
        None => Arc::new(UdpSocket::bind(&address).await?),
    };
    #[cfg(not(unix))]
    let socket = Arc::new(UdpSocket::bind(&address).await?);
    let local = socket.local_addr()?;
    log::info!("listening on {local}");
    // The bound port, on stdout, for a supervisor that asked the OS to choose
    // one (port 0). A test that probes for a free port and then drops it races
    // every other process on the machine; reading the port back is the only
    // way to know which one this server actually got.
    println!("litespeak-port {}", local.port());

    // The file-transfer port. It is advertised in every `ftinit*` reply, so it
    // has to be known before the first command; a fixed default keeps a client's
    // bookmark working across restarts.
    let transfer_port: u16 = std::env::var("LITESPEAK_FT_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .or_else(|| official.as_ref().and_then(|config| config.ft_port))
        .unwrap_or(30033);
    let files_dir = std::env::var("LITESPEAK_FILES_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            official
                .as_ref()
                .and_then(|config| config.files_dir.clone())
                .unwrap_or_else(|| std::path::PathBuf::from("files"))
        });
    if database.is_some() {
        litespeak_server::official::reconcile_files(&stored, &files_dir);
    }
    let transfer_ip = std::env::var("LITESPEAK_FT_IP")
        .ok()
        .or_else(|| official.as_ref().and_then(|config| config.ft_ip.clone()))
        .unwrap_or_else(|| "0.0.0.0".to_string());
    let transfer_listener = bind_listener_retrying((transfer_ip.as_str(), transfer_port)).await?;
    // With `LITESPEAK_FT_PORT=0` the OS picks; the advertised port has to be the
    // one actually bound, or every `ftinit*` reply points at nothing.
    let transfer_port = transfer_listener.local_addr()?.port();
    let transfers = Transfers::new(transfer_port, files_dir.clone());
    // The world owns the byte counters `serverinfo` reports and the upload
    // quota is checked against, so a finished transfer adds to them here. The
    // world is built later, so the hook is installed once it exists.
    let counter_world = world.clone();
    transfers.set_on_transfer(std::sync::Arc::new(move |upload, bytes| {
        counter_world.with_state(|state| {
            if upload {
                state.bytes_uploaded = state.bytes_uploaded.saturating_add(bytes);
            } else {
                state.bytes_downloaded = state.bytes_downloaded.saturating_add(bytes);
            }
        });
    }));
    // The bandwidth caps are per server; read the one the client is talking to.
    // `serveredit` changes them live, so the reader is a closure over the world
    // rather than a copy of the values.
    let bandwidth_world = world.clone();
    transfers.set_bandwidth(std::sync::Arc::new(move |upload| {
        bandwidth_world.with_state(|state| {
            if upload {
                state.settings.max_upload_bandwidth_total
            } else {
                state.settings.max_download_bandwidth_total
            }
        })
    }));
    // The log switches start from the stored settings, the same values
    // `serverinfo` reports, so `logview` shows what the operator configured.
    let enabled = world.with_state(|state| {
        let settings = &state.settings;
        litespeak_server::log::Enabled {
            server: settings.log_server,
            client: settings.log_client,
            query: settings.log_query,
            channel: settings.log_channel,
            permissions: settings.log_permissions,
            filetransfer: settings.log_filetransfer,
        }
    });
    log::info!(
        "file transfer on port {transfer_port}, files in {}",
        files_dir.display()
    );
    println!("litespeak-ft-port {transfer_port}");
    // The listener lives in the table, not in the loop, so `instanceedit` can
    // replace it while sessions keep advertising whatever port is current.
    transfers.install_listener(transfer_listener.into_std()?);
    let transfer_table = transfers.clone();
    tokio::spawn(async move {
        litespeak_server::transfer::serve_current(transfer_table).await;
    });

    // Drop clients that have been idle past their `i_client_max_idletime`. The
    // check is cheap and per client, so it runs on a coarse timer rather than
    // inside the command path.
    let idle_world = world.clone();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(30));
        loop {
            ticker.tick().await;
            for (id, nickname) in idle_world.idle_clients() {
                log::info!("client {id} (`{nickname}`) exceeded its idle time; dropping");
                let channel = idle_world
                    .with_state(|state| state.clients.get(&id).map(|c| c.channel))
                    .unwrap_or(0);
                let packet =
                    litespeak_server::commands::client_left_view(id, channel, 8, "idle timeout");
                idle_world.send_to(id, &packet);
                idle_world.disconnect(id);
            }
        }
    });

    // Temporary channels expire after their delete delay; the check has to
    // outlive the last client's session, so it runs on an instance timer rather
    // than inside a command loop.
    let reap_registry = registry.clone();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(1));
        loop {
            ticker.tick().await;
            for server in reap_registry.list() {
                litespeak_server::commands::sweep_temp_channels(&server.world);
            }
        }
    });

    // Write once at startup so a first run leaves a file the next run reads.
    save(&store, &registry, transfers.port(), local.port());

    let save_store = store.clone();
    let save_registry = registry.clone();
    let save_transfer_port = transfers.port();
    let save_voice_port = local.port();
    tokio::spawn(async move {
        // Saving on every change would write the file on every mute toggle. A
        // short debounce keeps the file current without turning the disk into
        // the bottleneck.
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(5));
        loop {
            ticker.tick().await;
            save(
                &save_store,
                &save_registry,
                save_transfer_port,
                save_voice_port,
            );
        }
    });

    if let Ok(path) = std::env::var("LITESPEAK_METRICS")
        && !path.is_empty()
    {
        let interval = std::env::var("LITESPEAK_METRICS_INTERVAL")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(60)
            .max(5);
        // 10 MiB is about two weeks at the default one-minute sample and
        // keeps one previous file. 0 disables rotation; an operator can
        // raise it for a longer history.
        let max_bytes = std::env::var("LITESPEAK_METRICS_MAX_BYTES")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(10 * 1024 * 1024);
        let metrics_registry = registry.clone();
        let metrics_state = std::path::PathBuf::from(&state_path);
        let metrics_database = database.clone();
        tokio::spawn(async move {
            metrics_loop(
                metrics_registry,
                metrics_state,
                metrics_database,
                std::path::PathBuf::from(path),
                interval,
                max_bytes,
                process_started,
            )
            .await
        });
    }

    // ServerQuery on its own port. The password comes from the environment;
    // with none set, login is disabled rather than open, so a default install
    // does not expose an unauthenticated administrative port.
    let query_port: u16 = std::env::var("LITESPEAK_QUERY_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .or_else(|| official.as_ref().and_then(|config| config.query_port))
        .unwrap_or(10011);
    let query_account = Arc::new(QueryAccount {
        name: std::env::var("LITESPEAK_QUERY_USER")
            .unwrap_or_else(|_| QueryAccount::default().name),
        password: std::env::var("LITESPEAK_QUERY_PASSWORD").unwrap_or_default(),
    });
    if query_account.password.is_empty() {
        log::info!(
            "ServerQuery on port {query_port}; login disabled (set LITESPEAK_QUERY_PASSWORD to enable)"
        );
    } else {
        log::info!(
            "ServerQuery on port {query_port} as `{}`",
            query_account.name
        );
    }
    let default_server = registry
        .default_server()
        .expect("a registry starts with one server");
    let query_dispatcher = Arc::new(Dispatcher::for_server(
        registry.clone(),
        default_server.id,
        world.clone(),
        default_server.config(local.port()),
        files_dir.clone(),
        transfers.clone(),
    ));
    // One log for the whole process: a query connection watching server 2 reads
    // the lines its own handlers wrote, not a separate buffer.
    query_dispatcher.log.set_enabled(enabled);
    // The stock instance values; an official database overrides them below.
    // A JSON-only server used to leave flooding off, which made `instanceinfo`
    // disagree with a stock server and left the query port unbounded.
    let mut query_config = litespeak_server::query::QueryConfig {
        flood_commands: 10,
        flood_time: std::time::Duration::from_secs(3),
        max_connections_per_ip: 5,
        ..Default::default()
    };
    for (variable, file, target) in [
        ("LITESPEAK_QUERY_ALLOWLIST", "query_ip_allowlist.txt", true),
        ("LITESPEAK_QUERY_DENYLIST", "query_ip_denylist.txt", false),
    ] {
        let path = std::env::var(variable)
            .ok()
            .map(std::path::PathBuf::from)
            .or_else(|| {
                config_dir
                    .as_ref()
                    .map(|dir| dir.join(file))
                    .filter(|path| path.exists())
            });
        if let Some(path) = path {
            let rules = litespeak_server::query::QueryConfig::read_rules(&path)
                .map_err(|error| std::io::Error::other(error.to_string()))?;
            log::info!("query {file}: {} rule(s)", rules.len());
            if target {
                query_config.allow = rules;
            } else {
                query_config.deny = rules;
            }
        }
    }
    if let Some(database) = official.as_ref().and_then(|config| config.db_path.as_ref())
        && database.exists()
    {
        let (commands, seconds) = litespeak_server::official::instance_query_flood(database)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        query_config.flood_commands = commands;
        query_config.flood_time = std::time::Duration::from_secs(seconds);
        log::info!(
            "ServerQuery flood limit: {commands} command(s) per {seconds}s (official instance setting)"
        );
        // The same stock instance setting also caps how many query
        // connections one address may hold open; a JSON-only server keeps
        // the same stock five set above.
        match litespeak_server::official::instance_query_connection_limit(database) {
            Ok(limit) => {
                query_config.max_connections_per_ip = limit;
                log::info!(
                    "query connection limit: {limit} per address (official instance setting)"
                );
            }
            Err(error) => {
                log::warn!("could not read the query connection limit: {error}");
            }
        }
    }
    // The raw, SSH and WebQuery listeners share one per-address cap, so one
    // address gets five query connections in total rather than five per
    // transport. The guard lives in the listener's per-connection task.
    let query_limiter = Arc::new(litespeak_server::query::ConnectionLimiter::new(
        query_config.max_connections_per_ip,
    ));
    registry.set_query_flood(
        query_config.flood_commands,
        query_config.flood_time.as_secs(),
        600,
        query_config.max_connections_per_ip,
    );
    let query = QueryServer {
        dispatcher: query_dispatcher.clone(),
        account: query_account.clone(),
        config: query_config.clone(),
        limiter: Some(query_limiter.clone()),
    };
    let query_ip = std::env::var("LITESPEAK_QUERY_IP")
        .ok()
        .or_else(|| official.as_ref().and_then(|config| config.query_ip.clone()))
        .unwrap_or_else(|| "0.0.0.0".to_string());
    let query_address: std::net::SocketAddr = format!("{query_ip}:{query_port}")
        .parse()
        .expect("query address");
    match query.run_on(query_address).await {
        Ok(port) => println!("litespeak-query-port {port}"),
        Err(e) => log::error!("ServerQuery listener stopped: {e}"),
    }

    // ServerQuery over SSH on the official port. This is the same command
    // surface as the raw port; SSH only adds the encrypted transport and the
    // password check before a shell exists. `off` keeps the port closed, and
    // `0` asks the OS for one so a test does not race the real 10022.
    let protocols = official
        .as_ref()
        .and_then(|config| config.query_protocols.clone());
    let protocol_enabled = |name: &str| {
        protocols
            .as_ref()
            .is_none_or(|list| list.iter().any(|protocol| protocol == name))
    };
    let ssh_port = match std::env::var("LITESPEAK_SSH_PORT").ok().as_deref() {
        Some("off" | "disabled") => None,
        Some(value) => match value.parse::<u16>() {
            Ok(port) => Some(port),
            Err(_) => {
                log::error!(
                    "LITESPEAK_SSH_PORT `{value}` is not a port; SSH ServerQuery is disabled"
                );
                None
            }
        },
        None => {
            if protocol_enabled("ssh") {
                official
                    .as_ref()
                    .and_then(|config| config.query_ssh_port)
                    .or(Some(10022))
            } else {
                log::info!("query_protocols disables SSH ServerQuery");
                None
            }
        }
    };
    if let Some(ssh_port) = ssh_port {
        let ssh_ip = std::env::var("LITESPEAK_SSH_IP")
            .ok()
            .or_else(|| {
                official
                    .as_ref()
                    .and_then(|config| config.query_ssh_ip.clone())
                    .and_then(|value| value.split(',').next().map(|ip| ip.trim().to_string()))
            })
            .unwrap_or_else(|| "0.0.0.0".to_string());
        let key_path =
            litespeak_server::ssh_query::host_key_path(std::path::Path::new(&state_path));
        let had_key = key_path.exists();
        match litespeak_server::ssh_query::load_or_generate_host_key(&key_path) {
            Ok(host_key) => {
                if had_key {
                    log::info!("SSH host key from {}", key_path.display());
                } else {
                    log::info!(
                        "generated SSH host key {}; it is reused on the next start",
                        key_path.display()
                    );
                }
                let server = litespeak_server::ssh_query::SshQueryServer {
                    dispatcher: query_dispatcher.clone(),
                    account: query_account.clone(),
                    config: query_config.clone(),
                    limiter: query_limiter.clone(),
                    host_key,
                };
                match format!("{ssh_ip}:{ssh_port}").parse::<std::net::SocketAddr>() {
                    Ok(address) => match server.run_on(address).await {
                        Ok(port) => {
                            log::info!("SSH ServerQuery on port {port}");
                            println!("litespeak-ssh-port {port}");
                        }
                        Err(e) => log::error!("SSH ServerQuery listener stopped: {e}"),
                    },
                    Err(e) => log::error!("LITESPEAK_SSH_IP `{ssh_ip}` is not an address: {e}"),
                }
            }
            Err(e) => log::error!(
                "SSH ServerQuery not started: host key {}: {e}",
                key_path.display()
            ),
        }
    }

    // WebQuery on its own HTTP port. The default is the official one; a port of
    // 0 asks the OS for one so tests do not race each other for 10080, and
    // `off`/`disabled` keeps the listener closed on a state that does not want
    // the HTTP surface.
    let http_port = match std::env::var("LITESPEAK_HTTP_PORT").ok().as_deref() {
        Some("off" | "disabled") => None,
        Some(value) => match value.parse::<u16>() {
            Ok(port) => Some(port),
            Err(_) => {
                log::error!("LITESPEAK_HTTP_PORT `{value}` is not a port; WebQuery is disabled");
                None
            }
        },
        None => {
            if protocol_enabled("http") {
                official
                    .as_ref()
                    .and_then(|config| config.query_http_port)
                    .or(Some(10080))
            } else {
                log::info!("query_protocols disables WebQuery");
                None
            }
        }
    };
    if let Some(http_port) = http_port {
        let http_ip = std::env::var("LITESPEAK_HTTP_IP")
            .ok()
            .or_else(|| {
                official
                    .as_ref()
                    .and_then(|config| config.query_http_ip.clone())
                    .and_then(|value| value.split(',').next().map(|ip| ip.trim().to_string()))
            })
            .unwrap_or_else(|| "0.0.0.0".to_string());
        match format!("{http_ip}:{http_port}").parse::<std::net::SocketAddr>() {
            Ok(address) => {
                let web = litespeak_server::webquery::WebQueryServer::with_limiter(
                    query_dispatcher,
                    query_config,
                    query_limiter,
                );
                match web.run_on(address).await {
                    Ok(port) => println!("litespeak-http-port {port}"),
                    Err(e) => log::error!("WebQuery listener did not start: {e}"),
                }
            }
            Err(e) => log::error!("LITESPEAK_HTTP_IP `{http_ip}` is not an address: {e}"),
        }
    }

    // `serverprocessstop` raises this flag; the process saves and exits. A
    // dispatcher cannot end the process it runs inside, so it asks here.
    let shutdown = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // The state of the connected sessions, so a handover can pick them up.
    let sessions = Arc::new(litespeak_server::sessions::Sessions::new());

    // A rebindable voice listener. The hook binds a new socket on the requested
    // port and starts a second dispatch loop on it; the original loop keeps
    // running, so clients already connected stay on their port while new clients
    // use the advertised one. The hook reaches itself through the cell so a
    // session created on the new port can rebind again.
    let voice_hook_cell: Arc<std::sync::OnceLock<Arc<VoiceBind>>> =
        Arc::new(std::sync::OnceLock::new());
    let voice_hook: Arc<VoiceBind> = {
        let cell = voice_hook_cell.clone();
        let files_dir = files_dir.clone();
        let transfers = transfers.clone();
        let shutdown = shutdown.clone();
        let registry = registry.clone();
        let sessions = sessions.clone();
        Arc::new(move |port: u16| -> std::io::Result<u16> {
            let std = std::net::UdpSocket::bind(("0.0.0.0", port))?;
            std.set_nonblocking(true)?;
            let bound = std.local_addr()?.port();
            let fresh = Arc::new(tokio::net::UdpSocket::from_std(std)?);
            let local_addr: std::net::SocketAddr = format!("0.0.0.0:{bound}").parse().unwrap();
            let hook = cell.get().cloned();
            spawn_dispatch(
                fresh,
                local_addr,
                files_dir.clone(),
                transfers.clone(),
                shutdown.clone(),
                registry.clone(),
                hook,
                sessions.clone(),
                Arc::new(std::collections::HashMap::new()),
            );
            Ok(bound)
        })
    };
    let _ = voice_hook_cell.set(voice_hook.clone());

    #[cfg(unix)]
    let handed_over: Arc<
        std::collections::HashMap<
            std::net::SocketAddr,
            litespeak_server::handover::SessionHandover,
        >,
    > = Arc::new(taken_sessions.into_iter().map(|s| (s.peer, s)).collect());
    #[cfg(not(unix))]
    let handed_over: Arc<
        std::collections::HashMap<
            std::net::SocketAddr,
            litespeak_server::handover::SessionHandover,
        >,
    > = Arc::new(std::collections::HashMap::new());
    #[cfg(unix)]
    let handover_socket = socket.clone();
    let stop = spawn_dispatch(
        socket,
        local,
        files_dir.clone(),
        transfers.clone(),
        shutdown.clone(),
        registry.clone(),
        Some(voice_hook),
        sessions.clone(),
        handed_over,
    );

    // On Windows there is no handover, so the stop flag is never read.
    #[cfg(not(unix))]
    let _ = &stop;

    // A service under `Type=notify` waits for this before it considers the
    // start complete.
    notify_systemd("READY=1");

    // Wait for a stop request, then save and exit. A service manager usually
    // sends SIGTERM, so that has to flush too; only the periodic save would
    // otherwise lose the last few seconds of changes.
    let reason = wait_for_shutdown(&shutdown).await;
    #[cfg(unix)]
    if reason == "handover" {
        log::info!("handing the sessions to a new process");
        hand_over(
            &handover_socket,
            local,
            &store,
            &registry,
            &sessions,
            &stop,
            &state_path,
            transfers.port(),
        )
        .await?;
        return Ok(());
    }
    log::info!("{reason}; saving and shutting down");
    save(&store, &registry, transfers.port(), local.port());
    Ok(())
}

async fn wait_for_shutdown(shutdown: &Arc<std::sync::atomic::AtomicBool>) -> &'static str {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate()).expect("SIGTERM handler");
        // `SIGUSR2` asks for a handover rather than a stop: the process starts
        // the binary that replaces it, hands its sessions over, and exits.
        let mut handover = signal(SignalKind::user_defined2()).expect("SIGUSR2 handler");
        loop {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => return "interrupt",
                _ = terminate.recv() => return "SIGTERM",
                _ = handover.recv() => return "handover",
                _ = tokio::time::sleep(std::time::Duration::from_millis(200)) => {
                    if shutdown.load(std::sync::atomic::Ordering::Acquire) {
                        return "serverprocessstop";
                    }
                }
            }
        }
    }
    #[cfg(not(unix))]
    {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            if shutdown.load(std::sync::atomic::Ordering::Acquire) {
                return "stop request";
            }
        }
    }
}

/// Reads the stored state, or starts a fresh server when there is none.
///
/// A corrupt or missing file is handled by the caller; this only decides
/// between "there is state" and "there is none yet".
fn load_stored(store: &Store, state_path: &str) -> std::io::Result<Stored> {
    match store.load()? {
        Some(stored) => {
            log::info!(
                "loaded `{}` ({} channels, {} known clients)",
                stored.name,
                stored.channels.len(),
                stored.clients.len()
            );
            Ok(stored)
        }
        None => {
            log::info!("no state at {state_path}; starting a new server");
            Ok(Stored::fresh(0))
        }
    }
}

/// Binds a listener, waiting for the port to be free.
///
/// A process that took over another's sessions starts while the old one is
/// still exiting, so its ports — the file-transfer port above all — may be
/// held for a moment. Waiting is correct here: the old process is on its way
/// out and the port is free almost immediately.
async fn bind_listener_retrying(
    address: impl tokio::net::ToSocketAddrs,
) -> std::io::Result<tokio::net::TcpListener> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match tokio::net::TcpListener::bind(&address).await {
            Ok(listener) => return Ok(listener),
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                if std::time::Instant::now() >= deadline {
                    return Err(error);
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            Err(error) => return Err(error),
        }
    }
}

/// Hands this process's sessions to the binary that replaces it.
///
/// The old process owns the socket and the sessions. It stops reading the
/// socket, freezes the sessions so their packet numbering stops moving, writes
/// the database one last time, starts the new binary, and passes the socket
/// and the state over. The new process picks them up and the clients never
/// notice that the process under them changed.
///
/// The order matters at every step:
///
/// * the sessions are frozen before the state is read, because their numbering
///   moves with every packet and a stale numbering makes the client drop what
///   the new process sends;
/// * the dispatcher stops before the socket is passed on, because a descriptor
///   passed with `SCM_RIGHTS` is shared — both processes reading would split
///   the datagrams between them;
/// * the new process is started before the state is sent, because it is the
///   one that listens for it.
#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
async fn hand_over(
    socket: &Arc<UdpSocket>,
    local: std::net::SocketAddr,
    store: &Store,
    registry: &Arc<Registry>,
    sessions: &Arc<litespeak_server::sessions::Sessions>,
    stop: &Arc<std::sync::atomic::AtomicBool>,
    state_path: &str,
    transfer_port: u16,
) -> std::io::Result<()> {
    // The sessions publish their final state and stop sending.
    sessions.freeze().await;
    log::info!("froze {} sessions", sessions.snapshot().len());

    // The database is written once more. The new process does not read it — it
    // receives the state directly — but a crash after the handover must not
    // lose the last few seconds of changes.
    save(store, registry, transfer_port, local.port());

    // The state that travels.
    let servers = registry.snapshot_all();
    let Some((_, first)) = servers.first() else {
        return Err(std::io::Error::other("the registry has no server"));
    };
    let mut world = first.clone();
    world.virtual_servers = servers
        .iter()
        .skip(1)
        .map(|(id, server)| litespeak_server::store::StoredServer {
            id: *id,
            server: server.clone(),
        })
        .collect();
    let members: Vec<litespeak_server::live::LiveClient> = registry
        .list()
        .iter()
        .flat_map(|server| {
            server.world.with_state(|state| {
                state
                    .clients
                    .values()
                    .map(litespeak_server::live::LiveClient::from_client)
                    .collect::<Vec<_>>()
            })
        })
        .collect();

    // Only the sessions that still have a member. A fast reconnect replaces
    // the member, and the old session takes a moment to notice; carrying it
    // would give the new process a connection with no member behind it.
    let live_members: std::collections::HashSet<u16> =
        members.iter().map(|member| member.id).collect();
    let sessions: Vec<_> = sessions
        .snapshot()
        .into_iter()
        .filter(|session| live_members.contains(&session.client_id))
        .collect();
    log::info!(
        "carrying {} session(s) of {} live member(s)",
        sessions.len(),
        live_members.len()
    );
    let handover = litespeak_server::handover::Handover {
        world,
        members,
        sessions,
    };

    // The path the new process listens on. It is derived from the state file,
    // so both processes agree without anybody configuring it twice.
    let path = litespeak_server::handover::socket_path(std::path::Path::new(state_path));

    // Start the binary that replaces this one. It inherits the environment,
    // which is where the ports, the state file and the database path live.
    //
    // The path is resolved before it is run: a deploy replaces the file this
    // process was started from, and Linux then reports it with a ` (deleted)`
    // suffix that cannot be executed. The replacement is the new binary, which
    // is the one a reload wants anyway.
    let executable = litespeak_server::handover::replacement_executable(&std::env::current_exe()?)?;
    let mut command = std::process::Command::new(&executable);
    // The same arguments the operator used: `--config` selects the official
    // database and the positional argument the address.
    command
        .args(std::env::args().skip(1))
        .env("LITESPEAK_HANDOVER_SOCKET", &path);
    // `systemd` reads `EnvironmentFile=` only when the service starts; a
    // handover child inherits this process's environment. Re-read the file so
    // a value that changed since the last real start — the version after a hot
    // update, for one — reaches the new process too.
    if let Some(file) = std::env::var_os("LITESPEAK_ENV_FILE") {
        match litespeak_server::handover::read_env_file(std::path::Path::new(&file)) {
            Ok(values) => {
                for (key, value) in values {
                    command.env(key, value);
                }
            }
            Err(error) => log::warn!(
                "cannot read the environment file {}: {error}",
                file.to_string_lossy()
            ),
        }
    }
    let child = command.spawn()?;
    log::info!("started {} as pid {}", executable.display(), child.id());

    // The child is listening for the handover; connecting to it does not need
    // the socket yet. Doing this before the dispatcher stops means a child
    // that fails to start leaves this process serving instead of taking the
    // server down with it.
    let mut sender = litespeak_server::handover::Sender::connect(&path)?;

    // From here on the old process stops serving: the new one is the server.
    // The dispatcher must stop before the descriptor is passed on, because a
    // descriptor sent with `SCM_RIGHTS` is shared — both processes reading
    // would split the datagrams between them.
    stop.store(true, std::sync::atomic::Ordering::Release);

    // The socket travels as a file descriptor, and the state follows it.
    use std::os::fd::AsRawFd;
    sender.send(&handover, socket.as_raw_fd())?;
    log::info!("the handover is sent; the new process owns the socket");

    // Tell the service manager the new process is the one to watch, so the
    // service does not stop when this process exits.
    notify_main_pid(child.id());

    // The new process has the descriptor; this one is done. It must not wait
    // for the child — the child is the server now, and this process exits so
    // the ports it still holds are released.
    Ok(())
}

/// Tells a service manager that another process is the main one now.
///
/// systemd sets `NOTIFY_SOCKET` and watches it for `MAINPID=`. Without this a
/// handover would leave the service stopped: the manager sees its main process
/// exit and the child it never knew about running unmanaged.
#[cfg(unix)]
fn notify_main_pid(pid: u32) {
    notify_systemd(&format!("MAINPID={pid}"));
}

/// Writes one message to the service manager's notify socket.
///
/// A service under `Type=notify` sends `READY=1` once it is serving, so its
/// start completes; a handover sends `MAINPID=` so the manager watches the
/// process that actually serves. Both are plain text datagrams.
#[cfg(unix)]
fn notify_systemd(message: &str) {
    let Some(socket) = std::env::var_os("NOTIFY_SOCKET") else {
        return;
    };
    let socket = std::path::PathBuf::from(socket);
    match std::os::unix::net::UnixDatagram::unbound() {
        Ok(notifier) => {
            if let Err(error) = notifier.send_to(message.as_bytes(), &socket) {
                log::warn!("could not notify the service manager: {error}");
            }
        }
        Err(error) => log::warn!("could not open the notify socket: {error}"),
    }
}

/// A service manager that sends readiness notifications is a Unix idea; on
/// Windows there is nothing to tell.
#[cfg(not(unix))]
fn notify_systemd(_message: &str) {}

/// The voice-port rebind hook's shared type.
type VoiceBind = dyn Fn(u16) -> std::io::Result<u16> + Send + Sync;

/// Reads one UDP socket and spawns a session per peer.
#[allow(clippy::too_many_arguments)]
fn spawn_dispatch(
    socket: Arc<UdpSocket>,
    local: std::net::SocketAddr,
    files_dir: std::path::PathBuf,
    transfers: Arc<Transfers>,
    shutdown: Arc<std::sync::atomic::AtomicBool>,
    registry: Arc<Registry>,
    voice_bind: Option<Arc<VoiceBind>>,
    sessions: Arc<litespeak_server::sessions::Sessions>,
    handed_over: Arc<
        std::collections::HashMap<
            std::net::SocketAddr,
            litespeak_server::handover::SessionHandover,
        >,
    >,
) -> Arc<std::sync::atomic::AtomicBool> {
    // The stop flag, so a handover can stop this dispatcher. A dispatcher that
    // keeps reading the socket would take the datagrams the new process
    // needs: a descriptor passed with `SCM_RIGHTS` is shared, so whichever
    // process reads first gets the datagram.
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_flag = stop.clone();
    let accept_udp = socket.clone();
    tokio::spawn(async move {
        let stopper = litespeak_server::socket::FlagStop(stop_flag);
        let resumed = litespeak_server::socket::Resumed::new(handed_over.keys().copied());
        let _ = litespeak_server::socket::dispatch_until(
            socket,
            move |peer, incoming, finished| {
                spawn_session(
                    accept_udp.clone(),
                    local,
                    peer,
                    incoming,
                    finished,
                    files_dir.clone(),
                    transfers.clone(),
                    shutdown.clone(),
                    registry.clone(),
                    voice_bind.clone(),
                    sessions.clone(),
                    handed_over.get(&peer).cloned(),
                );
            },
            &stopper,
            &resumed,
        )
        .await;
    });
    stop
}

/// Serves one peer on the server it lands on.
#[allow(clippy::too_many_arguments)]
fn spawn_session(
    udp: Arc<UdpSocket>,
    local: std::net::SocketAddr,
    peer: std::net::SocketAddr,
    incoming: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
    finished: tokio::sync::watch::Sender<bool>,
    files_dir: std::path::PathBuf,
    transfers: Arc<Transfers>,
    shutdown: Arc<std::sync::atomic::AtomicBool>,
    registry: Arc<Registry>,
    voice_bind: Option<Arc<VoiceBind>>,
    sessions: Arc<litespeak_server::sessions::Sessions>,
    resumed: Option<litespeak_server::handover::SessionHandover>,
) {
    // A client lands on the first server that accepts joins; the query picks
    // with `use sid=`. The handshake carries no server id.
    let Some(server) = registry.first_running() else {
        return;
    };
    let server_id = server.id;
    let world = server.world.clone();
    let config = server.config(local.port());
    tokio::spawn(async move {
        let result = litespeak_server::session::serve_resumed(
            udp,
            peer,
            local,
            incoming,
            world,
            config,
            files_dir,
            transfers,
            Some(shutdown),
            Some(registry),
            server_id,
            voice_bind,
            resumed,
            sessions,
        )
        .await;
        // Tells the dispatcher this peer is free, so its next packet starts a
        // new session rather than joining a dead queue.
        let _ = finished.send(true);
        // The session logs its own end, with what each side last did; this
        // line is the same event without the detail, for a reader that only
        // looks for the error.
        if let Err(e) = result {
            log::info!("session for {peer} ended: {e}");
        }
    });
}

/// Writes the current world, logging rather than failing on a disk error.
///
/// A full disk must not take the server down: the connections in memory are
/// still serving, and losing the file is less bad than dropping everyone.
fn open_metrics_file(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
}

async fn metrics_loop(
    registry: Arc<Registry>,
    state_path: std::path::PathBuf,
    database: Option<std::path::PathBuf>,
    path: std::path::PathBuf,
    interval_secs: u64,
    max_bytes: u64,
    started: std::time::Instant,
) {
    use std::io::Write as _;

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut file = match open_metrics_file(&path) {
        Ok(file) => Some(file),
        Err(error) => {
            log::error!("cannot open metrics file {}: {error}", path.display());
            return;
        }
    };
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(interval_secs));
    loop {
        ticker.tick().await;
        if max_bytes > 0
            && file
                .as_ref()
                .and_then(|file| file.metadata().ok())
                .is_some_and(|metadata| metadata.len() >= max_bytes)
        {
            drop(file.take());
            let backup = std::path::PathBuf::from(format!("{}.1", path.display()));
            let _ = std::fs::remove_file(&backup);
            if let Err(error) = std::fs::rename(&path, &backup) {
                log::error!("cannot rotate metrics {}: {error}", path.display());
            }
            file = match open_metrics_file(&path) {
                Ok(file) => Some(file),
                Err(error) => {
                    log::error!("cannot reopen metrics {}: {error}", path.display());
                    return;
                }
            };
        }
        let process = litespeak_server::metrics::process_sample();
        let state_bytes = litespeak_server::metrics::file_size(&state_path);
        let db_bytes = database
            .as_ref()
            .and_then(|path| litespeak_server::metrics::file_size(path));
        let wal_bytes = database.as_ref().and_then(|path| {
            let wal = std::path::PathBuf::from(format!("{}-wal", path.display()));
            litespeak_server::metrics::file_size(&wal)
        });
        let servers: Vec<_> = registry
            .list()
            .iter()
            .map(|server| {
                let (name, clients, queries, channels, uploaded, downloaded) =
                    server.world.with_state(|state| {
                        (
                            state.name.clone(),
                            state
                                .clients
                                .values()
                                .filter(|client| client.client_type == 0)
                                .count() as u64,
                            state
                                .clients
                                .values()
                                .filter(|client| client.client_type != 0)
                                .count() as u64,
                            state.channels.len() as u64,
                            state.bytes_uploaded,
                            state.bytes_downloaded,
                        )
                    });
                serde_json::json!({
                    "id": server.id,
                    "name": name,
                    "uptime_s": server.uptime(),
                    "clients_online": clients,
                    "query_clients": queries,
                    "channels": channels,
                    "filetransfer_bytes_uploaded": uploaded,
                    "filetransfer_bytes_downloaded": downloaded,
                })
            })
            .collect();
        let line = serde_json::json!({
            "version": 1,
            "ts": time::OffsetDateTime::now_utc().unix_timestamp(),
            "instance_uptime_s": started.elapsed().as_secs(),
            "rss_kb": process.rss_kb,
            "fd": process.fd,
            "threads": process.threads,
            "state_bytes": state_bytes,
            "db_bytes": db_bytes,
            "wal_bytes": wal_bytes,
            "save_failures": SAVE_FAILURES.load(std::sync::atomic::Ordering::Acquire),
            "servers": servers,
        });
        match serde_json::to_string(&line) {
            Ok(text) => {
                if let Some(file) = file.as_mut()
                    && let Err(error) = writeln!(file, "{text}")
                {
                    log::error!("cannot write metrics {}: {error}", path.display());
                }
            }
            Err(error) => log::error!("cannot encode metrics: {error}"),
        }
    }
}

/// Consecutive save failures before the process stops rather than accepting
/// more edits it cannot persist.
static SAVE_FAILURES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn save(store: &Store, registry: &Registry, transfer_port: u16, voice_port: u16) {
    let servers = registry.snapshot_all();
    log::debug!("saving {} virtual server(s)", servers.len());
    // The file holds the first server in its original single-server shape, so a
    // build that only knows one server can still read it; the rest are kept
    // alongside in `virtual_servers`. That keeps an existing file readable by an
    // older binary instead of silently losing every channel.
    let Some((_, first)) = servers.first() else {
        return;
    };
    let mut stored = first.clone();
    stored.filetransfer_port = transfer_port;
    if voice_port > 0 {
        stored.settings.voice_port = voice_port;
    }
    stored.virtual_servers = servers
        .iter()
        .skip(1)
        .map(|(id, server)| litespeak_server::store::StoredServer {
            id: *id,
            server: server.clone(),
        })
        .collect();
    if let Err(e) = store.save(&stored) {
        let failures = SAVE_FAILURES.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1;
        log::error!(
            "failed to write {} ({failures} consecutive failure(s)): {e}",
            store.path().display()
        );
        if failures >= 3 {
            log::error!(
                "state cannot be persisted; stopping instead of accepting edits that would be lost"
            );
            std::process::exit(1);
        }
    } else {
        SAVE_FAILURES.store(0, std::sync::atomic::Ordering::Release);
    }
}
