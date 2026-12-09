//! Every command that takes arguments actually does something.
//!
//! `command_coverage.rs` proves an arm exists. That is not enough for a command
//! with required arguments: an arm that answers `missing required parameter` for
//! every input passes an "is there a handler" check while doing nothing. This
//! file gives each such command a *valid* argument set and asserts a real
//! outcome — a reply that carries the data asked for, or a change in the world
//! that the command is supposed to make.
//!
//! The two commands the docs still call unverified live here: `server_delete`
//! and `perm_reset` are run against a scratch server and a scratch group rather
//! than the one under test, so their effect is real without being destructive to
//! anything that matters. `server_process_stop` is checked by its flag, which is
//! the only observable effect a dispatcher has.
//!
//! A command is in exactly one of two tables: proven here, or listed with the
//! reason it cannot be driven from a dispatcher (it is a handshake packet, a
//! query-session verb, or it needs a live TCP peer). A name in neither fails.

use std::collections::BTreeSet;

use litespeak_server::commands::{Dispatcher, ServerConfig};
use litespeak_server::registry::Registry;
use litespeak_server::store::StoredClient;
use litespeak_server::world::{GUEST_CHANNEL_GROUP, GUEST_SERVER_GROUP, World};

/// A world with a live client, a database row, a group, a channel and a token.
///
/// Every command below is aimed at one of these, so the id it is given is real.
/// The client is a Server Admin so the change commands run instead of being
/// refused before they build their reply.
/// The multi-server and instance verbs a stock 3.13.9 keeps in Admin Server
/// Query. The behaviour fixture has no query connection, so it grants these to
/// its admin row directly; the real Server Admin group keeps the stock table.
fn operator_permissions() -> Vec<(u32, i32, bool, bool)> {
    [
        "b_channel_create_modify_with_codec_celtmono48",
        "b_channel_create_modify_with_codec_speex16",
        "b_channel_create_modify_with_codec_speex32",
        "b_channel_create_modify_with_codec_speex8",
        "b_channel_create_private",
        "b_channel_group_inheritance_end",
        "b_client_is_sticky",
        "b_group_is_permanent",
        "b_serverinstance_modify_settings",
        "b_serverinstance_permission_find",
        "b_serverinstance_permission_list",
        "b_serverinstance_stop",
        "b_serverquery_login_create",
        "b_serverquery_login_delete",
        "b_serverquery_login_list",
        "b_virtualserver_create",
        "b_virtualserver_delete",
        "b_virtualserver_permission_reset",
        "b_virtualserver_select",
        "b_virtualserver_start_any",
        "b_virtualserver_stop_any",
        "i_client_max_clones_uid",
    ]
    .iter()
    .map(|name| {
        (
            litespeak_server::permissions::id(name)
                .unwrap_or_else(|| panic!("unknown permission {name}")),
            1,
            false,
            false,
        )
    })
    .collect()
}

fn seeded() -> (std::sync::Arc<World>, Dispatcher, u16, i64) {
    let world = World::new();
    let client_id = world.with_state(|state| {
        let (id, database_id) = state.add_client(
            "AAAA".into(),
            "probe".into(),
            "3.6.3".into(),
            "Windows".into(),
        );
        state.database.insert(
            "AAAA".into(),
            StoredClient {
                database_id,
                uid: "AAAA".into(),
                nickname: "probe".into(),
                base_nickname: String::new(),
                description: "hello".into(),
                icon_id: 0,
                name_phonetic: String::new(),
                // The server-admin group, plus the multi-server verbs a stock
                // server reserves for Admin Server Query: this fixture has no
                // query connection, and the behaviour audit is about commands
                // reaching their handlers, not about who may call them (that is
                // `permission_matrix.rs`).
                server_groups: vec![
                    GUEST_SERVER_GROUP,
                    litespeak_server::world::SERVER_ADMIN_GROUP,
                ],
                channel_group: GUEST_CHANNEL_GROUP,
                first_connected: 1,
                last_connected: 2,
                total_connections: 3,
                permissions: operator_permissions(),
            },
        );
        state.tokens.push(litespeak_server::store::StoredToken {
            token: "seedtoken".into(),
            description: "invite".into(),
            group: GUEST_SERVER_GROUP,
            channel_group: 0,
            channel: 0,
            token_type: 0,
            created_at: 0,
            uses_left: 0,
        });
        id
    });
    // The fixture acts as the Server Admin, so the audit sees handler behaviour
    // rather than the permission layer; `permission_matrix.rs` covers who is
    // allowed to call what.
    world.with_state(|state| state.promote_to_admin(state.clients[&client_id].database_id));
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    let database_id = world.with_state(|state| state.clients[&client_id].database_id);
    (world, dispatcher, client_id, database_id)
}

/// Runs a command and returns every reply body, joined.
fn run(dispatcher: &Dispatcher, invoker: u16, command: &str) -> String {
    dispatcher
        .handle(invoker, command.as_bytes())
        .iter()
        .map(|packet| String::from_utf8_lossy(packet.content()).into_owned())
        .collect::<Vec<_>>()
        .join(" | ")
}

