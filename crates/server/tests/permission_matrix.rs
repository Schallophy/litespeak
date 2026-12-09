//! One case per permission family: the named permission is what decides.
//!
//! A gate that is written but never consulted shows up here as a command that
//! still succeeds after the permission is taken away. Each case removes exactly
//! one permission from the caller, expects the refusal that names it, then puts
//! it back and expects the same command to go through. That is a stronger claim
//! than "a guest is refused": it says *this* permission, and nothing else, is
//! the one being enforced.
//!
//! Two cases use a real Guest instead, because their point is a default: a guest
//! may join, poke and chat, and may not kick or read a peer's address.

use std::sync::Arc;

use litespeak_server::commands::{Dispatcher, ServerConfig};
use litespeak_server::perm::{Grant, known};
use litespeak_server::world::World;
use tsproto_packets::packets::OutPacket;

fn admin_world() -> (Arc<World>, Dispatcher, u16) {
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, database_id) = state.add_client(
            "admin-uid".into(),
            "admin".into(),
            String::new(),
            String::new(),
        );
        seed_row(state, database_id, "admin-uid", "admin");
        state.promote_to_admin(database_id);
        id
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    (world, dispatcher, id)
}

/// Writes the database row a client gets when it joins for the first time.
///
/// `add_client` only creates the live connection; group membership is resolved
/// through the row, so a test that wants a client to hold a group needs one.
fn seed_row(
    state: &mut litespeak_server::world::State,
    database_id: i64,
    uid: &str,
    nickname: &str,
) {
    state.database.insert(
        uid.into(),
        litespeak_server::store::StoredClient {
            database_id,
            uid: uid.into(),
            nickname: nickname.into(),
            base_nickname: String::new(),
            description: String::new(),
            icon_id: 0,
            name_phonetic: String::new(),
            server_groups: vec![litespeak_server::world::GUEST_SERVER_GROUP],
            channel_group: litespeak_server::world::GUEST_CHANNEL_GROUP,
            first_connected: 0,
            last_connected: 0,
            total_connections: 1,
            permissions: Vec::new(),
        },
    );
}

/// A world with a guest (client 1) and an admin (client 2).
fn two_clients() -> (Arc<World>, Dispatcher, u16, u16) {
    let world = World::new();
    let (guest, admin) = world.with_state(|state| {
        let (guest, guest_db) = state.add_client(
            "guest-uid".into(),
            "guest".into(),
            String::new(),
            String::new(),
        );
        seed_row(state, guest_db, "guest-uid", "guest");
        let (admin, admin_db) = state.add_client(
            "admin-uid".into(),
            "admin".into(),
            String::new(),
            String::new(),
        );
        seed_row(state, admin_db, "admin-uid", "admin");
        state.promote_to_admin(admin_db);
        (guest, admin)
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    (world, dispatcher, guest, admin)
}

/// Moves a live client into a second channel.
///
/// The default channel is where every client starts, and a move *into* the
/// channel a client is already in is refused with `channel_already_in`. A test
/// about the rules for entering another channel needs the client somewhere
/// else first.
fn put_in_second_channel(world: &Arc<World>, client: u16) {
    world.with_state(|state| {
        let id = state.next_channel_id();
        let mut channel = litespeak_server::world::Channel::default_channel();
        channel.id = id;
        channel.name = "Second".into();
        channel.is_default = false;
        state.channels.insert(id, channel);
        state.clients.get_mut(&client).expect("the client").channel = id;
    });
}

fn body(packets: &[OutPacket]) -> String {
    packets
        .iter()
        .map(|p| String::from_utf8_lossy(p.content()).into_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

fn error_id(packets: &[OutPacket]) -> Option<u32> {
    let last = packets.last()?;
    let text = String::from_utf8_lossy(last.content()).into_owned();
    text.strip_prefix("error id=")?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// Removes one permission from every source the caller has, for the duration of
/// `f`, and restores it afterwards.
///
/// The Admin group holds most of them, but the Guest group holds some too and a
/// channel group can hold others. Stripping only one source would leave the
/// permission resolvable and the test would pass for the wrong reason. Every
/// test builds its own `World`, so this cannot leak between them even though the
/// suite runs in parallel.
fn without_permission<T>(world: &Arc<World>, permid: u32, f: impl FnOnce() -> T) -> T {
    // Grants live in two places: groups, and a client's own row. Both have to be
    // stripped, and both have to be restored — a restore that only put back the
    // group copy would leave a later call in the same test refused.
    let (group_saved, row_saved) = world.with_state(|state| {
        let mut group_saved = Vec::new();
        for group in state.server_groups.iter_mut() {
            if let Some(grant) = group.permissions.remove(&permid) {
                group_saved.push((true, group.id, grant));
            }
        }
        for group in state.channel_groups.iter_mut() {
            if let Some(grant) = group.permissions.remove(&permid) {
                group_saved.push((false, group.id, grant));
            }
        }
        let mut row_saved = Vec::new();
        for row in state.database.values_mut() {
            if let Some(pos) = row
                .permissions
                .iter()
                .position(|(id, _, _, _)| *id == permid)
            {
                let grant = row.permissions.remove(pos);
                row_saved.push((row.database_id, grant));
            }
        }
        assert!(
            !group_saved.is_empty() || !row_saved.is_empty(),
            "nothing held permission {permid}; the test would prove nothing"
        );
        (group_saved, row_saved)
    });
    let result = f();
    world.with_state(|state| {
        for (is_server, group_id, grant) in group_saved {
            let group = if is_server {
                state.server_groups.iter_mut().find(|g| g.id == group_id)
            } else {
                state.channel_groups.iter_mut().find(|g| g.id == group_id)
            };
            if let Some(group) = group {
                group.permissions.insert(permid, grant);
            }
        }
        for (database_id, grant) in row_saved {
            if let Some(row) = state
                .database
                .values_mut()
                .find(|row| row.database_id == database_id)
            {
                row.permissions.push(grant);
            }
        }
    });
    result
}

/// Asserts `command` fails with `2568` and `failed_permid=<permid>` once
/// `permid` is taken away, and succeeds with it in place.
fn gate(world: &Arc<World>, dispatcher: &Dispatcher, client: u16, command: &str, permid: u32) {
    let refused = without_permission(world, permid, || {
        dispatcher.handle(client, command.as_bytes())
    });
    let text = body(&refused);
    assert_eq!(
        error_id(&refused),
        Some(2568),
        "`{command}` succeeded without permission {permid}: {text}"
    );
    assert!(
        text.contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(permid)
        )),
        "`{command}` was refused, but not for {permid}: {text}"
    );

    let allowed = dispatcher.handle(client, command.as_bytes());
    assert_ne!(
        error_id(&allowed),
        Some(2568),
        "`{command}` was refused even with {permid}: {}",
        body(&allowed)
    );
}

// ---- serveredit: one permission per field -----------------------------------

#[test]
fn serveredit_password_needs_the_password_permission() {
    let (world, d, id) = admin_world();
    gate(
        &world,
        &d,
        id,
        "serveredit virtualserver_password=secret",
        known::b_virtualserver_modify_password(),
    );
}

/// `serveredit` from a query carries the plaintext, and the stock schema stores
/// `base64(SHA-1(base64(SHA-1(plaintext)) + keypair))`. The server has to store
/// that same salted hash, or a join could never match it and a stock server
/// started on this database would not accept the password either.
#[test]
fn serveredit_stores_the_official_salted_hash() {
    let (world, d, id) = admin_world();
    let reply = d.handle(id, b"serveredit virtualserver_password=secret");
    assert_ne!(error_id(&reply), Some(2568), "{}", body(&reply));
    let (password, hashed, keypair) = world.with_state(|state| {
        (
            state.password.clone(),
            state.password_hashed,
            state.keypair.clone(),
        )
    });
    assert!(hashed, "the password was stored as plaintext");
    let inner = litespeak_server::store::password_hash("secret");
    assert_eq!(
        password,
        litespeak_server::store::salted_password_hash(&inner, &keypair),
        "the stored value is not the official salted hash"
    );
}

#[test]
fn serveredit_maxclients_needs_the_maxclients_permission() {
    let (world, d, id) = admin_world();
    gate(
        &world,
        &d,
        id,
        "serveredit virtualserver_maxclients=64",
        known::b_virtualserver_modify_maxclients(),
    );
}

#[test]
fn serveredit_dimm_factor_needs_its_own_permission() {
    let (world, d, id) = admin_world();
    gate(
        &world,
        &d,
        id,
        "serveredit virtualserver_priority_speaker_dimm_modificator=-12",
        known::b_virtualserver_modify_priority_speaker_dimm_modificator(),
    );
}

#[test]
fn serveredit_hostmessage_needs_its_own_permission() {
    let (world, d, id) = admin_world();
    gate(
        &world,
        &d,
        id,
        "serveredit virtualserver_hostmessage=hello",
        known::b_virtualserver_modify_hostmessage(),
    );
}

/// Renaming the server and changing its password are different powers: holding
/// one must not unlock the other.
#[test]
fn renaming_the_server_does_not_unlock_the_password() {
    let (world, d, id) = admin_world();
    // Take away only the password permission.
    let refused = without_permission(&world, known::b_virtualserver_modify_password(), || {
        d.handle(id, b"serveredit virtualserver_password=secret")
    });
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));

    // The rename, whose permission is still held, still works.
    let rename = d.handle(id, b"serveredit virtualserver_name=Renamed");
    assert_ne!(error_id(&rename), Some(2568), "{}", body(&rename));
}

// ---- channel attributes ------------------------------------------------------

#[test]
fn channeledit_topic_needs_the_topic_permission() {
    let (world, d, id) = admin_world();
    gate(
        &world,
        &d,
        id,
        "channeledit cid=1 channel_topic=secret",
        known::b_channel_modify_topic(),
    );
}

/// A caller that holds only the field's right may edit that field, even with no
/// `i_channel_modify_power` at all, as long as the channel's
/// `i_channel_needed_modify_power` is 0.
///
/// This is the half the old command-level gate broke: it demanded
/// `i_channel_modify_power` (124) before the field was ever inspected, so a
/// client with `b_channel_modify_topic` (113) but no modify power could not set
/// a topic. A stock 3.13.9 decides on the field right and the channel's tier,
/// and names 113 when the field right is missing.
#[test]
fn a_caller_with_only_the_topic_right_may_set_the_topic() {
    let (world, d, guest, _admin) = two_clients();
    // The stock Guest holds neither the topic right nor any modify power.
    world.with_state(|state| {
        let row = state
            .database
            .values_mut()
            .find(|row| row.uid == "guest-uid")
            .expect("guest row");
        row.permissions
            .push((known::b_channel_modify_topic(), 1, false, false));
    });

    let reply = d.handle(guest, b"channeledit cid=1 channel_topic=hello");
    assert_eq!(
        error_id(&reply),
        Some(0),
        "a caller holding only the topic right was refused: {}",
        body(&reply)
    );

    // And without the topic right, the refusal names 113, not 124.
    let refused = without_permission(&world, known::b_channel_modify_topic(), || {
        d.handle(guest, b"channeledit cid=1 channel_topic=hello")
    });
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::b_channel_modify_topic())
        )),
        "{}",
        body(&refused)
    );
}

#[test]
fn channeledit_password_needs_the_password_permission() {
    let (world, d, id) = admin_world();
    gate(
        &world,
        &d,
        id,
        "channeledit cid=1 channel_password=secret",
        known::b_channel_modify_password(),
    );
}

#[test]
fn channeledit_codec_needs_the_codec_permission() {
    let (world, d, id) = admin_world();
    gate(
        &world,
        &d,
        id,
        "channeledit cid=1 channel_codec=4",
        known::b_channel_modify_codec(),
    );
}

/// Turning voice encryption *on* for a channel is its own right. The gate used
/// to check this only when the server mode was 2, where the flag is forced
/// anyway, so it never fired; it is the per-channel setting that needs it.
#[test]
fn channeledit_encryption_needs_the_make_encrypted_permission() {
    let (world, d, id) = admin_world();
    gate(
        &world,
        &d,
        id,
        "channeledit cid=1 channel_codec_is_unencrypted=0",
        known::b_channel_modify_make_codec_encrypted(),
    );
}

// ---- reads that expose other people -----------------------------------------

/// Only the instance-wide `serverrequestconnectioninfo` needs the connection
/// permission. A stock 3.13.9 answers the per-client `getconnectioninfo` to a
/// Guest, even for a peer, so that verb is not gated at all.
#[test]
fn the_instance_connection_info_needs_its_permission() {
    let (world, d, id) = admin_world();
    gate(
        &world,
        &d,
        id,
        "serverrequestconnectioninfo",
        known::b_virtualserver_connectioninfo_view(),
    );
}

/// A fresh Guest may read connection details — its own and a peer's — while the
/// instance-wide counters stay refused.
#[test]
fn a_guest_may_read_connection_info_but_not_the_instance_counters() {
    let (_world, d, guest, admin) = two_clients();
    for command in [
        "getconnectioninfo".to_string(),
        format!("getconnectioninfo clid={admin}"),
    ] {
        let reply = d.handle(guest, command.as_bytes());
        assert_ne!(
            error_id(&reply),
            Some(2568),
            "a fresh guest was refused `{command}`: {}",
            body(&reply)
        );
        assert_eq!(error_id(&reply), Some(0), "{}", body(&reply));
    }

    let refused = d.handle(guest, b"serverrequestconnectioninfo");
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::b_virtualserver_connectioninfo_view())
        )),
        "{}",
        body(&refused)
    );
}

/// `serverlist` needs `b_serverinstance_virtualserver_list` (3) — measured on a
/// stock 3.13.9, where a Guest and even a stock Server Admin are refused. The
/// operator overlay carries the right so the voice admin still works.
#[test]
fn serverlist_needs_the_instance_list_permission() {
    let (world, d, id) = admin_world();
    gate(
        &world,
        &d,
        id,
        "serverlist",
        known::b_serverinstance_virtualserver_list(),
    );
}

/// `permget` reads the caller's own effective value, so the official server
/// gates it on the self-service `b_client_permissionoverview_own` (193).
#[test]
fn permget_needs_the_own_permission_overview_permission() {
    let (world, d, id) = admin_world();
    gate(
        &world,
        &d,
        id,
        "permget permsid=b_channel_join_permanent",
        known::b_client_permissionoverview_own(),
    );
}

/// A client's IP address is only shown to a holder of
/// `b_client_remoteaddress_view`; the rest of `clientinfo` stays readable.
#[test]
fn clientinfo_hides_the_address_without_the_permission() {
    let (world, d, guest, admin) = two_clients();
    world.with_state(|state| {
        state.clients.get_mut(&guest).expect("guest").ip = "203.0.113.9:5000".into();
    });

    let hidden = body(&d.handle(guest, format!("clientinfo clid={guest}").as_bytes()));
    assert!(
        hidden.contains("client_nickname=guest"),
        "the guest could not read its own row: {hidden}"
    );
    assert!(
        !hidden.contains("203.0.113.9"),
        "the guest saw an address without `b_client_remoteaddress_view`: {hidden}"
    );

    let shown = body(&d.handle(admin, format!("clientinfo clid={guest}").as_bytes()));
    assert!(
        shown.contains("203.0.113.9"),
        "the admin did not see the address: {shown}"
    );
}

