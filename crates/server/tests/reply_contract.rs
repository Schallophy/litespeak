//! Every reply this server sends must parse with the client's own parser.
//!
//! This is the check that catches a whole class of silent failure: a reply with a
//! missing required attribute, or a nameless reply sent with a name, parses
//! nowhere, and the client drops it with only a warning. The command then looks
//! like it timed out, which points at the network instead of at the declaration.
//!
//! The parser is the real one — `ts-bookkeeping`'s generated `InMessage`, the
//! same code `tsclientlib` runs on every packet — so a reply that passes here is
//! one the client can actually use.
//!
//! # The two shapes
//!
//! A message with a `notify` name (or a plain response that keeps its name) is
//! matched by `InMessage::new` on the command word. A `response=true` message
//! with no `notify` name is sent as a bare argument list; `InMessage::new` cannot
//! match it, and `InMessage::new_response` parses it against the name the request
//! expects. Both are checked, because getting either wrong loses the reply.

use ts_bookkeeping::messages::InMessageTrait;
use ts_bookkeeping::messages::s2c::InMessage;
use tsproto_packets::packets::{Direction, InPacket};

use litespeak_server::commands::{Dispatcher, ServerConfig};
use litespeak_server::world::World;

/// Builds a dispatcher with one connected client.
fn dispatcher() -> Dispatcher {
    let world = World::new();
    world.with_state(|state| {
        state.add_client(
            // base64 of 20 zero bytes: a uid the client's `UidBuf` accepts.
            "AAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
            "probe".into(),
            "3.6.3 [Build: 1701166057]".into(),
            "Windows".into(),
        );
        // A database row and a token, so the lists that read them produce a
        // row. Without them `clientdblist` and `tokenlist` answer "empty", and
        // a missing required field in those replies goes unnoticed.
        state.database.insert(
            "AAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
            litespeak_server::store::StoredClient {
                database_id: 1,
                uid: "AAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
                nickname: "probe".into(),
                base_nickname: String::new(),
                description: "hello".into(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![litespeak_server::world::GUEST_SERVER_GROUP],
                channel_group: litespeak_server::world::GUEST_CHANNEL_GROUP,
                first_connected: 1,
                last_connected: 2,
                total_connections: 3,
                permissions: Vec::new(),
            },
        );
        // A Server Admin, so the change commands actually run instead of being
        // refused before their notification is built. A refused command tests
        // nothing about the reply shape.
        state.database.values_mut().for_each(|row| {
            row.server_groups
                .push(litespeak_server::world::SERVER_ADMIN_GROUP);
        });
        state.tokens.push(litespeak_server::store::StoredToken {
            token: "abc".into(),
            description: "invite".into(),
            group: litespeak_server::world::GUEST_SERVER_GROUP,
            channel_group: 0,
            channel: 0,
            token_type: 0,
            created_at: 1,
            uses_left: 1,
        });
        // Two bans, because a *single-row* list does not catch the shape bug
        // this fixture exists for: a `count` written as its own part parses fine
        // when it is the only part and the row follows nothing. With two rows
        // the parser builds three parts and the first has no `banid`.
        state.bans.push(litespeak_server::store::StoredBan {
            id: 1,
            ip: "10.0.0.1".into(),
            uid: String::new(),
            nickname: "banned".into(),
            reason: "test".into(),
            created_at: 1,
            expires_at: 0,
            creator: 0,
        });
        state.bans.push(litespeak_server::store::StoredBan {
            id: 2,
            ip: "10.0.0.2".into(),
            uid: String::new(),
            nickname: "also".into(),
            reason: "test".into(),
            created_at: 1,
            expires_at: 0,
            creator: 0,
        });
        // A ban by nickname alone has no address. `ip` is a required `IpAddr`
        // on the wire, so writing the empty string dropped the whole reply; the
        // fixture has to include this shape or the check never sees it.
        state.bans.push(litespeak_server::store::StoredBan {
            id: 3,
            ip: String::new(),
            uid: String::new(),
            nickname: "by-name".into(),
            reason: "test".into(),
            created_at: 1,
            expires_at: 0,
            creator: 0,
        });
    });
    Dispatcher::new(world, ServerConfig::default())
}

/// Parses one outgoing packet as the client would, given the reply name its
/// request expects (`None` for a message that carries its own command name).
fn parse(
    packet: &tsproto_packets::packets::OutPacket,
    expected: Option<&str>,
) -> Result<InMessage, String> {
    let content = packet.content();
    let header = packet.header();
    match expected {
        None => InMessage::new(&header, content).map_err(|e| {
            format!(
                "InMessage::new failed: {e}; body was {:?}",
                String::from_utf8_lossy(content)
            )
        }),
        Some(name) => {
            if let Some(m) = InMessage::new_response(&header, content, &[name]) {
                return Ok(m);
            }
            // Try the concrete type to surface the real error.
            let args = tsproto_packets::commands::CommandParser::new(content).1;
            let err = match name {
                "ServerInfoResponse" => {
                    ts_bookkeeping::messages::s2c::InServerInfoResponse::new(&header, args)
                        .err()
                        .map(|e| e.to_string())
                }
                "WhoAmI" => ts_bookkeeping::messages::s2c::InWhoAmI::new(&header, args)
                    .err()
                    .map(|e| e.to_string()),
                "ClientDbIdFromUid" => {
                    ts_bookkeeping::messages::s2c::InClientDbIdFromUid::new(&header, args)
                        .err()
                        .map(|e| e.to_string())
                }
                "ClientIds" => ts_bookkeeping::messages::s2c::InClientIds::new(&header, args)
                    .err()
                    .map(|e| e.to_string()),
                "ClientNameFromDbId" => {
                    ts_bookkeeping::messages::s2c::InClientNameFromDbId::new(&header, args)
                        .err()
                        .map(|e| e.to_string())
                }
                "ClientDbInfo" => ts_bookkeeping::messages::s2c::InClientDbInfo::new(&header, args)
                    .err()
                    .map(|e| e.to_string()),
                "ClientInfo" => ts_bookkeeping::messages::s2c::InClientInfo::new(&header, args)
                    .err()
                    .map(|e| e.to_string()),
                "ClientFind" => ts_bookkeeping::messages::s2c::InClientFind::new(&header, args)
                    .err()
                    .map(|e| e.to_string()),
                "ChannelFind" => ts_bookkeeping::messages::s2c::InChannelFind::new(&header, args)
                    .err()
                    .map(|e| e.to_string()),
                "ChannelInfoResponse" => {
                    ts_bookkeeping::messages::s2c::InChannelInfoResponse::new(&header, args)
                        .err()
                        .map(|e| e.to_string())
                }
                _ => None,
            };
            Err(format!(
                "InMessage::new_response({name}) failed: {err:?}; body was {:?}",
                String::from_utf8_lossy(content)
            ))
        }
    }
}

/// Runs a command and parses every packet it produced except the final `error`.
fn check(dispatcher: &Dispatcher, command: &str, expected: Option<&str>) {
    let packets = dispatcher.handle(1, command.as_bytes());
    let (error, data) = packets.split_last().expect("every command is answered");
    assert!(
        error.content().starts_with(b"error "),
        "`{command}` did not end in an error packet: {:?}",
        String::from_utf8_lossy(error.content())
    );
    for packet in data {
        // Broadcasts are notifications and are checked by their own name.
        let name = if packet.content().starts_with(b"notify") {
            None
        } else {
            expected
        };

        if let Err(e) = parse(packet, name) {
            panic!("`{command}` produced a reply the client cannot parse: {e}");
        }
    }
}

#[test]
fn the_lists_a_client_asks_for_on_connect_parse() {
    let d = dispatcher();
    // These carry their own command word on the wire, so `InMessage::new`
    // matches them directly.
    // The group lists keep their `notify` names on the wire.
    check(&d, "servergrouplist", None);
    check(&d, "channelgrouplist", None);
    // `channellist` is declared with a notify name, so it arrives named.
    check(&d, "channellist", None);
    // Everything else is a `response=true` message with no notify name, so the
    // wire carries a bare argument list and the client matches it by the name it
    // asked for.
    check(&d, "clientlist", Some("ClientList"));
    check(&d, "channelinfo cid=1", Some("ChannelInfoResponse"));
    check(&d, "clientinfo clid=1", Some("ClientInfo"));
    check(&d, "clientdbinfo cldbid=1", Some("ClientDbInfo"));
    check(&d, "clientfind pattern=pro", Some("ClientFind"));
    check(&d, "channelfind pattern=Def", Some("ChannelFind"));
    // `cluid` is a base64 SHA-1 on the wire and the client parses it back into
    // 20 bytes, so the world's uid has to be a real one.
    let uid = d
        .world
        .with_state(|state| state.clients.values().next().map(|c| c.uid.clone()))
        .expect("a client");
    check(&d, &format!("clientgetdbidfromuid client_uid={uid}"), None);
    check(&d, &format!("clientgetids cluid={uid}"), None);
    check(&d, "clientgetnamefromdbid cldbid=1", None);
    check(&d, "serverlist", Some("ServerListResponse"));
}

/// The replies a client asks for by name but that arrive without one.
///
/// `serverinfo`, `serverlist` and `whoami` are declared `response=true` with no
/// `notify` name, so the wire carries a bare argument list. The client parses
/// them with the name it asked for, which is why each needs the full required
/// attribute set — one missing field drops the whole answer.
#[test]
fn the_nameless_replies_parse() {
    let d = dispatcher();
    check(&d, "serverinfo", Some("ServerInfoResponse"));
    check(&d, "whoami", Some("WhoAmI"));
}

/// `servervariables` answers `notifyserverupdated`, not `serverinfo`.
///
/// The stock client asks this during the join without registering a correlated
/// response; it only has a handler for the named `notifyserverupdated`. A
/// nameless `serverinfo` reply is logged as `Received unknown packet`.
#[test]
fn the_server_variables_reply_is_a_server_updated() {
    let d = dispatcher();
    for command in ["servervariables", "servergetvariables"] {
        let packets = d.handle(1, command.as_bytes());
        let (_, data) = packets.split_last().expect("answered");
        let reply = data.first().expect("a reply");
        let body = String::from_utf8_lossy(reply.content()).into_owned();
        assert!(
            body.starts_with("notifyserverupdated "),
            "`{command}` answered `{}`",
            body.split(' ').next().unwrap_or_default()
        );
        assert!(
            body.contains("virtualserver_hostmessage_mode="),
            "`{command}` did not answer the host message mode: {body}"
        );
        check(&d, command, Some("ServerUpdated"));
    }
}

/// The notifications a change broadcasts parse.
///
/// These are the packets a *second* client receives; the caller also gets them.
/// A missing required attribute (`invokername` on `notifychannelmoved`, say)
/// makes the client drop the whole notification, and the change never reaches
/// anyone's book — which looks like the command did nothing.
#[test]
fn the_change_notifications_parse() {
    let d = dispatcher();
    // Every one of these produces a `notify*` broadcast before the `error`.
    check(&d, "clientmove clid=1 cid=1", None);
    check(&d, "channelcreate channel_name=Lobby", None);
    check(&d, "channeledit cid=1 channel_name=Renamed", None);
    check(&d, "channelmove cid=1 cpid=0 order=5", None);
    check(&d, "clientupdate client_input_muted=1", None);
    check(&d, "clientedit clid=1 client_description=d", None);
    check(
        &d,
        "channelcreate channel_name=Temporary channel_flag_permanent=0",
        None,
    );
    check(&d, "channeldelete cid=2 force=1", None);
    // A password change has its own notification, which is easy to forget.
    check(&d, "channeledit cid=1 channel_password=secret", None);
    check(&d, "channeledit cid=1 channel_flag_password=0", None);
    // Redeeming a token answers `notifytokenused` and updates the client.
    check(&d, "tokenuse token=abc", None);
    // `getconnectioninfo` answers `notifyconnectioninfo`, not a client profile.
    check(&d, "getconnectioninfo clid=1", None);
}

/// The group, permission and instance replies parse.
#[test]
fn the_management_replies_parse() {
    let d = dispatcher();
    check(
        &d,
        "servergroupadd name=Test",
        Some("ServerGroupAddResponse"),
    );
    check(&d, "servergroupclientlist sgid=213", None);
    check(&d, "servergroupsbyclientid cldbid=1", None);
    check(&d, "channelgroupclientlist cgid=202", None);
    check(&d, "version", Some("VersionResponse"));
    check(&d, "hostinfo", Some("HostInfoResponse"));
    check(&d, "instanceinfo", Some("InstanceInfoResponse"));
    check(&d, "serveridgetbyport", Some("ServerIdGetByPortResponse"));
    check(
        &d,
        "permidgetbyname permsid=b_client_kick",
        Some("PermIdByNameResponse"),
    );
    check(&d, "permissionlist", None);
    check(&d, "banlist", None);
    check(&d, "bindinglist", Some("BindingListResponse"));
    check(&d, "clientdblist", None);
    check(&d, "tokenlist", None);
    // `ftlist` answers `ok` with no rows when nothing is transferring; the row
    // shape is checked live in `tests/files_live.rs`.
    check(&d, "serverrequestconnectioninfo return_code=7", None);
    check(&d, "privilegekeylist", None);
}

/// The file replies parse, which is what makes a listing appear.
#[test]
fn the_file_replies_parse() {
    let dir = std::env::temp_dir().join(format!("litespeak-contract-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("virtualserver_1").join("channel_1")).expect("dir");
    std::fs::write(
        dir.join("virtualserver_1").join("channel_1").join("a.txt"),
        b"x",
    )
    .expect("write");

    let world = World::new();
    world.with_state(|state| {
        state.add_client(
            "AAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
            "probe".into(),
            String::new(),
            String::new(),
        );
    });
    let transfers = litespeak_server::transfer::Transfers::new(30033, dir.clone());
    let d = Dispatcher::with_files(world, ServerConfig::default(), dir, transfers);

    check(&d, "ftgetfilelist cid=1 cpw= path=/", None);
    check(&d, "ftgetfileinfo cid=1 cpw= name=/a.txt", None);
}

/// A chat line is echoed to the sender and reaches the channel.
#[test]
fn a_channel_message_is_echoed_and_relayed() {
    let world = World::new();
    world.with_state(|state| {
        let (a, _) = state.add_client("a".into(), "alice".into(), String::new(), String::new());
        let (b, _) = state.add_client("b".into(), "bob".into(), String::new(), String::new());
        // Both in the default channel.
        assert_eq!(state.clients[&a].channel, state.clients[&b].channel);
    });
    let d = Dispatcher::new(world.clone(), ServerConfig::default());

    let (tx_b, mut rx_b) = tokio::sync::mpsc::unbounded_channel();
    world.register(2, tx_b);

    let packets = d.handle(1, b"sendtextmessage targetmode=2 msg=hello");
    let echo = String::from_utf8_lossy(packets[0].content()).into_owned();
    assert!(echo.starts_with("notifytextmessage "), "got {echo}");
    assert!(echo.contains("msg=hello"), "got {echo}");
    assert!(echo.contains("invokername=alice"), "got {echo}");

    let relayed = rx_b.try_recv().expect("bob receives the message");
    let body = String::from_utf8_lossy(relayed.content()).into_owned();
    assert!(body.contains("msg=hello"), "got {body}");
}

/// A poke reaches the target in a **low** packet.
///
/// `notifyclientpoke` is declared `low` in the protocol declarations, and the
/// client's generated parser enforces the packet type: a copy sent as an
/// ordinary command is dropped with `WrongPacketType`, which is a silent
/// failure — the server logs the packet as sent and the client never reports
/// it. The text alone is not enough to pin, because the text is right either
/// way.
#[test]
fn a_poke_reaches_the_target_as_a_low_packet() {
    let world = World::new();
    world.with_state(|state| {
        let (a, _) = state.add_client("a".into(), "alice".into(), String::new(), String::new());
        let (b, _) = state.add_client("b".into(), "bob".into(), String::new(), String::new());
        state.promote_to_admin(
            state
                .database
                .values()
                .next()
                .map(|row| row.database_id)
                .unwrap_or(0),
        );
        let _ = (a, b);
    });
    let d = Dispatcher::new(world.clone(), ServerConfig::default());

    let (tx_b, mut rx_b) = tokio::sync::mpsc::unbounded_channel();
    world.register(2, tx_b);

    let packets = d.handle(1, b"clientpoke clid=2 msg=hi");
    let answer = String::from_utf8_lossy(packets[0].content()).into_owned();
    assert!(
        answer == "error id=0 msg=ok",
        "the poke was refused: {answer}"
    );

    let relayed = rx_b.try_recv().expect("bob receives the poke");
    let body = String::from_utf8_lossy(relayed.content()).into_owned();
    assert!(body.starts_with("notifyclientpoke "), "got {body}");
    assert!(body.contains("msg=hi"), "got {body}");

    let parsed = InPacket::try_new(Direction::S2C, relayed.data())
        .expect("a valid S2C packet")
        .header()
        .packet_type();
    assert_eq!(
        parsed,
        tsproto_packets::packets::PacketType::CommandLow,
        "the poke was not sent in a low packet, so the client drops it"
    );
}

/// A command the server does not implement is still answered.
#[test]
fn an_unknown_command_gets_an_error_packet() {
    let d = dispatcher();
    let packets = d.handle(1, b"nonexistent return_code=3");
    let last = packets.last().expect("an answer");
    let content = String::from_utf8_lossy(last.content());
    assert!(content.starts_with("error id=256"), "got {content}");
    assert!(content.contains("return_code=3"), "got {content}");
}

/// `servernotifyregister` from a *client* connection is refused with
/// `invalid client type`, which is what a real server answers: a client
/// subscribes with `channelsubscribe`, and its book already gets every
/// broadcast, so accepting the query command there would claim a registration
/// that does not exist.
#[test]
fn a_client_cannot_register_for_query_notifications() {
    let d = dispatcher();
    for command in [
        "servernotifyregister event=server",
        "servernotifyunregister",
    ] {
        let packets = d.handle(1, command.as_bytes());
        let last = packets.last().expect("an answer");
        let content = String::from_utf8_lossy(last.content());
        assert!(content.contains("id=516"), "got {content}");
        // The wire escapes spaces in `msg`.
        assert!(content.contains("invalid\\sclient\\stype"), "got {content}");
    }
}

/// The error packet itself parses.
///
/// It is the one packet every command produces, so a malformed `error` would
/// break every request at once while looking like a server that never answered.
#[test]
fn the_error_packet_parses() {
    let d = dispatcher();
    for command in ["clientlist return_code=0", "nonexistent return_code=1"] {
        let packets = d.handle(1, command.as_bytes());
        let last = packets.last().expect("an answer");
        parse(last, None).expect("the error packet parses");
    }
}

/// `notifycliententerview` parses, which is what fills the member list.
#[test]
fn the_join_notification_parses() {
    let world = World::new();
    let (client, packet) = litespeak_server::commands::join(
        &world,
        "AAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
        "probe".into(),
        "3.6.3 [Build: 1701166057]".into(),
        "Windows".into(),
    );
    assert_eq!(client.nickname, "probe");
    parse(&packet, None).expect("notifycliententerview parses");
}

/// A packet's header has to be the direction the client expects.
///
/// `InPacket` validates the header length from the direction, so a server packet
/// built as client-to-server would fail before the body is even read.
#[test]
fn replies_are_server_to_client_packets() {
    let d = dispatcher();
    for command in ["clientlist", "channellist", "whoami"] {
        for packet in d.handle(1, command.as_bytes()) {
            let header =
                InPacket::try_new(Direction::S2C, packet.data()).expect("a valid S2C packet");
            assert_eq!(header.header().direction(), Direction::S2C);
        }
    }
}