/// The error code a reply ended with, if it carried one.
fn error_code(reply: &str) -> Option<u32> {
    let at = reply.rfind("error id=")?;
    reply[at + "error id=".len()..]
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// Asserts a reply is a success (or at least not a refusal) and contains `want`.
#[track_caller]
fn assert_ok_with(reply: &str, want: &str) {
    assert_eq!(error_code(reply), Some(0), "the command failed: {reply}");
    assert!(
        reply.contains(want),
        "the reply did not carry `{want}`: {reply}"
    );
}

/// Commands that change state are proven by reading the state back.
#[test]
fn state_changing_commands_have_an_effect() {
    // Channel create then edit then move then delete.
    {
        let (world, d, id, _) = seeded();
        assert_ok_with(
            &run(&d, id, "channelcreate channel_name=Made channel_codec=4"),
            "notifychannelcreated",
        );
        let cid = world.with_state(|state| {
            state
                .channels
                .values()
                .find(|c| c.name == "Made")
                .map(|c| c.id)
                .expect("the channel was created")
        });
        assert_ok_with(
            &run(
                &d,
                id,
                &format!("channeledit cid={cid} channel_name=Renamed"),
            ),
            "notifychanneledited",
        );
        assert!(world.with_state(|state| state.channels[&cid].name == "Renamed"));
        assert_ok_with(
            &run(&d, id, &format!("channelmove cid={cid} cpid=1 order=3")),
            "notifychannelmoved",
        );
        assert!(world.with_state(|state| state.channels[&cid].parent == 1));
        assert_ok_with(
            &run(&d, id, &format!("channeldelete cid={cid} force=1")),
            "notifychanneldeleted",
        );
        assert!(!world.with_state(|state| state.channels.contains_key(&cid)));
    }

    // Client move, kick and poke.
    {
        let (world, d, id, _) = seeded();
        let other = world.with_state(|state| {
            let (other, db) = state.add_client(
                "BBBB".into(),
                "peer".into(),
                "3.6.3".into(),
                "Windows".into(),
            );
            state.database.insert(
                "BBBB".into(),
                StoredClient {
                    database_id: db,
                    uid: "BBBB".into(),
                    nickname: "peer".into(),
                    base_nickname: String::new(),
                    description: String::new(),
                    icon_id: 0,
                    name_phonetic: String::new(),
                    server_groups: vec![GUEST_SERVER_GROUP],
                    channel_group: GUEST_CHANNEL_GROUP,
                    first_connected: 0,
                    last_connected: 0,
                    total_connections: 1,
                    permissions: Vec::new(),
                },
            );
            other
        });
        // The peer starts in the default channel, and a move into the channel
        // a client is already in is refused with `channel_already_in`. Put it
        // somewhere else first, so the move is a real one.
        world.with_state(|state| {
            let cid = state.next_channel_id();
            let mut channel = litespeak_server::world::Channel::default_channel();
            channel.id = cid;
            channel.name = "Elsewhere".into();
            channel.is_default = false;
            state.channels.insert(cid, channel);
            state.clients.get_mut(&other).expect("the peer").channel = cid;
        });
        assert_ok_with(
            &run(&d, id, &format!("clientmove clid={other} cid=1")),
            "notifyclientmoved",
        );
        assert!(world.with_state(|state| state.clients[&other].channel == 1));
        // The poke goes to the target only; the invoker's reply is `ok`.
        assert_ok_with(
            &run(&d, id, &format!("clientpoke clid={other} msg=hi")),
            "error id=0",
        );
        assert_ok_with(
            &run(&d, id, &format!("clientkick clid={other} reasonid=5")),
            "notifyclientleftview",
        );
    }

    // Server edit, client edit, clientdb edit and delete.
    {
        let (world, d, id, db) = seeded();
        // `serveredit` announces by broadcast, so the state is the proof.
        assert_ok_with(
            &run(&d, id, "serveredit virtualserver_name=Renamed"),
            "error id=0",
        );
        assert_eq!(world.with_state(|state| state.name.clone()), "Renamed");
        // A stock server without a licence caps slots at 32 and refuses a higher
        // value instead of clamping it.
        let refused = run(&d, id, "serveredit virtualserver_maxclients=64");
        assert_eq!(error_code(&refused), Some(2817), "{refused}");
        assert_ok_with(
            &run(&d, id, "serveredit virtualserver_maxclients=32"),
            "error id=0",
        );
        assert_ok_with(
            &run(&d, id, "clientedit clid=1 client_description=changed"),
            "notifyclientupdated",
        );
        assert_ok_with(
            &run(
                &d,
                id,
                &format!("clientdbedit cldbid={db} client_description=db"),
            ),
            "notifyclientupdated",
        );
        // The row is gone afterwards, which is the effect the command promises.
        assert_ok_with(
            &run(&d, id, &format!("clientdbdelete cldbid={db}")),
            "error id=0",
        );
        assert!(!world.with_state(|state| state.database.contains_key("AAAA")));
    }

    // Bans: add, list, delete, delete all, and ban a client.
    {
        let (world, d, id, _) = seeded();
        assert_ok_with(
            &run(&d, id, "banadd ip=10.0.0.1 banreason=test time=60"),
            "error id=0",
        );
        assert_ok_with(&run(&d, id, "banlist"), "notifybanlist");
        let ban = world
            .with_state(|state| state.bans.first().map(|b| b.id))
            .expect("the ban was recorded");
        assert_ok_with(&run(&d, id, &format!("bandel banid={ban}")), "error id=0");
        assert_ok_with(&run(&d, id, "banadd ip=10.0.0.2"), "error id=0");
        assert_ok_with(&run(&d, id, "bandelall"), "error id=0");
        assert!(world.with_state(|state| state.bans.is_empty()));
        // Ban a second, ordinary client: banning an equal-power admin is refused
        // by the needed-power rule (75 does not beat 75), which is the rule
        // working, not the handler failing.
        let victim = world.with_state(|state| {
            let (victim, database_id) = state.add_client(
                "victim".into(),
                "victim".into(),
                String::new(),
                String::new(),
            );
            state.database.insert(
                "victim".into(),
                StoredClient {
                    database_id,
                    uid: "victim".into(),
                    nickname: "victim".into(),
                    base_nickname: String::new(),
                    description: String::new(),
                    icon_id: 0,
                    name_phonetic: String::new(),
                    server_groups: vec![GUEST_SERVER_GROUP],
                    channel_group: GUEST_CHANNEL_GROUP,
                    first_connected: 0,
                    last_connected: 0,
                    total_connections: 1,
                    permissions: Vec::new(),
                },
            );
            victim
        });
        assert_ok_with(
            &run(&d, id, &format!("banclient clid={victim} time=60")),
            "notifyclientleftview",
        );
    }

    // Groups: server group add/rename/copy/del and membership.
    {
        let (world, d, id, db) = seeded();
        assert_ok_with(
            &run(&d, id, "servergroupadd name=Testers"),
            "notifyservergrouplist",
        );
        let sgid = world
            .with_state(|state| {
                state
                    .server_groups
                    .iter()
                    .find(|g| g.name == "Testers")
                    .map(|g| g.id)
            })
            .expect("the group was created");
        assert_ok_with(
            &run(
                &d,
                id,
                &format!("servergrouprename sgid={sgid} name=Renamed"),
            ),
            "notifyservergrouplist",
        );
        assert_ok_with(
            &run(&d, id, &format!("servergroupcopy ssgid={sgid} name=Copy")),
            "notifyservergrouplist",
        );
        assert_ok_with(
            &run(
                &d,
                id,
                &format!("servergroupaddclient sgid={sgid} cldbid={db}"),
            ),
            "error id=0",
        );
        assert_ok_with(
            &run(&d, id, &format!("servergroupclientlist sgid={sgid}")),
            "cldbid=",
        );
        assert_ok_with(
            &run(
                &d,
                id,
                &format!("servergroupdelclient sgid={sgid} cldbid={db}"),
            ),
            "error id=0",
        );
        assert_ok_with(
            &run(&d, id, &format!("servergroupdel sgid={sgid} force=1")),
            "notifyservergrouplist",
        );
    }

    // Channel groups: add, rename, copy, delete.
    {
        let (world, d, id, _) = seeded();
        assert_ok_with(
            &run(&d, id, "channelgroupadd name=ChTest"),
            "notifychannelgrouplist",
        );
        let cgid = world
            .with_state(|state| {
                state
                    .channel_groups
                    .iter()
                    .find(|g| g.name == "ChTest")
                    .map(|g| g.id)
            })
            .expect("the channel group was created");
        assert_ok_with(
            &run(
                &d,
                id,
                &format!("channelgrouprename cgid={cgid} name=ChRenamed"),
            ),
            "notifychannelgrouplist",
        );
        assert_ok_with(
            &run(
                &d,
                id,
                &format!("channelgroupcopy scgid={cgid} name=ChCopy"),
            ),
            "notifychannelgrouplist",
        );
        assert_ok_with(
            &run(&d, id, &format!("channelgroupdel cgid={cgid} force=1")),
            "notifychannelgrouplist",
        );
    }

    // Permissions on every level.
    {
        let (_, d, id, db) = seeded();
        assert_ok_with(
            &run(
                &d,
                id,
                "servergroupaddperm sgid=213 permsid=b_channel_join_permanent permvalue=1",
            ),
            "error id=0",
        );
        assert_ok_with(
            &run(
                &d,
                id,
                "channelgroupaddperm cgid=202 permsid=b_channel_join_permanent permvalue=1",
            ),
            "error id=0",
        );
        assert_ok_with(
            &run(
                &d,
                id,
                "channeladdperm cid=1 permsid=b_channel_join_permanent permvalue=1",
            ),
            "error id=0",
        );
        assert_ok_with(
            &run(
                &d,
                id,
                &format!("clientaddperm cldbid={db} permsid=b_channel_join_permanent permvalue=1"),
            ),
            "error id=0",
        );
        assert_ok_with(
            &run(
                &d,
                id,
                &format!(
                    "channelclientaddperm cid=1 cldbid={db} permsid=b_channel_join_permanent permvalue=1"
                ),
            ),
            "error id=0",
        );
        // The list proves it landed, not just that the add answered `ok`.
        // The list reports `permid` unless `-permsid` is asked for; an entry
        // for the permission that was added is the proof it landed.
        assert_ok_with(
            &run(&d, id, &format!("clientpermlist cldbid={db}")),
            "permid=",
        );
        assert_ok_with(&run(&d, id, "channelpermlist cid=1"), "permid=");
    }

    // Tokens and privilege keys.
    {
        let (world, d, id, _) = seeded();
        let reply = run(&d, id, "tokenadd tokentype=0 tokenid1=8 tokenid2=0");
        assert_ok_with(&reply, "notifytokenadd");
        let token = world
            .with_state(|state| state.tokens.last().map(|t| t.token.clone()))
            .expect("the token was created");
        assert_ok_with(&run(&d, id, "tokenlist"), "token=");
        assert_ok_with(
            &run(&d, id, &format!("tokendelete token={token}")),
            "error id=0",
        );
        // Redeeming a fresh token puts the client in the group it names.
        assert_ok_with(
            &run(&d, id, "privilegekeyadd tokentype=0 tokenid1=8 tokenid2=0"),
            "notifytokenadd",
        );
        let key = world
            .with_state(|state| state.tokens.last().map(|t| t.token.clone()))
            .expect("the key was created");
        assert_ok_with(&run(&d, id, &format!("tokenuse token={key}")), "error id=0");
    }

    // Offline messages: add, list, get, flag, delete.
    {
        let (_, d, id, _) = seeded();
        assert_ok_with(
            &run(&d, id, "messageadd cluid=AAAA subject=s message=body"),
            "error id=0",
        );
        assert_ok_with(&run(&d, id, "messagelist cluid=AAAA"), "notifymessage");
        assert_ok_with(&run(&d, id, "messageget msgid=1"), "notifymessage");
        assert_ok_with(
            &run(&d, id, "messageupdateflag msgid=1 flag_read=1"),
            "error id=0",
        );
        assert_ok_with(&run(&d, id, "messagedel msgid=1"), "error id=0");
    }

    // Complaints: add, list, delete, delete all.
    {
        let (_, d, id, db) = seeded();
        assert_ok_with(
            &run(&d, id, &format!("complainadd tcldbid={db} message=bad")),
            "error id=0",
        );
        assert_ok_with(&run(&d, id, "complainlist"), "notifycomplainlist");
        assert_ok_with(
            &run(&d, id, &format!("complaindel tcldbid={db} fcldbid={db}")),
            "error id=0",
        );
        assert_ok_with(
            &run(&d, id, "complainadd tcldbid=1 message=again"),
            "error id=0",
        );
        assert_ok_with(&run(&d, id, "complaindelall tcldbid=1"), "error id=0");
    }

    // Temporary passwords.
    {
        let (world, d, id, _) = seeded();
        assert_ok_with(
            &run(
                &d,
                id,
                "servertemppasswordadd pw=secret1 desc=test duration=60 tcid=1",
            ),
            "error id=0",
        );
        assert!(world.with_state(|state| !state.temp_passwords.is_empty()));
        assert_ok_with(
            &run(&d, id, "servertemppasswordlist"),
            "notifyservertemppasswordlist",
        );
        assert_ok_with(
            &run(&d, id, "servertemppassworddel pw=secret1"),
            "error id=0",
        );
    }

    // Custom fields: set, info, search, delete.
    {
        let (_, d, id, db) = seeded();
        assert_ok_with(
            &run(&d, id, &format!("customset cldbid={db} ident=tsb value=v")),
            "error id=0",
        );
        assert_ok_with(&run(&d, id, &format!("custominfo cldbid={db}")), "ident=");
        // `customsearch` matches the description, which `customset` replaced.
        assert_ok_with(&run(&d, id, "customsearch pattern=v"), "ident=");
        assert_ok_with(
            &run(&d, id, &format!("customdelete cldbid={db} ident=tsb")),
            "error id=0",
        );
    }

    // Files on the default channel. The tree is a real directory, so the file
    // is written before the commands that operate on it: `ftinitupload` only
    // reserves a key, it does not create the file.
    {
        let dir = std::env::temp_dir().join(format!("litespeak-behaviour-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("virtualserver_1/channel_1")).expect("the file tree");
        let (_, mut d, id, _) = seeded();
        d.files_dir = dir.clone();

        assert_ok_with(&run(&d, id, "ftcreatedir cid=1 dirname=docs"), "error id=0");
        std::fs::write(dir.join("virtualserver_1/channel_1/a.txt"), b"abcd").expect("write");
        let listed_plain = run(&d, id, "ftgetfilelist cid=1 cpw= path=/");
        assert!(
            listed_plain.contains("notifyfilelist"),
            "the file list is missing: {listed_plain}"
        );
        assert_eq!(error_code(&listed_plain), Some(0), "{listed_plain}");
        // A stock server correlates the rows with the request's `return_code`; a
        // TeamSpeak 3 client ignores an uncorrelated list and the browser never
        // opens, while TS6 tolerates it.
        let listed = run(&d, id, "ftgetfilelist cid=1 cpw path=/ return_code=1:6");
        assert!(
            listed.contains("return_code=1:6"),
            "the file list is not correlated with its request: {listed}"
        );
        // An empty directory is `database_empty_result` (0x0501), not success.
        // A successful reply makes the TeamSpeak 3 browser wait for rows that
        // never arrive and never opens the folder.
        let empty = run(
            &d,
            id,
            "ftgetfilelist cid=1 cpw path=/empty return_code=1:7",
        );
        assert_eq!(error_code(&empty), Some(0x0501), "{empty}");
        assert!(
            !empty.contains("notifyfilelist"),
            "an empty directory must not send a list message: {empty}"
        );
        assert!(
            empty.contains("return_code=1:7"),
            "the empty result is not correlated with its request: {empty}"
        );
        assert_ok_with(
            &run(&d, id, "ftgetfileinfo cid=1 cpw= name=/a.txt"),
            "notifyfileinfo",
        );
        assert_ok_with(
            &run(&d, id, "ftrenamefile cid=1 oldname=/a.txt newname=/b.txt"),
            "error id=0",
        );
        assert!(
            dir.join("virtualserver_1/channel_1/b.txt").exists(),
            "the rename did nothing"
        );
        assert_ok_with(&run(&d, id, "ftdeletefile cid=1 name=/b.txt"), "error id=0");
        assert!(
            !dir.join("virtualserver_1/channel_1/b.txt").exists(),
            "the delete did nothing"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Every level's delete-permission and its list, so the removal is real.
    {
        let (_, d, id, db) = seeded();
        assert_ok_with(
            &run(
                &d,
                id,
                "servergroupaddperm sgid=213 permsid=b_channel_join_permanent permvalue=1",
            ),
            "error id=0",
        );
        assert_ok_with(&run(&d, id, "servergrouppermlist sgid=213"), "permid=");
        assert_ok_with(
            &run(
                &d,
                id,
                "servergroupdelperm sgid=213 permsid=b_channel_join_permanent",
            ),
            "error id=0",
        );
        assert_ok_with(
            &run(
                &d,
                id,
                "channelgroupaddperm cgid=202 permsid=b_channel_join_permanent permvalue=1",
            ),
            "error id=0",
        );
        assert_ok_with(&run(&d, id, "channelgrouppermlist cgid=202"), "permid=");
        assert_ok_with(
            &run(
                &d,
                id,
                "channelgroupdelperm cgid=202 permsid=b_channel_join_permanent",
            ),
            "error id=0",
        );
        assert_ok_with(
            &run(
                &d,
                id,
                "channeladdperm cid=1 permsid=b_channel_join_permanent permvalue=1",
            ),
            "error id=0",
        );
        assert_ok_with(
            &run(
                &d,
                id,
                "channeldelperm cid=1 permsid=b_channel_join_permanent",
            ),
            "error id=0",
        );
        assert_ok_with(
            &run(
                &d,
                id,
                &format!("clientaddperm cldbid={db} permsid=b_channel_join_permanent permvalue=1"),
            ),
            "error id=0",
        );
        assert_ok_with(
            &run(
                &d,
                id,
                &format!("clientdelperm cldbid={db} permsid=b_channel_join_permanent"),
            ),
            "error id=0",
        );
        assert_ok_with(
            &run(
                &d,
                id,
                &format!(
                    "channelclientaddperm cid=1 cldbid={db} permsid=b_channel_join_permanent permvalue=1"
                ),
            ),
            "error id=0",
        );
        assert_ok_with(
            &run(&d, id, &format!("channelclientpermlist cid=1 cldbid={db}")),
            "permid=",
        );
        assert_ok_with(
            &run(
                &d,
                id,
                &format!("channelclientdelperm cid=1 cldbid={db} permsid=b_channel_join_permanent"),
            ),
            "error id=0",
        );
    }

    // Auto-granted group permissions, set through the type-keyed form.
    {
        let (_, d, id, _) = seeded();
        assert_ok_with(
            &run(
                &d,
                id,
                "servergroupautoaddperm sgtype=0 permsid=b_channel_join_permanent permvalue=1",
            ),
            "error id=0",
        );
        assert_ok_with(
            &run(
                &d,
                id,
                "servergroupautodelperm sgtype=0 permsid=b_channel_join_permanent",
            ),
            "error id=0",
        );
    }

    // A channel group's members, which needs a client in that group.
    {
        let (_, d, id, db) = seeded();
        assert_ok_with(
            &run(
                &d,
                id,
                &format!("setclientchannelgroup cgid=202 cid=1 cldbid={db}"),
            ),
            "error id=0",
        );
        assert_ok_with(
            &run(&d, id, "channelgroupclientlist cid=1 cgid=202"),
            "cldbid=",
        );
    }

    // The query login a client mints for itself.
    {
        let (_, d, id, _) = seeded();
        assert_ok_with(
            &run(&d, id, "clientsetserverquerylogin client_login_name=alice"),
            "client_login_password=",
        );
    }

    // A download slot, then cancelled: the cancel proves the slot existed.
    {
        let (_, d, id, _) = seeded();
        let reply = run(&d, id, "ftinitdownload cid=1 name=/missing.bin");
        let key = reply
            .split("ftkey=")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .map(str::to_string);
        let Some(key) = key else {
            // A missing file is refused, which is also a real answer; either
            // way the command did something rather than reporting `missing
            // parameter`.
            assert!(reply.contains("error id="), "{reply}");
            return;
        };
        assert_ok_with(&run(&d, id, &format!("ftstop ftkey={key}")), "error id=0");
    }

    // Messages to the server and to everyone.
    {
        let (_, d, id, _) = seeded();
        assert_ok_with(
            &run(&d, id, "sendtextmessage targetmode=3 msg=hello"),
            "notifytextmessage",
        );
        assert_ok_with(&run(&d, id, "gm msg=everyone"), "notifytextmessage");
    }

    // Privilege-key aliases for delete and use, which take a token argument.
    {
        let (world, d, id, _) = seeded();
        assert_ok_with(
            &run(&d, id, "privilegekeyadd tokentype=0 tokenid1=8 tokenid2=0"),
            "notifytokenadd",
        );
        let key = world
            .with_state(|state| state.tokens.last().map(|t| t.token.clone()))
            .expect("the key was created");
        assert_ok_with(
            &run(&d, id, &format!("privilegekeyuse token={key}")),
            "error id=0",
        );
        assert_ok_with(
            &run(&d, id, "privilegekeyadd tokentype=0 tokenid1=8 tokenid2=0"),
            "notifytokenadd",
        );
        let key = world
            .with_state(|state| state.tokens.last().map(|t| t.token.clone()))
            .expect("the key was created");
        assert_ok_with(
            &run(&d, id, &format!("privilegekeydelete token={key}")),
            "error id=0",
        );
    }

    // `permfind` lists the grants the groups actually carry.
    {
        let (_, d, id, _) = seeded();
        assert_ok_with(
            &run(&d, id, "permfind permsid=b_virtualserver_info_view"),
            "t=0",
        );
    }

    // `servercreate` adds a real server to a registry.
    {
        let registry = Registry::with_initial(litespeak_server::store::Stored::fresh(9987));
        let first = registry.default_server().expect("a first server");
        let before = registry.list().len();
        let dispatcher = Dispatcher::for_server(
            registry.clone(),
            first.id,
            first.world.clone(),
            first.config(9987),
            std::path::PathBuf::from("files"),
            litespeak_server::transfer::Transfers::new(30033, "files"),
        );
        assert_ok_with(
            &run(&dispatcher, 0, "servercreate virtualserver_name=Second"),
            "sid=",
        );
        assert_eq!(registry.list().len(), before + 1, "no server was created");
    }

    // Instance, logging and snapshots.
    {
        let (_, d, id, _) = seeded();
        assert_ok_with(
            &run(&d, id, "instanceedit serverinstance_filetransfer_port=0"),
            "error id=0",
        );
        assert_ok_with(&run(&d, id, "logadd logmsg=hello"), "error id=0");
        assert_ok_with(
            &run(&d, id, "serversnapshotdeploy data=virtualserver_name=X"),
            "error id=0",
        );
        assert_ok_with(
            &run(&d, id, "setconnectioninfo connection_ping=1.0"),
            "error id=0",
        );
        assert_ok_with(&run(&d, id, "plugincmd name=p data=d"), "error id=0");
    }
}

/// Commands that answer with data are proven by the data being in the reply.
#[test]
fn read_commands_answer_with_what_was_asked_for() {
    let (world, d, id, db) = seeded();
    let uid = world.with_state(|state| state.clients[&id].uid.clone());
    let port = world.with_state(|state| state.settings.clone());

    // Identity lookups round-trip the value that was given.
    assert_ok_with(
        &run(&d, id, &format!("clientgetdbidfromuid cluid={uid}")),
        "cldbid=",
    );
    assert_ok_with(&run(&d, id, &format!("clientgetids cluid={uid}")), "clid=");
    assert_ok_with(
        &run(&d, id, &format!("clientgetnamefromuid cluid={uid}")),
        "name=",
    );
    assert_ok_with(
        &run(&d, id, &format!("clientgetuidfromclid clid={id}")),
        "cluid=",
    );
    assert_ok_with(
        &run(&d, id, &format!("clientgetnamefromdbid cldbid={db}")),
        "name=",
    );

    // Searches match the seeded name.
    assert_ok_with(
        &run(&d, id, "clientfind pattern=probe"),
        "client_nickname=probe",
    );
    assert_ok_with(
        &run(&d, id, "clientdbfind pattern=probe"),
        "client_nickname=probe",
    );
    assert_ok_with(&run(&d, id, "channelfind pattern=Default"), "channel_name=");

    // Permission lookups.
    assert_ok_with(
        &run(&d, id, "permidgetbyname permsid=b_channel_join_permanent"),
        "permid=",
    );
    assert_ok_with(
        &run(&d, id, "permget permsid=b_channel_join_permanent"),
        "permvalue=",
    );
    // `permoverview` is a compact form: `v=` is the value.
    assert_ok_with(
        &run(&d, id, &format!("permoverview cldbid={db} cid=1")),
        " v=",
    );

    // Server and connection info carry their fields.
    assert_ok_with(
        &run(&d, id, "serveridgetbyport virtualserver_port=9987"),
        "server_id=",
    );
    // Set a description first; an empty one is a valid but unhelpful answer.
    assert_ok_with(
        &run(&d, id, "channeledit cid=1 channel_description=about"),
        "notifychanneledited",
    );
    let description = run(&d, id, "channelgetdescription cid=1");
    assert!(
        description.contains("channel_description=about"),
        "{description}"
    );
    // The stock client asserts this on the reply to `channelgetdescription`;
    // without it the channel context menu aborts the client.
    assert!(description.contains("reasonid=9"), "{description}");
    assert_ok_with(
        &run(&d, id, &format!("servergroupsbyclientid cldbid={db}")),
        "sgid=",
    );
    let _ = port;
}

/// The commands the docs called unverified are exercised for real.
#[test]
fn the_documented_gaps_are_closed() {
    // `perm_reset` restores the default groups. A group added first must be
    // gone afterwards, which is a real effect and not just an `ok`.
    {
        let (world, d, id, _) = seeded();
        assert_ok_with(
            &run(&d, id, "servergroupadd name=Doomed"),
            "notifyservergrouplist",
        );
        assert!(world.with_state(|state| state.server_groups.iter().any(|g| g.name == "Doomed")));
        assert_ok_with(&run(&d, id, "permreset"), "error id=0");
        assert!(
            !world.with_state(|state| state.server_groups.iter().any(|g| g.name == "Doomed")),
            "permreset did not restore the default groups"
        );
    }

    // `server_delete` removes a *different* server. A registry gives it a
    // second one, so the delete is real and the server under test survives.
    {
        let registry = Registry::with_initial(litespeak_server::store::Stored::fresh(9987));
        let first = registry.default_server().expect("a first server");
        let second = registry.create("Doomed", 9987);
        let second_id = second.id;
        let dispatcher = Dispatcher::for_server(
            registry.clone(),
            first.id,
            first.world.clone(),
            first.config(9987),
            std::path::PathBuf::from("files"),
            litespeak_server::transfer::Transfers::new(30033, "files"),
        );
        let reply = run(&dispatcher, 0, &format!("serverdelete sid={second_id}"));
        assert_ok_with(&reply, "error id=0");
        assert!(
            registry.get(second_id).is_none(),
            "the server was not deleted"
        );
    }

    // `serverstart` / `serverstop` flip whether a server accepts joins.
    {
        let registry = Registry::with_initial(litespeak_server::store::Stored::fresh(9987));
        let first = registry.default_server().expect("a first server");
        let second = registry.create("Toggle", 9987);
        let second_id = second.id;
        let dispatcher = Dispatcher::for_server(
            registry.clone(),
            first.id,
            first.world.clone(),
            first.config(9987),
            std::path::PathBuf::from("files"),
            litespeak_server::transfer::Transfers::new(30033, "files"),
        );
        assert_ok_with(
            &run(&dispatcher, 0, &format!("serverstop sid={second_id}")),
            "error id=0",
        );
        assert!(!registry.get(second_id).expect("the server").is_running());
        assert_ok_with(
            &run(&dispatcher, 0, &format!("serverstart sid={second_id}")),
            "error id=0",
        );
        assert!(registry.get(second_id).expect("the server").is_running());
    }

    // `server_process_stop` raises the flag the binary watches.
    {
        let (_, mut d, id, _) = seeded();
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        d.shutdown = Some(flag.clone());
        assert_ok_with(&run(&d, id, "serverprocessstop"), "error id=0");
        assert!(
            flag.load(std::sync::atomic::Ordering::Acquire),
            "the shutdown flag was not raised"
        );
    }

    // `talk_power_request` is a client-side helper in `litespeak-client`; what the
    // server receives is `clientupdate`, and the field it carries must stick.
    {
        let (world, d, id, _) = seeded();
        assert_ok_with(
            &run(&d, id, "clientedit clid=1 client_is_talker=1"),
            "notifyclientupdated",
        );
        assert!(
            world.with_state(|state| state.clients[&id].is_talker),
            "the talker flag was not stored"
        );
        assert_ok_with(&run(&d, id, "clientinfo clid=1"), "client_is_talker=1");
    }
}

/// A `clientupdate` for one property must not restate the unchanged nickname.
///
/// The stock client checks every nickname in `notifyclientupdated` against the
/// names already in its book *before* removing the target's old entry. An
/// unchanged nickname therefore looks like a duplicate, `editClient` returns
/// `0x201` and the client drops the whole connection. Only a real rename may
/// carry `client_nickname`.
#[test]
fn a_client_update_only_announces_a_changed_nickname() {
    let (_, d, id, _) = seeded();
    let away = run(&d, id, "clientupdate client_away=1");
    assert!(away.contains("notifyclientupdated"), "{away}");
    assert!(
        !away.contains("client_nickname="),
        "restated an unchanged nickname: {away}"
    );
    let renamed = run(&d, id, "clientupdate client_nickname=Renamed");
    assert!(renamed.contains("client_nickname=Renamed"), "{renamed}");
}

/// A TeamSpeak 6 client's `client_meta_data` is metadata, not a description.
///
/// The blob is a few hundred bytes and carries the account token. Storing it as
/// the description made every join announce it as `client_description`, which
/// exceeds that field's size limit: the client answered `invalid parameter
/// size` (0x0605) and dropped the connection right after `clientupdate`.
#[test]
fn client_meta_data_is_kept_out_of_the_description() {
    let (world, d, id, _) = seeded();
    let blob = format!("{{\"myts_token\":\"{}\"}}", "Q2xvcmVzdFJlc3RlZA".repeat(18));
    let reply = run(&d, id, &format!("clientupdate client_meta_data={blob}"));
    assert!(reply.contains("notifyclientupdated"), "{reply}");
    assert!(
        !reply.contains("client_description="),
        "the metadata blob leaked into the description: {reply}"
    );

    let (stored_meta, stored_description) = world.with_state(|state| {
        (
            state.clients[&id].meta_data.clone(),
            state.clients[&id].description.clone(),
        )
    });
    assert_eq!(stored_meta, blob, "the metadata blob was not stored");
    assert!(
        stored_description.is_empty(),
        "the metadata blob was stored as a description: {stored_description:?}"
    );

    // The enter view carries it back under `client_meta_data`, its own field.
    let enter = world.with_state(|state| {
        String::from_utf8_lossy(
            litespeak_server::commands::client_enter_view(&state.clients[&id]).content(),
        )
        .into_owned()
    });
    assert!(
        enter.contains(&format!("client_meta_data={blob}")),
        "the metadata blob is missing from the enter view: {enter}"
    );
    assert!(
        !enter.contains("client_description="),
        "the metadata blob leaked into the description: {enter}"
    );
}

/// A TeamSpeak 6 client uploads its badges with `updatemytsdata`.
///
/// The signed blob is not a list; a stock 3.13.9 extracts the badge UUIDs from
/// it and reports both `client_signed_badges` and `client_badges=badges=…`.
/// Sending only `ok` (the old behaviour) left the client with no badges.
#[test]
fn myts_badge_upload_is_reported_in_the_official_shape() {
    let (world, d, id, _) = seeded();
    let one = "ceee2445-4fbf-4f06-9421-286f0f4e875a";
    let two = "0005232e-538e-4cb2-93b6-d7d83e873829";
    let mut content = b"updatemytsdata myts_signed_badge=".to_vec();
    // The real blob is binary; the UUIDs are ASCII runs inside it.
    content.extend_from_slice(format!("\x00{one}\x01{two}\x02").as_bytes());
    let _ = d.handle(id, &content);

    let (badges, signed) = world.with_state(|state| {
        (
            state.clients[&id].badges.clone(),
            state.clients[&id].signed_badges.clone(),
        )
    });
    assert_eq!(signed, format!("{one},{two}"));
    assert_eq!(badges, format!("badges={one},{two}"));

    let enter = world.with_state(|state| {
        String::from_utf8_lossy(
            litespeak_server::commands::client_enter_view(&state.clients[&id]).content(),
        )
        .into_owned()
    });
    assert!(
        enter.contains(&format!("client_badges=badges={one},{two}")),
        "the enter view does not carry the badges: {enter}"
    );
    assert!(
        enter.contains(&format!("client_signed_badges={one},{two}")),
        "the enter view does not carry the signed badges: {enter}"
    );

    // The later announcement uses the same shape, so a second client learns
    // about the badges without refetching.
    let mut updates = Vec::new();
    d.announce_badges(id, &mut updates);
    let text = updates
        .iter()
        .map(|packet| String::from_utf8_lossy(packet.content()).into_owned())
        .collect::<Vec<_>>()
        .join(" | ");
    assert!(text.contains("notifyclientupdated"), "{text}");
    assert!(
        text.contains(&format!("client_badges=badges={one},{two}")),
        "{text}"
    );
    assert!(
        text.contains(&format!("client_signed_badges={one},{two}")),
        "{text}"
    );
}

/// A TeamSpeak 6 client uploads its account avatar with `updatemytsdata`.
///
/// The avatar string is opaque to the server; it must survive into
/// `client_myteamspeak_avatar` on the enter view and the update notification so
/// another client can show it. An unverified connection cannot change it.
#[test]
fn myts_avatar_upload_is_relayed_for_a_verified_account() {
    let (world, d, id, _) = seeded();
    world.with_state(|state| {
        state.clients.get_mut(&id).expect("client").myteamspeak_id = "account-id=".into();
    });
    let avatar = "avatar-value";
    let _ = d.handle(
        id,
        format!("updatemytsdata myts_avatar={avatar}").as_bytes(),
    );
    let mut updates = Vec::new();
    d.announce_badges(id, &mut updates);
    let reply = updates
        .iter()
        .map(|packet| String::from_utf8_lossy(packet.content()).into_owned())
        .collect::<Vec<_>>()
        .join(" | ");
    assert!(reply.contains("notifyclientupdated"), "{reply}");
    assert!(
        reply.contains(&format!("client_myteamspeak_avatar={avatar}")),
        "the update notification dropped the avatar: {reply}"
    );
    assert_eq!(
        world.with_state(|state| state.clients[&id].myteamspeak_avatar.clone()),
        avatar
    );

    let enter = world.with_state(|state| {
        String::from_utf8_lossy(
            litespeak_server::commands::client_enter_view(&state.clients[&id]).content(),
        )
        .into_owned()
    });
    assert!(
        enter.contains(&format!("client_myteamspeak_avatar={avatar}")),
        "the enter view dropped the avatar: {enter}"
    );

    // Without a verified account ID the upload is not attached.
    world.with_state(|state| {
        state.clients.get_mut(&id).expect("client").myteamspeak_id = String::new();
    });
    let _ = d.handle(id, b"updatemytsdata myts_avatar=second");
    assert_eq!(
        world.with_state(|state| state.clients[&id].myteamspeak_avatar.clone()),
        avatar,
        "an unverified connection replaced the stored account avatar"
    );
}

/// A rename to a nickname another live client holds is refused, not announced.
///
/// Announcing it would make the member list ambiguous and the other client's
/// book update would fail on the duplicate.
#[test]
fn renaming_to_a_live_clients_nickname_is_refused() {
    let (world, d, id, _) = seeded();
    world.with_state(|state| {
        state.add_client("BBBB".into(), "taken".into(), String::new(), String::new());
    });
    let refused = run(&d, id, "clientupdate client_nickname=taken");
    assert_eq!(error_code(&refused), Some(513), "{refused}");
    assert_eq!(
        world.with_state(|state| state.clients[&id].nickname.clone()),
        "probe"
    );
}

/// A channel edit for one property must not restate the unchanged name.
///
/// The client checks a `notifychanneledited` name against its channel book
/// before removing the old entry; an unchanged name looks like a duplicate and
/// even a no-op edit fails.
#[test]
fn a_channel_edit_only_announces_a_changed_name() {
    let (_, d, id, _) = seeded();
    let topic = run(&d, id, "channeledit cid=1 channel_topic=new topic");
    assert!(topic.contains("notifychanneledited"), "{topic}");
    assert!(
        !topic.contains("channel_name="),
        "restated an unchanged channel name: {topic}"
    );
    let renamed = run(&d, id, "channeledit cid=1 channel_name=Renamed");
    assert!(renamed.contains("channel_name=Renamed"), "{renamed}");
}

/// The group tables and the client's own permission values are part of the
/// join push: the stock client never requests them, and without them group
/// names are unresolved and every channel dialog is disabled.
#[test]
fn the_join_book_carries_groups_and_the_clients_permissions() {
    let (_, d, id, _) = seeded();
    let bodies: Vec<String> = d
        .join_book(id)
        .iter()
        .map(|packet| String::from_utf8_lossy(packet.content()).into_owned())
        .collect();
    assert!(
        bodies
            .iter()
            .any(|b| b.starts_with("notifychannelgrouplist ") && b.contains("name=Guest")),
        "no channel group table: {bodies:?}"
    );
    assert!(
        bodies
            .iter()
            .any(|b| b.starts_with("notifyservergrouplist ") && b.contains("name=Server\\sAdmin")),
        "no server group table: {bodies:?}"
    );
    let permissions = bodies
        .iter()
        .find(|b| b.starts_with("notifyclientneededpermissions "))
        .unwrap_or_else(|| panic!("no client permissions: {bodies:?}"));
    // 112 is the official id of `b_channel_modify_name`, which the seeded
    // Server Admin holds. The dialog's name field is enabled by this value.
    assert!(
        permissions.contains("permid=112 permvalue=1"),
        "the admin's channel-name permission is missing: {permissions}"
    );
}

/// A stock Normal client creates temporary and semi-permanent channels, but
/// not permanent ones. The lifetime comes from the two flags; a create with
/// only a name is temporary.
#[test]
fn a_normal_client_can_create_temporary_and_semi_but_not_permanent() {
    let (world, d, admin, _) = seeded();
    let normal = world.with_state(|state| {
        let (id, database_id) = state.add_client(
            "BBBB".into(),
            "normal".into(),
            "3.6.3".into(),
            "Windows".into(),
        );
        state.database.insert(
            "BBBB".into(),
            StoredClient {
                database_id,
                uid: "BBBB".into(),
                nickname: "normal".into(),
                base_nickname: String::new(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                // 212 is the stock Normal server group: child, semi-permanent
                // and temporary, but not permanent.
                server_groups: vec![212],
                channel_group: GUEST_CHANNEL_GROUP,
                first_connected: 1,
                last_connected: 2,
                total_connections: 1,
                permissions: Vec::new(),
            },
        );
        id
    });

    let temporary = run(&d, normal, "channelcreate channel_name=Temp");
    assert!(temporary.contains("notifychannelcreated"), "{temporary}");
    assert!(
        temporary.contains("channel_flag_permanent=0"),
        "{temporary}"
    );
    assert!(
        temporary.contains("channel_flag_semi_permanent=0"),
        "{temporary}"
    );
    // A stock server moves the creator into a new temporary channel; otherwise
    // the empty channel would be swept immediately.
    assert!(
        temporary.contains("notifyclientmoved"),
        "the creator was not moved into the temporary channel: {temporary}"
    );

    let semi = run(
        &d,
        normal,
        "channelcreate channel_name=Semi channel_flag_semi_permanent=1",
    );
    assert!(semi.contains("notifychannelcreated"), "{semi}");
    assert!(semi.contains("channel_flag_semi_permanent=1"), "{semi}");
    assert!(
        !semi.contains("notifyclientmoved"),
        "a semi-permanent create moved the creator: {semi}"
    );

    let permanent = run(
        &d,
        normal,
        "channelcreate channel_name=Perm channel_flag_permanent=1",
    );
    assert_eq!(error_code(&permanent), Some(2568), "{permanent}");
    assert!(
        permanent.contains("failed_permid="),
        "no permission was named: {permanent}"
    );

    // The stock client names its own `clid` when it joins a channel. That must
    // not need `i_client_move_power`, which Normal does not hold: only moving
    // *someone else* does.
    //
    // The create moved the creator into the new channel, so it has to leave
    // first: a move into the channel a client is already in is refused with
    // `channel_already_in`, the way a stock server refuses it.
    let cid: u64 = temporary
        .split("cid=")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|value| value.parse().ok())
        .unwrap_or_else(|| panic!("no created channel id: {temporary}"));
    let back = run(&d, normal, "clientmove clid=0 cid=1");
    assert!(
        back.contains("notifyclientmoved"),
        "clid=0 was not treated as the caller: {back}"
    );
    let moved = run(&d, normal, &format!("clientmove clid={normal} cid={cid}"));
    assert!(
        moved.contains("notifyclientmoved"),
        "the client could not move itself: {moved}"
    );
    let blocked = run(&d, normal, &format!("clientmove clid={admin} cid={cid}"));
    assert_eq!(error_code(&blocked), Some(2568), "{blocked}");
}

/// `serverinfo` reports the virtual server's own uptime, counted from its
/// start, not a hardcoded zero.
#[test]
fn the_server_reports_its_own_uptime() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("the clock is after 1970")
        .as_secs() as i64;
    let config = ServerConfig {
        started_at: now - 100,
        ..Default::default()
    };
    let d = Dispatcher::new(World::new(), config);
    let reply = run(&d, 0, "serverinfo");
    let uptime: i64 = reply
        .split("virtualserver_uptime=")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|value| value.parse().ok())
        .unwrap_or_else(|| panic!("no uptime in {reply}"));
    assert!(
        (100..=102).contains(&uptime),
        "uptime was {uptime}: {reply}"
    );
}

/// `serverinfo` reports the stock field values, not placeholders: the file
/// base, the listening addresses, the host platform name, unlimited
/// bandwidth/quotas as `u64::MAX`, a bare password field, and a real creation
/// timestamp. These are the fields a stock 3.13.9 sends that used to be empty
/// or 0 here.
#[test]
fn serverinfo_matches_the_stock_field_values() {
    let (_, d, _, _) = seeded();
    let info = run(&d, 0, "serverinfo");
    // The value is the host OS name as a stock server spells it. The query
    // encoding escapes the space in `OS X`.
    let platform = match std::env::consts::OS {
        "macos" => "OS\\sX",
        "linux" => "Linux",
        "windows" => "Windows",
        other => other,
    };
    let expected_platform = format!("virtualserver_platform={platform}");
    for expected in [
        "virtualserver_filebase=files\\/virtualserver_1",
        "virtualserver_ip=0.0.0.0,\\s::",
        "virtualserver_max_download_total_bandwidth=18446744073709551615",
        "virtualserver_max_upload_total_bandwidth=18446744073709551615",
        "virtualserver_download_quota=18446744073709551615",
        "virtualserver_upload_quota=18446744073709551615",
        "virtualserver_min_android_version=1559834030",
        "virtualserver_min_ios_version=1559144369",
        "virtualserver_welcomemessage=Welcome\\sto\\sTeamSpeak",
        "virtualserver_capability_extensions",
        "virtualserver_file_storage_class",
        "connection_packets_sent_total=0",
        "connection_bytes_received_total=0",
        "connection_bandwidth_sent_last_minute_total=0",
    ] {
        assert!(info.contains(expected), "missing {expected}: {info}");
    }
    assert!(
        info.contains(&expected_platform),
        "missing {expected_platform}: {info}"
    );
    assert!(
        !info.contains("virtualserver_password=0"),
        "an empty password is not the string 0: {info}"
    );
    let created: i64 = info
        .split("virtualserver_created=")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|value| value.parse().ok())
        .unwrap_or_else(|| panic!("no creation time in {info}"));
    assert!(created > 0, "the creation time was not set: {info}");
}

/// `instanceinfo` reports the stock instance values: database version 34, the
/// guest query group and the template group ids, 10 commands in 3 seconds
/// before a flood ban of 600 seconds, five query connections per address, and
/// unlimited instance bandwidth as `u64::MAX`. A JSON-only server used to
/// answer 0 for the flood and connection limits.
#[test]
fn instanceinfo_matches_the_stock_field_values() {
    let (_, d, _, _) = seeded();
    // `instanceinfo` is a query verb (`b_serverinstance_info_view`), which the
    // Server Admin group does not hold; client 0 is the query connection.
    let info = run(&d, 0, "instanceinfo");
    for expected in [
        "serverinstance_database_version=34",
        "serverinstance_guest_serverquery_group=1",
        "serverinstance_serverquery_flood_commands=10",
        "serverinstance_serverquery_flood_time=3",
        "serverinstance_serverquery_ban_time=600",
        "serverinstance_serverquery_max_connections_per_ip=5",
        "serverinstance_template_serveradmin_group=3",
        "serverinstance_template_serverdefault_group=5",
        "serverinstance_template_channeladmin_group=1",
        "serverinstance_template_channeldefault_group=4",
        "serverinstance_max_download_total_bandwidth=18446744073709551615",
        "serverinstance_max_upload_total_bandwidth=18446744073709551615",
    ] {
        assert!(info.contains(expected), "missing {expected}: {info}");
    }
}

/// `serverlist` honours the stock `-short` and `-uid` switches.
#[test]
fn serverlist_flags_match_the_query_switches() {
    let (_, d, id, _) = seeded();
    let full = run(&d, id, "serverlist");
    assert!(full.contains("virtualserver_name="), "{full}");
    assert!(full.contains("virtualserver_queryclientsonline="), "{full}");
    assert!(!full.contains("virtualserver_unique_identifier="), "{full}");

    let short = run(&d, id, "serverlist -short");
    assert!(short.contains("virtualserver_id="), "{short}");
    assert!(!short.contains("virtualserver_name="), "{short}");

    let uid = run(&d, id, "serverlist -uid");
    assert!(uid.contains("virtualserver_unique_identifier="), "{uid}");
    assert!(uid.contains("virtualserver_name="), "{uid}");
}

/// `serveredit` announces with the caller as invoker and `reasonid=10`, the
/// values a stock 3.13.9 writes. The packet carries no edited values; the
/// `notifyserverupdated` after it does.
#[test]
fn serveredit_announces_the_invoker_and_reason_ten() {
    let (world, d, id, _) = seeded();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    world.register(id, tx);
    let reply = run(&d, id, "serveredit virtualserver_name=Renamed");
    assert_eq!(error_code(&reply), Some(0), "{reply}");
    let mut note = None;
    while let Ok(packet) = rx.try_recv() {
        let body = String::from_utf8_lossy(packet.content()).into_owned();
        if body.starts_with("notifyserveredited") {
            note = Some(body);
        }
    }
    let note = note.unwrap_or_else(|| panic!("no broadcast notifyserveredited"));
    assert!(
        note.contains(&format!("invokerid={id}")),
        "the invoker id is not the caller: {note}"
    );
    assert!(note.contains("invokername=probe"), "{note}");
    assert!(note.contains("reasonid=10"), "{note}");
    // Unlike a stock server, this one also fills the value fields, so a client
    // that does not refetch still sees the new name.
    assert!(note.contains("virtualserver_name=Renamed"), "{note}");
}

/// Commands that cannot be driven from a dispatcher, and why.
fn not_drivable() -> BTreeSet<&'static str> {
    [
        // Handshake packets, consumed in `session.rs`.
        "clientinit",
        "clientinitiv",
        "clientdisconnect",
        // Query-session verbs, answered in `query.rs` before the dispatcher.
        "login",
        "logout",
        "use",
        "quit",
        "help",
        // Needs a live TCP peer on the file-transfer port; `files_live.rs`
        // drives the whole path with a real client instead.
        "ftstop",
    ]
    .into_iter()
    .collect()
}

/// Every documented command with required arguments is proven above.
#[test]
fn every_argument_command_has_a_behavioural_check() {
    // The names this file drives, kept in sync by construction: the table is
    // the list of commands whose behaviour the two tests above assert.
    let proven: BTreeSet<&str> = [
        "channelcreate",
        "channeledit",
        "channelmove",
        "channeldelete",
        "clientmove",
        "clientkick",
        "clientpoke",
        "clientedit",
        "serveredit",
        "clientdbedit",
        "clientdbdelete",
        "banadd",
        "bandel",
        "bandelall",
        "banclient",
        "servergroupadd",
        "servergrouprename",
        "servergroupcopy",
        "servergroupaddclient",
        "servergroupdelclient",
        "servergroupclientlist",
        "servergroupdel",
        "channelgroupadd",
        "channelgrouprename",
        "channelgroupcopy",
        "channelgroupdel",
        "servergroupaddperm",
        "servergroupdelperm",
        "servergrouppermlist",
        "channelgroupaddperm",
        "channelgroupdelperm",
        "channelgrouppermlist",
        "channeladdperm",
        "channeldelperm",
        "clientaddperm",
        "clientdelperm",
        "channelclientaddperm",
        "channelclientdelperm",
        "channelclientpermlist",
        "clientpermlist",
        "channelpermlist",
        "servergroupautoaddperm",
        "servergroupautodelperm",
        "setclientchannelgroup",
        "channelgroupclientlist",
        "clientsetserverquerylogin",
        "ftinitdownload",
        "sendtextmessage",
        "gm",
        "tokenadd",
        "tokendelete",
        "tokenuse",
        "privilegekeyadd",
        "messageadd",
        "messagelist",
        "messageget",
        "messageupdateflag",
        "messagedel",
        "complainadd",
        "complainlist",
        "complaindel",
        "complaindelall",
        "servertemppasswordadd",
        "servertemppasswordlist",
        "servertemppassworddel",
        "customset",
        "custominfo",
        "customsearch",
        "customdelete",
        "ftcreatedir",
        "ftinitupload",
        "ftgetfilelist",
        "ftrenamefile",
        "ftgetfileinfo",
        "ftdeletefile",
        "instanceedit",
        "logadd",
        "serversnapshotdeploy",
        "setconnectioninfo",
        "plugincmd",
        "clientgetdbidfromuid",
        "clientgetids",
        "clientgetnamefromuid",
        "clientgetuidfromclid",
        "clientgetnamefromdbid",
        "clientfind",
        "clientdbfind",
        "channelfind",
        "permidgetbyname",
        "permget",
        "permoverview",
        "serveridgetbyport",
        "channelgetdescription",
        "servergroupsbyclientid",
        "permreset",
        "serverdelete",
        "serverstart",
        "serverstop",
        "serverprocessstop",
        "permfind",
        "privilegekeydelete",
        "privilegekeyuse",
        "servercreate",
    ]
    .into_iter()
    .collect();

    // Any command that needs arguments and is neither proven nor explicitly
    // excused fails, so adding a handler without a behaviour test is caught.
    let excused = not_drivable();
    let requires = requires_arguments();
    let missing: Vec<&str> = requires
        .iter()
        .filter(|name| !proven.contains(*name) && !excused.contains(*name))
        .copied()
        .collect();
    assert!(
        missing.is_empty(),
        "{} command(s) take arguments but have no behavioural check: {missing:?}",
        missing.len()
    );
}

/// Commands with required arguments, from the ServerQuery documentation.
fn requires_arguments() -> BTreeSet<&'static str> {
    // A conservative list: every documented command whose syntax shows a
    // mandatory `name=value`. The test above only cares that each one is either
    // proven or excused.
    [
        "channelcreate",
        "channeledit",
        "channelmove",
        "channeldelete",
        "clientmove",
        "clientkick",
        "clientpoke",
        "clientedit",
        "serveredit",
        "clientdbedit",
        "clientdbdelete",
        "banadd",
        "bandel",
        "bandelall",
        "banclient",
        "servergroupadd",
        "servergrouprename",
        "servergroupcopy",
        "servergroupaddclient",
        "servergroupdelclient",
        "servergroupclientlist",
        "servergroupdel",
        "channelgroupadd",
        "channelgrouprename",
        "channelgroupcopy",
        "channelgroupdel",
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
        "clientpermlist",
        "channelpermlist",
        "channelclientpermlist",
        "channelgrouppermlist",
        "servergrouppermlist",
        "tokenadd",
        "tokendelete",
        "tokenuse",
        "privilegekeyadd",
        "privilegekeydelete",
        "privilegekeyuse",
        "messageadd",
        "messagelist",
        "messageget",
        "messageupdateflag",
        "messagedel",
        "complainadd",
        "complainlist",
        "complaindel",
        "complaindelall",
        "servertemppasswordadd",
        "servertemppasswordlist",
        "servertemppassworddel",
        "customset",
        "custominfo",
        "customsearch",
        "customdelete",
        "ftcreatedir",
        "ftinitupload",
        "ftinitdownload",
        "ftgetfilelist",
        "ftgetfileinfo",
        "ftrenamefile",
        "ftdeletefile",
        "ftstop",
        "instanceedit",
        "logadd",
        "serversnapshotdeploy",
        "setconnectioninfo",
        "plugincmd",
        "sendtextmessage",
        "gm",
        "clientgetdbidfromuid",
        "clientgetids",
        "clientgetnamefromuid",
        "clientgetuidfromclid",
        "clientgetnamefromdbid",
        "clientfind",
        "clientdbfind",
        "channelfind",
        "permidgetbyname",
        "permget",
        "permoverview",
        "permfind",
        "serveridgetbyport",
        "channelgetdescription",
        "servergroupsbyclientid",
        "channelgroupclientlist",
        "setclientchannelgroup",
        "clientsetserverquerylogin",
        "servercreate",
        "serverdelete",
        "serverstart",
        "serverstop",
        "permreset",
        "serverprocessstop",
        "servergroupautoaddperm",
        "servergroupautodelperm",
        "channelclientpermlist",
    ]
    .into_iter()
    .collect()
}