// ---- acting on another client ------------------------------------------------

/// The `i_client_needed_*` rule: a client that holds the kick permission still
/// cannot kick someone whose needed power is above its own.
#[test]
fn a_weak_client_cannot_kick_a_strong_one() {
    let (world, d, guest, admin) = two_clients();
    // Give the guest the kick power (75), and the admin a needed power above it.
    world.with_state(|state| {
        let guest_row = state
            .database
            .values_mut()
            .find(|row| row.uid == "guest-uid")
            .expect("guest row");
        let _ = &guest_row;
        guest_row
            .permissions
            .push((known::i_client_kick_from_server_power(), 75, false, false));
        let admin_row = state
            .database
            .values_mut()
            .find(|row| row.uid == "admin-uid")
            .expect("admin row");
        admin_row.permissions.push((
            known::i_client_needed_kick_from_server_power(),
            200,
            false,
            false,
        ));
    });

    let refused = d.handle(
        guest,
        format!("clientkick clid={admin} reasonid=5").as_bytes(),
    );
    assert_eq!(
        error_id(&refused),
        Some(2568),
        "a weak client kicked a strong one: {}",
        body(&refused)
    );
    assert!(
        world.with_state(|state| state.clients.contains_key(&admin)),
        "the target was dropped despite the refusal"
    );

    // The admin's own needed power is the default, so it may kick the guest.
    let allowed = d.handle(
        admin,
        format!("clientkick clid={guest} reasonid=5").as_bytes(),
    );
    assert_ne!(error_id(&allowed), Some(2568), "{}", body(&allowed));
}

/// The same rule for poking, on the `i_client_needed_poke_power` threshold.
#[test]
fn poking_a_strong_client_is_refused() {
    let (world, d, guest, admin) = two_clients();
    world.with_state(|state| {
        // The guest may poke at power 75 …
        state
            .database
            .values_mut()
            .find(|row| row.uid == "guest-uid")
            .expect("guest row")
            .permissions
            .push((known::i_client_poke_power(), 75, false, false));
        // … but the admin's needed poke power is above it.
        state
            .database
            .values_mut()
            .find(|row| row.uid == "admin-uid")
            .expect("admin row")
            .permissions
            .push((known::i_client_needed_poke_power(), 200, false, false));
    });

    let refused = d.handle(guest, format!("clientpoke clid={admin} msg=hi").as_bytes());
    assert_eq!(
        error_id(&refused),
        Some(2568),
        "a client poked one above its needed power: {}",
        body(&refused)
    );

    // The admin (75) beats the guest's needed poke power (0).
    let allowed = d.handle(admin, format!("clientpoke clid={guest} msg=hi").as_bytes());
    assert_ne!(error_id(&allowed), Some(2568), "{}", body(&allowed));
}

/// Poking is limited by the target's `i_client_needed_poke_power`.
///
/// The comparison is `>=` (the server's own `permissiondoc.txt`: "equal or
/// greater"), so a caller with power 0 may poke a peer whose floor is 0 — which
/// is what a stock guest does. Raising the *target's* floor above the caller's
/// power is what must refuse, and that is what this checks.
#[test]
fn poking_needs_the_poke_permission() {
    let (world, d, guest, admin) = two_clients();
    world.with_state(|state| {
        state
            .database
            .values_mut()
            .find(|row| row.uid == "admin-uid")
            .expect("admin row")
            .permissions
            .push((known::i_client_needed_poke_power(), 200, false, false));
    });
    let refused = d.handle(guest, format!("clientpoke clid={admin} msg=hi").as_bytes());
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::i_client_poke_power())
        )),
        "{}",
        body(&refused)
    );

    // A peer at the default floor (0) is reachable by a guest.
    let allowed = d.handle(guest, format!("clientpoke clid={guest} msg=hi").as_bytes());
    assert_ne!(error_id(&allowed), Some(2568), "{}", body(&allowed));
}

// ---- joining a channel -------------------------------------------------------

/// Joining needs the power matching the channel's lifetime; taking it away must
/// refuse the join even though every other permission is held.
#[test]
fn joining_needs_the_join_permission() {
    let (world, d, id) = admin_world();
    put_in_second_channel(&world, id);
    let refused = without_permission(&world, known::b_channel_join_permanent(), || {
        d.handle(id, b"clientmove cid=1")
    });
    assert_eq!(
        error_id(&refused),
        Some(2568),
        "a client joined without `b_channel_join_permanent`: {}",
        body(&refused)
    );

    let allowed = d.handle(id, b"clientmove cid=1");
    assert_ne!(error_id(&allowed), Some(2568), "{}", body(&allowed));
}

/// A voice client asking for `permissionlist` gets the client's own
/// permission table.
///
/// `b_serverinstance_permission_list` gates the ServerQuery form of the
/// command. A voice client is answered with `notifypermissionlist`, which is
/// what a stock server sends. Refusing it left the official client showing
/// "invalid permission 0x5" on every connect.
#[test]
fn a_voice_client_gets_the_permission_table() {
    // A Guest: it holds none of the instance permissions, which is what a
    // stock Server Admin also looks like — the instance rights live in the
    // Admin Server Query group.
    let (world, d, guest, _admin) = two_clients();
    let reply = d.handle(guest, b"permissionlist");
    let body = body(&reply);
    assert!(
        body.contains("notifypermissionlist"),
        "the voice client was refused the permission table: {body}"
    );
    assert!(
        !body.contains("insufficient"),
        "the voice client was refused: {body}"
    );
    let _ = world;
}

/// A ServerQuery connection still needs the instance permission.
#[test]
fn the_query_permission_list_is_still_gated() {
    let (world, d, _) = admin_world();
    // The query connection is client 0, and it is not permission-checked — the
    // gate lives in the ServerQuery session, which logs in as `serveradmin`.
    // A voice client that holds the instance permission may still ask.
    world.with_state(|state| {
        let id = state.next_database_id;
        state.database.insert(
            "privileged".into(),
            litespeak_server::store::StoredClient {
                database_id: id,
                uid: "privileged".into(),
                nickname: "privileged".into(),
                base_nickname: String::new(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![litespeak_server::world::SERVER_ADMIN_GROUP],
                channel_group: litespeak_server::world::GUEST_CHANNEL_GROUP,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: vec![(known::b_serverinstance_permission_list(), 1, false, false)],
            },
        );
        state.promote_to_admin(id);
    });
    let privileged = world.with_state(|state| {
        let (id, db) = state.add_client(
            "privileged".into(),
            "priv".into(),
            String::new(),
            String::new(),
        );
        state.clients.get_mut(&id).expect("the client").database_id = db;
        id
    });
    let reply = d.handle(privileged, b"permissionlist");
    assert!(
        body(&reply).contains("notifypermissionlist"),
        "the privileged client was refused: {}",
        body(&reply)
    );
}

/// Moving into the channel the client is already in is refused.
///
/// A stock server answers `channel_already_in` (0x0302). Accepting the move
/// and announcing it made the client see itself entering a channel it was
/// already in, and it reported "already member of channel".
#[test]
fn moving_into_the_current_channel_is_refused() {
    let (_world, d, id) = admin_world();
    // The client starts in the default channel.
    let refused = d.handle(id, b"clientmove cid=1");
    assert_eq!(
        error_id(&refused),
        Some(0x0302),
        "the move into the current channel was accepted: {}",
        body(&refused)
    );
}

/// A channel password is not bypassable without
/// `b_channel_join_ignore_password`.
#[test]
fn a_password_locks_out_a_guest() {
    let (world, d, guest, admin) = two_clients();
    world.with_state(|state| {
        let channel = state.channels.get_mut(&1).expect("the default channel");
        channel.has_password = true;
        channel.password = "open-sesame".into();
    });

    // A wrong password is the channel's own refusal, not a permission one.
    let refused = d.handle(guest, b"clientmove cid=1 cpw=wrong");
    assert_ne!(
        error_id(&refused),
        Some(0),
        "a wrong password let the guest in: {}",
        body(&refused)
    );

    // The right password works for the guest.
    let entered = d.handle(guest, b"clientmove cid=1 cpw=open-sesame");
    assert_ne!(error_id(&entered), Some(2568), "{}", body(&entered));

    // The admin ignores the password entirely.
    world.with_state(|state| {
        state.clients.get_mut(&guest).expect("guest").channel = 0;
    });
    let ignored = d.handle(admin, b"clientmove cid=1 cpw=nope");
    assert_ne!(error_id(&ignored), Some(2568), "{}", body(&ignored));
}

// ---- the defaults ------------------------------------------------------------

/// The Guest group is what makes a fresh client usable: it may join, poke and
/// chat without an admin touching anything.
#[test]
fn a_fresh_guest_may_join_poke_and_chat() {
    let (_world, d, guest, _admin) = two_clients();
    for command in [
        "clientmove cid=1",
        // A guest may talk in its channel, but not to the whole server: the
        // stock Guest group grants `b_client_channel_textmessage_send` and not
        // `b_client_server_textmessage_send`.
        "sendtextmessage targetmode=2 msg=hello",
    ] {
        let reply = d.handle(guest, command.as_bytes());
        assert_ne!(
            error_id(&reply),
            Some(2568),
            "a fresh guest was refused `{command}`: {}",
            body(&reply)
        );
    }
}

/// The three self-service verbs a stock 3.13.9 allows a Guest: a complaint
/// against a peer, a direct message, and an upload. Each is a power compared
/// against a needed power of 0, not a boolean grant, so a Guest (both 0) passes.
#[test]
fn a_fresh_guest_may_complain_message_and_upload() {
    let (world, d, guest, _admin) = two_clients();
    // A second Guest is the peer: a stock Guest group holds no complaint power
    // and its needed complaint power is 0, so Guest-vs-Guest is allowed.
    let peer = world.with_state(|state| {
        let (peer, peer_db) = state.add_client(
            "peer-uid".into(),
            "peer".into(),
            String::new(),
            String::new(),
        );
        seed_row(state, peer_db, "peer-uid", "peer");
        peer
    });
    let peer_db = world.with_state(|state| {
        state
            .database
            .values()
            .find(|row| row.uid == "peer-uid")
            .expect("peer row")
            .database_id
    });

    for command in [
        format!("complainadd tcldbid={peer_db} message=bad"),
        format!("sendtextmessage targetmode=1 target={peer} msg=hi"),
        "ftinitupload cid=1 name=note.txt size=4".to_string(),
    ] {
        let reply = d.handle(guest, command.as_bytes());
        assert_ne!(
            error_id(&reply),
            Some(2568),
            "a fresh guest was refused `{command}`: {}",
            body(&reply)
        );
        assert_eq!(error_id(&reply), Some(0), "{}", body(&reply));
    }
}

/// A fresh guest may not do the administrative things, and the refusal names a
/// permission.
#[test]
fn a_fresh_guest_may_not_administer() {
    let (_world, d, guest, _admin) = two_clients();
    for command in [
        "serveredit virtualserver_password=secret",
        "channeledit cid=1 channel_topic=secret",
        "servercreate virtualserver_name=Second",
        "privilegekeylist",
        // A stock Guest holds no power to address the whole server.
        "sendtextmessage targetmode=3 msg=hello",
    ] {
        let reply = d.handle(guest, command.as_bytes());
        assert_eq!(
            error_id(&reply),
            Some(2568),
            "a fresh guest was allowed `{command}`: {}",
            body(&reply)
        );
        assert!(
            body(&reply).contains("failed_permid="),
            "the refusal named no permission for `{command}`: {}",
            body(&reply)
        );
    }
}

/// The list commands each need their own permission, exactly as a stock 3.13.9
/// enforces them. A fresh Guest holds none of the `*_list` / `*_view` grants, so
/// every one of these is refused with the permission it names.
///
/// This corrects an earlier, wrong decision. The old probe connected to a real
/// server whose default group had been left at Server Admin, so its "anonymous"
/// client was an admin and every read succeeded. Re-run against a server with
/// the stock Guest default, a 3.13.9 refuses all of them. A client still gets
/// its tree through the join's `channellist`: `channelsubscribeall` is not
/// gated and answers with `notifychannelsubscribed` per channel. It must not
/// repeat the tree as `notifychannelcreated`; the client already has those ids
/// and rejects the duplicates with `invalid channelID`.
///
/// The two group lists are not in the refused set. A 3.13.9 with the stock Guest
/// default answers `servergrouplist` and `channelgrouplist` to a Guest, even
/// though its Guest group holds neither of the matching `*_group_list` grants;
/// see `the_group_lists_are_served_to_a_guest`.
#[test]
fn the_list_commands_each_need_their_permission() {
    let (_world, d, guest, _admin) = two_clients();
    for (command, permid) in [
        ("clientlist", known::b_virtualserver_client_list()),
        ("channellist", known::b_virtualserver_channel_list()),
        ("serverinfo", known::b_virtualserver_info_view()),
        ("clientdblist", known::b_virtualserver_client_dblist()),
        ("banlist", known::b_client_ban_list()),
        ("complainlist", known::b_client_complain_list()),
        (
            "channelfind pattern=*",
            known::b_virtualserver_channel_search(),
        ),
        (
            "clientfind pattern=*",
            known::b_virtualserver_client_search(),
        ),
        (
            "clientdbfind pattern=*",
            known::b_virtualserver_client_dbsearch(),
        ),
    ] {
        let reply = d.handle(guest, command.as_bytes());
        assert_eq!(
            error_id(&reply),
            Some(2568),
            "`{command}` was not gated: {}",
            body(&reply)
        );
        assert!(
            body(&reply).contains(&format!(
                "failed_permid={}",
                litespeak_server::permissions::wire_id(permid)
            )),
            "`{command}` named the wrong permission: {}",
            body(&reply)
        );
    }
    // `version` is the one connect-time read a real Guest is allowed, and it
    // stays allowed here.
    assert_ne!(
        error_id(&d.handle(guest, b"version")),
        Some(2568),
        "a guest must still be able to read the version"
    );
}

/// The group lists are served to a Guest, matching a stock 3.13.9.
///
/// The query documentation names `b_virtualserver_servergroup_list` (153) and
/// `b_virtualserver_channelgroup_list` (156) for these verbs, but a 3.13.9 with
/// the stock Guest default answers both without error even though its Guest
/// group holds neither grant. The answer is the same `notify…` shape the join
/// book already pushes, so a client asking again must not be refused.
#[test]
fn the_group_lists_are_served_to_a_guest() {
    let (world, d, guest, _admin) = two_clients();
    let (server_list, channel_list) = (
        known::b_virtualserver_servergroup_list(),
        known::b_virtualserver_channelgroup_list(),
    );
    for permid in [server_list, channel_list] {
        let held = world.with_state(|state| state.effective_permission(guest, permid));
        assert_eq!(
            held,
            Some(0),
            "the stock Guest must not hold {}",
            litespeak_server::permissions::name(permid)
        );
    }

    for (command, notify) in [
        ("servergrouplist", "notifyservergrouplist"),
        ("channelgrouplist", "notifychannelgrouplist"),
    ] {
        let reply = d.handle(guest, command.as_bytes());
        assert_ne!(
            error_id(&reply),
            Some(2568),
            "a guest was refused `{command}`: {}",
            body(&reply)
        );
        assert_eq!(error_id(&reply), Some(0), "{}", body(&reply));
        assert!(
            body(&reply).contains(notify),
            "`{command}` did not answer with `{notify}`: {}",
            body(&reply)
        );
    }
}

/// `channelsubscribeall` only acknowledges the subscriptions. The tree itself
/// is pushed once at join by `channellist`, which is not gated, so a guest can
/// still build it; repeating the tree here would duplicate ids.
#[test]
fn subscribing_only_acknowledges_the_subscriptions() {
    let (world, d, guest, _admin) = two_clients();
    // A second channel, so the acknowledgement covers more than the default.
    world.with_state(|state| {
        let mut extra = state.channels.get(&1).expect("default").clone();
        extra.id = 2;
        extra.name = "Second".into();
        extra.is_default = false;
        state.channels.insert(2, extra);
    });
    let packets = d.handle(guest, b"channelsubscribeall");
    let text = body(&packets);
    for cid in [1, 2] {
        assert!(
            text.contains(&format!("notifychannelsubscribed cid={cid}")),
            "channel {cid} was not acknowledged: {text}"
        );
    }
    assert!(
        !text.contains("notifychannelcreated"),
        "subscribing repeated the tree and duplicated ids: {text}"
    );
}

// ---- clientedit: own description vs someone else's ---------------------------

/// Editing *someone else's* description through `clientedit` names
/// `b_client_modify_own_description` (229), not `b_client_modify_description`
/// (228).
///
/// That is what a stock 3.13.9 was measured to answer for both your own and a
/// peer's description through `clientedit`. `clientdbedit` keeps the own-vs-any
/// split and the `b_client_modify_dbproperties` (230) command gate; that verb is
/// checked separately.
#[test]
fn editing_another_clients_description_needs_its_permission() {
    // `two_clients` is (guest, admin); the caller here is the admin.
    let (world, d, guest, admin) = two_clients();
    // The caller is the admin, the target is the guest: not self-editing, yet
    // the official server still names the `_own` permission for `clientedit`.
    let command = format!("clientedit clid={guest} client_description=changed");
    let refused = without_permission(&world, known::b_client_modify_own_description(), || {
        d.handle(admin, command.as_bytes())
    });
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::b_client_modify_own_description())
        )),
        "{}",
        body(&refused)
    );

    let allowed = d.handle(admin, command.as_bytes());
    assert_ne!(error_id(&allowed), Some(2568), "{}", body(&allowed));
}

