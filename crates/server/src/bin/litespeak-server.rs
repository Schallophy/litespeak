//! Runs a server until interrupted.
//!
//! Everything interesting is in the library; this is the wiring that turns it
//! into a process: bind the port, accept peers, log. It exists so the server can
//! be run against a real client, which is the only test that matters for a
//! protocol implementation.
//!
//! ```text
//! cargo run -p litespeak-server --bin litespeak-server -- 0.0.0.0:9987
//! ```

use std::sync::Arc;

use tokio::net::UdpSocket;

use litespeak_server::commands::ServerConfig;
use litespeak_server::world::World;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let address = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "0.0.0.0:9987".to_string());

    let socket = Arc::new(UdpSocket::bind(&address).await?);
    let local = socket.local_addr()?;
    log::info!("listening on {local}");

    let world = World::new();
    let config = ServerConfig {
        port: local.port(),
        ..ServerConfig::default()
    };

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
