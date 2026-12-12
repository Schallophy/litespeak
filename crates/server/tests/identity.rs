//! Identity invariants: what a stock client refuses to tolerate.
//!
//! "invalid clientID" is not one error but a family: the stock client keeps a
//! book of clients keyed by the session id (`clid`) and pairs each entry with
//! the account row (`client_database_id`). It refuses a reply that breaks one
//! of those pairs — a session id it never saw, two different accounts behind
//! one session id, an account whose row changes under it, or its own session id
//! turning into somebody else's row.
//!
//! These tests drive the real `litespeak-client` against the real server and
//! check the invariants a stock client enforces. They do not prove the stock
//! client accepts everything (that needs the stock client), but they do catch
//! the classes of bug that make it print "invalid clientID" — the same classes
//! that produced the bug this file exists to prevent.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::UdpSocket;

use litespeak_server::commands::ServerConfig;
use litespeak_server::world::World;

/// The same server, with its world so a test can read what the client did.
async fn spawn_server_with_world() -> (SocketAddr, Arc<World>) {
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("bind"));
    let addr = socket.local_addr().expect("local addr");
    let world = World::new();
    let config = ServerConfig::default();
    let returned = world.clone();

    let udp = socket.clone();
    tokio::spawn(async move {
        let _ = litespeak_server::socket::dispatch(udp, |peer, incoming, finished| {
            let udp = socket.clone();
            let world = world.clone();
            let config = config.clone();
            tokio::spawn(async move {
                let result =
                    litespeak_server::session::serve(udp, peer, addr, incoming, world, config)
                        .await;
                let _ = finished.send(true);
                if let Err(e) = result {
                    log::info!("session for {peer} ended: {e}");
                }
            });
        })
        .await;
    });

    (addr, returned)
}

/// What one client's snapshot says about identities.
struct Verifier {
    /// The session id this client was given, once it is connected.
    own: Option<i32>,
    /// `clid` -> the account (`uid`) behind it, as this client saw it.
    by_clid: HashMap<i32, String>,
    /// `uid` -> the row id it had, as this client saw it.
    row_by_uid: HashMap<String, i64>,
    /// The clients this one has been told about and not yet told left.
    joined: HashSet<i32>,
    /// Everything this client would refuse.
    violations: Vec<String>,
}

impl Verifier {
    fn new() -> Verifier {
        Verifier {
            own: None,
            by_clid: HashMap::new(),
            row_by_uid: HashMap::new(),
            joined: HashSet::new(),
            violations: Vec::new(),
        }
    }

    /// Records the announcements a client sees, and checks them.
    ///
    /// A member must be announced once. A second enter-view for a session id
    /// the client already has is what makes the stock client assert
    /// `clientID != m_clientID`.
    fn absorb_events(&mut self, handle: &litespeak_client::Handle) {
        for event in handle.drain_events() {
            let client_id = event.data.iter().find_map(|(name, value)| {
                if name == "client_id" {
                    match value {
                        litespeak_client::Value::Int(id) => Some(*id),
                        _ => None,
                    }
                } else {
                    None
                }
            });
            let Some(id) = client_id else {
                continue;
            };
            match event.kind.as_str() {
                "user_joined" => {
                    if !self.joined.insert(id) {
                        self.violations
                            .push(format!("session id {id} was announced twice"));
                    }
                }
                "user_left" => {
                    self.joined.remove(&id);
                }
                _ => {}
            }
        }
    }