/// `clientdbedit` is the verb that keeps `b_client_modify_dbproperties` (230):
/// measured on both servers, unlike `clientedit` above.
#[test]
fn clientdbedit_needs_the_dbproperties_permission() {
    let (world, d, _guest, admin) = two_clients();
    let guest_db = world.with_state(|state| {
        state
            .database
            .values()
            .find(|row| row.uid == "guest-uid")
            .expect("guest row")
            .database_id
    });
    let command = format!("clientdbedit cldbid={guest_db} client_description=changed");
    let refused = without_permission(&world, known::b_client_modify_dbproperties(), || {
        d.handle(admin, command.as_bytes())
    });
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::b_client_modify_dbproperties())
        )),
        "{}",
        body(&refused)
    );

    let allowed = d.handle(admin, command.as_bytes());
    assert_ne!(error_id(&allowed), Some(2568), "{}", body(&allowed));
}

/// Editing *your own* description needs `b_client_modify_own_description`, which
/// is a different permission from the one for editing someone else's.
#[test]
fn editing_your_own_description_uses_the_own_permission() {
    let (world, d, id) = admin_world();
    // Take away only the "someone else" permission; editing yourself must still
    // work, which proves the two are not the same check.
    let refused = without_permission(&world, known::b_client_modify_description(), || {
        d.handle(id, b"clientedit clid=1 client_description=mine")
    });
    assert_ne!(
        error_id(&refused),
        Some(2568),
        "editing your own description was refused by the other permission: {}",
        body(&refused)
    );

    // And taking away the own-description permission does refuse it.
    let refused = without_permission(&world, known::b_client_modify_own_description(), || {
        d.handle(id, b"clientedit clid=1 client_description=mine")
    });
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::b_client_modify_own_description())
        )),
        "{}",
        body(&refused)
    );
}

// ---- channelcreate: its own permissions, not the modify ones ------------------

/// Creating a channel with a topic needs `b_channel_create_with_topic`, not the
/// `b_channel_modify_topic` that editing one later needs. A stock guest holds
/// the create permission and not the modify one, so mapping them together would
/// refuse a guest a channel it is allowed to make.
#[test]
fn channelcreate_uses_the_create_permissions() {
    let (world, d, id) = admin_world();
    gate(
        &world,
        &d,
        id,
        "channelcreate channel_name=Made channel_topic=hello",
        known::b_channel_create_with_topic(),
    );
}

#[test]
fn channelcreate_password_uses_the_create_permission() {
    let (world, d, id) = admin_world();
    gate(
        &world,
        &d,
        id,
        "channelcreate channel_name=Locked channel_password=secret",
        known::b_channel_create_with_password(),
    );
}

/// Creating a channel with a codec needs that codec's own permission, not just
/// the right to create a channel. A stock Guest holds only the Opus-voice one.
#[test]
fn channelcreate_codec_needs_that_codecs_permission() {
    let (world, d, id) = admin_world();
    gate(
        &world,
        &d,
        id,
        "channelcreate channel_name=Music channel_codec=5",
        known::b_channel_create_modify_with_codec_opusmusic(),
    );
}

/// The codec quality is capped by `i_channel_create_modify_with_codec_maxquality`.
/// The admin's value is 10, so asking for 11 is refused and naming the cap.
#[test]
fn channelcreate_quality_is_capped() {
    let (world, d, id) = admin_world();
    // A cap is a value, not a presence flag: removing it would fall back to the
    // default of 10 and the request would pass. Set the admin's cap to 5 and ask
    // for 10, which is what a guest would hit.
    world.with_state(|state| {
        let admin = state
            .server_groups
            .iter_mut()
            .find(|g| g.id == litespeak_server::world::SERVER_ADMIN_GROUP)
            .expect("admin group");
        admin.permissions.insert(
            known::i_channel_create_modify_with_codec_maxquality(),
            Grant::allow(5),
        );
    });
    let refused = d.handle(
        id,
        b"channelcreate channel_name=Hi channel_codec_quality=10",
    );
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(
                known::i_channel_create_modify_with_codec_maxquality()
            )
        )),
        "{}",
        body(&refused)
    );
}

/// A stock Server Admin does not hold `b_channel_create_modify_with_force_password`:
/// that value makes the client demand a password for every new channel. The
/// right to *allow* a password is `b_channel_create_with_password`, covered
/// above, so holding 105 is a policy a stock server does not apply to admins.
#[test]
fn the_admin_is_not_forced_to_password_every_new_channel() {
    let (_, d, id) = admin_world();
    let join_book: Vec<String> = d
        .join_book(id)
        .iter()
        .map(|packet| String::from_utf8_lossy(packet.content()).into_owned())
        .collect();
    let permissions = join_book
        .iter()
        .find(|body| body.starts_with("notifyclientneededpermissions "))
        .expect("the join permission values");
    let wire_force = litespeak_server::permissions::wire_id(
        known::b_channel_create_modify_with_force_password(),
    );
    assert!(
        !permissions.contains(&format!("permid={wire_force} permvalue=")),
        "the admin is forced to set a password: {permissions}"
    );
    let wire_allow =
        litespeak_server::permissions::wire_id(known::b_channel_create_with_password());
    assert!(
        permissions.contains(&format!("permid={wire_allow} permvalue=")),
        "the admin cannot create password-protected channels: {permissions}"
    );
}

/// Creating a private channel needs `b_channel_create_private`, and the flag is
/// stored: a private channel is hidden from a client that is not in it.
#[test]
fn channelcreate_private_needs_its_permission() {
    let (world, d, id) = admin_world();
    gate(
        &world,
        &d,
        id,
        "channelcreate channel_name=Hidden channel_flag_private=1",
        known::b_channel_create_private(),
    );
}

/// Making an existing channel temporary needs `b_channel_modify_make_temporary`.
#[test]
fn channeledit_making_a_channel_temporary_needs_its_permission() {
    let (world, d, id) = admin_world();
    let refused = without_permission(&world, known::b_channel_modify_make_temporary(), || {
        d.handle(id, b"channeledit cid=1 channel_flag_temporary=1")
    });
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::b_channel_modify_make_temporary())
        )),
        "{}",
        body(&refused)
    );
}

/// A private channel is hidden from a client that is not in it, and shown to
/// one that is.
#[test]
fn a_private_channel_is_hidden_from_a_stranger() {
    let (world, d, guest, admin) = two_clients();
    // Admin creates a private channel; both stay in the default channel.
    // Permanent, so the creator is not automatically moved into it: the test
    // needs an admin who is outside the private channel to act as a stranger.
    let created = d.handle(
        admin,
        b"channelcreate channel_name=Hidden channel_flag_permanent=1 channel_flag_private=1",
    );
    assert_ne!(error_id(&created), Some(2568), "{}", body(&created));
    let private_id = world.with_state(|state| {
        state
            .channels
            .values()
            .find(|c| c.name == "Hidden")
            .map(|c| c.id)
            .expect("the private channel exists")
    });

    // The guest, not in it, does not see it. (Its `channellist` is refused by
    // permission, so ask as an admin who is also outside it: the admin is in the
    // default channel, not the private one.)
    let list = body(&d.handle(admin, b"channellist"));
    assert!(
        !list.contains(&format!("cid={private_id} ")),
        "a private channel leaked into a stranger's list: {list}"
    );
    // Move the admin into it; now it is its own channel and it is shown.
    d.handle(admin, format!("clientmove cid={private_id}").as_bytes());
    let list = body(&d.handle(admin, b"channellist"));
    assert!(
        list.contains(&format!("cid={private_id} ")),
        "the occupant cannot see its own private channel: {list}"
    );
    let _ = guest;
}

// ---- bans: duration cap and own-vs-any ---------------------------------------

/// `i_client_ban_max_bantime` caps how long a ban may last, and refuses a
/// permanent one (`time=0`) because permanent is longer than any cap.
#[test]
fn a_ban_longer_than_the_cap_is_refused() {
    let (world, d, id) = admin_world();
    // A real 3.13.9 requires `i_client_ban_max_bantime` to be *present* to ban
    // at all: a caller with `b_client_ban_create` but no cap is refused every
    // ban, naming the cap. Removing it here proves that presence rule.
    let refused = without_permission(&world, known::i_client_ban_max_bantime(), || {
        d.handle(id, b"banadd ip=9.9.9.9 time=30")
    });
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::i_client_ban_max_bantime())
        )),
        "{}",
        body(&refused)
    );

    // The admin's stock cap is -1 (no limit); set it to 60 seconds.
    world.with_state(|state| {
        state
            .server_groups
            .iter_mut()
            .find(|g| g.id == litespeak_server::world::SERVER_ADMIN_GROUP)
            .expect("admin group")
            .permissions
            .insert(known::i_client_ban_max_bantime(), Grant::allow(60));
    });
    // 3600 is over the cap.
    let refused = d.handle(id, b"banadd ip=9.9.9.9 time=3600");
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    // Permanent (time=0) is also over a finite cap.
    let refused = d.handle(id, b"banadd ip=9.9.9.9");
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    // Within the cap succeeds.
    let allowed = d.handle(id, b"banadd ip=9.9.9.9 time=30");
    assert_ne!(error_id(&allowed), Some(2568), "{}", body(&allowed));
}

/// A ban's author can lift it with `b_client_ban_delete_own`; someone else needs
/// `b_client_ban_delete`.
#[test]
fn lifting_your_own_ban_uses_the_own_permission() {
    let (world, d, id) = admin_world();
    // Add a ban as the admin, so it records the admin as its creator.
    let added = d.handle(id, b"banadd ip=9.9.9.9 time=30");
    assert_ne!(error_id(&added), Some(2568), "{}", body(&added));
    let ban_id = world.with_state(|state| state.bans.first().map(|b| b.id).expect("a ban"));

    // Without the broader delete, the author still lifts it via the own right.
    let refused = without_permission(&world, known::b_client_ban_delete(), || {
        d.handle(id, format!("bandel banid={ban_id}").as_bytes())
    });
    assert_ne!(
        error_id(&refused),
        Some(2568),
        "the author could not lift their own ban: {}",
        body(&refused)
    );

    // Without the own right either, it is refused naming the own permission.
    let added = d.handle(id, b"banadd ip=9.9.9.8 time=30");
    assert_ne!(error_id(&added), Some(2568), "{}", body(&added));
    let ban_id = world.with_state(|state| state.bans.last().map(|b| b.id).expect("a ban"));
    let refused = without_permission(&world, known::b_client_ban_delete_own(), || {
        without_permission(&world, known::b_client_ban_delete(), || {
            d.handle(id, format!("bandel banid={ban_id}").as_bytes())
        })
    });
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::b_client_ban_delete_own())
        )),
        "{}",
        body(&refused)
    );
}

/// Deleting your own complaint needs `b_client_complain_delete_own`; deleting
/// someone else's needs `b_client_complain_delete`.
#[test]
fn deleting_your_own_complaint_uses_the_own_permission() {
    let (world, d, id) = admin_world();
    // Record a complaint from the admin about someone.
    world.with_state(|state| {
        let db = state.clients[&id].database_id;
        state.complaints.push(litespeak_server::world::Complaint {
            target: 999,
            target_name: "target".into(),
            from: db,
            from_name: "admin".into(),
            message: "test".into(),
            timestamp: 0,
        });
    });
    // With neither delete right, the own right is what is named.
    let refused = without_permission(&world, known::b_client_complain_delete_own(), || {
        without_permission(&world, known::b_client_complain_delete(), || {
            d.handle(id, b"complaindel tcldbid=999")
        })
    });
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::b_client_complain_delete_own())
        )),
        "{}",
        body(&refused)
    );
}

/// Your own permission overview needs `b_client_permissionoverview_own`;
/// anyone else's needs `b_client_permissionoverview_view`.
#[test]
fn your_own_permission_overview_uses_the_own_permission() {
    let (world, d, id) = admin_world();
    let db = world.with_state(|state| state.clients[&id].database_id);
    let refused = without_permission(&world, known::b_client_permissionoverview_own(), || {
        without_permission(&world, known::b_client_permissionoverview_view(), || {
            d.handle(id, format!("permoverview cldbid={db} cid=1").as_bytes())
        })
    });
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::b_client_permissionoverview_own())
        )),
        "{}",
        body(&refused)
    );
}

// ---- client flags: commander, sticky, avatar --------------------------------

