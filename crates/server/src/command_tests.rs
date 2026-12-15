use litespeak_server_commands::*;
use tsproto_packets::packets::OutPacket;

use crate::world::{Channel, World};

fn dispatcher() -> Dispatcher {
    let world = World::new();
    let client = world.with_state(|state| {
        let (id, database_id) =
            state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        // A promoted admin, so the list commands below are not refused by
        // the permission layer: these tests are about the *format* of a
        // reply, not about who may ask for it.
        state.promote_to_admin(database_id);
        state.clients[&id].clone()
    });
    assert_eq!(client.id, 1);
    Dispatcher::new(world, ServerConfig::default())
}

/// Every command is answered, and the answer carries the request's code.
///
/// A reply without it leaves the caller waiting for its timeout, which looks
/// like a lost packet rather than a missing feature.
#[test]
fn every_command_ends_with_an_error_carrying_the_return_code() {
    let dispatcher = dispatcher();
    let packets = dispatcher.handle(1, b"clientlist return_code=7");
    let last = packets.last().expect("an error packet");
    let content = last.content();
    assert!(
        content.starts_with(b"error "),
        "got {:?}",
        String::from_utf8_lossy(content)
    );
    assert!(content.windows(13).any(|w| w == b"return_code=7"));
}

#[test]
fn an_unknown_command_is_reported_not_ignored() {
    let dispatcher = dispatcher();
    let packets = dispatcher.handle(1, b"frobnicate return_code=1");
    let last = packets.last().expect("an error packet");
    let content = String::from_utf8_lossy(last.content()).into_owned();
    assert!(content.contains("id=256"), "got {content}");
}

#[test]
fn clientlist_lists_the_connected_clients() {
    let dispatcher = dispatcher();
    let packets = dispatcher.handle(1, b"clientlist");
    let list = String::from_utf8_lossy(packets[0].content()).into_owned();
    // The reply is nameless on the wire: a `response=true` message without a
    // notify name is sent as a bare argument list, and the client matches it
    // by the name it asked for.
    assert!(!list.starts_with("clientlist"), "got {list}");
    assert!(list.contains("client_nickname=probe"), "got {list}");
}

#[test]
fn channellist_lists_the_default_channel() {
    let dispatcher = dispatcher();
    let packets = dispatcher.handle(1, b"channellist");
    let list = String::from_utf8_lossy(packets[0].content()).into_owned();
    assert!(list.starts_with("channellist "), "got {list}");
    assert!(list.contains("channel_name=Default"), "got {list}");
    assert!(list.contains("channel_flag_default=1"), "got {list}");
}

/// A move reaches everyone, including the client that moved.
#[test]
fn a_move_is_announced() {
    let world = World::new();
    world.with_state(|state| {
        let (_id, _) = state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        let channel = state.next_channel_id();
        state.channels.insert(
            channel,
            Channel {
                id: channel,
                ..Channel::default_channel()
            },
        );
    });
    let dispatcher = Dispatcher::new(world, ServerConfig::default());
    // Moving yourself needs no permission, which is what a client does when
    // it joins a channel.
    let packets = dispatcher.handle(1, b"clientmove cid=2");
    let moved = String::from_utf8_lossy(packets[0].content()).into_owned();
    assert!(moved.starts_with("notifyclientmoved "), "got {moved}");
    assert!(moved.contains("ctid=2"), "got {moved}");
}

/// Talk power is resolved from `i_client_talk_power`, not a fixed number.
///
/// The field used to be hard-coded to 75, so a channel that asked for more
/// than that turned away everyone — including an admin, whose `i_client_talk_power`
/// is 75 only if nobody raised it. This pins the resolution: a client with no
/// grant cannot enter, and granting the permission lets it in.
#[test]
fn talk_power_comes_from_the_permission_not_a_fixed_number() {
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, _) = state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        let channel = state.next_channel_id();
        let mut created = Channel {
            id: channel,
            ..Channel::default_channel()
        };
        created.needed_talk_power = 100;
        state.channels.insert(channel, created);
        id
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

    // The Guest grant is 75, below the channel's 100: refused. The refusal
    // has to be a packet, not an empty reply — `ERROR_CHANNEL_INSUFFICIENT_TALK_POWER`
    // shares its numeric value with `ERROR_INSUFFICIENT_PERMISSIONS`, and an
    // early return keyed on the code alone used to swallow it.
    let reply = dispatcher.handle(id, b"clientmove cid=2");
    assert!(!reply.is_empty(), "the refusal produced no packet");
    let body = String::from_utf8_lossy(reply.last().unwrap().content()).into_owned();
    assert!(
        body.contains("id=2568"),
        "a 75-power client entered a 100 channel: {body}"
    );

    // Raise the client's talk power through its server group; the same move
    // now succeeds, which proves the gate reads the permission.
    world.with_state(|state| {
        let guest = state
            .server_groups
            .iter_mut()
            .find(|g| g.id == crate::world::GUEST_SERVER_GROUP)
            .expect("guest group");
        guest.permissions.insert(
            crate::perm::known::i_client_talk_power(),
            crate::perm::Grant::allow(120),
        );
        state.refresh_talk_power();
        assert_eq!(state.clients[&id].talk_power, 120);
    });
    let reply = dispatcher.handle(id, b"clientmove cid=2");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        body.starts_with("notifyclientmoved "),
        "the move was refused: {body}"
    );
}

/// Raising a channel's needed talk power needs its own permission.
#[test]
fn raising_needed_talk_power_needs_the_permission() {
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, _) = state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        id
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

    let reply = dispatcher.handle(id, b"channeledit cid=1 channel_needed_talk_power=100");
    let body = String::from_utf8_lossy(reply.last().unwrap().content()).into_owned();
    assert!(body.contains("id=2568"), "a guest raised the bar: {body}");
    assert_eq!(
        world.with_state(|state| state.channels[&1].needed_talk_power),
        0,
        "the value was written despite the refusal"
    );

    // Creating a channel that asks for talk power is the same permission.
    let reply = dispatcher.handle(
        id,
        b"channelcreate channel_name=Locked channel_needed_talk_power=100",
    );
    let body = String::from_utf8_lossy(reply.last().unwrap().content()).into_owned();
    assert!(
        body.contains("id=2568"),
        "a guest created a locked channel: {body}"
    );
}

/// Only a holder of `i_client_talk_power` can grant talker status.
#[test]
fn granting_talker_status_needs_talk_power() {
    let world = World::new();
    let ids = world.with_state(|state| {
        let (guest, _) =
            state.add_client("guest".into(), "guest".into(), String::new(), String::new());
        let (target, _) = state.add_client(
            "target".into(),
            "target".into(),
            String::new(),
            String::new(),
        );
        (guest, target)
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    let (guest, target) = ids;

    let reply = dispatcher.handle(
        guest,
        format!("clientedit clid={target} client_is_talker=1").as_bytes(),
    );
    let body = String::from_utf8_lossy(reply.last().unwrap().content()).into_owned();
    assert!(
        body.contains("id=2568"),
        "a guest granted talker status: {body}"
    );
    assert!(
        !world.with_state(|state| state.clients[&target].is_talker),
        "the grant was stored despite the refusal"
    );

    // A client with `i_client_talk_power` may grant it, and granting clears
    // the pending request.
    world.with_state(|state| {
        let admin = state
            .server_groups
            .iter_mut()
            .find(|g| g.id == crate::world::SERVER_ADMIN_GROUP)
            .expect("admin group");
        admin.permissions.insert(
            crate::perm::known::i_client_talk_power(),
            crate::perm::Grant::allow(75),
        );
        let database_id = state.clients[&guest].database_id;
        if let Some(client) = state.clients.get_mut(&guest) {
            client.server_groups.push(crate::world::SERVER_ADMIN_GROUP);
        }
        let _ = database_id;
    });
    world.with_state(|state| {
        if let Some(client) = state.clients.get_mut(&target) {
            client.talk_request = true;
            client.talk_request_message = "please".into();
        }
    });
    let reply = dispatcher.handle(
        guest,
        format!("clientedit clid={target} client_is_talker=1").as_bytes(),
    );
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        body.contains("client_is_talker=1"),
        "the grant did not land: {body}"
    );
    let (granted, pending) = world.with_state(|state| {
        let c = &state.clients[&target];
        (c.is_talker, c.talk_request)
    });
    assert!(granted, "talker status was not stored");
    assert!(!pending, "the answered request was left pending");
}

/// A client cannot make itself a talker through `clientupdate`.
#[test]
fn clientupdate_cannot_grant_itself_talker_status() {
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, _) = state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        id
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    dispatcher.handle(id, b"clientupdate client_is_talker=1");
    assert!(
        !world.with_state(|state| state.clients[&id].is_talker),
        "a client granted itself talker status through clientupdate"
    );
}