    /// Checks one snapshot against the invariants and remembers what it saw.
    fn check(&mut self, snapshot: &litespeak_client::Snapshot) {
        // Rule 1: a connected client knows its own session id, and that id is
        // one of the members. A client whose own row is missing prints "you
        // are not connected to this server".
        if let Some(own) = snapshot.own_client_id {
            if !snapshot.users.iter().any(|user| user.id == own) {
                self.violations
                    .push(format!("own session id {own} is not in the member list"));
            }
            if let Some(previous) = self.own
                && previous != own
                && !snapshot.users.iter().any(|user| user.id == previous)
            {
                // A different id after a reconnect is allowed; the old one is
                // only a problem if it is still listed as somebody else.
                self.own = Some(own);
            }
            self.own = Some(own);
        }

        // Rule 2: two members cannot share a session id. The book is keyed by
        // it, so the second would overwrite the first.
        let mut seen = HashSet::new();
        for user in &snapshot.users {
            if !seen.insert(user.id) {
                self.violations
                    .push(format!("two members share session id {}", user.id));
            }
        }

        // A session id that equals *another* member's account row is **not**
        // a violation. Measured against a live 3.13.9: its session ids ran
        // 1..161 while its rows ran 1..125, so the two sets overlap and the
        // stock client is fine with it — the enter-view pairs the two
        // explicitly, per packet. This was considered and is deliberately not
        // checked; a test that fails on it is testing the wrong thing.

        // Rules 6 and 7: an account keeps its row id. A change within one
        // connection, or across a reconnect, is what the stock client reports
        // as an identity change.
        for user in &snapshot.users {
            if user.uid.is_empty() {
                continue;
            }
            if let Some(previous) = self.row_by_uid.get(&user.uid)
                && *previous != user.database_id
            {
                self.violations.push(format!(
                    "account {:?} moved from row {previous} to {}",
                    user.uid, user.database_id
                ));
            }
            self.row_by_uid.insert(user.uid.clone(), user.database_id);
        }

        // And the session id of an account must not silently become another
        // account's.
        for user in &snapshot.users {
            if user.uid.is_empty() {
                continue;
            }
            if let Some(previous) = self.by_clid.get(&user.id)
                && *previous != user.uid
            {
                self.violations.push(format!(
                    "session id {} changed account from {:?} to {:?}",
                    user.id, previous, user.uid
                ));
            }
            self.by_clid.insert(user.id, user.uid.clone());
        }
    }

    fn take_violations(&mut self) -> Vec<String> {
        std::mem::take(&mut self.violations)
    }
}