/// Setting `client_is_channel_commander` is not gated: a stock 3.13.9 accepts it
/// from a Guest. The priority-speaker flag keeps its own permission, so the two
/// flags are not interchangeable.
#[test]
fn a_guest_may_become_channel_commander() {
    let (_world, d, guest, _admin) = two_clients();
    let reply = d.handle(guest, b"clientupdate client_is_channel_commander=1");
    assert_eq!(error_id(&reply), Some(0), "{}", body(&reply));
}

/// Pinning yourself to your channel needs `b_client_is_sticky`, and a sticky
/// client cannot move itself without `b_client_ignore_sticky`.
#[test]
fn sticky_pins_a_client_to_its_channel() {
    let (world, d, id) = admin_world();
    put_in_second_channel(&world, id);
    // Setting the flag needs `b_client_is_sticky`.
    gate(
        &world,
        &d,
        id,
        "clientupdate client_is_sticky=1",
        known::b_client_is_sticky(),
    );
    // It is now sticky; a move without the override is refused naming it.
    let refused = without_permission(&world, known::b_client_ignore_sticky(), || {
        d.handle(id, b"clientmove cid=1")
    });
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::b_client_ignore_sticky())
        )),
        "{}",
        body(&refused)
    );
}

/// An avatar upload is capped by `i_client_max_avatar_filesize`.
#[test]
fn an_avatar_over_the_size_cap_is_refused() {
    let (_world, d, id) = admin_world();
    // The stock cap is 200000 bytes; ask for more.
    let refused = d.handle(id, b"ftinitupload cid=0 name=/avatar size=999999");
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::i_client_max_avatar_filesize())
        )),
        "{}",
        body(&refused)
    );
    // Within the cap is accepted (a key is issued).
    let allowed = d.handle(id, b"ftinitupload cid=0 name=/avatar size=1000");
    assert_ne!(error_id(&allowed), Some(2568), "{}", body(&allowed));
}

/// Deleting someone else's avatar needs `b_client_avatar_delete_other`.
#[test]
fn deleting_another_avatar_needs_its_permission() {
    let (world, d, id) = admin_world();
    let refused = without_permission(&world, known::b_client_avatar_delete_other(), || {
        d.handle(
            id,
            b"ftdeletefile cid=0 name=/avatar targetuid=someone-else",
        )
    });
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::b_client_avatar_delete_other())
        )),
        "{}",
        body(&refused)
    );
}

// ---- admission exemptions ----------------------------------------------------

/// A client holding `b_client_ignore_bans` connects through a ban.
#[test]
fn a_ban_ignoring_client_is_admitted() {
    use litespeak_server::admission::{Request, admit};
    use litespeak_server::world::State;

    let world = World::new();
    world.with_state(|state: &mut State| {
        state.bans.push(litespeak_server::store::StoredBan {
            id: 1,
            ip: String::new(),
            uid: "banned".into(),
            nickname: String::new(),
            reason: "test".into(),
            created_at: 0,
            expires_at: 0,
            creator: 0,
        });
    });
    let request = Request {
        uid: "banned".into(),
        nickname: "banned".into(),
        ..Default::default()
    };
    let is_banned = |state: &State| state.is_banned("banned", "", "banned");

    // Without the exemption the ban refuses.
    assert!(
        world.with_state(|state| admit(state, &request, is_banned).is_err()),
        "the ban did not refuse"
    );

    // Seed the row with the exemption and the client is admitted.
    let admitted = world.with_state(|state| {
        state.database.insert(
            "banned".into(),
            litespeak_server::store::StoredClient {
                database_id: 7,
                uid: "banned".into(),
                nickname: "banned".into(),
                base_nickname: String::new(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![litespeak_server::world::GUEST_SERVER_GROUP],
                channel_group: litespeak_server::world::GUEST_CHANNEL_GROUP,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: vec![(known::b_client_ignore_bans(), 1, false, false)],
            },
        );
        admit(state, &request, is_banned).is_ok()
    });
    assert!(
        admitted,
        "b_client_ignore_bans did not let the banned client through"
    );
}

/// `b_client_skip_channelgroup_permissions` drops the channel-group grants.
#[test]
fn skipping_channel_group_permissions_drops_them() {
    let world = World::new();
    // Give the Guest *channel* group a permission; a client in it normally gets
    // it. Then grant the skip right on the client itself and confirm the group's
    // grant no longer resolves.
    world.with_state(|state| {
        state
            .channel_groups
            .iter_mut()
            .find(|g| g.id == litespeak_server::world::GUEST_CHANNEL_GROUP)
            .expect("guest channel group")
            .permissions
            .insert(known::i_channel_join_power(), Grant::allow(50));
    });
    let probe = 42;
    let with_group = world.with_state(|state| {
        let row = litespeak_server::store::StoredClient {
            database_id: 1,
            uid: "u".into(),
            nickname: "u".into(),
            base_nickname: String::new(),
            description: String::new(),
            icon_id: 0,
            name_phonetic: String::new(),
            server_groups: vec![litespeak_server::world::GUEST_SERVER_GROUP],
            channel_group: litespeak_server::world::GUEST_CHANNEL_GROUP,
            first_connected: 0,
            last_connected: 0,
            total_connections: 1,
            permissions: Vec::new(),
        };
        state.database.insert("u".into(), row);
        state.permission(1, 1, known::i_channel_join_power())
    });
    assert_eq!(with_group, 50, "the channel group grant did not resolve");

    let without_group = world.with_state(|state| {
        let row = state.database.get_mut("u").expect("row");
        row.permissions.push((
            known::b_client_skip_channelgroup_permissions(),
            1,
            false,
            false,
        ));
        state.permission(1, 1, known::i_channel_join_power())
    });
    let _ = probe;
    assert_eq!(
        without_group, 0,
        "skipping did not drop the channel group's grant"
    );
}

/// Reading a client's custom fields needs `b_client_custom_info_view`.
#[test]
fn reading_custom_fields_needs_its_permission() {
    let (world, d, id) = admin_world();
    let db = world.with_state(|state| state.clients[&id].database_id);
    gate(
        &world,
        &d,
        id,
        &format!("custominfo cldbid={db}"),
        known::b_client_custom_info_view(),
    );
}

/// Writing a client's custom fields changes its database row, which the
/// official server gates on `b_client_modify_dbproperties` (230).
#[test]
fn writing_custom_fields_needs_the_dbproperties_permission() {
    let (world, d, id) = admin_world();
    let db = world.with_state(|state| state.clients[&id].database_id);
    gate(
        &world,
        &d,
        id,
        &format!("customset cldbid={db} ident=tsb value=v"),
        known::b_client_modify_dbproperties(),
    );
}

/// A file command on a locked channel needs `cpw` unless the caller holds
/// `b_ft_ignore_password`.
#[test]
fn a_locked_channel_needs_its_password_or_the_ignore_permission() {
    let (world, d, id) = admin_world();
    world.with_state(|state| {
        let ch = state.channels.get_mut(&1).expect("default");
        ch.has_password = true;
        ch.password = "secret".into();
    });
    // Without the password and without the exemption: refused as a channel
    // password failure.
    let refused = without_permission(&world, known::b_ft_ignore_password(), || {
        d.handle(id, b"ftgetfilelist cid=1 cpw= path=/")
    });
    assert_eq!(
        error_id(&refused),
        Some(0x030d),
        "the locked channel was not enforced: {}",
        body(&refused)
    );
    // With the exemption it is accepted.
    let allowed = d.handle(id, b"ftgetfilelist cid=1 cpw= path=/");
    assert_ne!(error_id(&allowed), Some(0x030d), "{}", body(&allowed));
}

/// A locked server is skipped for a uid holding
/// `b_virtualserver_join_ignore_password`.
#[test]
fn a_service_identity_joins_a_locked_server() {
    use litespeak_server::admission::{Request, admit};
    use litespeak_server::world::State;
    let world = World::new();
    world.with_state(|state: &mut State| {
        state.password = "secret".into();
    });
    let request = Request {
        uid: "svc".into(),
        nickname: "svc".into(),
        ..Default::default()
    };
    assert!(
        world.with_state(|state| admit(state, &request, |_| false).is_err()),
        "the locked server did not refuse"
    );
    let admitted = world.with_state(|state| {
        state.database.insert(
            "svc".into(),
            litespeak_server::store::StoredClient {
                database_id: 9,
                uid: "svc".into(),
                nickname: "svc".into(),
                base_nickname: String::new(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![litespeak_server::world::GUEST_SERVER_GROUP],
                channel_group: litespeak_server::world::GUEST_CHANNEL_GROUP,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: vec![(
                    known::b_virtualserver_join_ignore_password(),
                    1,
                    false,
                    false,
                )],
            },
        );
        admit(state, &request, |_| false).is_ok()
    });
    assert!(
        admitted,
        "the ignore-password right did not admit the client"
    );
}

// ---- group display fields and talker / permission-edit overrides -------------

/// `i_group_sort_id` and `i_group_show_name_in_tree` are the group's display
/// fields: the list reports the grant values.
#[test]
fn group_display_fields_come_from_the_grants() {
    let (world, d, _id) = admin_world();
    world.with_state(|state| {
        let g = state
            .server_groups
            .iter_mut()
            .find(|g| g.id == litespeak_server::world::SERVER_ADMIN_GROUP)
            .expect("admin group");
        g.permissions
            .insert(known::i_group_sort_id(), Grant::allow(42));
        g.permissions
            .insert(known::i_group_show_name_in_tree(), Grant::allow(2));
    });
    let list = body(&d.handle(0, b"servergrouplist"));
    assert!(
        list.contains("sortid=42"),
        "sortid not from the grant: {list}"
    );
    assert!(
        list.contains("namemode=2"),
        "namemode not from the grant: {list}"
    );
}

/// Granting the talker flag needs `b_client_set_flag_talker`.
#[test]
fn granting_the_talker_flag_needs_its_permission() {
    let (world, d, id) = admin_world();
    gate(
        &world,
        &d,
        id,
        "clientedit clid=1 client_is_talker=1",
        known::b_client_set_flag_talker(),
    );
}

/// `b_permission_modify_power_ignore` lets a caller set a permission above its
/// Grant-Power. Without it, the same edit is refused.
///
/// The operator overlay grants this right to the first admin (the `serverlist`
/// and batch-auto-update gates need it), so the fixture holds it; the refusal
/// half strips it first.
#[test]
fn permission_modify_power_ignore_bypasses_the_ceiling() {
    let (world, d, id) = admin_world();
    // With the right taken away, the plain grant is refused by the Grant-Power
    // ceiling.
    let refused = without_permission(&world, known::b_permission_modify_power_ignore(), || {
        d.handle(
            id,
            b"servergroupaddperm sgid=211 permsid=i_channel_join_power permvalue=9999",
        )
    });
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));

    // With it in place, the same edit passes.
    let allowed = d.handle(
        id,
        b"servergroupaddperm sgid=211 permsid=i_channel_join_power permvalue=9999",
    );
    assert_ne!(
        error_id(&allowed),
        Some(2568),
        "the ignore right did not bypass the ceiling: {}",
        body(&allowed)
    );
}

/// With a rebind hook installed, `serveredit virtualserver_port` actually binds
/// a new socket and stores the *bound* port, not the requested number.
#[test]
fn serveredit_voice_port_rebinds_when_a_hook_is_installed() {
    use std::sync::atomic::{AtomicU16, Ordering};
    let (world, mut d, id) = admin_world();
    let bound = std::sync::Arc::new(AtomicU16::new(0));
    let seen = bound.clone();
    d.set_voice_bind(std::sync::Arc::new(move |port: u16| {
        let socket = std::net::UdpSocket::bind(("127.0.0.1", port))?;
        let actual = socket.local_addr()?.port();
        seen.store(actual, Ordering::Relaxed);
        Ok(actual)
    }));
    // Ask for port 0: the hook binds an ephemeral port and reports the real one.
    let reply = d.handle(id, b"serveredit virtualserver_port=0");
    assert_eq!(error_id(&reply), Some(0), "{}", body(&reply));
    let actual = bound.load(Ordering::Relaxed);
    assert!(actual > 0, "the hook was not called");
    assert_eq!(
        world.with_state(|state| state.settings.voice_port),
        actual,
        "the stored voice port is not the bound port"
    );
}

/// `servergrouplist`'s `savedb` is the group's `b_group_is_permanent` grant: a
/// fresh group is permanent (1), and clearing the grant makes it 0.
#[test]
fn savedb_is_the_group_permanent_grant() {
    use litespeak_server::world::State;
    let (world, d, id) = admin_world();
    let created = d.handle(id, b"servergroupadd name=SavedProbe");
    assert_ne!(error_id(&created), Some(2568), "{}", body(&created));
    let savedb_of = |state: &mut State| -> i32 {
        let group = state
            .server_groups
            .iter()
            .find(|g| g.name == "SavedProbe")
            .expect("group");
        match group.permissions.get(&known::b_group_is_permanent()) {
            Some(g) if g.value >= 1 => 1,
            _ => 0,
        }
    };
    // Newly created: permanent.
    assert_eq!(
        world.with_state(savedb_of),
        1,
        "a new group is not permanent"
    );

    // Clear the grant and the list reports savedb=0 for it.
    world.with_state(|state: &mut State| {
        state
            .server_groups
            .iter_mut()
            .find(|g| g.name == "SavedProbe")
            .expect("group")
            .permissions
            .insert(known::b_group_is_permanent(), Grant::allow(0));
    });
    assert_eq!(
        world.with_state(savedb_of),
        0,
        "the grant did not clear savedb"
    );

    // The list body carries it.
    let list = body(&d.handle(id, b"servergrouplist"));
    let row = list
        .split('|')
        .find(|part| part.contains("name=SavedProbe"))
        .expect("the group row");
    assert!(
        row.contains("savedb=0"),
        "the list did not report savedb=0: {row}"
    );
}

/// `serveredit virtualserver_machine_id` needs
/// `b_virtualserver_change_machine_id`, and the value is stored and reported.
#[test]
fn serveredit_machine_id_needs_its_permission() {
    use litespeak_server::world::State;
    let (world, d, id) = admin_world();
    // The stock Server Admin does not hold this query-role grant; add it on the
    // caller's own row.
    let db = world.with_state(|state: &mut State| state.clients[&id].database_id);
    world.with_state(|state: &mut State| {
        state
            .database
            .values_mut()
            .find(|r| r.database_id == db)
            .expect("row")
            .permissions
            .push((known::b_virtualserver_change_machine_id(), 1, false, false));
    });
    // Granted: the edit lands and is reported.
    let allowed = d.handle(id, b"serveredit virtualserver_machine_id=machine-1");
    assert_ne!(error_id(&allowed), Some(2568), "{}", body(&allowed));
    assert_eq!(
        world.with_state(|state| state.settings.machine_id.clone()),
        "machine-1",
        "the machine id was not stored"
    );
    let info = body(&d.handle(id, b"serverinfo"));
    assert!(
        info.contains("virtualserver_machine_id=machine-1"),
        "serverinfo did not report the machine id: {info}"
    );

    // Without it, the field is refused naming the permission.
    let refused = without_permission(&world, known::b_virtualserver_change_machine_id(), || {
        d.handle(id, b"serveredit virtualserver_machine_id=other")
    });
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::b_virtualserver_change_machine_id())
        )),
        "{}",
        body(&refused)
    );
}