/// A priority speaker and a granted talker keep their voice over the limit.
///
/// `min_clients_in_channel_before_forced_silence` exists to quiet a crowded
/// channel, and both flags exist to be heard in one. This drives the same
/// relay the session uses and checks the exemption, so the flags are not
/// decorative.
#[tokio::test]
async fn a_priority_speaker_is_heard_over_the_forced_silence_limit() {
    use tokio::sync::mpsc;

    let world = World::new();
    let (speaker, listener, bystander) = world.with_state(|state| {
        let (a, _) = state.add_client("a".into(), "speaker".into(), String::new(), String::new());
        let (b, _) = state.add_client("b".into(), "listener".into(), String::new(), String::new());
        let (c, _) = state.add_client("c".into(), "third".into(), String::new(), String::new());
        state.settings.min_clients_in_channel_before_forced_silence = 2;
        (a, b, c)
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    let (tx, mut rx) = mpsc::unbounded_channel();
    world.register(listener, tx);
    let _ = bystander;

    let audio = tsproto_packets::packets::AudioData::C2S {
        id: 1,
        codec: tsproto_packets::packets::CodecType::OpusVoice,
        data: &[0u8; 4],
    };
    // Three in the channel, threshold 2: normal speech is dropped.
    crate::session::relay_audio(&dispatcher, speaker, &audio);
    assert!(rx.try_recv().is_err(), "forced silence did not apply");

    // A priority speaker is exempt.
    world.with_state(|state| {
        state.clients.get_mut(&speaker).unwrap().is_priority_speaker = true;
    });
    crate::session::relay_audio(&dispatcher, speaker, &audio);
    assert!(rx.try_recv().is_ok(), "a priority speaker was silenced");
}

/// The multi-server commands create, stop, start and delete real servers.
#[test]
fn the_virtual_server_commands_manage_the_registry() {
    let stored = crate::store::Stored::fresh(9987);
    let registry = crate::registry::Registry::with_initial(stored);
    let default = registry.default_server().expect("one server");
    let dispatcher = Dispatcher::for_server(
        registry.clone(),
        default.id,
        default.world.clone(),
        ServerConfig::default(),
        std::path::PathBuf::from("files"),
        crate::transfer::Transfers::new(30033, std::path::PathBuf::from("files")),
    );

    // Create a second server; the reply names its id. The caller is a real
    // client and is promoted first, because `servercreate` needs
    // `b_virtualserver_create`.
    default.world.with_state(|state| {
        let (id, database_id) =
            state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        assert_eq!(id, 1);
        // Group membership resolves through the database row, so a client
        // promoted before it has one is still a Guest.
        state.database.insert(
            "uid".into(),
            crate::store::StoredClient {
                database_id,
                uid: "uid".into(),
                nickname: "probe".into(),
                base_nickname: String::new(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                channel_group: crate::world::GUEST_CHANNEL_GROUP,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: vec![
                    (
                        crate::perm::known::b_virtualserver_create(),
                        1,
                        false,
                        false,
                    ),
                    (
                        crate::perm::known::b_virtualserver_delete(),
                        1,
                        false,
                        false,
                    ),
                    (
                        crate::perm::known::b_virtualserver_start_any(),
                        1,
                        false,
                        false,
                    ),
                    (
                        crate::perm::known::b_virtualserver_stop_any(),
                        1,
                        false,
                        false,
                    ),
                ],
            },
        );
        state.promote_to_admin(database_id);
    });
    let packets = dispatcher.handle(1, b"servercreate virtualserver_name=Second");
    let body = String::from_utf8_lossy(packets[0].content()).into_owned();
    assert!(body.contains("sid=2"), "got {body}");
    assert_eq!(registry.len(), 2);

    // Stop it, then start it.
    let ok = |packets: Vec<OutPacket>| {
        let last = packets.last().expect("an error packet");
        String::from_utf8_lossy(last.content()).starts_with("error id=0")
    };
    assert!(ok(dispatcher.handle(1, b"serverstop sid=2")));
    assert!(!registry.get(2).expect("server").is_running());
    assert!(ok(dispatcher.handle(1, b"serverstart sid=2")));
    assert!(registry.get(2).expect("server").is_running());

    // Deleting the server this dispatcher serves is refused.
    let refused = dispatcher.handle(1, b"serverdelete sid=1");
    let body = String::from_utf8_lossy(refused[0].content()).into_owned();
    // The wire escapes the space in the message.
    assert!(body.contains("invalid\\sserverID"), "got {body}");
    assert_eq!(registry.len(), 2);

    // Deleting another server removes it.
    assert!(ok(dispatcher.handle(1, b"serverdelete sid=2")));
    assert_eq!(registry.len(), 1);
}

/// `tokenuse` redeems a key for a client that is already connected.
///
/// It used to call `admit` with an empty nickname, which was refused for a
/// missing parameter before the token was ever looked at, so the command
/// could never succeed.
#[test]
fn tokenuse_grants_a_group_to_a_connected_client() {
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, database_id) =
            state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        state.database.insert(
            "uid".into(),
            crate::store::StoredClient {
                database_id,
                uid: "uid".into(),
                nickname: "probe".into(),
                base_nickname: String::new(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                channel_group: crate::world::GUEST_CHANNEL_GROUP,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: Vec::new(),
            },
        );
        state.clients.get_mut(&id).expect("client").database_id = database_id;
        state.tokens.push(crate::store::StoredToken {
            token: "key".into(),
            description: String::new(),
            group: crate::world::SERVER_ADMIN_GROUP,
            channel_group: 0,
            channel: 0,
            token_type: 0,
            created_at: 0,
            uses_left: 1,
        });
        id
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

    let reply = dispatcher.handle(id, b"tokenuse token=key");
    let bodies: Vec<String> = reply
        .iter()
        .map(|p| String::from_utf8_lossy(p.content()).into_owned())
        .collect();
    assert!(
        bodies.iter().any(|b| b.starts_with("notifytokenused")),
        "the token was refused: {bodies:?}"
    );

    let groups = world.with_state(|state| state.clients[&id].server_groups.clone());
    assert!(
        groups.contains(&crate::world::SERVER_ADMIN_GROUP),
        "the live client did not get the group: {groups:?}"
    );
    // Single use: the key is gone.
    let left = world.with_state(|state| state.tokens.len());
    assert_eq!(left, 0);
}

/// A channel token is reported as one, and grants only a channel group.
#[test]
fn a_channel_token_grants_a_channel_group() {
    let world = World::new();
    world.with_state(|state| {
        state.database.insert(
            "uid".into(),
            crate::store::StoredClient {
                database_id: 1,
                uid: "uid".into(),
                nickname: "probe".into(),
                base_nickname: String::new(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                channel_group: crate::world::GUEST_CHANNEL_GROUP,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: Vec::new(),
            },
        );
        state.tokens.push(crate::store::StoredToken {
            token: "chan".into(),
            description: String::new(),
            group: 3,
            channel_group: 5,
            channel: 0,
            token_type: 1,
            created_at: 0,
            uses_left: 1,
        });
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

    // `tokenlist` reports the type.
    let reply = dispatcher.handle(0, b"tokenlist");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        body.contains("token_type=1"),
        "a channel token was listed as a server token: {body}"
    );

    // Redeeming it changes the channel group and adds no server group.
    world.with_state(|state| {
        crate::admission::redeem_token(state, "uid", "chan").expect("redeemed");
    });
    world.with_state(|state| {
        let row = state.database.get("uid").expect("row");
        assert_eq!(row.channel_group, 5);
        assert!(
            !row.server_groups.contains(&3),
            "the channel id was added as a server group: {:?}",
            row.server_groups
        );
    });
}

/// `clientupdate` stores the hardware, recording and commander flags.
#[test]
fn clientupdate_stores_the_declared_flags() {
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, database_id) =
            state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        // Becoming channel commander needs `b_client_use_channel_commander`;
        // a promoted admin holds it, a fresh guest does not.
        state.promote_to_admin(database_id);
        id
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    dispatcher.handle(
            id,
            b"clientupdate client_input_hardware=0 client_output_hardware=0               client_is_recording=1 client_is_channel_commander=1 client_nickname_phonetic=p",
        );

    world.with_state(|state| {
        let client = &state.clients[&id];
        assert!(!client.input_hardware, "input hardware was dropped");
        assert!(!client.output_hardware, "output hardware was dropped");
        assert!(client.is_recording, "recording was dropped");
        assert!(client.is_channel_commander, "channel commander was dropped");
        assert_eq!(client.name_phonetic, "p");
    });
}

/// `instanceedit` really moves the file port, and a port it cannot bind is
/// refused without losing the old one.
#[test]
fn instanceedit_moves_the_file_port() {
    let world = World::new();
    let dispatcher = Dispatcher::new(world, ServerConfig::default());
    // A port the OS chose: guaranteed free, unlike a fixed one another test
    // or process may hold.
    let free = {
        let probe = std::net::TcpListener::bind(("0.0.0.0", 0)).expect("probe");
        probe.local_addr().expect("addr").port()
    };
    let reply = dispatcher.handle(
        0,
        format!("instanceedit serverinstance_filetransfer_port={free}").as_bytes(),
    );
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(body.contains("id=0"), "a valid move was refused: {body}");
    assert_eq!(dispatcher.transfers.port(), free, "the port was not moved");
    // What a client is told is the port it will actually reach.
    assert_eq!(dispatcher.transfers.port(), free);

    // A port already bound by someone else cannot be taken. The dispatcher
    // keeps serving on the port it had, and says why.
    let taken = std::net::TcpListener::bind(("0.0.0.0", 0)).expect("taken");
    let taken_port = taken.local_addr().expect("addr").port();
    let reply = dispatcher.handle(
        0,
        format!("instanceedit serverinstance_filetransfer_port={taken_port}").as_bytes(),
    );
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(body.contains("id=257"), "a taken port was accepted: {body}");
    assert_eq!(
        dispatcher.transfers.port(),
        free,
        "a failed move dropped the working port"
    );
}

/// A permission on a group that does not exist is refused, not dropped.
#[test]
fn a_permission_on_an_unknown_group_is_refused() {
    // A caller that holds the grant powers, so the unknown group is what the
    // command reaches — not a permission refusal first.
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, database_id) = state.add_client(
            "grantor".into(),
            "grantor".into(),
            String::new(),
            String::new(),
        );
        state.database.insert(
            "grantor".into(),
            crate::store::StoredClient {
                database_id,
                uid: "grantor".into(),
                nickname: "grantor".into(),
                base_nickname: String::new(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![crate::world::SERVER_ADMIN_GROUP],
                channel_group: crate::world::GUEST_CHANNEL_GROUP,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: Vec::new(),
            },
        );
        state.promote_to_admin(database_id);
        id
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    let reply = dispatcher.handle(
        id,
        b"servergroupaddperm sgid=4242 permsid=b_virtualserver_channel_list permvalue=1",
    );
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        body.contains("invalid\\sgroup\\sID"),
        "the grant was silently dropped: {body}"
    );
}

/// The myTeamSpeak fields travel on the official client rows once the
/// connection's account ID verified; an absent account leaves them bare.
#[test]
fn client_rows_carry_the_verified_account_fields() {
    let world = World::new();
    let (self_id, self_dbid, other_id) = world.with_state(|state| {
        let (self_id, self_dbid) = state.add_client(
            "self-uid".into(),
            "self".into(),
            String::new(),
            String::new(),
        );
        let client = state.clients.get_mut(&self_id).expect("client");
        client.myteamspeak_id = "account-id=".into();
        client.myteamspeak_avatar = "avatar-value".into();
        client.integrations = "twitch".into();
        client.active_integrations_info = "subscription".into();
        client.signed_badges = "badge-one".into();
        state.database.insert(
            "self-uid".into(),
            crate::store::StoredClient {
                database_id: self_dbid,
                uid: "self-uid".into(),
                nickname: "self".into(),
                base_nickname: String::new(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                channel_group: crate::world::GUEST_CHANNEL_GROUP,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: Vec::new(),
            },
        );
        state.promote_to_admin(self_dbid);
        let (other_id, _) = state.add_client(
            "other-uid".into(),
            "other".into(),
            String::new(),
            String::new(),
        );
        (self_id, self_dbid, other_id)
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    let first =
        |packets: Vec<OutPacket>| String::from_utf8_lossy(packets[0].content()).into_owned();

    // The row is the same for the account holder and for someone else.
    for viewer in [self_id, other_id] {
        let body =
            first(dispatcher.handle(viewer, format!("clientinfo clid={self_id}").as_bytes()));
        for field in [
            "client_myteamspeak_id=account-id=",
            "client_myteamspeak_avatar=avatar-value",
            "client_integrations=twitch",
            "client_active_integrations_info=subscription",
            "client_signed_badges=badge-one",
        ] {
            assert!(body.contains(field), "{field} missing from {body}");
        }
    }

    // A client without a verified account keeps the fields empty.
    let body = first(dispatcher.handle(other_id, format!("clientinfo clid={other_id}").as_bytes()));
    for field in [
        "client_myteamspeak_id",
        "client_myteamspeak_avatar",
        "client_integrations",
        "client_active_integrations_info",
    ] {
        assert!(
            body.contains(&format!(" {field} ")),
            "an empty {field} is not the bare name: {body}"
        );
        assert!(
            !body.contains(&format!("{field}=")),
            "an empty {field} was written with `=`: {body}"
        );
    }

    // `clientdbinfo` carries the account id but not the per-connection
    // avatar/integrations, matching its official row.
    let body = first(dispatcher.handle(0, format!("clientdbinfo cldbid={self_dbid}").as_bytes()));
    assert!(
        body.contains("client_myteamspeak_id=account-id="),
        "the account id is missing from clientdbinfo: {body}"
    );
    assert!(
        !body.contains("client_myteamspeak_avatar="),
        "clientdbinfo invented an avatar field: {body}"
    );
}

/// An upload over the configured quota is refused before a key is issued.
#[test]
fn an_upload_over_the_quota_is_refused() {
    let dir = std::env::temp_dir().join(format!("litespeak-quota-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let world = World::new();
    world.with_state(|state| {
        state.settings.upload_quota = 10;
        state.bytes_uploaded = 8;
    });
    let dispatcher = Dispatcher::with_files(
        world.clone(),
        ServerConfig::default(),
        dir.clone(),
        crate::transfer::Transfers::new(30033, dir),
    );

    // 8 + 5 is over 10.
    let reply = dispatcher.handle(0, b"ftinitupload cid=1 name=big.bin size=5");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        body.contains("quota"),
        "an over-quota upload was accepted: {body}"
    );

    // 8 + 2 fits.
    let reply = dispatcher.handle(0, b"ftinitupload cid=1 name=small.bin size=2");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        body.starts_with("notifystartupload"),
        "a within-quota upload was refused: {body}"
    );
}

/// `clientinfo` and `clientdbinfo` carry the official avatar name (`a`..`p`
/// of the uid) and the avatar file's MD5.
#[test]
fn client_info_exposes_the_official_avatar_name_and_hash() {
    const UID: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    const ENCODED: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let dir = std::env::temp_dir().join(format!("litespeak-avatar-info-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    crate::files::AvatarFiles::new(&dir, 1)
        .write(UID, b"picture")
        .expect("avatar fixture");
    let hash = format!("{:x}", md5::compute(b"picture"));

    let world = World::new();
    let (id, database_id) = world.with_state(|state| {
        let (id, database_id) =
            state.add_client(UID.into(), "probe".into(), String::new(), String::new());
        state.database.insert(
            UID.into(),
            crate::store::StoredClient {
                database_id,
                uid: UID.into(),
                nickname: "probe".into(),
                base_nickname: String::new(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                channel_group: crate::world::GUEST_CHANNEL_GROUP,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: Vec::new(),
            },
        );
        state.promote_to_admin(database_id);
        (id, database_id)
    });
    let dispatcher = Dispatcher::with_files(
        world.clone(),
        ServerConfig::default(),
        dir.clone(),
        crate::transfer::Transfers::new(30033, dir),
    );

    let first =
        |packets: Vec<OutPacket>| String::from_utf8_lossy(packets[0].content()).into_owned();
    // The query shape and the desktop-client shape both carry the fields.
    for viewer in [0, id] {
        let body = first(dispatcher.handle(viewer, format!("clientinfo clid={id}").as_bytes()));
        assert!(
            body.contains(&format!("client_base64HashClientUID={ENCODED}")),
            "clientinfo did not expose the official avatar name: {body}"
        );
        assert!(
            body.contains(&format!("client_flag_avatar={hash}")),
            "clientinfo did not expose the avatar MD5: {body}"
        );
    }
    let body = first(dispatcher.handle(0, format!("clientdbinfo cldbid={database_id}").as_bytes()));
    assert!(
        body.contains(&format!("client_base64HashClientUID={ENCODED}")),
        "clientdbinfo did not expose the official avatar name: {body}"
    );
    assert!(
        body.contains(&format!("client_flag_avatar={hash}")),
        "clientdbinfo did not expose the avatar MD5: {body}"
    );

    // A uid that is not a TeamSpeak identity keeps both fields in the row
    // but sends them empty.
    let invalid_id = world.with_state(|state| {
        let (id, _) = state.add_client(
            "not-a-uid".into(),
            "no-avatar".into(),
            String::new(),
            String::new(),
        );
        id
    });
    let body = first(dispatcher.handle(0, format!("clientinfo clid={invalid_id}").as_bytes()));
    assert!(
        body.contains("client_base64HashClientUID connection_"),
        "an invalid uid did not leave the field empty: {body}"
    );
    assert!(
        body.contains("client_flag_avatar client_talk_power"),
        "an invalid uid did not leave the avatar flag empty: {body}"
    );
}

/// The official `/avatar_<encoded>` path reaches the target's file for
/// lookup, download and delete, while a foreign uid is refused for upload.
#[test]
fn an_encoded_avatar_path_resolves_the_target_uid() {
    const UID: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    const ENCODED: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let dir = std::env::temp_dir().join(format!("litespeak-avatar-path-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let avatars = crate::files::AvatarFiles::new(&dir, 1);
    avatars.write(UID, b"picture").expect("avatar fixture");

    let world = World::new();
    let id = world.with_state(|state| {
        let (id, database_id) =
            state.add_client(UID.into(), "probe".into(), String::new(), String::new());
        state.database.insert(
            UID.into(),
            crate::store::StoredClient {
                database_id,
                uid: UID.into(),
                nickname: "probe".into(),
                base_nickname: String::new(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                channel_group: crate::world::GUEST_CHANNEL_GROUP,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: Vec::new(),
            },
        );
        state.promote_to_admin(database_id);
        id
    });
    let dispatcher = Dispatcher::with_files(
        world,
        ServerConfig::default(),
        dir.clone(),
        crate::transfer::Transfers::new(30033, dir),
    );

    let first =
        |packets: Vec<OutPacket>| String::from_utf8_lossy(packets[0].content()).into_owned();
    // Lookup and download use the encoded path and report the file's size.
    let body = first(dispatcher.handle(
        0,
        format!("ftgetfileinfo cid=0 cpw= name=/avatar_{ENCODED}").as_bytes(),
    ));
    // A query reply is nameless, so it is only the row itself.
    assert!(body.contains("cid=0"), "{body}");
    assert!(body.contains("size=7"), "{body}");
    assert!(body.contains(&format!("name=avatar_{ENCODED}")), "{body}");
    // The desktop-client shape is a notification.
    let body = first(dispatcher.handle(
        id,
        format!("ftgetfileinfo cid=0 cpw= name=/avatar_{ENCODED}").as_bytes(),
    ));
    assert!(body.contains("notifyfileinfo"), "{body}");
    assert!(body.contains("size=7"), "{body}");

    let body = first(dispatcher.handle(
        0,
        format!("ftinitdownload cid=0 name=/avatar_{ENCODED}").as_bytes(),
    ));
    assert!(body.contains("notifystartdownload"), "{body}");
    assert!(body.contains("ftkey="), "{body}");
    assert!(body.contains("size=7"), "{body}");

    // The uploader may upload its own path ...
    let body = first(dispatcher.handle(
        id,
        format!("ftinitupload cid=0 name=/avatar_{ENCODED} size=1000").as_bytes(),
    ));
    assert!(body.contains("notifystartupload"), "{body}");

    // ... but not claim someone else's, which would overwrite it.
    let other = crate::files::encode_uid("dWlkLTMAAAAAAAAAAAAAAAAAAAA=").expect("encoded");
    let body = first(dispatcher.handle(
        id,
        format!("ftinitupload cid=0 name=/avatar_{other} size=1000").as_bytes(),
    ));
    assert!(body.contains("error id=2048"), "{body}");

    // The uploader's own delete through the encoded path removes the file.
    let body = first(dispatcher.handle(
        id,
        format!("ftdeletefile cid=0 cpw= name=/avatar_{ENCODED}").as_bytes(),
    ));
    assert!(body.contains("error id=0"), "{body}");
    assert_eq!(avatars.read(UID), None, "the encoded delete left the file");

    // A malformed suffix is refused, not searched for in a channel tree.
    let body = first(dispatcher.handle(0, b"ftgetfileinfo cid=0 cpw= name=/avatar_not-an-avatar"));
    assert!(body.contains("error id=2048"), "{body}");
}

/// An empty channel reports its age in `channellist -secondsempty`, and an
/// occupied one reports -1.
#[test]
fn seconds_empty_reports_channel_age() {
    let world = World::new();
    world.with_state(|state| {
        state
            .empty_since
            .insert(1, time::OffsetDateTime::now_utc().unix_timestamp() - 5);
    });
    let dispatcher = Dispatcher::new(world, ServerConfig::default());
    let reply = dispatcher.handle(0, b"channellist -secondsempty");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    let seconds: i64 = body
        .split("seconds_empty=")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|value| value.parse().ok())
        .unwrap_or_else(|| panic!("no seconds_empty in {body}"));
    assert!(
        (5..=7).contains(&seconds),
        "an empty channel did not report its age: {seconds} in {body}"
    );
}

/// The codec encryption mode decides whether a channel is reported
/// encrypted.
#[test]
fn codec_encryption_mode_reaches_the_channel_reply() {
    let world = World::new();
    // The mode is live state, not the config snapshot the dispatcher was
    // built with; setting it on the world is what a `serveredit` does.
    world.with_state(|state| {
        state.settings.codec_encryption_mode = 2;
        // The client shape is only sent to a real client; id 0 is the
        // query, which gets the stock query columns instead.
        let (_, database_id) =
            state.add_client("a".into(), "a".into(), String::new(), String::new());
        state.promote_to_admin(database_id);
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

    let reply = dispatcher.handle(1, b"channelinfo cid=1");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        body.contains("channel_codec_is_unencrypted=0"),
        "forced encryption still reported the channel unencrypted: {body}"
    );

    let reply = dispatcher.handle(1, b"channellist");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(body.contains("channel_codec_is_unencrypted=0"), "{body}");
}

/// `i_group_auto_update_type` and the maximum itself are capped by the
/// caller's `i_group_auto_update_max_value`; the cap is not lifted by
/// `b_permission_modify_power_ignore`.
#[test]
fn auto_update_values_are_capped_by_the_callers_max_value() {
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, database_id) =
            state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        state.promote_to_admin(database_id);
        // A lower ceiling than the stock 45, so setting 46 is visibly over.
        state
            .server_groups
            .iter_mut()
            .find(|g| g.id == 211)
            .expect("Server Admin")
            .permissions
            .insert(
                crate::perm::known::i_group_auto_update_max_value(),
                crate::perm::Grant::allow(10),
            );
        state
            .server_groups
            .iter_mut()
            .find(|g| g.id == 211)
            .expect("Server Admin")
            .permissions
            .insert(
                crate::world::grant_power_key("i_group_auto_update_max_value")
                    .expect("grant power"),
                crate::perm::Grant::allow(75),
            );
        id
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

    let denied = |command: &str| {
        let reply = dispatcher.handle(id, command.as_bytes());
        let body = String::from_utf8_lossy(reply.last().expect("error").content()).into_owned();
        body.contains("error id=2568")
    };

    // Raising the auto-update class above the ceiling is refused ...
    assert!(denied(
        "servergroupaddperm sgid=212 permsid=i_group_auto_update_type permvalue=46"
    ));
    // ... and the same value at the ceiling is allowed.
    let reply = dispatcher.handle(
        id,
        b"servergroupaddperm sgid=212 permsid=i_group_auto_update_type permvalue=10",
    );
    let body = String::from_utf8_lossy(reply.last().expect("error").content()).into_owned();
    assert!(body.contains("error id=0"), "{body}");

    // The maximum itself cannot be raised above the caller's own.
    assert!(denied(
        "servergroupaddperm sgid=212 permsid=i_group_auto_update_max_value permvalue=46"
    ));
    let reply = dispatcher.handle(
        id,
        b"servergroupaddperm sgid=212 permsid=i_group_auto_update_max_value permvalue=10",
    );
    let body = String::from_utf8_lossy(reply.last().expect("error").content()).into_owned();
    assert!(body.contains("error id=0"), "{body}");
}

/// The stock client batches permission edits into one `|`-separated command
/// and repeats only `permid` in the later parts. Every part has to land; a
/// handler that reads only the first part replies `ok` and changes one row,
/// which is the "Apply does nothing" the group editor shows.
#[test]
fn a_batched_permission_edit_applies_every_part() {
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, database_id) =
            state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        state.promote_to_admin(database_id);
        id
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

    let reply = dispatcher.handle(
        id,
        b"channelgroupaddperm cgid=202 continueonerror \
              permid=181 permvalue=1|permid=204 permvalue=50|permid=200 permvalue=30",
    );
    let body = String::from_utf8_lossy(reply.last().expect("error").content()).into_owned();
    assert!(body.contains("error id=0"), "{body}");

    let grants = world.with_state(|state| {
        let group = state
            .channel_groups
            .iter()
            .find(|g| g.id == 202)
            .expect("guest channel group");
        (
            group
                .permissions
                .get(&crate::perm::known::b_client_skip_channelgroup_permissions())
                .map(|g| g.value),
            group
                .permissions
                .get(&crate::perm::known::i_client_move_power())
                .map(|g| g.value),
            group
                .permissions
                .get(&crate::perm::known::i_client_kick_from_channel_power())
                .map(|g| g.value),
        )
    });
    assert_eq!(
        grants,
        (Some(1), Some(50), Some(30)),
        "a later part of the batch did not land"
    );
}

/// A client with the permission can mark itself a priority speaker.
#[test]
fn a_priority_speaker_flag_is_stored_and_reported() {
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, _) = state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        // The flag is gated, so grant the permission first; without it the
        // update is refused (see the test below). The test client is a Guest,
        // and a live client with no database row resolves from its server
        // groups, so the grant goes on the Guest group.
        let permid = crate::perm::known::b_client_is_priority_speaker();
        let guest = state
            .server_groups
            .iter_mut()
            .find(|g| g.id == crate::world::GUEST_SERVER_GROUP)
            .expect("guest group");
        guest
            .permissions
            .insert(permid, crate::perm::Grant::allow(1));
        id
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    dispatcher.handle(id, b"clientupdate clid=1 client_is_priority_speaker=1");

    let stored = world.with_state(|state| state.clients[&id].is_priority_speaker);
    assert!(stored, "the flag was not stored");

    let reply = dispatcher.handle(0, b"clientinfo clid=1");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        body.contains("client_is_priority_speaker=1"),
        "the flag was not reported: {body}"
    );
}

/// A guest cannot make itself a priority speaker.
///
/// The flag exempts it from forced silence, so granting it is an operator
/// action. A client that sets the field without the permission must be
/// refused and the flag must stay false.
#[test]
fn a_guest_cannot_make_itself_a_priority_speaker() {
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, _) = state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        id
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    let reply = dispatcher.handle(id, b"clientupdate clid=1 client_is_priority_speaker=1");
    let body = String::from_utf8_lossy(reply.last().unwrap().content()).into_owned();
    assert!(body.contains("id=2568"), "not refused: {body}");
    let stored = world.with_state(|state| state.clients[&id].is_priority_speaker);
    assert!(!stored, "the flag was stored despite the refusal");
}

/// A runtime rename becomes the account's new base, so a later reconnect
/// does not append a suffix to the old assigned name.
#[test]
fn a_clientupdate_rename_updates_the_stored_base() {
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, database_id) =
            state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        state.promote_to_admin(database_id);
        state.database.insert(
            "uid".into(),
            crate::store::StoredClient {
                database_id,
                uid: "uid".into(),
                nickname: "probe".into(),
                base_nickname: "probe".into(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: Vec::new(),
                channel_group: 0,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: Vec::new(),
            },
        );
        id
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    let reply = dispatcher.handle(id, b"clientupdate client_nickname=Renamed");
    let body = String::from_utf8_lossy(reply.last().unwrap().content()).into_owned();
    assert!(!body.contains("id=2568"), "the rename was refused: {body}");

    let row = world
        .with_state(|state| state.database.get("uid").cloned())
        .expect("the row");
    assert_eq!(row.nickname, "Renamed");
    assert_eq!(
        row.base_nickname, "Renamed",
        "a runtime rename did not become the new base"
    );
}

/// `logview` answers with the lines the server recorded, and a category that
/// is switched off is not among them.
#[test]
fn logview_reports_what_was_recorded() {
    let world = World::new();
    let dispatcher = Dispatcher::new(world, ServerConfig::default());
    // Only channel logging on; a client change must not appear.
    dispatcher.log.set_enabled(crate::log::Enabled {
        channel: true,
        ..crate::log::Enabled::default()
    });

    dispatcher.handle(0, b"channelcreate channel_name=Logged");
    dispatcher.handle(1, b"clientupdate clid=1 client_nickname=x");

    let reply = dispatcher.handle(0, b"logview");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    // The wire escapes spaces and pipes; the text is what matters.
    let unescaped = crate::query::to_command_body(&body);
    assert!(
        unescaped.contains("channel `Logged`"),
        "the channel change was not logged: {unescaped}"
    );
    assert!(
        unescaped.contains("VirtualServerChannel"),
        "the line does not name its category: {unescaped}"
    );
    assert!(
        body.contains("last_pos="),
        "the reply must report how far it read: {body}"
    );

    // Turning the switch off stops further recording.
    dispatcher.log.set_enabled(crate::log::Enabled::default());
    dispatcher.handle(0, b"channelcreate channel_name=Silent");
    let reply = dispatcher.handle(0, b"logview");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        !body.contains("Silent"),
        "a disabled category was still recorded: {body}"
    );
}

/// `clientchatclosed` reaches the peer it names, by id or by uid, and a
/// missing or unknown target is refused rather than silently dropped.
#[test]
fn clientchatclosed_is_relayed_to_the_peer() {
    let world = World::new();
    let (sender, peer) = world.with_state(|state| {
        let (a, _) = state.add_client("ua".into(), "a".into(), String::new(), String::new());
        let (b, _) = state.add_client("ub".into(), "b".into(), String::new(), String::new());
        (a, b)
    });
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    world.register(peer, tx);
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

    let reply = dispatcher.handle(sender, format!("clientchatclosed clid={peer}").as_bytes());
    let body = String::from_utf8_lossy(reply.last().expect("an answer").content()).into_owned();
    assert!(body.contains("id=0"), "the relay was refused: {body}");

    let packet = rx.try_recv().expect("the peer receives it");
    let body = String::from_utf8_lossy(packet.content()).into_owned();
    assert!(body.starts_with("notifyclientchatclosed"), "got {body}");
    assert!(body.contains(&format!("clid={sender}")), "got {body}");
    assert!(body.contains("cluid=ua"), "got {body}");

    // Naming the peer by uid works too.
    let reply = dispatcher.handle(sender, b"clientchatclosed cluid=ub");
    let body = String::from_utf8_lossy(reply.last().expect("an answer").content()).into_owned();
    assert!(body.contains("id=0"), "the uid form was refused: {body}");
    assert!(rx.try_recv().is_ok(), "the uid form delivered nothing");

    // An unknown target is an error, not a quiet success.
    let reply = dispatcher.handle(sender, b"clientchatclosed clid=999");
    let body = String::from_utf8_lossy(reply.last().expect("an answer").content()).into_owned();
    assert!(
        body.contains("id=512"),
        "an unknown target was accepted: {body}"
    );
}

/// `serversnapshotcreate` then `serversnapshotdeploy` restores the layout.
///
/// The two commands are one contract: the `data` a create writes is what a
/// deploy reads. This builds a server with several channels, snapshots it,
/// wrecks the layout, deploys, and checks the channels came back — including
/// names with a space, which exercises the escaping.
#[test]
fn a_snapshot_round_trips_through_deploy() {
    let world = World::new();
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    dispatcher.handle(0, b"serveredit virtualserver_name=Before");
    dispatcher.handle(0, b"channelcreate channel_name=Alpha channel_codec=4");
    dispatcher.handle(0, b"channelcreate channel_name=Two\\sWords");

    let before = world.with_state(|state| {
        state
            .channels
            .values()
            .map(|c| c.name.clone())
            .collect::<Vec<_>>()
    });
    assert!(before.iter().any(|n| n == "Two Words"), "setup: {before:?}");

    let reply = dispatcher.handle(0, b"serversnapshotcreate");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    let data = body
        .split("data=")
        .nth(1)
        .expect("the snapshot is in the reply")
        .trim()
        .to_string();

    // Wreck the layout: delete every non-default channel.
    let ids: Vec<u64> = world.with_state(|state| {
        state
            .channels
            .values()
            .filter(|c| !c.is_default)
            .map(|c| c.id)
            .collect()
    });
    for id in ids {
        dispatcher.handle(0, format!("channeldelete cid={id} force=1").as_bytes());
    }
    assert_eq!(world.with_state(|state| state.channels.len()), 1);

    let reply = dispatcher.handle(0, format!("serversnapshotdeploy data={data}").as_bytes());
    let body = String::from_utf8_lossy(reply.last().expect("an answer").content()).into_owned();
    assert!(body.contains("id=0"), "the deploy was refused: {body}");

    let after = world.with_state(|state| {
        state
            .channels
            .values()
            .map(|c| c.name.clone())
            .collect::<Vec<_>>()
    });
    assert!(
        after.iter().any(|n| n == "Alpha"),
        "Alpha did not return: {after:?}"
    );
    assert!(
        after.iter().any(|n| n == "Two Words"),
        "the escaped name did not return: {after:?}"
    );
    assert_eq!(
        world.with_state(|state| state.name.clone()),
        "Before",
        "the server name was not restored"
    );
}

/// Deploying a snapshot onto its own server keeps every channel id.
///
/// Renumbering a channel silently breaks a client holding the old `cid`, so
/// a restore that does not have to move anything must not move anything —
/// and must not report a mapping that says it did.
#[test]
fn a_snapshot_deploy_keeps_the_ids_when_it_can() {
    let world = World::new();
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    dispatcher.handle(0, b"channelcreate channel_name=Kept");
    let before = world.with_state(|state| {
        state
            .channels
            .values()
            .map(|c| (c.name.clone(), c.id))
            .collect::<Vec<_>>()
    });

    let reply = dispatcher.handle(0, b"serversnapshotcreate");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    let data =
        crate::query::to_command_body(body.split("data=").nth(1).expect("the snapshot").trim());

    let reply = dispatcher.handle(
        0,
        format!("serversnapshotdeploy -mapping data={data}").as_bytes(),
    );
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        !body.contains("ocid="),
        "an unchanged deploy reported a mapping: {body}"
    );

    let after = world.with_state(|state| {
        state
            .channels
            .values()
            .map(|c| (c.name.clone(), c.id))
            .collect::<Vec<_>>()
    });
    assert_eq!(after, before, "a restore changed channel ids");
}

/// Two rows claiming the same id must both survive, with the second moved.
#[test]
fn a_snapshot_with_duplicate_ids_keeps_both_channels() {
    let world = World::new();
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    // A snapshot travels as one escaped value: `\s` for the spaces and
    // `\p` for the row separators, because a literal `|` ends an argument.
    let data = "virtualserver_name=Snap\\svirtualserver_maxclients=32\\svirtualserver_port=9987\\pchannel_name=First\\scid=1\\scpid=0\\schannel_order=0\\schannel_codec=5\\schannel_codec_quality=10\\schannel_flag_permanent=1\\pchannel_name=Second\\scid=1\\scpid=0\\schannel_order=1\\schannel_codec=5\\schannel_codec_quality=10\\schannel_flag_permanent=1";
    dispatcher.handle(0, format!("serversnapshotdeploy data={data}").as_bytes());
    let names = world.with_state(|state| {
        state
            .channels
            .values()
            .map(|c| c.name.clone())
            .collect::<Vec<_>>()
    });
    assert!(names.iter().any(|n| n == "First"), "{names:?}");
    assert!(
        names.iter().any(|n| n == "Second"),
        "the duplicate id dropped a channel: {names:?}"
    );
}

/// A guest may not deploy a snapshot, because the docs warn it can be used
/// to gain privileges.
#[test]
fn a_snapshot_deploy_needs_permission() {
    let world = World::new();
    let guest = world.with_state(|state| {
        let (id, _) =
            state.add_client("guest".into(), "guest".into(), String::new(), String::new());
        id
    });
    let dispatcher = Dispatcher::new(world, ServerConfig::default());
    let reply = dispatcher.handle(guest, b"serversnapshotdeploy data=x");
    let body = String::from_utf8_lossy(reply.last().expect("an answer").content()).into_owned();
    assert!(
        body.contains("id=256"),
        "a guest was allowed to deploy a snapshot: {body}"
    );
}

/// A deploy without data is refused rather than clearing the server.
#[test]
fn a_snapshot_deploy_without_data_is_refused() {
    let world = World::new();
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    let reply = dispatcher.handle(0, b"serversnapshotdeploy");
    let body = String::from_utf8_lossy(reply.last().expect("an answer").content()).into_owned();
    assert!(body.contains("id=1542"), "got {body}");
    assert_eq!(
        world.with_state(|state| state.channels.len()),
        1,
        "a refused deploy changed the layout"
    );
}

/// `ftstop` cancels a key, and a second cancel reports the key is gone.
#[test]
fn ftstop_cancels_a_pending_transfer() {
    let world = World::new();
    let dispatcher = Dispatcher::new(world, ServerConfig::default());
    let (key, _) = dispatcher
        .transfers
        .open_download(1, 1, String::new(), 1, "/x".into(), 1)
        .expect("a slot");

    let reply = dispatcher.handle(0, format!("ftstop ftkey={key}").as_bytes());
    let body = String::from_utf8_lossy(reply.last().expect("an answer").content()).into_owned();
    assert!(body.contains("id=0"), "the cancel was refused: {body}");
    assert!(
        dispatcher.transfers.list().is_empty(),
        "the slot survived the cancel"
    );

    let reply = dispatcher.handle(0, format!("ftstop ftkey={key}").as_bytes());
    let body = String::from_utf8_lossy(reply.last().expect("an answer").content()).into_owned();
    assert!(body.contains("id=2053"), "a dead key was accepted: {body}");
}

/// `clientdblist` pages, and an unpaged reply is capped.
///
/// A reply the client cannot reassemble is fatal to its connection, and this
/// list grows with every identity the server has ever seen. Paging is what
/// keeps a long-lived server's reply deliverable; the cap covers a caller
/// that asks for everything.
#[test]
fn clientdblist_pages_and_caps_its_reply() {
    let world = World::new();
    world.with_state(|state| {
        for i in 0..400u64 {
            let uid = format!("uid{i}");
            state.database.insert(
                uid.clone(),
                crate::store::StoredClient {
                    database_id: i as i64 + 1,
                    uid,
                    nickname: format!("client{i}"),
                    base_nickname: String::new(),
                    description: String::new(),
                    icon_id: 0,
                    name_phonetic: String::new(),
                    server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                    channel_group: crate::world::GUEST_CHANNEL_GROUP,
                    first_connected: 1,
                    last_connected: 1,
                    total_connections: 1,
                    permissions: Vec::new(),
                },
            );
        }
    });
    let dispatcher = Dispatcher::new(world, ServerConfig::default());

    let rows = |command: &str| {
        let reply = dispatcher.handle(0, command.as_bytes());
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        body.matches("cldbid=").count()
    };

    // Unpaged: capped, not the whole 400.
    let all = rows("clientdblist");
    assert!(all > 0 && all <= 150, "unpaged returned {all} rows");

    // A page is exactly what was asked for.
    assert_eq!(rows("clientdblist start=0 duration=10"), 10);
    assert_eq!(rows("clientdblist start=100 duration=10"), 10);
}

/// `channelunsubscribe` confirms with the matching notification.
#[test]
fn channelunsubscribe_answers_with_its_notification() {
    let world = World::new();
    let dispatcher = Dispatcher::new(world, ServerConfig::default());
    let reply = dispatcher.handle(0, b"channelunsubscribe cid=1");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(body.starts_with("notifychannelunsubscribed"), "got {body}");
    assert!(body.contains("cid=1"), "got {body}");
}

/// A selective unsubscribe keeps the actual current channel, not merely the
/// server's default channel, and still acknowledges the requested changes.
#[test]
fn channelunsubscribe_never_notifies_for_the_callers_current_channel() {
    let world = World::new();
    let (client, default, current) = world.with_state(|state| {
        let default = state.default_channel();
        let current = state.next_channel_id();
        state.channels.insert(
            current,
            crate::world::Channel {
                id: current,
                name: "Other".into(),
                ..crate::world::Channel::default_channel()
            },
        );
        let (client, _) =
            state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        state.clients.get_mut(&client).expect("client").channel = current;
        (client, default, current)
    });
    let dispatcher = Dispatcher::new(world, ServerConfig::default());

    let all = dispatcher.handle(client, b"channelunsubscribeall");
    let notifications = |packets: &[tsproto_packets::packets::OutPacket]| {
        packets
            .iter()
            .map(|p| String::from_utf8_lossy(p.content()).into_owned())
            .filter(|p| p.starts_with("notifychannelunsubscribed"))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        notifications(&all),
        vec![format!("notifychannelunsubscribed cid={default}")]
    );

    let own = dispatcher.handle(
        client,
        format!("channelunsubscribe cid={current}").as_bytes(),
    );
    assert!(notifications(&own).is_empty());
    assert!(own.iter().any(|p| p.content().starts_with(b"error id=0")));
}

/// Stock TS3 replays the destination roster before a voluntary move, and
/// does not turn leaving the implicitly visible room into an unsubscribe.
#[test]
fn selective_self_move_does_not_emit_a_second_tree_update() {
    let world = World::new();
    let (mover, home, other, group) = world.with_state(|state| {
        let home = state.default_channel();
        let other = state.next_channel_id();
        state.channels.insert(
            other,
            crate::world::Channel {
                id: other,
                name: "Other".into(),
                is_default: false,
                ..crate::world::Channel::default_channel()
            },
        );
        let (mover, _) =
            state.add_client("uid-1".into(), "mover".into(), String::new(), String::new());
        let (occupant, _) = state.add_client(
            "uid-2".into(),
            "occupant".into(),
            String::new(),
            String::new(),
        );
        state.clients.get_mut(&mover).unwrap().subscribed_channels = Some(Default::default());
        state.clients.get_mut(&occupant).unwrap().channel = other;
        state.add_client(
            "uid-3".into(),
            "home occupant".into(),
            String::new(),
            String::new(),
        );
        (mover, home, other, state.clients[&mover].channel_group)
    });
    let dispatcher = Dispatcher::new(world, ServerConfig::default());
    let reply = dispatcher.handle(mover, format!("clientmove cid={other} clid=0").as_bytes());
    let reply = reply
        .iter()
        .map(|p| String::from_utf8_lossy(p.content()))
        .collect::<Vec<_>>();
    assert_eq!(reply.len(), 4, "{reply:?}");
    assert!(reply[0].starts_with("notifycliententerview "), "{reply:?}");
    assert_eq!(
        reply[1],
        format!("notifyclientmoved ctid={other} reasonid=0 clid={mover}")
    );
    let group_changed = |channel| {
        format!(
            "notifyclientchannelgroupchanged invokerid=0 invokername=Server cgid={group} cid={channel} clid={mover} cgi={channel}"
        )
    };
    assert_eq!(reply[2], group_changed(other));
    assert!(reply[3].starts_with("error id=0"), "{reply:?}");

    let back = dispatcher.handle(mover, format!("clientmove cid={home} clid=0").as_bytes());
    assert_eq!(back.len(), 3, "{back:?}"); // This roster was never dropped.
    assert!(back[0].content().starts_with(b"notifyclientmoved "));
    assert_eq!(back[1].content(), group_changed(home).as_bytes());

    // The official client explicitly drops the room after moving. Only its
    // first unsubscribe earns an acknowledgement; immediately reentering
    // after that must reintroduce the occupant exactly once.
    let command = format!("channelunsubscribe cid={other}");
    let first = dispatcher.handle(mover, command.as_bytes());
    assert_eq!(first.len(), 2, "{first:?}");
    assert_eq!(
        first[0].content(),
        format!("notifychannelunsubscribed cid={other}").as_bytes()
    );
    let repeated = dispatcher.handle(mover, command.as_bytes());
    assert_eq!(repeated.len(), 1, "{repeated:?}");
    assert!(repeated[0].content().starts_with(b"error id=0"));
    let revisit = dispatcher.handle(mover, format!("clientmove cid={other} clid=0").as_bytes());
    assert_eq!(revisit.len(), 4, "{revisit:?}");
    assert!(revisit[0].content().starts_with(b"notifycliententerview "));
    assert!(revisit[1].content().starts_with(b"notifyclientmoved "));
    assert_eq!(revisit[2].content(), group_changed(other).as_bytes());
}

/// `client_talk_request` is stored and reported, and so is the message.
///
/// The client sends this when it asks to speak; it is a statement for the
/// member list, not a permission the server grants. What the server owes the
/// client is to keep it and hand it back, which is what a shell shows.
#[test]
fn a_talk_power_request_is_stored_and_reported() {
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, _) = state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        id
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

    let reply = dispatcher.handle(
        id,
        b"clientupdate clid=1 client_talk_request=1 client_talk_request_msg=please",
    );
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        body.contains("client_talk_request=1"),
        "the request was not echoed in notifyclientupdated: {body}"
    );

    let stored = world.with_state(|state| {
        (
            state.clients[&id].talk_request,
            state.clients[&id].talk_request_message.clone(),
        )
    });
    assert_eq!(
        stored,
        (true, "please".to_string()),
        "the request was not stored"
    );

    let reply = dispatcher.handle(0, b"clientinfo clid=1");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(body.contains("client_talk_request=1"), "{body}");
    assert!(body.contains("client_talk_request_msg=please"), "{body}");

    // Clearing it works the same way.
    dispatcher.handle(id, b"clientupdate clid=1 client_talk_request=0");
    assert!(!world.with_state(|state| state.clients[&id].talk_request));
}

/// `priority_speaker_dimm_modificator` is stored and reported, and the
/// priority-speaker flag it applies to is relayed.
///
/// The server relays encoded audio, so it cannot scale a speaker's volume —
/// the *client* applies this factor. What the server owes the client is the
/// value and the flag; this pins both, so "informational" means "the client
/// acts on it", not "nobody reads it".
#[test]
fn the_priority_speaker_dimm_factor_round_trips() {
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, _) = state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        // The flag is gated; grant it so the relay half of this test can set
        // it. The permission itself is covered by its own tests.
        let permid = crate::perm::known::b_client_is_priority_speaker();
        let guest = state
            .server_groups
            .iter_mut()
            .find(|g| g.id == crate::world::GUEST_SERVER_GROUP)
            .expect("guest group");
        guest
            .permissions
            .insert(permid, crate::perm::Grant::allow(1));
        id
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

    let reply = dispatcher.handle(
        0,
        b"serveredit virtualserver_priority_speaker_dimm_modificator=-12.5",
    );
    let body = String::from_utf8_lossy(reply.last().expect("an answer").content()).into_owned();
    assert!(body.contains("id=0"), "the edit was refused: {body}");

    let reply = dispatcher.handle(0, b"serverinfo");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        body.contains("virtualserver_priority_speaker_dimm_modificator=-12.5000"),
        "the factor did not come back: {body}"
    );

    // The flag the factor applies to is relayed to the other clients.
    dispatcher.handle(id, b"clientupdate clid=1 client_is_priority_speaker=1");
    let reply = dispatcher.handle(0, b"clientinfo clid=1");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        body.contains("client_is_priority_speaker=1"),
        "the priority-speaker flag was not reported: {body}"
    );
}

