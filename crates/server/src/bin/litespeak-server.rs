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

use litespeak_server::commands::{Dispatcher, ServerConfig};
use litespeak_server::query::{QueryAccount, QueryServer};
use litespeak_server::store::{Store, Stored};
use litespeak_server::transfer::Transfers;
use litespeak_server::world::World;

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
    let world = World::from_stored(&stored);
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
    log::info!(
        "file transfer on port {transfer_port}, files in {}",
        files_dir.display()
    );
    println!("litespeak-ft-port {transfer_port}");
    let transfer_table = transfers.clone();
    tokio::spawn(async move {
        if let Err(e) = litespeak_server::transfer::serve(transfer_listener, transfer_table).await {
            log::error!("file transfer listener stopped: {e}");
        }
    });

    let config = ServerConfig {
        name: stored.name.clone(),
        welcome_message: stored.welcome_message.clone(),
        port: local.port(),
        max_clients: stored.max_clients,
        identity: stored.identity_key(),
    };

    // Write once at startup so a first run leaves a file the next run reads.
    save(&store, &world, &stored);

    let save_store = store.clone();
    let save_world = world.clone();
    let save_template = stored.clone();
    tokio::spawn(async move {
        // Saving on every change would write the file on every mute toggle. A
        // short debounce keeps the file current without turning the disk into
        // the bottleneck.
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(5));
        loop {
            ticker.tick().await;
            save(&save_store, &save_world, &save_template);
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
    let query_dispatcher = Arc::new(Dispatcher::with_files(
        world.clone(),
        config.clone(),
        files_dir.clone(),
        transfers.clone(),
    ));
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
    let save_world = world.clone();
    let accept_udp = socket.clone();
    tokio::spawn(litespeak_server::socket::dispatch(
        socket,
        move |peer, incoming| {
            let udp = accept_udp.clone();
            let world = world.clone();
            let config = config.clone();
            let files_dir = files_dir.clone();
            let transfers = transfers.clone();
            let shutdown = accept_shutdown.clone();
            tokio::spawn(async move {
                if let Err(e) = litespeak_server::session::serve_with_files(
                    udp,
                    peer,
                    local,
                    incoming,
                    world,
                    config,
                    files_dir,
                    transfers,
                    Some(shutdown),
                )
                .await
                {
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
    save(&store, &save_world, &stored);
    Ok(())
}

/// Writes the current world, logging rather than failing on a disk error.
///
/// A full disk must not take the server down: the connections in memory are
/// still serving, and losing the file is less bad than dropping everyone.
fn save(store: &Store, world: &World, template: &Stored) {
    let stored = world.with_state(|state| state.to_stored(template));
    log::debug!(
        "saving {} channels, {} known clients",
        stored.channels.len(),
        stored.clients.len()
    );
    if let Err(e) = store.save(&stored) {
        log::error!("failed to write {}: {e}", store.path().display());
    }
}