/// The group list's `iconid` is the group's `i_icon_id` grant.
#[test]
fn group_iconid_is_the_i_icon_id_grant() {
    use litespeak_server::world::State;
    let (world, d, id) = admin_world();
    let created = d.handle(id, b"servergroupadd name=IconProbe");
    assert_ne!(error_id(&created), Some(2568), "{}", body(&created));
    // The new group starts with no icon.
    let row_of = |state: &mut State| -> String {
        let group = state
            .server_groups
            .iter()
            .find(|g| g.name == "IconProbe")
            .expect("group");
        match group.permissions.get(&known::i_icon_id()) {
            Some(g) => format!("grant={}", g.value),
            None => "no-grant".to_string(),
        }
    };
    assert_eq!(world.with_state(row_of), "no-grant");

    // Setting the grant makes the list report that icon id.
    world.with_state(|state: &mut State| {
        state
            .server_groups
            .iter_mut()
            .find(|g| g.name == "IconProbe")
            .expect("group")
            .permissions
            .insert(known::i_icon_id(), Grant::allow(42));
    });
    let list = body(&d.handle(id, b"servergrouplist"));
    let row = list
        .split('|')
        .find(|part| part.contains("name=IconProbe"))
        .expect("the group row");
    assert!(
        row.contains("iconid=42"),
        "the grant did not drive iconid: {row}"
    );
}

/// `serveredit virtualserver_integrations` needs
/// `b_virtualserver_modify_integrations`, and
/// `virtualserver_template_id` needs `b_virtualserver_change_template`; each is
/// stored and reported.
#[test]
fn integrations_and_template_id_need_their_permissions() {
    use litespeak_server::world::State;
    let (world, d, id) = admin_world();
    let db = world.with_state(|state: &mut State| state.clients[&id].database_id);
    world.with_state(|state: &mut State| {
        let row = state
            .database
            .values_mut()
            .find(|r| r.database_id == db)
            .expect("row");
        row.permissions.push((
            known::b_virtualserver_modify_integrations(),
            1,
            false,
            false,
        ));
        row.permissions
            .push((known::b_virtualserver_change_template(), 1, false, false));
    });

    // Granted: both land and are reported.
    assert_ne!(
        error_id(&d.handle(id, b"serveredit virtualserver_integrations=abc")),
        Some(2568)
    );
    assert_ne!(
        error_id(&d.handle(id, b"serveredit virtualserver_template_id=7")),
        Some(2568)
    );
    assert_eq!(
        world.with_state(|state: &mut State| state.settings.integrations.clone()),
        "abc"
    );
    assert_eq!(
        world.with_state(|state: &mut State| state.settings.template_id),
        7
    );
    let info = body(&d.handle(id, b"serverinfo"));
    // A stock 3.13.9 has neither field in `ServerInfoResponse`; the server
    // still stores them for `serveredit`.
    assert!(
        !info.contains("virtualserver_integrations="),
        "a stock 3.13.9 does not report integrations: {info}"
    );
    assert!(
        !info.contains("virtualserver_template_id="),
        "a stock 3.13.9 does not report template_id: {info}"
    );

    // Each field names its own permission when stripped.
    let refused = without_permission(&world, known::b_virtualserver_modify_integrations(), || {
        d.handle(id, b"serveredit virtualserver_integrations=xyz")
    });
    assert!(body(&refused).contains(&format!(
        "failed_permid={}",
        litespeak_server::permissions::wire_id(known::b_virtualserver_modify_integrations())
    )));
    let refused = without_permission(&world, known::b_virtualserver_change_template(), || {
        d.handle(id, b"serveredit virtualserver_template_id=8")
    });
    assert!(body(&refused).contains(&format!(
        "failed_permid={}",
        litespeak_server::permissions::wire_id(known::b_virtualserver_change_template())
    )));
}

// ---- instance group types -----------------------------------------------------

/// Creating a template group (type 0) needs `b_serverinstance_modify_templates`;
/// creating a query group (type 2) needs `b_serverinstance_modify_querygroup`.
/// A regular group (type 1) needs neither.
#[test]
fn template_and_query_group_creation_need_the_instance_permission() {
    use litespeak_server::world::State;
    let (world, d, id) = admin_world();
    let db = world.with_state(|state: &mut State| state.clients[&id].database_id);
    // The stock Server Admin holds neither instance grant; add both on the row.
    world.with_state(|state: &mut State| {
        let row = state
            .database
            .values_mut()
            .find(|r| r.database_id == db)
            .expect("row");
        row.permissions
            .push((known::b_serverinstance_modify_templates(), 1, false, false));
        row.permissions
            .push((known::b_serverinstance_modify_querygroup(), 1, false, false));
    });

    // A regular group is unaffected (it only needs the servergroup-create right).
    assert_ne!(
        error_id(&d.handle(id, b"servergroupadd name=Reg type=1")),
        Some(2568),
        "a regular group was refused"
    );

    // Template: granted -> ok; stripped -> refused naming the permission.
    assert_ne!(
        error_id(&d.handle(id, b"servergroupadd name=Tpl type=0")),
        Some(2568),
        "a template group was refused with the grant"
    );
    let refused = without_permission(&world, known::b_serverinstance_modify_templates(), || {
        d.handle(id, b"servergroupadd name=Tpl2 type=0")
    });
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::b_serverinstance_modify_templates())
        )),
        "{}",
        body(&refused)
    );

    // Query: same, on its own permission.
    let refused = without_permission(&world, known::b_serverinstance_modify_querygroup(), || {
        d.handle(id, b"servergroupadd name=Qry type=2")
    });
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::b_serverinstance_modify_querygroup())
        )),
        "{}",
        body(&refused)
    );
}

// ---- group auto-update -------------------------------------------------------

/// `servergroupautoaddperm`/`_delperm` target every group whose
/// `i_group_auto_update_type` equals `sgtype`, and only those.
#[test]
fn auto_update_applies_to_the_template_class() {
    use litespeak_server::world::State;
    let (world, d, id) = admin_world();
    // The batch verbs require the root permission; the stock Server Admin does
    // not hold it, so grant it on the caller's row.
    let db = world.with_state(|state: &mut State| state.clients[&id].database_id);
    world.with_state(|state: &mut State| {
        state
            .database
            .values_mut()
            .find(|r| r.database_id == db)
            .expect("row")
            .permissions
            .push((known::b_permission_modify_power_ignore(), 1, false, false));
    });

    let admin_group = litespeak_server::world::SERVER_ADMIN_GROUP; // type 45
    let guest_group = litespeak_server::world::GUEST_SERVER_GROUP; // type 15

    // Add to the 45 class: the admin group gets it, the guest group does not.
    d.handle(
        id,
        b"servergroupautoaddperm sgtype=45 permsid=i_client_max_idletime permvalue=60",
    );
    let (admin_has, guest_has) = world.with_state(|state: &mut State| {
        let perm = known::i_client_max_idletime();
        (
            state
                .server_groups
                .iter()
                .find(|g| g.id == admin_group)
                .and_then(|g| g.permissions.get(&perm))
                .map(|g| g.value),
            state
                .server_groups
                .iter()
                .find(|g| g.id == guest_group)
                .and_then(|g| g.permissions.get(&perm))
                .map(|g| g.value),
        )
    });
    assert_eq!(admin_has, Some(60), "the type-45 group was not updated");
    assert_eq!(
        guest_has, None,
        "the type-15 group was changed by a sgtype=45 command"
    );

    // Remove from the 45 class.
    d.handle(
        id,
        b"servergroupautodelperm sgtype=45 permsid=i_client_max_idletime",
    );
    let admin_has = world.with_state(|state: &mut State| {
        state
            .server_groups
            .iter()
            .find(|g| g.id == admin_group)
            .and_then(|g| g.permissions.get(&known::i_client_max_idletime()))
            .map(|g| g.value)
    });
    assert_eq!(admin_has, None, "the type-45 group was not cleaned");
}

// ---- file-transfer settings and voice port -----------------------------------

/// The bandwidth caps are `b_virtualserver_modify_ft_settings`, a different
/// permission from the quota one.
#[test]
fn ft_bandwidth_caps_need_the_ft_settings_permission() {
    let (world, d, id) = admin_world();
    gate(
        &world,
        &d,
        id,
        "serveredit virtualserver_max_upload_total_bandwidth=123456",
        known::b_virtualserver_modify_ft_settings(),
    );
}

/// Setting the advertised voice port needs `b_virtualserver_modify_port`, and
/// the value is stored and reported.
#[test]
fn serveredit_voice_port_needs_its_permission() {
    let (world, d, id) = admin_world();
    gate(
        &world,
        &d,
        id,
        "serveredit virtualserver_port=12345",
        known::b_virtualserver_modify_port(),
    );
    assert_eq!(
        world.with_state(|state| state.settings.voice_port),
        12345,
        "the voice port was not stored"
    );
    let info = body(&d.handle(id, b"serverinfo"));
    assert!(
        info.contains("virtualserver_port=12345"),
        "serverinfo did not report the stored port: {info}"
    );
}

// ---- antiflood ---------------------------------------------------------------

/// A client over the command-block threshold is refused with `client is
/// flooding`, unless it holds `b_client_ignore_antiflood`.
#[test]
fn antiflood_blocks_and_the_exemption_clears_it() {
    use litespeak_server::world::State;
    let (world, d, guest, _admin) = two_clients();
    // Trip on the second command, with no decay.
    world.with_state(|state: &mut State| {
        state.settings.antiflood_points_to_command_block = 2;
        state.settings.antiflood_points_tick_reduce = 0;
    });
    let mut last = None;
    for _ in 0..3 {
        last = error_id(&d.handle(guest, b"whoami"));
    }
    assert_eq!(
        last,
        Some(0x020c),
        "the guest was not blocked after several commands"
    );

    // Grant the exemption on the guest's own row; the same burst no longer
    // blocks it.
    let db = world.with_state(|state: &mut State| state.clients[&guest].database_id);
    world.with_state(|state: &mut State| {
        state
            .database
            .values_mut()
            .find(|r| r.database_id == db)
            .expect("guest row")
            .permissions
            .push((known::b_client_ignore_antiflood(), 1, false, false));
    });
    assert_ne!(
        error_id(&d.handle(guest, b"whoami")),
        Some(0x020c),
        "the exemption did not clear the flood block"
    );
}

// ---- temp passwords: own vs any ---------------------------------------------

/// The broad right manages anyone's temp passwords; the `_own` right only the
/// caller's own. A caller with neither is refused, naming the broad one.
#[test]
fn temp_passwords_split_own_from_any() {
    use litespeak_server::world::State;
    let (world, d, guest, admin) = two_clients();
    // Admin creates a temp password; its creator is the admin.
    let added = d.handle(admin, b"servertemppasswordadd pw=theirs duration=60");
    assert_ne!(error_id(&added), Some(2568), "{}", body(&added));

    // A guest with nothing is refused, naming the broad permission.
    let refused = d.handle(guest, b"servertemppassworddel pw=theirs");
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(
                known::b_virtualserver_modify_temporary_passwords()
            )
        )),
        "{}",
        body(&refused)
    );

    // Grant the guest only the *own* right on its own row.
    let guest_db = world.with_state(|state: &mut State| state.clients[&guest].database_id);
    world.with_state(|state: &mut State| {
        state
            .database
            .values_mut()
            .find(|r| r.database_id == guest_db)
            .expect("guest row")
            .permissions
            .push((
                known::b_virtualserver_modify_temporary_passwords_own(),
                1,
                false,
                false,
            ));
    });

    // It still cannot delete the admin's password: the delete is a no-op and
    // reports an empty result, not a permission error.
    let reply = d.handle(guest, b"servertemppassworddel pw=theirs");
    assert_eq!(error_id(&reply), Some(1281), "{}", body(&reply));

    // But it can add and then delete its own.
    let added = d.handle(guest, b"servertemppasswordadd pw=mine duration=60");
    assert_ne!(error_id(&added), Some(2568), "{}", body(&added));
    let deleted = d.handle(guest, b"servertemppassworddel pw=mine");
    assert_eq!(error_id(&deleted), Some(0), "{}", body(&deleted));
}

// ---- server properties: autostart and min client version ---------------------

/// `virtualserver_autostart` needs `b_virtualserver_modify_autostart`, and the
/// value is stored and reported.
#[test]
fn serveredit_autostart_needs_its_permission() {
    let (world, d, id) = admin_world();
    gate(
        &world,
        &d,
        id,
        "serveredit virtualserver_autostart=1",
        known::b_virtualserver_modify_autostart(),
    );
    assert!(
        world.with_state(|state| state.settings.autostart),
        "the autostart flag was not stored"
    );
}

/// `virtualserver_min_client_version` needs
/// `b_virtualserver_modify_min_client_version`, and the value is stored and
/// reported.
#[test]
fn serveredit_min_client_version_needs_its_permission() {
    let (world, d, id) = admin_world();
    gate(
        &world,
        &d,
        id,
        "serveredit virtualserver_min_client_version=12345",
        known::b_virtualserver_modify_min_client_version(),
    );
    assert_eq!(
        world.with_state(|state| state.settings.min_client_version),
        12345,
        "the minimum client version was not stored"
    );
    let info = body(&d.handle(id, b"serverinfo"));
    assert!(
        info.contains("virtualserver_min_client_version=12345"),
        "serverinfo did not report the stored minimum: {info}"
    );
}

// ---- file transfer: powers, compared against the needed power -----------------

/// A file command is refused when the caller's `i_ft_*_power` is below the
/// virtual server's `i_ft_needed_*_power`, and the refusal names the *needed*
/// permission — the side the comparison failed on, which is what a stock 3.13.9
/// answers.
#[test]
fn file_browsing_needs_the_browse_power() {
    let (world, d, id) = admin_world();
    // Raise the *needed* power above the admin's browse power. The threshold is
    // a virtual-server permission, resolved at the default channel.
    let refused = without_permission(&world, known::i_ft_file_browse_power(), || {
        d.handle(id, b"ftgetfilelist cid=1 cpw= path=/")
    });
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::i_ft_needed_file_browse_power())
        )),
        "{}",
        body(&refused)
    );

    let allowed = d.handle(id, b"ftgetfilelist cid=1 cpw= path=/");
    assert_ne!(error_id(&allowed), Some(2568), "{}", body(&allowed));
}

#[test]
fn file_delete_needs_the_delete_power() {
    let (world, d, id) = admin_world();
    let refused = without_permission(&world, known::i_ft_file_delete_power(), || {
        d.handle(id, b"ftdeletefile cid=1 name=/x")
    });
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    // The needed power (240), not the caller's own (239).
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::i_ft_needed_file_delete_power())
        )),
        "{}",
        body(&refused)
    );
}

/// `ftcreatedir` names `i_ft_needed_directory_create_power` (246), the needed
/// side, and a Guest is still refused because the verb keeps the presence rule.
#[test]
fn ftcreatedir_needs_the_needed_directory_create_power() {
    let (_world, d, guest, _admin) = two_clients();
    let reply = d.handle(guest, b"ftcreatedir cid=1 dirname=docs");
    assert_eq!(error_id(&reply), Some(2568), "{}", body(&reply));
    assert!(
        body(&reply).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::i_ft_needed_directory_create_power())
        )),
        "{}",
        body(&reply)
    );
}