/// Every presentation field `serveredit` accepts comes back in
/// `serverinfo`.
///
/// These are the settings the "informational" list calls presentation-only.
/// Storing them and never reporting them would be the same defect as not
/// storing them at all: an operator sets a banner and the client never
/// learns it. This pins the whole set in one place, so a field added to
/// `serveredit` and forgotten in `serverinfo` fails here.
#[test]
fn presentation_settings_round_trip_through_serverinfo() {
    let world = World::new();
    // An icon has to exist before `serveredit` will name it: the id is a
    // reference into the icon store, not a free number.
    let dir = std::env::temp_dir().join(format!("litespeak-icons-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    crate::files::IconFiles::new(&dir, 1)
        .write(12345, b"icon bytes")
        .expect("store the icon");
    let dispatcher = Dispatcher::with_files(
        world,
        ServerConfig::default(),
        dir,
        crate::transfer::Transfers::new(30033, std::path::PathBuf::from("files")),
    );
    dispatcher.handle(
            0,
            b"serveredit virtualserver_hostmessage=Hello virtualserver_hostmessage_mode=3 \
              virtualserver_hostbanner_url=https://example.com/ \
              virtualserver_hostbanner_gfx_url=https://example.com/b.png \
              virtualserver_hostbanner_gfx_interval=5 virtualserver_hostbanner_mode=2 \
              virtualserver_hostbutton_tooltip=Site virtualserver_hostbutton_url=https://example.com/ \
              virtualserver_hostbutton_gfx_url=https://example.com/i.png \
              virtualserver_icon_id=12345 virtualserver_nickname=Nick \
              virtualserver_name_phonetic=phon",
        );

    let reply = dispatcher.handle(0, b"serverinfo");
    // The wire escapes `/` and spaces; the values are what matter.
    let body = crate::query::to_command_body(&String::from_utf8_lossy(reply[0].content()));
    for expected in [
        "virtualserver_hostmessage=Hello",
        "virtualserver_hostmessage_mode=3",
        "virtualserver_hostbanner_url=https://example.com/",
        "virtualserver_hostbanner_gfx_url=https://example.com/b.png",
        "virtualserver_hostbanner_gfx_interval=5",
        "virtualserver_hostbanner_mode=2",
        "virtualserver_hostbutton_tooltip=Site",
        "virtualserver_hostbutton_url=https://example.com/",
        "virtualserver_hostbutton_gfx_url=https://example.com/i.png",
        "virtualserver_icon_id=12345",
        "virtualserver_nickname=Nick",
        "virtualserver_name_phonetic=phon",
    ] {
        assert!(
            body.contains(expected),
            "{expected} did not come back in serverinfo: {body}"
        );
    }
}

/// A temporary channel with no explicit delay inherits the server default;
/// a permanent or semi-permanent one does not. With neither lifetime flag
/// a create is temporary, which is what a "name only" create sends.
/// A temporary channel is deleted once it has been empty for its delay; a
/// semi-permanent one survives being empty.
#[test]
fn temporary_channels_are_reaped_and_semi_ones_are_not() {
    let world = World::new();
    world.with_state(|state| {
        let base = state.channels.get(&1).expect("default").clone();
        let mut empty = base.clone();
        empty.id = 2;
        empty.name = "Temp".into();
        empty.is_default = false;
        empty.is_permanent = false;
        empty.is_semi = false;
        empty.delete_delay = 0;
        state.channels.insert(2, empty);

        let mut semi = base.clone();
        semi.id = 3;
        semi.name = "Semi".into();
        semi.is_default = false;
        semi.is_permanent = false;
        semi.is_semi = true;
        state.channels.insert(3, semi);

        let mut occupied = base.clone();
        occupied.id = 4;
        occupied.name = "Occupied".into();
        occupied.is_default = false;
        occupied.is_permanent = false;
        occupied.is_semi = false;
        state.channels.insert(4, occupied);
        state.add_client("u".into(), "u".into(), String::new(), String::new());
        let id = state.clients.keys().next().copied().expect("client");
        state.clients.get_mut(&id).expect("client").channel = 4;
    });

    sweep_temp_channels(&world);
    world.with_state(|state| {
        assert!(
            !state.channels.contains_key(&2),
            "an empty temporary channel survived"
        );
        assert!(
            state.channels.contains_key(&3),
            "a semi-permanent channel was deleted"
        );
        assert!(
            state.channels.contains_key(&4),
            "an occupied temporary channel was deleted"
        );
        assert!(
            !state.empty_since.contains_key(&4),
            "an occupied channel kept its empty clock"
        );
    });
}

#[test]
fn a_temporary_channel_inherits_the_delete_delay_default() {
    let world = World::new();
    world.with_state(|state| {
        state.settings.channel_temp_delete_delay_default = 120;
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

    dispatcher.handle(0, b"channelcreate channel_name=Temp");
    dispatcher.handle(
        0,
        b"channelcreate channel_name=Kept channel_flag_permanent=1",
    );
    dispatcher.handle(
        0,
        b"channelcreate channel_name=Semi channel_flag_semi_permanent=1",
    );

    let delays = world.with_state(|state| {
        state
            .channels
            .values()
            .map(|c| (c.name.clone(), c.delete_delay))
            .collect::<Vec<_>>()
    });
    let temp = delays
        .iter()
        .find(|(name, _)| name == "Temp")
        .expect("the temporary channel");
    assert_eq!(temp.1, 120, "the default was not copied");
    let kept = delays
        .iter()
        .find(|(name, _)| name == "Kept")
        .expect("the permanent channel");
    assert_eq!(kept.1, 0, "a permanent channel inherited a delay");
    let semi = delays
        .iter()
        .find(|(name, _)| name == "Semi")
        .expect("the semi-permanent channel");
    assert_eq!(semi.1, 0, "a semi-permanent channel inherited a delay");
}

/// The forced-silence flag follows the channel's population and the server
/// setting, in both replies.
#[test]
fn forced_silence_reaches_the_channel_replies() {
    let world = World::new();
    world.with_state(|state| {
        state.settings.min_clients_in_channel_before_forced_silence = 1;
        // Two clients in the default channel is one over the limit of one.
        let (_, database_id) =
            state.add_client("a".into(), "a".into(), String::new(), String::new());
        state.promote_to_admin(database_id);
        state.add_client("b".into(), "b".into(), String::new(), String::new());
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

    let reply = dispatcher.handle(0, b"channelinfo cid=1");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        body.contains("channel_forced_silence=1"),
        "an over-limit channel was not silenced: {body}"
    );

    let reply = dispatcher.handle(1, b"channellist");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(body.contains("channel_forced_silence=1"), "{body}");

    // Raising the limit to 100 (the stock value) clears it.
    world.with_state(|state| {
        state.settings.min_clients_in_channel_before_forced_silence = 100;
    });
    let reply = dispatcher.handle(0, b"channelinfo cid=1");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        body.contains("channel_forced_silence=0"),
        "a two-person channel was silenced under the stock limit: {body}"
    );
}

/// `setconnectioninfo` stores what the client measured, and
/// `getconnectioninfo` reports it.
#[test]
fn connection_info_round_trips_through_the_client_report() {
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, _) = state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        state.clients.get_mut(&id).unwrap().port = 4242;
        id
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    world.with_state(|state| state.promote_to_admin(1));
    dispatcher.handle(
        id,
        b"setconnectioninfo connection_ping=42.5 connection_ping_deviation=1.25 \
              connection_packets_sent_speech=7 connection_bytes_received_control=99",
    );

    let stats = world.with_state(|state| state.clients[&id].connection.clone());
    assert!((stats.ping - 42.5).abs() < f32::EPSILON, "ping was dropped");
    assert_eq!(stats.packets_sent_speech, 7);
    assert_eq!(stats.bytes_received_control, 99);

    let reply = dispatcher.handle(id, b"getconnectioninfo clid=1");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        body.contains("connection_ping=43"),
        "the reported ping did not come back as a whole millisecond: {body}"
    );
    assert!(body.contains("connection_packets_sent_speech=7"), "{body}");
    assert!(
        body.contains("connection_client_port=4242"),
        "the peer port was not reported: {body}"
    );
}

/// The periodic `connectioninfoautoupdate` carries the client's measured
/// server-to-client loss and must be stored, not just acknowledged.
#[test]
fn connectioninfo_autoupdate_stores_the_client_report() {
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, _) = state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        id
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    world.with_state(|state| state.promote_to_admin(1));
    dispatcher.handle(
        id,
        b"connectioninfoautoupdate connection_server2client_packetloss_speech=0.25 \
              connection_server2client_packetloss_total=0.375",
    );

    let stats = world.with_state(|state| state.clients[&id].connection.clone());
    assert!((stats.packetloss_s2c_speech - 0.25).abs() < f32::EPSILON);
    assert!((stats.packetloss_s2c_total - 0.375).abs() < f32::EPSILON);
    assert_eq!(
        stats.packetloss_c2s_total, 0.0,
        "an autoupdate only reports the client's direction"
    );
}

/// Each direction of packet loss has its own source.
///
/// Server→client loss is what the client reported, because only the client
/// can see gaps in the packets it receives. Client→server loss is measured
/// by the server's resender, so it must not echo the client's report.
#[test]
fn packet_loss_is_reported_per_direction() {
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, _) = state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        id
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    world.with_state(|state| state.promote_to_admin(1));
    dispatcher.handle(
        id,
        b"setconnectioninfo connection_server2client_packetloss_total=0.25 \
              connection_server2client_packetloss_speech=0.125",
    );

    let stats = world.with_state(|state| state.clients[&id].connection.clone());
    assert!((stats.packetloss_s2c_total - 0.25).abs() < f32::EPSILON);
    assert_eq!(
        stats.packetloss_c2s_total, 0.0,
        "the server must not copy the client's report into the other direction"
    );

    let reply = dispatcher.handle(id, b"getconnectioninfo clid=1");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        body.contains("connection_server2client_packetloss_total=0.2500"),
        "{body}"
    );
    assert!(
        body.contains("connection_client2server_packetloss_total=0.0000"),
        "{body}"
    );
}