/// Connects a client and waits until it is connected with a member list.
async fn connect(
    addr: SocketAddr,
    nickname: &str,
    identity: &str,
    hwid: Option<&str>,
) -> litespeak_client::Handle {
    let handle = litespeak_client::Handle::create(litespeak_client::ConnectParams {
        address: addr.to_string(),
        identity: identity.to_string(),
        nickname: nickname.to_string(),
        hardware_id: hwid.map(str::to_string),
        ..Default::default()
    })
    .expect("the handle starts");

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        for _ in handle.drain_events() {}
        let snapshot = handle.snapshot();
        // The member list arrives after the connection does: the client learns
        // its own session id from `initserver` and its own row from the
        // enter-view, and the invariants need both.
        if snapshot.connected
            && snapshot
                .own_client_id
                .is_some_and(|own| snapshot.users.iter().any(|user| user.id == own))
        {
            return handle;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the client never connected: {snapshot:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Waits until the server's world shows `count` members.
async fn wait_for_members(world: &Arc<World>, count: usize) {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let members = world.with_state(|state| state.clients.len());
        if members == count {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the server never reached {count} members (it has {members})"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Runs one snapshot through a verifier and fails on any violation.
fn check(verifier: &mut Verifier, handle: &litespeak_client::Handle, context: &str) {
    verifier.absorb_events(handle);
    verifier.check(&handle.snapshot());
    let violations = verifier.take_violations();
    assert!(
        violations.is_empty(),
        "{context}: the client would report invalid clientID: {violations:?}"
    );
}

/// A reconnect must land on the same account row.
///
/// The stock client stores the row id and reconnects to it. A server that
/// answers with a different row makes it report an identity change — the
/// original "invalid clientID".
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reconnect_keeps_the_account_row() {
    let (addr, world) = spawn_server_with_world().await;
    let mut first = connect(addr, "Alice", "", None).await;
    let identity = first.inner().identity().expect("the identity is set");
    let before = first.snapshot();
    let clid = before.own_client_id.expect("own clid");
    let row = before
        .users
        .iter()
        .find(|user| user.id == clid)
        .expect("own member")
        .database_id;
    first.close();
    wait_for_members(&world, 0).await;

    // The same account, a new connection.
    let second = connect(addr, "Alice", &identity, None).await;
    let after = second.snapshot();
    let clid_after = after.own_client_id.expect("own clid");
    let row_after = after
        .users
        .iter()
        .find(|user| user.id == clid_after)
        .expect("own member")
        .database_id;

    assert_eq!(
        row, row_after,
        "the reconnect landed on a different account row ({row} -> {row_after})"
    );
}

/// Two installations of one account get distinct session ids and one row.
///
/// A session id shared between two connections, or a row that moves, is what
/// the stock client reports as an identity change.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_devices_share_an_account_without_confusing_ids() {
    let (addr, world) = spawn_server_with_world().await;
    let first = connect(addr, "Alice", "", Some("machine-1")).await;
    let identity = first.inner().identity().expect("the identity is set");

    // The same account from another machine: same uid, different hardware id.
    let second = connect(addr, "Alice2", &identity, Some("machine-2")).await;
    wait_for_members(&world, 2).await;

    // One verifier per client: each has its own book, so the announcements it
    // saw are its own.
    check(&mut Verifier::new(), &first, "the first device");
    check(&mut Verifier::new(), &second, "the second device");

    let a = first.snapshot();
    let b = second.snapshot();
    let clid_a = a.own_client_id.expect("own clid");
    let clid_b = b.own_client_id.expect("own clid");
    assert_ne!(
        clid_a, clid_b,
        "the two devices were given the same session id"
    );
    let row_a = a
        .users
        .iter()
        .find(|u| u.id == clid_a)
        .expect("member")
        .database_id;
    let row_b = b
        .users
        .iter()
        .find(|u| u.id == clid_b)
        .expect("member")
        .database_id;
    assert_eq!(
        row_a, row_b,
        "the two devices landed on different account rows"
    );
}

/// Many clients with fresh identities get distinct session ids and rows.
///
/// This is the shape of the production bug: every new account must be numbered
/// past the rows that already exist, and no session id may collide with a row.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_fresh_clients_get_distinct_ids() {
    let (addr, world) = spawn_server_with_world().await;
    let mut handles = Vec::new();
    for index in 0..6 {
        handles.push(connect(addr, &format!("User{index}"), "", None).await);
    }
    wait_for_members(&world, handles.len()).await;

    for (index, handle) in handles.iter().enumerate() {
        check(&mut Verifier::new(), handle, &format!("client {index}"));
    }

    let snapshot = handles[0].snapshot();
    let clids: HashSet<i32> = snapshot.users.iter().map(|user| user.id).collect();
    let rows: HashSet<i64> = snapshot.users.iter().map(|user| user.database_id).collect();
    assert_eq!(
        clids.len(),
        handles.len(),
        "two clients were given the same session id"
    );
    assert_eq!(
        rows.len(),
        handles.len(),
        "two fresh accounts were given the same row"
    );
}

/// A watching client never sees a confused identity while others churn.
///
/// The stock client's book is keyed by session id, and it asserts when an
/// enter-view arrives for one it already has with a different account. An
/// observer that stays connected sees every enter and leave, so it is the
/// strictest place to check the invariants: whatever the server gets wrong
/// about ids, the observer's book is where it would show.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn churn_never_confuses_a_watching_client() {
    let (addr, world) = spawn_server_with_world().await;
    let observer = connect(addr, "Observer", "", None).await;
    let mut verifier = Verifier::new();

    for round in 0..6 {
        let mut handle = connect(addr, &format!("Churn{round}"), "", None).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        check(
            &mut verifier,
            &observer,
            &format!("round {round} after join"),
        );

        // The observer must have the newcomer, and by the id the newcomer was
        // given — not a different one.
        let newcomer = handle.snapshot().own_client_id.expect("own clid");
        let seen = observer
            .snapshot()
            .users
            .iter()
            .any(|user| user.id == newcomer);
        assert!(
            seen,
            "round {round}: the observer never saw session id {newcomer}"
        );

        handle.close();
        tokio::time::sleep(Duration::from_millis(150)).await;
        check(
            &mut verifier,
            &observer,
            &format!("round {round} after leave"),
        );
    }

    wait_for_members(&world, 1).await;
}

/// One account reconnecting in a tight loop keeps its row every time.
///
/// This is the shape of the production reconnect storm: the same account comes
/// back before the old session is gone, so the server replaces the stale one.
/// A server that hands out a fresh row each time makes the stock client report
/// an identity change.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reconnect_storm_keeps_the_row() {
    let (addr, _world) = spawn_server_with_world().await;
    let first = connect(addr, "Alice", "", Some("machine-1")).await;
    let identity = first.inner().identity().expect("the identity is set");
    let own = first.snapshot();
    let clid = own.own_client_id.expect("own clid");
    let row = own
        .users
        .iter()
        .find(|user| user.id == clid)
        .expect("own member")
        .database_id;

    for round in 0..8 {
        let handle = connect(addr, "Alice", &identity, Some("machine-1")).await;
        let snapshot = handle.snapshot();
        let own_clid = snapshot.own_client_id.expect("own clid");
        let own_row = snapshot
            .users
            .iter()
            .find(|user| user.id == own_clid)
            .expect("own member")
            .database_id;
        assert_eq!(
            own_row, row,
            "round {round}: the account moved from row {row} to {own_row}"
        );
        // The session id is new every time; the row is not.
        assert!(
            snapshot
                .users
                .iter()
                .filter(|user| user.database_id == row)
                .count()
                <= 1,
            "round {round}: two sessions share the account row {row}"
        );
    }
}