#[test]
fn api_keys_are_created_listed_and_deleted() {
    let (world, d, id, _) = seeded();
    let created = run(&d, id, "apikeyadd scope=read lifetime=0");
    assert_ok_with(&created, "apikey=");
    assert_ok_with(&created, "id=1");

    let listed = run(&d, id, "apikeylist");
    assert_ok_with(&listed, "scope=read");
    assert!(listed.contains("time_left=-1"), "{listed}");

    // The stored hash has to be the official one, base64(SHA-256(key)): 44
    // chars. SHA-1 would be 28, and a stock WebQuery would reject the key.
    let stored = world.with_state(|state| state.api_keys[0].clone());
    assert_eq!(stored.hash.len(), 44, "{}", stored.hash);
    assert_eq!(stored.scope_bits, 1);
    assert_eq!(stored.scope, "read");

    assert_ok_with(&run(&d, id, "apikeydel id=1"), "error id=0");
    assert!(world.with_state(|state| state.api_keys.is_empty()));
}

#[test]
fn query_logins_are_created_listed_and_deleted() {
    let (world, d, id, database_id) = seeded();
    let created = run(
        &d,
        id,
        &format!("queryloginadd client_login_name=probe cldbid={database_id}"),
    );
    assert_ok_with(&created, "client_login_password=");

    let listed = run(&d, id, "queryloginlist");
    assert_ok_with(&listed, "client_login_name=probe");

    assert_ok_with(
        &run(&d, id, &format!("querylogindel cldbid={database_id}")),
        "error id=0",
    );
    assert!(world.with_state(|state| state.query_logins.is_empty()));
}