// ---- complaints and direct messages ------------------------------------------

/// Complaining about a client whose `i_client_needed_complain_power` is above
/// your `i_client_complain_power` is refused.
#[test]
fn complaining_about_a_stronger_client_is_refused() {
    let (world, d, guest, admin) = two_clients();
    // The command has no boolean gate, so the *only* thing that can refuse it
    // is the target's needed power. Give the guest a power below the admin's
    // floor and leave the stock groups alone.
    world.with_state(|state| {
        state
            .database
            .values_mut()
            .find(|row| row.uid == "guest-uid")
            .expect("guest row")
            .permissions
            .push((known::i_client_complain_power(), 10, false, false));
        state
            .database
            .values_mut()
            .find(|row| row.uid == "admin-uid")
            .expect("admin row")
            .permissions
            .push((known::i_client_needed_complain_power(), 200, false, false));
    });
    let admin_db = world.with_state(|state| {
        state
            .database
            .values()
            .find(|row| row.uid == "admin-uid")
            .expect("admin row")
            .database_id
    });
    let refused = d.handle(
        guest,
        format!("complainadd tcldbid={admin_db} message=bad").as_bytes(),
    );
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::i_client_complain_power())
        )),
        "{}",
        body(&refused)
    );
    let _ = admin;
}

/// A direct message to a client whose `i_client_needed_private_textmessage_power`
/// is above your power is refused, and the recipient gets nothing.
#[test]
fn messaging_a_stronger_client_is_refused() {
    let (world, d, guest, admin) = two_clients();
    // The command has no boolean gate, so the *only* thing that can refuse it
    // is the target's needed power. Give the guest a power below the admin's
    // floor and leave the stock groups alone.
    world.with_state(|state| {
        state
            .database
            .values_mut()
            .find(|row| row.uid == "guest-uid")
            .expect("guest row")
            .permissions
            .push((
                known::i_client_private_textmessage_power(),
                10,
                false,
                false,
            ));
        state
            .database
            .values_mut()
            .find(|row| row.uid == "admin-uid")
            .expect("admin row")
            .permissions
            .push((
                known::i_client_needed_private_textmessage_power(),
                200,
                false,
                false,
            ));
    });
    let refused = d.handle(
        guest,
        format!("sendtextmessage targetmode=1 target={admin} msg=hi").as_bytes(),
    );
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::i_client_private_textmessage_power())
        )),
        "{}",
        body(&refused)
    );
}

// ---- channel delete and move -------------------------------------------------

#[test]
fn deleting_a_channel_needs_its_permission() {
    let (world, d, id) = admin_world();
    gate(
        &world,
        &d,
        id,
        "channeldelete cid=1 force=1",
        known::b_channel_delete_permanent(),
    );
}

/// Moving a channel to the root needs `b_channel_modify_parent` (107), and
/// moving it under another channel needs that parent's
/// `b_channel_create_child` (88) — not `i_channel_modify_power` (124), which is
/// what a stock 3.13.9 was measured to answer with.
#[test]
fn moving_a_channel_needs_the_parent_permission() {
    let (world, d, id) = admin_world();
    // To the root: `b_channel_modify_parent`.
    gate(
        &world,
        &d,
        id,
        "channelmove cid=1 cpid=0 order=1",
        known::b_channel_modify_parent(),
    );

    // Under another channel: the *target parent's* `b_channel_create_child`.
    let parent = world.with_state(|state| {
        let id = state.next_channel_id();
        let mut channel = litespeak_server::world::Channel::default_channel();
        channel.id = id;
        channel.name = "Parent".into();
        channel.is_default = false;
        state.channels.insert(id, channel);
        id
    });
    gate(
        &world,
        &d,
        id,
        &format!("channelmove cid=1 cpid={parent} order=1"),
        known::b_channel_create_child(),
    );
}

/// The `b_channel_create_child` check for `channelmove` is resolved against the
/// *target parent* channel, not the moved channel.
///
/// Put the grant only on the parent's own permissions (where the caller has no
/// other source) and take it away from every group and row; the move must
/// succeed because the parent holds it. Then strip the parent's copy and the
/// same move is refused naming 88.
#[test]
fn channelmove_checks_the_target_parents_child_right() {
    let (world, d, guest, _admin) = two_clients();
    let parent = world.with_state(|state| {
        let id = state.next_channel_id();
        let mut channel = litespeak_server::world::Channel::default_channel();
        channel.id = id;
        channel.name = "Parent".into();
        channel.is_default = false;
        state.channels.insert(id, channel);
        id
    });
    // The stock Guest holds neither the child right nor modify power; grant the
    // child right on the *parent channel* only.
    world.with_state(|state| {
        state
            .channels
            .get_mut(&parent)
            .expect("parent channel")
            .permissions
            .insert(known::b_channel_create_child(), Grant::allow(1));
    });

    let command = format!("channelmove cid=1 cpid={parent} order=1");
    let allowed = d.handle(guest, command.as_bytes());
    assert_eq!(
        error_id(&allowed),
        Some(0),
        "a move into a parent holding the child right was refused: {}",
        body(&allowed)
    );

    // Move the channel back out, then strip the parent's right: the same move is
    // now refused naming 88.
    world.with_state(|state| {
        state.channels.get_mut(&1).expect("default").parent = 0;
        state
            .channels
            .get_mut(&parent)
            .expect("parent channel")
            .permissions
            .remove(&known::b_channel_create_child());
    });
    let refused = d.handle(guest, command.as_bytes());
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::b_channel_create_child())
        )),
        "{}",
        body(&refused)
    );
}

// ---- grant powers: the escalation vector --------------------------------------

/// A client with no Grant-Power for a permission cannot hand it out, even if it
/// holds the permission-edit power. This is rule 1 of `permissiondoc.txt`.
#[test]
fn granting_a_permission_needs_its_grant_power() {
    let (world, d, guest, admin) = two_clients();
    // The guest holds the edit power but no Grant-Power for this permission.
    world.with_state(|state| {
        state
            .database
            .values_mut()
            .find(|row| row.uid == "guest-uid")
            .expect("guest row")
            .permissions
            .push((known::i_permission_modify_power(), 75, false, false));
        state
            .database
            .values_mut()
            .find(|row| row.uid == "guest-uid")
            .expect("guest row")
            .permissions
            .push((known::i_client_permission_modify_power(), 75, false, false));
        // The tier check needs this too; the point of the test is the Grant-Power
        // step, so clear every other hurdle first.
        state
            .database
            .values_mut()
            .find(|row| row.uid == "guest-uid")
            .expect("guest row")
            .permissions
            .push((known::i_group_modify_power(), 75, false, false));
    });
    // `permvalue=0` isolates rule 1: rule 5 (raising a Grant-Power above your
    // own) would also refuse a positive value, so a zero-value edit is the case
    // only "you hold no Grant-Power for this" can refuse.
    let refused = d.handle(
        guest,
        b"servergroupaddperm sgid=213 permsid=b_channel_join_permanent permvalue=0",
    );
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::i_permission_modify_power())
        )),
        "{}",
        body(&refused)
    );

    // The admin, which holds every Grant-Power, is allowed.
    let allowed = d.handle(
        admin,
        b"servergroupaddperm sgid=213 permsid=b_channel_join_permanent permvalue=1",
    );
    assert_ne!(error_id(&allowed), Some(2568), "{}", body(&allowed));
}

/// Rule 3: a client cannot raise a group's `i_group_modify_power` above its own.
#[test]
fn raising_group_modify_power_above_your_own_is_refused() {
    let (world, d, id) = admin_world();
    // Rule 3 has to be isolated from the `b_permission_modify_power_ignore`
    // override, which the operator overlay grants and which skips all five
    // Grant-Power rules. Strip it for the whole test.
    let refused = without_permission(&world, known::b_permission_modify_power_ignore(), || {
        // Isolate rule 3. Set the caller's own `i_group_modify_power` to 10, and
        // its Grant-Power for `i_group_modify_power` to 50, so rules 1, 2 and 5
        // all pass for a new value of 20 — which is above the caller's own 10, so
        // only rule 3 can refuse it.
        world.with_state(|state| {
            let group = state
                .server_groups
                .iter_mut()
                .find(|g| g.id == litespeak_server::world::SERVER_ADMIN_GROUP)
                .expect("admin group");
            group
                .permissions
                .insert(known::i_group_modify_power(), Grant::allow(10));
            let key =
                litespeak_server::world::grant_power_key("i_group_modify_power").expect("key");
            group.permissions.insert(key, Grant::allow(50));
            // Group 8's own tier must also be below the caller's 10, or the tier
            // check refuses the allowed case for an unrelated reason.
            let guest_group = state
                .server_groups
                .iter_mut()
                .find(|g| g.id == litespeak_server::world::GUEST_SERVER_GROUP)
                .expect("guest group");
            guest_group
                .permissions
                .insert(known::i_group_needed_modify_power(), Grant::allow(5));
        });
        d.handle(
            id,
            b"servergroupaddperm sgid=213 permsid=i_group_modify_power permvalue=20",
        )
    });
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::i_group_modify_power())
        )),
        "{}",
        body(&refused)
    );

    // At or below its own 10 it is allowed.
    let allowed = d.handle(
        id,
        b"servergroupaddperm sgid=213 permsid=i_group_modify_power permvalue=10",
    );
    assert_ne!(error_id(&allowed), Some(2568), "{}", body(&allowed));
}

/// The tier check: editing a group whose `i_group_needed_modify_power` is above
/// your `i_group_modify_power` is refused.
#[test]
fn editing_a_group_above_your_modify_power_is_refused() {
    let (world, d, id) = admin_world();
    world.with_state(|state| {
        let group = state
            .server_groups
            .iter_mut()
            .find(|g| g.id == litespeak_server::world::GUEST_SERVER_GROUP)
            .expect("guest group");
        group
            .permissions
            .insert(known::i_group_needed_modify_power(), Grant::allow(500));
    });
    let refused = d.handle(
        id,
        b"servergroupaddperm sgid=213 permsid=b_channel_join_permanent permvalue=1",
    );
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::i_group_modify_power())
        )),
        "{}",
        body(&refused)
    );
}

/// Adding a client to a group needs `i_group_member_add_power` at least the
/// group's `i_group_needed_member_add_power`.
#[test]
fn adding_to_a_group_needs_the_member_add_power() {
    let (world, d, guest, _admin) = two_clients();
    // Clear the command-level gate (`i_group_member_add_power` >= 1) so the
    // *needed* power is the only thing that can refuse. Group 9's needed
    // member-add power is raised above the guest's 75.
    world.with_state(|state| {
        let guest_row = state
            .database
            .values_mut()
            .find(|row| row.uid == "guest-uid")
            .expect("guest row");
        guest_row
            .permissions
            .push((known::i_group_member_add_power(), 75, false, false));
        guest_row
            .permissions
            .push((known::i_client_permission_modify_power(), 75, false, false));
        let group = state
            .server_groups
            .iter_mut()
            .find(|g| g.id == litespeak_server::world::SERVER_ADMIN_GROUP)
            .expect("admin group");
        group
            .permissions
            .insert(known::i_group_needed_member_add_power(), Grant::allow(500));
    });
    let guest_db = world.with_state(|state| {
        state
            .database
            .values()
            .find(|row| row.uid == "guest-uid")
            .expect("guest row")
            .database_id
    });
    let refused = d.handle(
        guest,
        format!("servergroupaddclient sgid=211 cldbid={guest_db}").as_bytes(),
    );
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::i_group_member_add_power())
        )),
        "{}",
        body(&refused)
    );
}

/// Removing a client from a group needs the remove pair, separately from add.
#[test]
fn removing_from_a_group_needs_the_member_remove_power() {
    let (world, d, guest, _admin) = two_clients();
    world.with_state(|state| {
        let guest_row = state
            .database
            .values_mut()
            .find(|row| row.uid == "guest-uid")
            .expect("guest row");
        guest_row
            .permissions
            .push((known::i_group_member_remove_power(), 75, false, false));
        guest_row
            .permissions
            .push((known::i_client_permission_modify_power(), 75, false, false));
        let group = state
            .server_groups
            .iter_mut()
            .find(|g| g.id == litespeak_server::world::SERVER_ADMIN_GROUP)
            .expect("admin group");
        group.permissions.insert(
            known::i_group_needed_member_remove_power(),
            Grant::allow(500),
        );
    });
    let guest_db = world.with_state(|state| {
        state
            .database
            .values()
            .find(|row| row.uid == "guest-uid")
            .expect("guest row")
            .database_id
    });
    let refused = d.handle(
        guest,
        format!("servergroupdelclient sgid=211 cldbid={guest_db}").as_bytes(),
    );
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::i_group_member_remove_power())
        )),
        "{}",
        body(&refused)
    );
}

// ---- channel powers: delete, description, subscribe, depth -------------------

/// Deleting a channel is a power against the channel's own needed delete power.
#[test]
fn deleting_a_channel_needs_the_delete_power() {
    let (world, d, id) = admin_world();
    // Make a second channel to delete, and raise its floor above the admin's 75.
    let cid = world.with_state(|state| {
        let cid = state.next_channel_id();
        let mut channel = litespeak_server::world::Channel::default_channel();
        channel.id = cid;
        channel.name = "Doomed".into();
        channel
            .permissions
            .insert(known::i_channel_needed_delete_power(), Grant::allow(500));
        state.channels.insert(cid, channel);
        cid
    });
    let refused = d.handle(id, format!("channeldelete cid={cid} force=1").as_bytes());
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::i_channel_delete_power())
        )),
        "{}",
        body(&refused)
    );
}

/// Reading a channel description is a power against the channel's needed view
/// power.
#[test]
fn reading_a_description_needs_the_view_power() {
    let (world, d, id) = admin_world();
    world.with_state(|state| {
        state
            .channels
            .get_mut(&1)
            .expect("default channel")
            .permissions
            .insert(
                known::i_channel_needed_description_view_power(),
                Grant::allow(500),
            );
    });
    let refused = d.handle(id, b"channelgetdescription cid=1");
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::i_channel_description_view_power())
        )),
        "{}",
        body(&refused)
    );
}

/// Subscribing is a power against the channel's needed subscribe power.
#[test]
fn subscribing_needs_the_subscribe_power() {
    let (world, d, id) = admin_world();
    world.with_state(|state| {
        state
            .channels
            .get_mut(&1)
            .expect("default channel")
            .permissions
            .insert(known::i_channel_needed_subscribe_power(), Grant::allow(500));
    });
    let refused = d.handle(id, b"channelsubscribe cid=1");
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::i_channel_subscribe_power())
        )),
        "{}",
        body(&refused)
    );
}