/// The server-wide totals average the voice clients, not the query ones.
#[test]
fn server_wide_stats_average_the_voice_clients() {
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, _) = state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        let (query, _) =
            state.add_client("query".into(), "query".into(), String::new(), String::new());
        state.clients.get_mut(&query).unwrap().client_type = 1;
        state.clients.get_mut(&query).unwrap().connection.ping = 999.0;
        id
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    world.with_state(|state| state.promote_to_admin(1));
    dispatcher.handle(
        id,
        b"setconnectioninfo connection_ping=40 \
              connection_packets_sent_speech=3 \
              connection_server2client_packetloss_speech=0.1 \
              connection_server2client_packetloss_total=0.2",
    );
    world.with_state(|state| {
        let stats = &mut state.clients.get_mut(&id).unwrap().connection;
        stats.packetloss_c2s_speech = 0.1;
        stats.packetloss_c2s_total = 0.4;
    });

    let reply = dispatcher.handle(id, b"serverinfo");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        body.contains("virtualserver_total_packetloss_speech=0.1000"),
        "{body}"
    );
    assert!(
        body.contains("virtualserver_total_packetloss_total=0.3000"),
        "the two directions were not averaged: {body}"
    );
    assert!(
        body.contains("virtualserver_total_ping=40.0000"),
        "a query client must not dilute the ping: {body}"
    );

    let reply = dispatcher.handle(id, b"serverrequestconnectioninfo");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(body.contains("connection_packets_sent_total=3"), "{body}");
    assert!(
        body.contains("connection_packetloss_total=0.3000"),
        "{body}"
    );
    assert!(body.contains("connection_ping=40.0000"), "{body}");
}

