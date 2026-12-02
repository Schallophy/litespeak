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

use litespeak_server::commands::ServerConfig;
use litespeak_server::store::{Store, Stored};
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

    let socket = Arc::new(UdpSocket::bind(&address).await?);
    let local = socket.local_addr()?;
    log::info!("listening on {local}");

    let config = ServerConfig {
        name: stored.name.clone(),
        welcome_message: stored.welcome_message.clone(),
        port: local.port(),
        max_clients: stored.max_clients,
        identity: stored.identity_key(),
    };
    let world = World::from_stored(&stored);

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

    let accept_udp = socket.clone();
    litespeak_server::socket::dispatch(socket, move |peer, incoming| {
        let udp = accept_udp.clone();
        let world = world.clone();
        let config = config.clone();
        tokio::spawn(async move {
            if let Err(e) =
                litespeak_server::session::serve(udp, peer, local, incoming, world, config).await
            {
                log::info!("session for {peer} ended: {e}");
            }
        });
    })
    .await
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
