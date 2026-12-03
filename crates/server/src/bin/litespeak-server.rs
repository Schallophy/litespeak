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
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let address = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "0.0.0.0:9987".to_string());

    let state_path = std::env::var("LITESPEAK_SERVER_STATE")
        .unwrap_or_else(|_| "litespeak-server.json".to_string());
    let store = Arc::new(Store::new(&state_path));

    // A corrupt file is an error, not a reason to start fresh: starting fresh
    // would silently delete every channel the operator built.
    let stored = store.load()?.unwrap_or_else(|| {
        log::info!("no state at {state_path}; starting a new server");
        Stored::fresh(0)
    });
    log::info!(
        "loaded `{}` ({} channels, {} known clients)",
        stored.name,
        stored.channels.len(),
        stored.clients.len()
    );

    // The bootstrap key. A server whose administrator identity is gone — a
    // fresh install, or a restored backup — has no way to be administered: the
    // "first client becomes admin" rule only fires once, and the client database
    // remembers who that was. A real server prints a privilege key on first
    // start for exactly this; so does this one, and it is single-use.
    // The registry owns every virtual server. The one read from the file is the
    // first; `servercreate` adds more at runtime.
    let registry = Registry::from_stored(&stored);
    let world = registry
        .default_server()
        .expect("a registry starts with one server")
        .world
        .clone();
    let bootstrap = world.with_state(|state| {
        if state.has_admin() || state.tokens.iter().any(|t| t.group == 9) {
            None
        } else {
            Some(state.issue_token(9, "serveradmin bootstrap"))
        }
    });
    if let Some(token) = &bootstrap {
        println!("litespeak-admin-token {token}");
        log::info!("no Server Admin exists; printed a one-use bootstrap key");
    }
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
        .unwrap_or(30033);
    let files_dir = std::env::var("LITESPEAK_FILES_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::path::PathBuf::from("files"));
    let transfer_listener = tokio::net::TcpListener::bind(("0.0.0.0", transfer_port)).await?;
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

    // Write once at startup so a first run leaves a file the next run reads.
    save(&store, &registry);

    let save_store = store.clone();
    let save_registry = registry.clone();
    tokio::spawn(async move {
        // Saving on every change would write the file on every mute toggle. A
        // short debounce keeps the file current without turning the disk into
        // the bottleneck.
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(5));
        loop {
            ticker.tick().await;
            save(&save_store, &save_registry);
        }
    });

    // ServerQuery on its own port. The password comes from the environment;
    // with none set, login is disabled rather than open, so a default install
    // does not expose an unauthenticated administrative port.
    let query_port: u16 = std::env::var("LITESPEAK_QUERY_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(10011);
    let query_account = QueryAccount {
        name: std::env::var("LITESPEAK_QUERY_USER")
            .unwrap_or_else(|_| QueryAccount::default().name),
        password: std::env::var("LITESPEAK_QUERY_PASSWORD").unwrap_or_default(),
    };
    if query_account.password.is_empty() {
        log::info!("ServerQuery on port {query_port}; login disabled (set LITESPEAK_QUERY_PASSWORD to enable)");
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
    let query = QueryServer {
        dispatcher: query_dispatcher,
        account: Arc::new(query_account),
    };
    let query_address: std::net::SocketAddr = format!("0.0.0.0:{query_port}")
        .parse()
        .expect("query address");
    match query.run_on(query_address).await {
        Ok(port) => println!("litespeak-query-port {port}"),
        Err(e) => log::error!("ServerQuery listener stopped: {e}"),
    }

    // `serverprocessstop` raises this flag; the process saves and exits. A
    // dispatcher cannot end the process it runs inside, so it asks here.
    let shutdown = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let accept_shutdown = shutdown.clone();
    let accept_registry = registry.clone();
    let accept_udp = socket.clone();
    tokio::spawn(litespeak_server::socket::dispatch(
        socket,
        move |peer, incoming, finished| {
            let udp = accept_udp.clone();
            let files_dir = files_dir.clone();
            let transfers = transfers.clone();
            let shutdown = accept_shutdown.clone();
            let registry = accept_registry.clone();
            // A client lands on the first server that accepts joins. The
            // handshake carries no server id, so the instance chooses; the query
            // picks with `use sid=`.
            let Some(server) = registry.first_running() else {
                return;
            };
            let server_id = server.id;
            let world = server.world.clone();
            // The session's `initserver`, `whoami` and `clientdbinfo` describe
            // the server the client landed on. Its config comes from that
            // server's live world, not the process-wide one, or a client on the
            // second virtual server would be told it joined the first.
            let config = server.config(local.port());
            tokio::spawn(async move {
                let result = litespeak_server::session::serve_with_files(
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
                )
                .await;
                // Tells the dispatcher this peer is free, so its next packet
                // starts a new session rather than joining a dead queue.
                let _ = finished.send(true);
                if let Err(e) = result {
                    log::info!("session for {peer} ended: {e}");
                }
            });
        },
    ));

    // Wait for the stop request, then save and exit.
    while !shutdown.load(std::sync::atomic::Ordering::Acquire) {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    log::info!("serverprocessstop received; saving and shutting down");
    save(&store, &registry);
    Ok(())
}

/// Writes the current world, logging rather than failing on a disk error.
///
/// A full disk must not take the server down: the connections in memory are
/// still serving, and losing the file is less bad than dropping everyone.
fn save(store: &Store, registry: &Registry) {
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
    stored.virtual_servers = servers
        .iter()
        .skip(1)
        .map(|(id, server)| litespeak_server::store::StoredServer {
            id: *id,
            server: server.clone(),
        })
        .collect();
    if let Err(e) = store.save(&stored) {
        log::error!("failed to write {}: {e}", store.path().display());
    }
}