/// A download over the configured quota is refused before a key is issued.
///
/// The upload half was enforced first and the download half was not, so a
/// server that set `virtualserver_download_quota` accepted any download.
#[test]
fn a_download_over_the_quota_is_refused() {
    let dir = std::env::temp_dir().join(format!("litespeak-dlquota-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let channel_dir = dir.join("virtualserver_1").join("channel_1");
    std::fs::create_dir_all(&channel_dir).expect("dir");
    std::fs::write(channel_dir.join("big.bin"), b"0123456789").expect("file");
    std::fs::write(channel_dir.join("small.bin"), b"01").expect("file");

    let world = World::new();
    world.with_state(|state| {
        state.settings.download_quota = 10;
        state.bytes_downloaded = 8;
    });
    let dispatcher = Dispatcher::with_files(
        world.clone(),
        ServerConfig::default(),
        dir.clone(),
        crate::transfer::Transfers::new(30033, dir),
    );

    // 8 + 10 is over 10.
    let reply = dispatcher.handle(0, b"ftinitdownload cid=1 name=big.bin");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        body.contains("quota"),
        "an over-quota download was accepted: {body}"
    );

    // 8 + 2 fits.
    let reply = dispatcher.handle(0, b"ftinitdownload cid=1 name=small.bin");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        body.starts_with("notifystartdownload"),
        "a within-quota download was refused: {body}"
    );
}