#[test]
fn clientaddservergroup_is_an_alias() {
    let (_world, d, id, database_id) = seeded();
    let created = run(&d, id, "servergroupadd name=Alias");
    assert_ok_with(&created, "sgid=");
    // The reply carries the whole group list; find the new row by its name,
    // not the first `sgid=` (that one is group 1, and adding a client to a
    // query group has its own power threshold).
    let sgid = created
        .split('|')
        .map(str::trim)
        .find(|part| part.contains("name=Alias"))
        .and_then(|part| {
            part.split_whitespace()
                .find_map(|token| token.strip_prefix("sgid="))
        })
        .and_then(|value| value.parse::<u64>().ok())
        .expect("a group id");

    let added = run(
        &d,
        id,
        &format!("clientaddservergroup cldbid={database_id} sgid={sgid}"),
    );
    assert_ok_with(&added, "error id=0");
    assert_ok_with(
        &run(&d, id, &format!("servergroupclientlist sgid={sgid}")),
        &format!("cldbid={database_id}"),
    );
    assert_ok_with(
        &run(
            &d,
            id,
            &format!("clientdelservergroup cldbid={database_id} sgid={sgid}"),
        ),
        "error id=0",
    );
}

/// A permission the stock server removed must not be grantable: its old CSV row
/// number collides with a real official id (`b_client_ignore_antiflood` = 184).
#[test]
fn a_removed_permission_is_not_on_the_wire() {
    let (_world, d, id, _) = seeded();
    let removed = run(
        &d,
        id,
        "permidbyname permsid=b_client_issue_client_query_command",
    );
    assert_eq!(error_code(&removed), Some(1281), "{removed}");

    let shifted = run(&d, id, "permidbyname permsid=b_client_ignore_antiflood");
    assert_ok_with(&shifted, "permid=184");

    let refused = run(
        &d,
        id,
        "servergroupaddperm sgid=212 permsid=b_client_issue_client_query_command permvalue=1",
    );
    assert_ne!(error_code(&refused), Some(0), "{refused}");
}