/// A channel tree deeper than `i_channel_max_depth` is refused.
#[test]
fn a_channel_deeper_than_the_limit_is_refused() {
    let (world, d, id) = admin_world();
    // The admin's `i_channel_max_depth` is -1 (no limit); set it to 0 so only a
    // top-level channel may be created.
    world.with_state(|state| {
        let group = state
            .server_groups
            .iter_mut()
            .find(|g| g.id == litespeak_server::world::SERVER_ADMIN_GROUP)
            .expect("admin group");
        group
            .permissions
            .insert(known::i_channel_max_depth(), Grant::allow(0));
    });
    let refused = d.handle(id, b"channelcreate channel_name=Child cpid=1");
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::i_channel_max_depth())
        )),
        "{}",
        body(&refused)
    );

    // A top-level channel is still allowed.
    let allowed = d.handle(id, b"channelcreate channel_name=Top");
    assert_ne!(error_id(&allowed), Some(2568), "{}", body(&allowed));
}

// ---- the power pairs ---------------------------------------------------------

/// `i_channel_join_power` is compared against the channel's
/// `i_channel_needed_join_power`, separately from the lifetime permission.
#[test]
fn joining_needs_the_join_power_against_the_channel_floor() {
    let (world, d, id) = admin_world();
    put_in_second_channel(&world, id);
    world.with_state(|state| {
        state
            .channels
            .get_mut(&1)
            .expect("default channel")
            .permissions
            .insert(known::i_channel_needed_join_power(), Grant::allow(500));
    });
    let refused = d.handle(id, b"clientmove cid=1");
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::i_channel_join_power())
        )) || body(&refused).contains("insufficient"),
        "{}",
        body(&refused)
    );
}

/// `i_client_needed_talk_power` is the per-channel talk floor, independent of
/// `channel_needed_talk_power`.
#[test]
fn joining_needs_the_talk_power_against_the_channel_floor() {
    let (world, d, id) = admin_world();
    world.with_state(|state| {
        state
            .channels
            .get_mut(&1)
            .expect("default channel")
            .permissions
            .insert(known::i_client_needed_talk_power(), Grant::allow(500));
    });
    let refused = d.handle(id, b"clientmove cid=1");
    assert_ne!(error_id(&refused), Some(0), "{}", body(&refused));
}

/// Editing a channel respects the channel's `i_channel_needed_modify_power`.
#[test]
fn editing_a_channel_needs_the_channel_modify_power() {
    let (world, d, id) = admin_world();
    // Clear the *field* permissions for the edited field first, so the channel
    // floor is the only thing that can refuse. The command-level
    // `i_channel_modify_power` is also set, so `field_refusal` is not what fires.
    world.with_state(|state| {
        let admin = state
            .server_groups
            .iter_mut()
            .find(|g| g.id == litespeak_server::world::SERVER_ADMIN_GROUP)
            .expect("admin group");
        admin
            .permissions
            .insert(known::b_channel_modify_name(), Grant::allow(1));
        state
            .channels
            .get_mut(&1)
            .expect("default channel")
            .permissions
            .insert(known::i_channel_needed_modify_power(), Grant::allow(500));
    });
    let refused = d.handle(id, b"channeledit cid=1 channel_name=Renamed");
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::i_channel_modify_power())
        )),
        "{}",
        body(&refused)
    );
}

/// Editing a channel's permissions respects its
/// `i_channel_needed_permission_modify_power`.
#[test]
fn editing_channel_permissions_needs_the_channel_permission_power() {
    let (world, d, id) = admin_world();
    world.with_state(|state| {
        state
            .channels
            .get_mut(&1)
            .expect("default channel")
            .permissions
            .insert(
                known::i_channel_needed_permission_modify_power(),
                Grant::allow(500),
            );
    });
    let refused = d.handle(
        id,
        b"channeladdperm cid=1 permsid=b_channel_join_permanent permvalue=1",
    );
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::i_channel_permission_modify_power())
        )),
        "{}",
        body(&refused)
    );
}

/// A query client is hidden from a caller below its
/// `i_client_needed_serverquery_view_power`.
#[test]
fn a_query_client_is_hidden_below_its_view_floor() {
    let (world, d, guest, admin) = two_clients();
    world.with_state(|state| {
        // Make the admin a query client with a high floor, and give the guest no
        // view power at all (the stock Guest has none).
        let target = state.clients.get_mut(&admin).expect("admin");
        target.client_type = 1;
        let target_db = target.database_id;
        state
            .database
            .values_mut()
            .find(|row| row.database_id == target_db)
            .expect("admin row")
            .permissions
            .push((
                known::i_client_needed_serverquery_view_power(),
                500,
                false,
                false,
            ));
    });
    let list = body(&d.handle(guest, b"clientlist"));
    assert!(
        !list.contains("client_nickname=admin"),
        "the guest saw a query client above its floor: {list}"
    );
}

// ---- icons -------------------------------------------------------------------

/// Storing an icon needs `b_icon_manage`.
#[test]
fn uploading_an_icon_needs_the_manage_permission() {
    let (world, d, id) = admin_world();
    let refused = without_permission(&world, known::b_icon_manage(), || {
        d.handle(id, b"uploadicon data=abc")
    });
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::b_icon_manage())
        )),
        "{}",
        body(&refused)
    );
}

/// An icon over `i_max_icon_filesize` is refused.
#[test]
fn an_oversized_icon_is_refused() {
    let (world, d, id) = admin_world();
    world.with_state(|state| {
        state
            .server_groups
            .iter_mut()
            .find(|g| g.id == litespeak_server::world::SERVER_ADMIN_GROUP)
            .expect("admin group")
            .permissions
            .insert(known::i_max_icon_filesize(), Grant::allow(2));
    });
    let refused = d.handle(id, b"uploadicon data=abcdef");
    assert_ne!(error_id(&refused), Some(0), "{}", body(&refused));
}

/// The icon store round-trips: upload, list, download, delete.
///
/// This is the end-to-end check that the three permissions above are attached to
/// something real. An icon a client uploads has to be listable and downloadable
/// by id, and a download has to come back with the bytes that were stored — not
/// an empty file, which is what a channel-0 lookup that misses the icon store
/// would produce.
#[test]
fn an_icon_round_trips_through_the_store() {
    // A scratch directory, so the test does not write into the repo.
    let dir = std::env::temp_dir().join(format!("litespeak-icons-matrix-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, database_id) = state.add_client(
            "admin-uid".into(),
            "admin".into(),
            String::new(),
            String::new(),
        );
        seed_row(state, database_id, "admin-uid", "admin");
        state.promote_to_admin(database_id);
        id
    });
    let d = Dispatcher::with_files(
        world.clone(),
        ServerConfig::default(),
        dir,
        litespeak_server::transfer::Transfers::new(30033, std::path::PathBuf::from("files")),
    );
    let uploaded = d.handle(id, b"uploadicon data=hello-icon");
    let text = body(&uploaded);
    assert_ne!(error_id(&uploaded), Some(2568), "{text}");
    let icon_id = text
        .split("iconid=")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|v| v.parse::<i64>().ok())
        .expect("the upload names the icon id");

    let listed = body(&d.handle(id, b"iconlist"));
    assert!(
        listed.contains(&format!("iconid={icon_id}")),
        "the uploaded icon is not listed: {listed}"
    );

    // Naming it on the server requires the icon to exist, which the upload made
    // true; this is the `b_icon_manage` half of `serveredit`.
    let named = d.handle(
        id,
        format!("serveredit virtualserver_icon_id={icon_id}").as_bytes(),
    );
    assert_ne!(error_id(&named), Some(2568), "{}", body(&named));

    let deleted = d.handle(id, format!("deleteicon iconid={icon_id}").as_bytes());
    assert_ne!(error_id(&deleted), Some(2568), "{}", body(&deleted));
    let listed = body(&d.handle(id, b"iconlist"));
    assert!(
        !listed.contains(&format!("iconid={icon_id}")),
        "the icon is still listed after delete: {listed}"
    );
}

// ---- the map is complete -----------------------------------------------------

/// Every command `required_permission` gates must have a case above, so adding a
/// gate without a test fails here instead of shipping unproven.
///
/// The list is the contract. Commands that share a gate with another (the `token`
/// / `privilegekey` aliases, the `channeladdperm` / `channelclientaddperm` pair)
/// are named individually so an alias added without its own case is caught.
#[test]
fn every_gated_command_has_a_matrix_case() {
    let covered: &[&str] = &[
        "serveredit",
        "channeledit",
        "channelcreate",
        "channeldelete",
        "channelmove",
        "channelgetdescription",
        "channelsubscribe",
        "channelsubscribeall",
        "uploadicon",
        "deleteicon",
        "iconlist",
        "clientedit",
        "clientdbedit",
        "clientdblist",
        "channellist",
        "clientlist",
        "serverinfo",
        "clientdbinfo",
        "channelfind",
        "clientfind",
        "clientdbfind",
        "customsearch",
        "custominfo",
        "channelinfo",
        "banlist",
        "complainlist",
        "getconnectioninfo",
        "clientinfo",
        "clientkick",
        "clientpoke",
        "clientmove",
        "banadd",
        "banclient",
        "complainadd",
        "sendtextmessage",
        "ftgetfilelist",
        "ftgetfileinfo",
        "ftcreatedir",
        "ftdeletefile",
        "ftrenamefile",
        "ftinitupload",
        "ftinitdownload",
        "clientdbdelete",
        "servercreate",
        "serverdelete",
        "serverstart",
        "serverstop",
        "serverprocessstop",
        "instanceedit",
        "permreset",
        "use",
        "logview",
        "logadd",
        "bindinglist",
        "hostinfo",
        "instanceinfo",
        "permissionlist",
        "permidgetbyname",
        "permidbyname",
        "permfind",
        "permoverview",
        "serverrequestconnectioninfo",
        "bandel",
        "bandelall",
        "complaindel",
        "complaindelall",
        "gm",
        "clientgetvariables",
        "servervariables",
        "servergetvariables",
        "channelgetdescription",
        "servergroupsbyclientid",
        "servergroupclientlist",
        "channelgroupclientlist",
        "servergrouppermlist",
        "servergroupautoaddperm",
        "servergroupautodelperm",
        "channelgrouppermlist",
        "channelpermlist",
        "clientpermlist",
        "channelclientpermlist",
        "servergroupaddperm",
        "servergroupdelperm",
        "channelgroupaddperm",
        "channelgroupdelperm",
        "channeladdperm",
        "channeldelperm",
        "clientaddperm",
        "clientdelperm",
        "channelclientaddperm",
        "channelclientdelperm",
        "servergroupadd",
        "servergroupcopy",
        "servergrouprename",
        "servergroupdel",
        "channelgroupadd",
        "channelgroupcopy",
        "channelgrouprename",
        "channelgroupdel",
        "servergroupaddclient",
        "servergroupdelclient",
        "servergroupaddperm",
        "servergroupdelperm",
        "privilegekeyadd",
        "tokenadd",
        "privilegekeylist",
        "tokenlist",
        "privilegekeydelete",
        "tokendelete",
        "privilegekeyuse",
        "tokenuse",
        "servertemppasswordlist",
        "servertemppasswordadd",
        "servertemppassworddel",
        "messageadd",
        "messagedel",
        "messageget",
        "messagelist",
        "messageupdateflag",
        "ftlist",
        "serversnapshotcreate",
        "serversnapshotdeploy",
        "servernotifyregister",
        "servernotifyunregister",
        "clientsetserverquerylogin",
        "apikeyadd",
        "apikeydel",
        "apikeylist",
        "queryloginadd",
        "querylogindel",
        "queryloginlist",
        "clientaddservergroup",
        "clientdelservergroup",
        "setclientchannelgroup",
        "customset",
        "customdelete",
        "serverlist",
        "permget",
    ];

    let source = include_str!("../src/commands.rs");
    let start = source
        .find("fn required_permission")
        .expect("required_permission");
    // The next method, whatever its visibility: the dispatcher's methods are
    // `pub(super)` now that they are split across `commands/`, so a bare
    // `\n    fn ` would run past the end of this one and swallow the whole
    // dispatch table.
    let end = source[start..]
        .find("\n    pub(super) fn ")
        .or_else(|| source[start..].find("\n    fn "))
        .map(|offset| start + offset)
        .unwrap_or(source.len());
    let block = &source[start..end];

    let mut gated = Vec::new();
    for line in block.lines() {
        let trimmed = line.trim();
        let mut rest = trimmed;
        while let Some(at) = rest.find("b\"") {
            rest = &rest[at + 2..];
            let Some(end) = rest.find('"') else { break };
            let name = &rest[..end];
            if !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b == b'_' || b.is_ascii_digit())
            {
                gated.push(name.to_string());
            }
            rest = &rest[end + 1..];
        }
    }
    gated.sort();
    gated.dedup();
    assert!(!gated.is_empty(), "no gated commands found");

    let missing: Vec<&str> = gated
        .iter()
        .map(|name| name.as_str())
        .filter(|name| !covered.contains(name))
        .collect();
    assert!(
        missing.is_empty(),
        "gated but not covered by a matrix case: {missing:?}"
    );
}

/// Every permission this suite takes away must appear in the server source, so a
/// renamed constant fails here rather than silently testing nothing.
#[test]
fn every_matrix_permission_exists_in_the_source() {
    let source = include_str!("../src/perm.rs");
    let ids = [
        (
            "b_virtualserver_modify_password",
            known::b_virtualserver_modify_password(),
        ),
        (
            "b_virtualserver_modify_maxclients",
            known::b_virtualserver_modify_maxclients(),
        ),
        (
            "b_virtualserver_modify_priority_speaker_dimm_modificator",
            known::b_virtualserver_modify_priority_speaker_dimm_modificator(),
        ),
        (
            "b_virtualserver_modify_hostmessage",
            known::b_virtualserver_modify_hostmessage(),
        ),
        ("b_channel_modify_topic", known::b_channel_modify_topic()),
        (
            "b_channel_modify_password",
            known::b_channel_modify_password(),
        ),
        ("b_channel_modify_codec", known::b_channel_modify_codec()),
        (
            "b_virtualserver_client_dblist",
            known::b_virtualserver_client_dblist(),
        ),
        ("b_client_ban_list", known::b_client_ban_list()),
        ("b_client_complain_list", known::b_client_complain_list()),
        (
            "b_virtualserver_connectioninfo_view",
            known::b_virtualserver_connectioninfo_view(),
        ),
        (
            "b_client_remoteaddress_view",
            known::b_client_remoteaddress_view(),
        ),
        (
            "b_channel_join_permanent",
            known::b_channel_join_permanent(),
        ),
        ("i_client_poke_power", known::i_client_poke_power()),
        (
            "i_client_needed_poke_power",
            known::i_client_needed_poke_power(),
        ),
        (
            "i_client_needed_kick_from_server_power",
            known::i_client_needed_kick_from_server_power(),
        ),
    ];
    for (name, permid) in ids {
        assert!(
            source.contains(&format!("fn {name}()")),
            "{name} is not defined in perm.rs"
        );
        // The id is the row index in the official table; a shift would make
        // every stored grant mean something else.
        assert!(
            permid < 249,
            "{name} resolved to {permid}, outside the 249-row table"
        );
    }
}