/// Complaints accumulate into an automatic ban at the configured count.
#[test]
fn complaints_autoban_at_the_threshold() {
    let world = World::new();
    world.with_state(|state| {
        state.settings.complain_autoban_count = 2;
        state.settings.complain_autoban_time = 60;
        state.settings.complain_remove_time = 3600;
        // The target and an admin to file the complaints.
        for (database_id, uid, nickname) in [(1, "target", "victim"), (2, "admin", "admin")] {
            state.database.insert(
                uid.into(),
                crate::store::StoredClient {
                    database_id,
                    uid: uid.into(),
                    nickname: nickname.into(),
                    base_nickname: String::new(),
                    description: String::new(),
                    icon_id: 0,
                    name_phonetic: String::new(),
                    server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                    channel_group: crate::world::GUEST_CHANNEL_GROUP,
                    first_connected: 0,
                    last_connected: 0,
                    total_connections: 1,
                    permissions: Vec::new(),
                },
            );
            state.add_client(uid.into(), nickname.into(), String::new(), String::new());
        }
        for client in state.clients.values_mut() {
            if client.uid == "admin" {
                client.database_id = 2;
            } else {
                client.database_id = 1;
            }
        }
        // Filing a complaint is a power a Guest does not hold.
        state.promote_to_admin(2);
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    let admin_id = world.with_state(|state| {
        state
            .clients
            .values()
            .find(|c| c.uid == "admin")
            .map(|c| c.id)
            .expect("admin")
    });

    dispatcher.handle(admin_id, b"complainadd tcldbid=1 message=one");
    assert!(world.with_state(|state| state.bans.is_empty()));
    dispatcher.handle(admin_id, b"complainadd tcldbid=1 message=two");

    let bans = world.with_state(|state| state.bans.clone());
    assert_eq!(bans.len(), 1, "the autoban did not fire");
    assert_eq!(bans[0].uid, "target");
    assert!(bans[0].expires_at > 0, "the autoban was permanent");
    // The complaints were cleared with the ban.
    assert!(world.with_state(|state| state.complaints.is_empty()));
}

/// `clientdbedit` stores the icon and phonetic name it declares.
#[test]
fn clientdbedit_stores_icon_and_phonetic_name() {
    let world = World::new();
    world.with_state(|state| {
        state.database.insert(
            "uid".into(),
            crate::store::StoredClient {
                database_id: 1,
                uid: "uid".into(),
                nickname: "probe".into(),
                base_nickname: String::new(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                channel_group: crate::world::GUEST_CHANNEL_GROUP,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: Vec::new(),
            },
        );
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    dispatcher.handle(
        0,
        b"clientdbedit cldbid=1 client_icon_id=1234 client_nickname_phonetic=probeh",
    );

    let row = world
        .with_state(|state| state.database.get("uid").cloned())
        .expect("row");
    assert_eq!(row.icon_id, 1234, "the icon id was dropped");
    assert_eq!(row.name_phonetic, "probeh", "the phonetic name was dropped");
}

/// Adding a client to a group tells that client.
#[test]
fn servergroupaddclient_tells_the_client() {
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, database_id) =
            state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        state.database.insert(
            "uid".into(),
            crate::store::StoredClient {
                database_id,
                uid: "uid".into(),
                nickname: "probe".into(),
                base_nickname: String::new(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                channel_group: crate::world::GUEST_CHANNEL_GROUP,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: Vec::new(),
            },
        );
        state.clients.get_mut(&id).expect("client").database_id = database_id;
        id
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    // A registered peer, so `send_to` has somewhere to deliver.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    world.register(id, tx);

    // Adding a client to a group is now gated on the member-add power and the
    // caller's permission-modify power; give the caller both.
    let caller = world.with_state(|state| {
        let (caller, database_id) = state.add_client(
            "caller".into(),
            "caller".into(),
            String::new(),
            String::new(),
        );
        state.database.insert(
            "caller".into(),
            crate::store::StoredClient {
                database_id,
                uid: "caller".into(),
                nickname: "caller".into(),
                base_nickname: String::new(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![crate::world::SERVER_ADMIN_GROUP],
                channel_group: crate::world::GUEST_CHANNEL_GROUP,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: Vec::new(),
            },
        );
        state.promote_to_admin(database_id);
        caller
    });

    dispatcher.handle(caller, b"servergroupaddclient sgid=211 cldbid=1");

    // The notification is delivered through the world, not the reply.
    let packet = rx.try_recv().expect("the client was told");
    let body = String::from_utf8_lossy(packet.content()).into_owned();
    assert!(body.starts_with("notifyclientupdated"), "{body}");
    assert!(
        body.contains("client_servergroups=213,211"),
        "the notification did not carry the new group: {body}"
    );
}

/// Redeeming a token announces the new groups to the connected client.
#[test]
fn tokenuse_tells_the_client_about_its_new_groups() {
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, database_id) =
            state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        state.database.insert(
            "uid".into(),
            crate::store::StoredClient {
                database_id,
                uid: "uid".into(),
                nickname: "probe".into(),
                base_nickname: String::new(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                channel_group: crate::world::GUEST_CHANNEL_GROUP,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: Vec::new(),
            },
        );
        state.clients.get_mut(&id).expect("client").database_id = database_id;
        state.tokens.push(crate::store::StoredToken {
            token: "key".into(),
            description: String::new(),
            group: 10,
            channel_group: 0,
            channel: 0,
            token_type: 0,
            created_at: 0,
            uses_left: 1,
        });
        id
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    let packets = dispatcher.handle(id, b"tokenuse token=key");
    let bodies: Vec<String> = packets
        .iter()
        .map(|p| String::from_utf8_lossy(p.content()).into_owned())
        .collect();
    assert!(
        bodies.iter().any(|b| b.starts_with("notifytokenused")),
        "no `notifytokenused`: {bodies:?}"
    );
    // The client's own view of its groups is updated too.
    let updated = world.with_state(|state| state.clients[&id].server_groups.clone());
    assert!(updated.contains(&10));
}

/// `complaindel` removes one complaint and `complaindelall` removes them
/// all; neither may widen into the other.
#[test]
fn complaint_deletes_are_scoped() {
    let world = World::new();
    world.with_state(|state| {
        state.complaints.push(crate::world::Complaint {
            target: 7,
            target_name: "target".into(),
            from: 2,
            from_name: "a".into(),
            message: "one".into(),
            timestamp: 1,
        });
        state.complaints.push(crate::world::Complaint {
            target: 7,
            target_name: "target".into(),
            from: 3,
            from_name: "b".into(),
            message: "two".into(),
            timestamp: 2,
        });
        state.complaints.push(crate::world::Complaint {
            target: 8,
            target_name: "other".into(),
            from: 2,
            from_name: "a".into(),
            message: "three".into(),
            timestamp: 3,
        });
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

    // No ids: refused, and nothing is deleted.
    let reply = dispatcher.handle(0, b"complaindel");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        body.contains("missing"),
        "an empty delete was accepted: {body}"
    );
    assert_eq!(world.with_state(|state| state.complaints.len()), 3);

    // One target, one author: exactly that row.
    dispatcher.handle(0, b"complaindel tcldbid=7 fcldbid=2");
    let left = world.with_state(|state| {
        state
            .complaints
            .iter()
            .map(|c| (c.target, c.from))
            .collect::<Vec<_>>()
    });
    assert_eq!(left, vec![(7, 3), (8, 2)]);

    // `delall` for one target removes both of its complaints, not the third.
    dispatcher.handle(0, b"complaindelall tcldbid=7");
    let left = world.with_state(|state| {
        state
            .complaints
            .iter()
            .map(|c| (c.target, c.from))
            .collect::<Vec<_>>()
    });
    assert_eq!(left, vec![(8, 2)]);
}

/// `messageadd` bumps the recipient's unread count, and the flag lowers it.
#[test]
fn an_offline_message_updates_the_unread_count() {
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, _) = state.add_client("uid".into(), "probe".into(), String::new(), String::new());
        id
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    // `messageadd` is a database write; a Guest may not make one.
    world.with_state(|state| state.promote_to_admin(1));

    let reply = dispatcher.handle(1, b"messageadd cluid=uid subject=s message=m");
    let message_id = String::from_utf8_lossy(reply[0].content())
        .split("msgid=")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|id| id.parse::<u64>().ok())
        .expect("the reply names the message id");

    let unread = world.with_state(|state| state.clients[&id].unread_messages);
    assert_eq!(unread, 1, "the unread count was not bumped");

    // Marking it read lowers the count again.
    dispatcher.handle(
        1,
        format!("messageupdateflag msgid={message_id} flag=1").as_bytes(),
    );
    let unread = world.with_state(|state| state.clients[&id].unread_messages);
    assert_eq!(unread, 0, "marking a message read did not lower the count");
}

/// `messageadd` refuses a message with no recipient.
#[test]
fn an_offline_message_needs_a_recipient() {
    let world = World::new();
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    let reply = dispatcher.handle(0, b"messageadd subject=s message=m");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        body.contains("missing"),
        "a message with no uid was stored: {body}"
    );
    let stored = world.with_state(|state| state.messages.len());
    assert_eq!(stored, 0);
}

/// Deleting a group that still has members needs `force`.
#[test]
fn servergroupdel_refuses_a_group_with_members() {
    let world = World::new();
    world.with_state(|state| {
        state.database.insert(
            "uid".into(),
            crate::store::StoredClient {
                database_id: 1,
                uid: "uid".into(),
                nickname: "probe".into(),
                base_nickname: String::new(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                channel_group: crate::world::GUEST_CHANNEL_GROUP,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: Vec::new(),
            },
        );
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    // Make a group, put the client in it, then try to delete it.
    dispatcher.handle(0, b"servergroupadd name=Members");
    let group = world.with_state(|state| {
        state
            .server_groups
            .iter()
            .find(|g| g.name == "Members")
            .map(|g| g.id)
    });
    let group = group.expect("the group was created");
    dispatcher.handle(
        0,
        format!("servergroupaddclient sgid={group} cldbid=1").as_bytes(),
    );

    let reply = dispatcher.handle(0, format!("servergroupdel sgid={group}").as_bytes());
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        body.contains("group\\sis\\snot\\sempty"),
        "deleting an occupied group was allowed: {body}"
    );

    let reply = dispatcher.handle(0, format!("servergroupdel sgid={group} force=1").as_bytes());
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        !body.contains("not\\sempty"),
        "the forced delete was still refused: {body}"
    );
    let gone = world.with_state(|state| !state.server_groups.iter().any(|g| g.id == group));
    assert!(gone, "the forced delete did not remove the group");
}

/// Adding a client to a group that does not exist is refused.
///
/// Accepting it would leave a dangling id on the row that the permission
/// resolver silently ignores — the client looks like a member and holds
/// nothing.
#[test]
fn servergroupaddclient_refuses_an_unknown_group() {
    let world = World::new();
    world.with_state(|state| {
        state.database.insert(
            "uid".into(),
            crate::store::StoredClient {
                database_id: 1,
                uid: "uid".into(),
                nickname: "probe".into(),
                base_nickname: String::new(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                channel_group: crate::world::GUEST_CHANNEL_GROUP,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: Vec::new(),
            },
        );
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    let reply = dispatcher.handle(0, b"servergroupaddclient sgid=4242 cldbid=1");
    let body = String::from_utf8_lossy(reply[0].content()).into_owned();
    assert!(
        body.contains("invalid\\sgroup\\sID"),
        "the unknown group was accepted: {body}"
    );
    let groups = world.with_state(|state| {
        state
            .database
            .values()
            .next()
            .map(|row| row.server_groups.clone())
            .unwrap_or_default()
    });
    assert!(
        !groups.contains(&4242),
        "a dangling group id was written to the row"
    );
}

/// `servergroupcopy` honours `type` and `tsgid`.
#[test]
fn servergroupcopy_respects_type_and_target() {
    let world = World::new();
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

    // Copy the Guest group (8) as a query group (type 2).
    dispatcher.handle(0, b"servergroupcopy ssgid=213 tsgid=0 name=Copied type=2");
    let copied = world.with_state(|state| {
        state
            .server_groups
            .iter()
            .find(|g| g.name == "Copied")
            .cloned()
    });
    let copied = copied.expect("the copy was made");
    assert_eq!(copied.kind, 2, "the copy ignored `type`");

    // Copy onto an existing group instead of creating one.
    let before = world.with_state(|state| state.server_groups.len());
    dispatcher.handle(
        0,
        format!("servergroupcopy ssgid=213 tsgid={} name=Renamed", copied.id).as_bytes(),
    );
    let after = world.with_state(|state| state.server_groups.len());
    assert_eq!(after, before, "an overwrite created a second group");
    let renamed = world.with_state(|state| {
        state
            .server_groups
            .iter()
            .find(|g| g.id == copied.id)
            .map(|g| g.name.clone())
    });
    assert_eq!(renamed.as_deref(), Some("Renamed"));
}

/// `servergroupadd type=` sets the group kind.
#[test]
fn servergroupadd_respects_the_group_type() {
    let world = World::new();
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    dispatcher.handle(0, b"servergroupadd name=Query type=2");
    let kind = world.with_state(|state| {
        state
            .server_groups
            .iter()
            .find(|g| g.name == "Query")
            .map(|g| g.kind)
    });
    assert_eq!(kind, Some(2));
}

/// `banclient` records the address, so the ban cannot be evaded with a new
/// identity.
#[test]
fn banclient_records_the_address() {
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, database_id) =
            state.add_client("uid".into(), "victim".into(), String::new(), String::new());
        state.clients.get_mut(&id).expect("client").database_id = database_id;
        state.clients.get_mut(&id).expect("client").ip = "10.0.0.7".into();
        // The caller needs the ban power to reach the handler.
        state.database.insert(
            "admin".into(),
            crate::store::StoredClient {
                database_id: 99,
                uid: "admin".into(),
                nickname: "admin".into(),
                base_nickname: String::new(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![crate::world::SERVER_ADMIN_GROUP],
                channel_group: crate::world::GUEST_CHANNEL_GROUP,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: Vec::new(),
            },
        );
        let (admin, _) =
            state.add_client("admin".into(), "admin".into(), String::new(), String::new());
        state.clients.get_mut(&admin).expect("client").database_id = 99;
        id
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    dispatcher.handle(2, format!("banclient clid={id}").as_bytes());

    let ban = world
        .with_state(|state| state.bans.first().cloned())
        .expect("a ban was recorded");
    assert_eq!(ban.ip, "10.0.0.7", "the ban recorded no address");
    assert_eq!(ban.uid, "uid");
    assert!(
        world.with_state(|state| state.is_banned("other", "10.0.0.7", "sneaky")),
        "a new identity from the banned address is not refused"
    );
}

/// `serveredit sid=` edits the named server, not the caller's.
#[test]
fn serveredit_with_a_sid_edits_the_other_server() {
    let stored = crate::store::Stored::fresh(9987);
    let registry = crate::registry::Registry::with_initial(stored);
    let default = registry.default_server().expect("one server");
    let first_world = default.world.clone();
    // A client with the edit permission, so the command is not refused
    // before it runs.
    first_world.with_state(|state| {
        // A database row is what carries the groups the permission check
        // reads; `add_client` alone gives a connection with no row and so no
        // permissions.
        let database_id = state.next_database_id;
        state.database.insert(
            "admin-uid".into(),
            crate::store::StoredClient {
                database_id,
                uid: "admin-uid".into(),
                nickname: "admin".into(),
                base_nickname: String::new(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                channel_group: crate::world::GUEST_CHANNEL_GROUP,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: vec![(
                    crate::perm::known::b_virtualserver_create(),
                    1,
                    false,
                    false,
                )],
            },
        );
        state.promote_to_admin(database_id);
        let (id, _) = state.add_client(
            "admin-uid".into(),
            "admin".into(),
            String::new(),
            String::new(),
        );
        state.clients.get_mut(&id).expect("client").database_id = database_id;
    });
    let dispatcher = Dispatcher::for_server(
        registry.clone(),
        default.id,
        first_world.clone(),
        ServerConfig::default(),
        std::path::PathBuf::from("files"),
        crate::transfer::Transfers::new(30033, std::path::PathBuf::from("files")),
    );

    // Create a second server and rename it by sid.
    dispatcher.handle(1, b"servercreate virtualserver_name=Second");
    dispatcher.handle(1, b"serveredit sid=2 virtualserver_name=Renamed");

    let second = registry.get(2).expect("the second server");
    let second_name = second.world.with_state(|state| state.name.clone());
    assert_eq!(second_name, "Renamed", "the second server was not renamed");

    // The first server is untouched.
    let first_name = first_world.with_state(|state| state.name.clone());
    assert_eq!(first_name, "litespeak", "the first server changed too");

    // An id no server has is refused rather than silently editing the
    // caller's server.
    let refused = dispatcher.handle(1, b"serveredit sid=99 virtualserver_name=X");
    let body = String::from_utf8_lossy(refused[0].content()).into_owned();
    assert!(body.contains("invalid\\sserverID"), "got {body}");
    assert_eq!(
        first_world.with_state(|state| state.name.clone()),
        "litespeak",
        "a refused edit must not touch the caller's server"
    );
}

/// A plugin command reaches the clients it names, with the invoker's identity.
#[test]
fn a_plugin_command_is_relayed_to_its_targets() {
    let world = World::new();
    world.with_state(|state| {
        state.add_client("a".into(), "sender".into(), String::new(), String::new());
        state.add_client("b".into(), "target".into(), String::new(), String::new());
        state.add_client("c".into(), "other".into(), String::new(), String::new());
    });
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    world.register(2, tx);
    let (other_tx, mut other_rx) = tokio::sync::mpsc::unbounded_channel();
    world.register(3, other_tx);
    let dispatcher = Dispatcher::new(world, ServerConfig::default());

    // `targetmode=2` names the clients; `target` is the id list.
    dispatcher.handle(1, b"plugincmd name=ping data=hi targetmode=2 target=2");

    let packet = rx.try_recv().expect("the named client receives it");
    let body = String::from_utf8_lossy(packet.content()).into_owned();
    assert!(body.starts_with("notifyplugincmd "), "got {body}");
    assert!(body.contains("name=ping"), "got {body}");
    assert!(body.contains("data=hi"), "got {body}");
    assert!(body.contains("invokername=sender"), "got {body}");
    assert!(
        other_rx.try_recv().is_err(),
        "a client the command did not name must not receive it"
    );
}

/// A Guest may read a channel description when the channel needs no power.
///
/// Reading is a *power*: the client's `i_channel_description_view_power` is
/// compared against the channel's `i_channel_needed_description_view_power`.
/// A Guest holds 0 and a stock channel needs 0, so the read is allowed. The
/// dispatcher used to gate the command with a `>= 1` check as well, which
/// refused every Guest and made the desktop client print "No permissions to
/// view the description of channel ..." on every channel switch.
#[test]
fn a_guest_may_read_a_channel_description() {
    let world = World::new();
    let id = world.with_state(|state| {
        let (id, _) = state.add_client(
            "guest-uid".into(),
            "guest".into(),
            String::new(),
            String::new(),
        );
        id
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

    let packets = dispatcher.handle(id, b"channelgetdescription cid=1");
    let bodies: Vec<String> = packets
        .iter()
        .map(|p| String::from_utf8_lossy(p.content()).into_owned())
        .collect();
    assert!(
        bodies.iter().any(|b| b.starts_with("notifychanneledited")),
        "a Guest could not read the description: {bodies:?}"
    );
    assert!(
        !bodies.iter().any(|b| b.contains("id=2568")),
        "a Guest was refused the description: {bodies:?}"
    );
}