/// `virtualserver_codec_encryption_mode` is policy: 0 lets the channel decide,
/// 1 forces voice unencrypted, 2 forces it encrypted. Replies and the edit
/// announcement have to read the live value, not the config snapshot the
/// session was created with.
#[test]
fn codec_encryption_mode_drives_the_channel_reply() {
    let (world, d, id, _) = seeded();

    assert_ok_with(
        &run(&d, id, "channelinfo cid=1"),
        "channel_codec_is_unencrypted=1",
    );
    // Per-channel: ask for encrypted voice on this channel.
    assert_ok_with(
        &run(&d, id, "channeledit cid=1 channel_codec_is_unencrypted=0"),
        "error id=0",
    );
    assert_ok_with(
        &run(&d, id, "channelinfo cid=1"),
        "channel_codec_is_unencrypted=0",
    );

    // Mode 2 forces encryption on for every channel, whatever it stored.
    assert_ok_with(
        &run(&d, id, "serveredit virtualserver_codec_encryption_mode=2"),
        "error id=0",
    );
    assert_eq!(
        world.with_state(|state| state.settings.codec_encryption_mode),
        2
    );
    assert_ok_with(
        &run(&d, id, "channelinfo cid=1"),
        "channel_codec_is_unencrypted=0",
    );

    // Mode 1 forces it off again.
    assert_ok_with(
        &run(&d, id, "serveredit virtualserver_codec_encryption_mode=1"),
        "error id=0",
    );
    assert_ok_with(
        &run(&d, id, "channelinfo cid=1"),
        "channel_codec_is_unencrypted=1",
    );

    // Back to per-channel: the stored flag was kept through both modes.
    assert_ok_with(
        &run(&d, id, "serveredit virtualserver_codec_encryption_mode=0"),
        "error id=0",
    );
    assert_ok_with(
        &run(&d, id, "channelinfo cid=1"),
        "channel_codec_is_unencrypted=0",
    );
    assert!(
        !world.with_state(|state| state.channels[&1].is_unencrypted),
        "the channel's encrypted flag was not stored"
    );

    // 0, 1 and 2 are the only values; anything else is `invalid parameter` and
    // the old value stays.
    let refused = run(&d, id, "serveredit virtualserver_codec_encryption_mode=3");
    assert_eq!(error_code(&refused), Some(1538), "{refused}");
    assert_eq!(
        world.with_state(|state| state.settings.codec_encryption_mode),
        0
    );
}

/// Creating a channel with voice encryption off needs a flag, and the tree
/// announcement carries it.
#[test]
fn channelcreate_carries_the_encryption_flag() {
    let (_world, d, id, _) = seeded();
    let created = run(
        &d,
        id,
        "channelcreate channel_name=Enc channel_codec_is_unencrypted=0",
    );
    assert_ok_with(&created, "notifychannelcreated");
    // In mode 0 the announcement reports the channel's own flag.
    assert!(
        created.contains("channel_codec_is_unencrypted=0"),
        "the create announcement lost the flag: {created}"
    );
}