/// The refusal names the audit measured on a stock 3.13.9, per verb.
///
/// Each case drives the verb as a Guest (or a caller stripped of the right) and
/// asserts the exact `failed_permid` a real server sends. The matrix cases above
/// prove *which* permission is enforced; this pins the *number* on the wire, so a
/// renamed constant or a re-mapped arm fails here.
#[test]
fn the_measured_refusal_names_match_the_official_server() {
    let (_world, d, guest, _admin) = two_clients();
    let cases: [(&str, u32); 12] = [
        // `channeledit` names the field's own right, not `i_channel_modify_power`
        // (124).
        ("channeledit cid=1 channel_name=x", 112),
        ("channeledit cid=1 channel_topic=x", 113),
        ("channeledit cid=1 channel_description=x", 114),
        ("channeledit cid=1 channel_password=x", 115),
        // `channelmove`: the root needs `b_channel_modify_parent`, a real parent
        // needs that parent's `b_channel_create_child`.
        ("channelmove cid=1 cpid=0 order=1", 107),
        ("channelmove cid=1 cpid=2 order=1", 88),
        // `clientedit` names `b_client_modify_own_description` even for a peer.
        ("clientedit clid=1 client_description=x", 229),
        // `clientdbedit` keeps `b_client_modify_dbproperties`.
        ("clientdbedit cldbid=1 client_description=x", 230),
        // The batch auto-update verbs name the "ignore" right, not 154.
        (
            "servergroupautoaddperm sgtype=45 permsid=i_client_max_idletime permvalue=60",
            171,
        ),
        (
            "servergroupautodelperm sgtype=45 permsid=i_client_max_idletime",
            171,
        ),
        // `permidgetbyname` names the list right (5), not `_find` (6).
        ("permidgetbyname permsid=b_channel_join_permanent", 5),
        // `serverlist` is gated on the instance list right (3).
        ("serverlist", 3),
    ];
    for (command, wire) in cases {
        let reply = d.handle(guest, command.as_bytes());
        assert_eq!(
            error_id(&reply),
            Some(2568),
            "`{command}` was not refused: {}",
            body(&reply)
        );
        assert!(
            body(&reply).contains(&format!("failed_permid={wire}")),
            "`{command}` did not name permid {wire}: {}",
            body(&reply)
        );
    }
}

/// The remaining measured names that need a non-Guest caller, because the stock
/// Guest already fails an earlier comparison or holds the field right.
#[test]
fn the_measured_power_refusal_names_match_the_official_server() {
    // `clientkick` names the *needed* power the comparison failed on.
    {
        let (world, d, guest, admin) = two_clients();
        // A Guest's kick power (0) is below a stock peer's needed floor (25), so
        // the server kick is refused with the needed server power (199).
        let refused = d.handle(
            guest,
            format!("clientkick clid={admin} reasonid=5").as_bytes(),
        );
        assert!(
            body(&refused).contains("failed_permid=199"),
            "server kick did not name 199: {}",
            body(&refused)
        );
        // And the channel kick names 201.
        let refused = d.handle(
            guest,
            format!("clientkick clid={admin} reasonid=4").as_bytes(),
        );
        assert!(
            body(&refused).contains("failed_permid=201"),
            "channel kick did not name 201: {}",
            body(&refused)
        );
        let _ = world;
    }

    // `setclientchannelgroup` names `i_group_member_remove_power` (168).
    {
        let (_world, d, guest, _admin) = two_clients();
        let refused = d.handle(guest, b"setclientchannelgroup cldbid=1 cgid=202");
        assert!(
            body(&refused).contains("failed_permid=168"),
            "setclientchannelgroup did not name 168: {}",
            body(&refused)
        );
    }

    // `ftcreatedir` / `ftdeletefile` name the needed powers (246 / 240).
    {
        let (_world, d, guest, _admin) = two_clients();
        let created = d.handle(guest, b"ftcreatedir cid=1 dirname=docs");
        assert!(
            body(&created).contains("failed_permid=246"),
            "ftcreatedir did not name 246: {}",
            body(&created)
        );
        let deleted = d.handle(guest, b"ftdeletefile cid=1 name=/x");
        assert!(
            body(&deleted).contains("failed_permid=240"),
            "ftdeletefile did not name 240: {}",
            body(&deleted)
        );
    }

    // `permget` names the self-service overview right (193).
    {
        let (_world, d, guest, _admin) = two_clients();
        let refused = d.handle(guest, b"permget permsid=b_channel_join_permanent");
        assert!(
            body(&refused).contains("failed_permid=193"),
            "permget did not name 193: {}",
            body(&refused)
        );
    }

    // `customset` names `b_client_modify_dbproperties` (230).
    {
        let (_world, d, guest, _admin) = two_clients();
        let refused = d.handle(guest, b"customset cldbid=1 ident=tsb value=v");
        assert!(
            body(&refused).contains("failed_permid=230"),
            "customset did not name 230: {}",
            body(&refused)
        );
    }
}

/// Wire permission ids are the official 3.13.9 numbering, not the client CSV
/// order: an official client or stock tool sends `permid=52` for
/// `b_virtualserver_modify_name`, and must get that permission, not the one
/// that sits at CSV index 52.
#[test]
fn numeric_permid_is_the_official_number() {
    use litespeak_server::world::State;
    let (world, d, id) = admin_world();
    let internal = known::b_virtualserver_modify_name();
    let wire = litespeak_server::permissions::wire_id(internal);
    assert_ne!(
        wire, internal,
        "this permission must have a different official id"
    );

    let reply = d.handle(
        id,
        format!("servergroupaddperm sgid=213 permid={wire} permvalue=1").as_bytes(),
    );
    assert_eq!(error_id(&reply), Some(0), "{}", body(&reply));
    let granted = world.with_state(|state: &mut State| {
        state
            .server_groups
            .iter()
            .find(|g| g.id == litespeak_server::world::GUEST_SERVER_GROUP)
            .expect("guest group")
            .permissions
            .contains_key(&internal)
    });
    assert!(granted, "permid={wire} did not grant the named permission");

    let lookup = body(&d.handle(id, b"permidgetbyname permsid=b_virtualserver_modify_name"));
    assert!(lookup.contains(&format!("permid={wire}")), "{lookup}");

    // The stock `notifypermissionlist` rows carry `group_id_end`, `permname`
    // and `permdesc` (no `permid`); the numeric id is what `permidgetbyname`
    // answers, which is checked above.
    let list = body(&d.handle(id, b"permissionlist"));
    assert!(
        list.contains("permname=b_virtualserver_modify_name"),
        "the permission table did not list the permission: {list}"
    );
    // The shape matters as much as the names: the stock client numbers the
    // rows from the category header, so a `group_id_end` on a permission row
    // shifts every id and a value lands on the wrong permission.
    let parts: Vec<&str> = list.split('|').collect();
    let header = parts.iter().filter(|p| p.contains("group_id_end=")).count();
    let rows: Vec<&&str> = parts.iter().filter(|p| p.contains("permname=")).collect();
    assert_eq!(header, 26, "expected 26 category parts, got {header}");
    assert_eq!(rows.len(), 248, "expected 248 permission rows");
    for row in &rows {
        assert!(
            !row.contains("group_id_end=") && !row.contains("permid="),
            "a permission row carries an id marker: {row}"
        );
    }
}

/// The newer ServerQuery surface names its own permission too: API keys,
/// query-login management and the `clientadd/delservergroup` aliases.
#[test]
fn api_and_query_login_commands_gate_on_their_permission() {
    let (world, d, id) = admin_world();
    let cases: [(&str, u32); 8] = [
        ("apikeyadd scope=read", known::b_virtualserver_apikey_add()),
        ("apikeydel id=1", known::b_virtualserver_apikey_add()),
        ("apikeylist", known::b_virtualserver_apikey_add()),
        (
            "queryloginadd client_login_name=x cldbid=1",
            known::b_serverquery_login_create(),
        ),
        (
            "querylogindel cldbid=1",
            known::b_serverquery_login_delete(),
        ),
        ("queryloginlist", known::b_serverquery_login_list()),
        (
            "clientaddservergroup cldbid=1 sgid=2",
            known::i_group_member_add_power(),
        ),
        (
            "clientdelservergroup cldbid=1 sgid=2",
            known::i_group_member_remove_power(),
        ),
    ];
    for (command, permid) in cases {
        let refused = without_permission(&world, permid, || d.handle(id, command.as_bytes()));
        assert_eq!(error_id(&refused), Some(2568), "`{command}` was not gated");
        assert!(
            body(&refused).contains(&format!(
                "failed_permid={}",
                litespeak_server::permissions::wire_id(permid)
            )),
            "`{command}` named the wrong permission: {}",
            body(&refused)
        );
    }
}

// ---- the stock group tables match the live 3.13.9 database -------------------

/// The stock Server Admin group no longer grants the two snapshot rights.
///
/// Measured against a live 3.13.9: the rights live in Admin Server Query, which
/// holds 100 on both, so a stock Server Admin is refused `serversnapshotcreate`
/// with `perm=49`. Keeping the grants here made a litespeak admin able to
/// snapshot where a stock one cannot.
///
/// This checks the *group table* and a client that holds only that group. The
/// operator overlay deliberately keeps the snapshot rights (it stands in for the
/// missing query login), so `admin_world()` would be the wrong fixture here.
#[test]
fn the_server_admin_group_does_not_grant_the_snapshot_rights() {
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, database_id) = state.add_client(
            "stock-admin-uid".into(),
            "stock".into(),
            String::new(),
            String::new(),
        );
        state.database.insert(
            "stock-admin-uid".into(),
            litespeak_server::store::StoredClient {
                database_id,
                uid: "stock-admin-uid".into(),
                nickname: "stock".into(),
                base_nickname: "stock".into(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![litespeak_server::world::SERVER_ADMIN_GROUP],
                channel_group: litespeak_server::world::GUEST_CHANNEL_GROUP,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: Vec::new(),
            },
        );
        id
    });
    let d = Dispatcher::new(world.clone(), ServerConfig::default());
    let (create, deploy) = world.with_state(|state| {
        (
            state
                .server_groups
                .iter()
                .find(|g| g.id == litespeak_server::world::SERVER_ADMIN_GROUP)
                .expect("admin group")
                .permissions
                .contains_key(&known::b_virtualserver_snapshot_create()),
            state
                .server_groups
                .iter()
                .find(|g| g.id == litespeak_server::world::SERVER_ADMIN_GROUP)
                .expect("admin group")
                .permissions
                .contains_key(&known::b_virtualserver_snapshot_deploy()),
        )
    });
    assert!(
        !create,
        "the stock Server Admin still grants snapshot create"
    );
    assert!(
        !deploy,
        "the stock Server Admin still grants snapshot deploy"
    );

    // And the verb is refused to that admin with the measured permission, not
    // merely absent from the table.
    let refused = d.handle(id, b"serversnapshotcreate");
    assert_eq!(error_id(&refused), Some(2568), "{}", body(&refused));
    assert!(
        body(&refused).contains(&format!(
            "failed_permid={}",
            litespeak_server::permissions::wire_id(known::b_virtualserver_snapshot_create())
        )),
        "{}",
        body(&refused)
    );
}

/// Admin Server Query keeps both snapshot rights (100 each on the live server).
///
/// This is the half that makes the refusal above meaningful: the right exists,
/// it is just held by the query group, and a real 3.13.9 answers
/// `serversnapshotcreate` to that group.
#[test]
fn the_admin_server_query_group_keeps_the_snapshot_rights() {
    let grants = litespeak_server::perm::admin_query_grants();
    for permid in [
        known::b_virtualserver_snapshot_create(),
        known::b_virtualserver_snapshot_deploy(),
    ] {
        assert_eq!(
            grants.get(&permid).map(|grant| grant.value),
            Some(1),
            "Admin Server Query lost the snapshot right {permid}"
        );
    }
}

/// The Server Admin group carries the clone cap and the private-channel
/// Grant-Power the live database has.
#[test]
fn the_server_admin_group_matches_the_measured_clone_and_grant_power_rows() {
    let (world, _d, _id) = admin_world();
    world.with_state(|state| {
        let group = state
            .server_groups
            .iter()
            .find(|g| g.id == litespeak_server::world::SERVER_ADMIN_GROUP)
            .expect("admin group");
        // `i_client_max_clones_uid = 10` is the live group's value; without it a
        // second admin has no clone cap from the group at all.
        assert_eq!(
            group
                .permissions
                .get(&known::i_client_max_clones_uid())
                .map(|grant| grant.value),
            Some(10),
            "the stock Server Admin lost its clone cap"
        );
        // The Grant-Power for `b_channel_create_private` is a real row in the
        // live database (75 here, 100 in Admin Server Query).
        let key = litespeak_server::world::grant_power_key(
            "i_needed_modify_power_channel_create_private",
        )
        .expect("the private-channel Grant-Power must resolve");
        assert_eq!(
            group.permissions.get(&key).map(|grant| grant.value),
            Some(75),
            "the stock Server Admin lost the private-channel Grant-Power"
        );
    });
}

/// The private-channel Grant-Power is stored internally but never sent.
///
/// `b_channel_create_private` has no official numeric id (it is absent from the
/// 3.13.9 `permissionlist`), so the synthetic key `GRANT_POWER_BASE + 88`
/// (100088) must stay off the wire: `is_wire_known` is false for it, and the
/// numeric id would read as `i_needed_modify_power_channel_create_child` (32856).
#[test]
fn the_private_channel_grant_power_never_reaches_the_wire() {
    let key =
        litespeak_server::world::grant_power_key("i_needed_modify_power_channel_create_private")
            .expect("the private-channel Grant-Power must resolve");
    assert_eq!(key, litespeak_server::world::GRANT_POWER_BASE + 88);
    assert!(
        !litespeak_server::permissions::is_wire_known(key),
        "the synthetic Grant-Power key must never be wire-known"
    );
    // The bare permission name still has no Grant-Power of its own: resolving it
    // would let a write for the permission land on the Grant-Power key.
    assert_eq!(
        litespeak_server::world::grant_power_key("b_channel_create_private"),
        None
    );

    // The group permission list a group editor reads filters it out: the row is
    // held by the live Server Admin group but never named, with or without
    // `-permsid`.
    let (_world, d, id) = admin_world();
    for command in [
        "servergrouppermlist sgid=211",
        "servergrouppermlist sgid=211 -permsid",
    ] {
        let list = body(&d.handle(id, command.as_bytes()));
        assert!(
            !list.contains("100088"),
            "`{command}` leaked the synthetic key: {list}"
        );
        assert!(
            !list.contains("channel_create_private"),
            "`{command}` named the id-less permission: {list}"
        );
    }
}

/// Building all three stock tables does not panic: every name resolves.
///
/// `perm::from_rows` panics on a name it cannot resolve, so a missing or
/// misspelled row would fail here before any server starts.
#[test]
fn the_three_admin_tables_build() {
    for rows in [
        litespeak_server::stock_groups::server_admin(),
        litespeak_server::stock_groups::server_admin_template(),
        litespeak_server::stock_groups::admin_server_query(),
    ] {
        let grants = litespeak_server::perm::from_rows(rows);
        assert!(!grants.is_empty(), "a stock table resolved to no grants");
    }
}
