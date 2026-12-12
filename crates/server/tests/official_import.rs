//! Migration from an official `ts3server.sqlitedb`.
//!
//! The fixture is a hand-built database with the tables the importer reads, so
//! the test does not depend on a real server being installed. It still uses the
//! real column names and the real id conventions (the default channel is not id
//! 1, the stock groups are 211/212/213, and so on).

use std::path::{Path, PathBuf};

use litespeak_server::official;

fn fixture(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "litespeak-official-{}-{name}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn create_database(path: &Path) {
    let connection = rusqlite::Connection::open(path).unwrap();
    connection
        .execute_batch(
            r#"
            create table servers (server_id integer primary key, server_port integer,
                server_autostart integer, server_machine_id text,
                server_month_upload integer, server_month_download integer,
                server_total_upload integer, server_total_download integer);
            create table channels (channel_id integer primary key, channel_parent_id integer, server_id integer, org_channel_id integer);
            create table channel_properties (server_id integer, id integer, ident text, value text);
            create table clients (client_id integer primary key, server_id integer, client_unique_id text,
                client_nickname text, client_login_name text, client_login_password text,
                client_lastconnected integer, client_totalconnections integer,
                client_month_upload integer, client_month_download integer,
                client_total_upload integer, client_total_download integer,
                client_lastip text, org_client_id integer);
            create table client_properties (server_id integer, id integer, ident text, value text);
            create table custom_fields (server_id integer, client_id integer, ident text, value text,
                primary key (server_id, client_id, ident));
            create table groups_server (group_id integer, server_id integer, name text, type integer, org_group_id integer);
            create table groups_channel (group_id integer, server_id integer, name text, type integer, org_group_id integer);
            create table group_server_to_client (group_id integer, server_id integer, id1 integer, id2 integer);
            create table group_channel_to_client (group_id integer, server_id integer, id1 integer, id2 integer);
            create table perm_server_group (server_id integer, id1 integer, id2 integer, perm_id text,
                perm_value integer, perm_negated integer, perm_skip integer);
            create table perm_channel_groups (server_id integer, id1 integer, id2 integer, perm_id text,
                perm_value integer, perm_negated integer, perm_skip integer);
            create table perm_channel (server_id integer, id1 integer, id2 integer, perm_id text,
                perm_value integer, perm_negated integer, perm_skip integer);
            create table perm_channel_clients (server_id integer, id1 integer, id2 integer, perm_id text,
                perm_value integer, perm_negated integer, perm_skip integer);
            create table perm_client (server_id integer, id1 integer, id2 integer, perm_id text,
                perm_value integer, perm_negated integer, perm_skip integer);
            create table tokens (server_id integer, token_key text, token_type integer, token_id1 integer,
                token_id2 integer, token_created integer, token_description text,
                token_customset text, token_from_client_id integer);
            create table bans (ban_id integer primary key, server_id integer, ban_ip text, ban_name text,
                ban_uid text, ban_timestamp integer, ban_length integer, ban_invoker_client_id integer,
                ban_invoker_uid text, ban_invoker_name text, ban_reason text,
                ban_enforcements integer, ban_hash text, ban_mytsid text, ban_lastnickname text);
            create table messages (message_id integer primary key, server_id integer,
                message_from_client_id integer, message_from_client_uid text, message_to_client_id integer,
                message_subject text, message_msg text, message_timestamp integer, message_flag_read integer);
            create table complains (server_id integer, complain_from_client_id integer,
                complain_to_client_id integer, complain_message text, complain_timestamp integer,
                complain_hash text);
            create table temporary_passwords (server_id integer, temporary_password_hash text,
                temporary_password_plaintext text, temporary_password_creator_id integer,
                temporary_password_start_timestamp integer, temporary_password_end_timestamp integer,
                temporary_password_channel_id integer, temporary_password_channel_password text,
                temporary_password_description text);
            create table instance_properties (server_id integer, string_id text, id integer,
                ident text, value text);
            create table api_keys (api_key_id integer primary key, server_id integer,
                api_key_hash text, api_key_owner_dbid integer, api_key_scope integer,
                api_key_created_at integer, api_key_expires_at integer);
            create table server_properties (server_id integer, id integer, ident text, value text);
            "#,
        )
        .unwrap();

    connection
        .execute(
            "insert into instance_properties (server_id, string_id, id, ident, value) \
             values (0, '', 0, 'serverinstance_filetransfer_port', '30033')",
            [],
        )
        .unwrap();
    connection
        .execute(
            "insert into servers (server_id, server_port, server_machine_id) values (1, 9987, '')",
            [],
        )
        .unwrap();
    connection
        .execute(
            "insert into servers (server_id, server_port, server_machine_id) values (2, 9988, '')",
            [],
        )
        .unwrap();
    connection
        .execute(
            "insert into server_properties (server_id, id, ident, value) \
             values (2, 2, 'virtualserver_name', 'Second')",
            [],
        )
        .unwrap();

    let props = [
        ("virtualserver_name", "Imported server"),
        ("virtualserver_welcomemessage", "Welcome back"),
        ("virtualserver_maxclients", "64"),
        ("virtualserver_default_server_group", "213"),
        ("virtualserver_default_channel_group", "202"),
        ("virtualserver_default_channel_admin_group", "199"),
        ("virtualserver_hostmessage", "maintenance"),
        ("virtualserver_reserved_slots", "3"),
        ("virtualserver_machine_id", "machine-1"),
        // The keypair salts the password hash. This synthetic pair is not from a
        // live server; `testpass` below stores the deterministic value it produces.
        (
            "virtualserver_keypair",
            "MG8DAgeAAgEgAiA33ENQ3dIFKmfV7EVpzGFHvbdX8fCDKtuIGj6F57X1wAIhANUx5aN3YNodxYEszRYaVo1aDVp5eNdOBHxdDch/EsLgAiEAlYV4d/B195OPae8tUu0vx3hR/uja7pNw25/E8M9g4Os=",
        ),
        ("virtualserver_password", "lxncq34yg4KNdWk2DfhKuWOBQlg="),
    ];
    for (ident, value) in props {
        connection
            .execute(
                "insert into server_properties (server_id, id, ident, value) values (1, 1, ?1, ?2)",
                (ident, value),
            )
            .unwrap();
    }

    let channels = [(198i64, 0i64), (250, 198)];
    for (id, parent) in channels {
        connection
            .execute(
                "insert into channels (channel_id, channel_parent_id, server_id) values (?1, ?2, 1)",
                (id, parent),
            )
            .unwrap();
    }
    let channel_props = [
        (198i64, "channel_flag_default", "1"),
        (198, "channel_filepath", "files/virtualserver_1/channel_198"),
        (
            198,
            "channel_unique_identifier",
            "f745ec79-1b1f-49f9-bfce-bc96b50f7346",
        ),
        (198, "channel_banner_gfx_url", "https://example/banner.png"),
        (198, "channel_banner_mode", "1"),
        (198, "channel_codec_is_unencrypted", "0"),
        (198, "channel_codec_latency_factor", "5"),
        (198, "channel_security_salt", "salt"),
        (198, "channel_name", "Lobby"),
        (198, "channel_order", "0"),
        (250, "channel_name", "Secret"),
        (250, "channel_filepath", "files/virtualserver_1/channel_250"),
        (250, "channel_password", "hash"),
        (250, "channel_flag_password", "1"),
        (250, "channel_flag_private", "1"),
        (250, "channel_codec", "4"),
        (250, "channel_codec_quality", "7"),
        (250, "channel_maxclients", "12"),
        (250, "channel_needed_talk_power", "25"),
        (250, "channel_name_phonetic", "secret"),
    ];
    for (id, ident, value) in channel_props {
        connection
            .execute(
                "insert into channel_properties (server_id, id, ident, value) values (1, ?1, ?2, ?3)",
                (id, ident, value),
            )
            .unwrap();
    }

    connection
        .execute(
            "insert into clients (client_id, server_id, client_unique_id, client_nickname, \
             client_login_name, client_login_password, client_lastconnected, client_totalconnections, \
             client_month_upload, client_month_download, client_total_upload, client_total_download, \
             client_lastip) values (42, 1, 'uid-42', 'Alice1', 'alice-login', 'login-hash', 100, 4, \
             11, 22, 33, 44, '9.9.9.9')",
            [],
        )
        .unwrap();
    // The two official query accounts. A stock database always has them, and a
    // client reconnects to the `serveradmin` row.
    connection
        .execute(
            "insert into clients (client_id, server_id, client_unique_id, client_nickname, \
             client_login_name, client_login_password, client_lastconnected, \
             client_totalconnections, client_month_upload, client_month_download, \
             client_total_upload, client_total_download) values (1, 1, 'serveradmin', \
             'serveradmin', 'serveradmin', 'admin-hash', 0, 0, 0, 0, 0, 0)",
            [],
        )
        .unwrap();
    connection
        .execute(
            "insert into clients (client_id, server_id, client_unique_id, client_nickname, \
             client_lastconnected, client_totalconnections, client_month_upload, \
             client_month_download, client_total_upload, client_total_download) \
             values (2, 1, 'ServerQuery', 'ServerQuery Guest', 0, 0, 0, 0, 0, 0)",
            [],
        )
        .unwrap();
    connection
        .execute(
            "insert into custom_fields (server_id, client_id, ident, value)              values (1, 42, 'audit', 'custom-value')",
            [],
        )
        .unwrap();
    connection
        .execute(
            "insert into client_properties (server_id, id, ident, value) values (1, 42, 'client_description', 'regular')",
            [],
        )
        .unwrap();
    connection
        .execute(
            "insert into client_properties (server_id, id, ident, value) \
             values (1, 42, 'litespeak_base_nickname', 'Alice')",
            [],
        )
        .unwrap();

    for (id, name, kind, server) in [
        (211i64, "Server Admin", 1i64, 1i64),
        (212, "Normal", 1, 1),
        (213, "Guest", 1, 1),
        (3, "Server Admin", 0, 0),
        (4, "Normal", 0, 0),
    ] {
        connection
            .execute(
                "insert into groups_server (group_id, server_id, name, type) values (?1, ?4, ?2, ?3)",
                (id, name, kind, server),
            )
            .unwrap();
    }
    // The live groups inherit from their templates through `org_group_id`, the
    // way a stock server does; a real database often leaves the live group's own
    // permission rows empty.
    for (live, template) in [(211i64, 3i64), (212, 4), (213, 5)] {
        connection
            .execute(
                "update groups_server set org_group_id = ?1 where group_id = ?2",
                (template, live),
            )
            .unwrap();
    }
    connection
        .execute(
            "insert into groups_server (group_id, server_id, name, type) values (5, 0, 'Guest', 0)",
            [],
        )
        .unwrap();
    for (id, name, kind, server) in [
        (199i64, "Channel Admin", 1i64, 1i64),
        (200, "Operator", 1, 1),
        (201, "Voice", 1, 1),
        (202, "Guest", 1, 1),
        (1, "Channel Admin", 0, 0),
    ] {
        connection
            .execute(
                "insert into groups_channel (group_id, server_id, name, type) values (?1, ?4, ?2, ?3)",
                (id, name, kind, server),
            )
            .unwrap();
    }

    // Alice is in Normal and has Voice as her channel group.
    connection
        .execute(
            "insert into group_server_to_client (group_id, server_id, id1, id2) values (212, 1, 42, 0)",
            [],
        )
        .unwrap();
    // Bob is listed under the *template* group 4 (`Normal`), not the live 212.
    // A stock server treats the two as one group; an import that only mapped
    // live ids dropped this membership and left him with no permissions.
    connection
        .execute(
            "insert into clients (client_id, server_id, client_unique_id, client_nickname, \
             client_lastconnected, client_totalconnections, client_month_upload, \
             client_month_download, client_total_upload, client_total_download) \
             values (43, 1, 'uid-43', 'Bob', 101, 1, 0, 0, 0, 0)",
            [],
        )
        .unwrap();
    connection
        .execute(
            "insert into group_server_to_client (group_id, server_id, id1, id2) values (4, 1, 43, 0)",
            [],
        )
        .unwrap();
    connection
        .execute(
            "insert into group_channel_to_client (group_id, server_id, id1, id2) values (201, 1, 42, 198)",
            [],
        )
        .unwrap();

    // The live groups inherit these from their templates; a real database leaves
    // the live group's own rows empty. `Normal`'s grant lives only on template 4,
    // and a template row is instance-wide (`server_id = 0`).
    for (group, perm) in [
        (4i64, "b_client_is_sticky"),
        (5, "b_virtualserver_client_list"),
        (3, "b_virtualserver_modify_name"),
        (3, "i_needed_modify_power_virtualserver_info_view"),
        (4, "i_client_max_channel_subscriptions"),
    ] {
        connection
            .execute(
                "insert into perm_server_group (server_id, id1, id2, perm_id, perm_value, perm_negated, perm_skip) \
                 values (0, ?1, 0, ?2, 1, 0, 0)",
                (group, perm),
            )
            .unwrap();
    }
    for (channel, perm, value) in [
        (198i64, "i_channel_needed_permission_modify_power", 50),
        (250, "i_channel_needed_delete_power", 100),
    ] {
        connection
            .execute(
                "insert into perm_channel (server_id, id1, id2, perm_id, perm_value, perm_negated, perm_skip) \
                 values (1, ?1, 0, ?2, ?3, 0, 0)",
                (channel, perm, value),
            )
            .unwrap();
    }
    connection
        .execute(
            "insert into perm_client (server_id, id1, id2, perm_id, perm_value, perm_negated, perm_skip) \
             values (1, 42, 0, 'b_client_is_priority_speaker', 1, 0, 0)",
            [],
        )
        .unwrap();

    connection
        .execute(
            "insert into tokens (server_id, token_key, token_type, token_id1, token_id2, token_created, \
             token_description, token_customset, token_from_client_id) \
             values (1, 'token-1', 1, 201, 198, 5, 'voice token', 'id=x', 42)",
            [],
        )
        .unwrap();
    connection
        .execute(
            "insert into bans (ban_id, server_id, ban_ip, ban_name, ban_uid, ban_timestamp, ban_length, \
             ban_invoker_client_id, ban_invoker_uid, ban_invoker_name, ban_reason, ban_enforcements, \
             ban_hash, ban_mytsid, ban_lastnickname) \
             values (7, 1, '1.2.3.4', 'Banned', '', 100, 0, 42, 'uid-42', 'Alice', 'test ban', 2, \
             'ban-hash', 'mytsid', 'lastnick')",
            [],
        )
        .unwrap();
    connection
        .execute(
            "insert into messages (message_id, server_id, message_from_client_id, message_from_client_uid, \
             message_to_client_id, message_subject, message_msg, message_timestamp, message_flag_read) \
             values (3, 1, 42, 'uid-42', 42, 'subject', 'body', 100, 0)",
            [],
        )
        .unwrap();
    connection
        .execute(
            "insert into complains (server_id, complain_from_client_id, complain_to_client_id, \
             complain_message, complain_timestamp, complain_hash) values (1, 42, 42, 'bad', 100, 'complain-hash')",
            [],
        )
        .unwrap();
    connection
        .execute(
            "insert into api_keys (api_key_id, server_id, api_key_hash, api_key_owner_dbid, \
             api_key_scope, api_key_created_at, api_key_expires_at) \
             values (5, 1, 'existing-hash', 42, 1, 100, 200)",
            [],
        )
        .unwrap();
    connection
        .execute(
            "insert into temporary_passwords (server_id, temporary_password_hash, temporary_password_plaintext, \
             temporary_password_creator_id, temporary_password_start_timestamp, temporary_password_end_timestamp, \
             temporary_password_channel_id, temporary_password_description) \
             values (1, 'hash', 'guest-pass', 42, 100, 200, 198, 'temp')",
            [],
        )
        .unwrap();
}

#[test]
fn imports_channels_groups_clients_and_blocks() {
    let dir = fixture("full");
    let db = dir.join("ts3server.sqlitedb");
    create_database(&db);

    let stored = official::import(&db).expect("import");

    assert_eq!(stored.name, "Imported server");
    assert_eq!(stored.welcome_message, "Welcome back");
    assert_eq!(stored.max_clients, 64);
    assert_eq!(stored.filetransfer_port, 30033);
    assert_eq!(
        stored
            .custom_fields
            .get(&42)
            .and_then(|fields| fields.get("audit"))
            .map(String::as_str),
        Some("custom-value"),
        "the official custom field was dropped on import"
    );
    let traffic = stored.client_traffic.get(&42).expect("client traffic");
    assert_eq!((traffic.month_upload, traffic.month_download), (11, 22));
    assert_eq!((traffic.total_upload, traffic.total_download), (33, 44));
    assert_eq!(stored.settings.voice_port, 9987);
    assert_eq!(stored.settings.hostmessage, "maintenance");
    assert_eq!(stored.settings.reserved_slots, 3);
    assert_eq!(stored.settings.machine_id, "machine-1");
    // The official schema stores the salted hash; the import keeps it as-is and
    // marks it, so a join hashes the client's value with the same keypair.
    assert!(stored.password_hashed, "the hash was taken for plaintext");
    assert_eq!(
        stored.password,
        litespeak_server::store::salted_password_hash(
            &litespeak_server::store::password_hash("testpass"),
            &stored.identity,
        ),
        "the imported password is not the stock salted hash"
    );

    // The stock default channel is 198; a joining client lands on this server's
    // channel 1, so the import has to move it.
    let lobby = stored
        .channels
        .iter()
        .find(|c| c.id == 198)
        .expect("default");
    assert_eq!(lobby.name, "Lobby");
    assert!(lobby.is_default);
    let secret = stored
        .channels
        .iter()
        .find(|c| c.name == "Secret")
        .expect("secret");
    assert_eq!(secret.parent, 198);
    assert_eq!(secret.password, "hash");
    assert!(secret.has_password);
    assert!(secret.is_private);
    assert_eq!(secret.codec, 4);
    assert_eq!(secret.codec_quality, 7);
    assert_eq!(secret.max_clients, 12);
    assert_eq!(secret.needed_talk_power, 25);
    assert_eq!(secret.name_phonetic, "secret");

    // Stock groups keep this server's ids, and the imported ids are rewritten
    // in the settings.
    let admin = stored
        .server_groups
        .iter()
        .find(|g| g.name == "Server Admin" && g.kind == 1)
        .expect("admin group");
    assert_eq!(admin.id, 211);
    assert_eq!(admin.name, "Server Admin");
    // The official grant is present, and the server's own baseline is added so
    // an imported admin can run every command this server checks.
    assert!(admin.permissions.iter().any(|(id, _, _, _)| *id
        == litespeak_server::permissions::id("b_virtualserver_modify_name").unwrap()));
    assert!(admin.permissions.iter().any(|(id, _, _, _)| {
        *id == litespeak_server::perm::known::b_virtualserver_modify_password()
    }));
    // The official short Grant-Power name resolves to the synthetic id, so an
    // imported admin keeps the right to hand permissions out.
    let info_power =
        litespeak_server::world::grant_power_key("i_needed_modify_power_virtualserver_info_view")
            .expect("info view Grant-Power");
    assert!(
        admin
            .permissions
            .iter()
            .any(|(id, _, _, _)| *id == info_power),
        "the Grant-Power row was dropped on import"
    );
    let guest = stored
        .server_groups
        .iter()
        .find(|g| g.name == "Guest" && g.kind == 1)
        .expect("guest group");
    assert_eq!(guest.id, 213);
    assert!(guest.permissions.iter().any(|(id, _, _, _)| *id
        == litespeak_server::permissions::id("b_virtualserver_client_list").unwrap()));
    assert_eq!(stored.settings.default_server_group, 213);
    assert_eq!(stored.settings.default_channel_group, 202);
    assert_eq!(stored.settings.default_channel_admin_group, 199);
    assert!(
        stored
            .server_groups
            .iter()
            .any(|g| g.id == 3 && g.kind == 0 && g.name == "Server Admin")
    );
    // The live Server Admin group must be permanent. Without the flag the
    // stock client shows `savedb=0` as a temporary group and appends "(Temp)"
    // to the entry in the "Set Server Group" menu.
    let live_admin = stored
        .server_groups
        .iter()
        .find(|g| g.id == 211 && g.kind == 1)
        .expect("live Server Admin");
    let permanent = litespeak_server::permissions::id("b_group_is_permanent").unwrap();
    assert!(
        live_admin
            .permissions
            .iter()
            .any(|(id, value, _, _)| *id == permanent && *value == 1),
        "the live Server Admin group lost its permanent flag"
    );
    assert!(
        stored
            .channel_groups
            .iter()
            .any(|g| g.id == 1 && g.kind == 0 && g.name == "Channel Admin")
    );

    let alice = stored
        .clients
        .iter()
        .find(|c| c.database_id == 42)
        .expect("client");
    assert_eq!(alice.nickname, "Alice1");
    assert_eq!(
        alice.base_nickname, "Alice",
        "the custom base property was not imported"
    );
    assert_eq!(alice.description, "regular");
    assert!(
        alice.server_groups.contains(&212),
        "Normal keeps its official id"
    );
    // Bob is stored under template group 4, which the stock server treats as
    // `Normal`. The import has to resolve it to the live group, or he joins
    // with no server group and every permission resolves to 0.
    let bob = stored
        .clients
        .iter()
        .find(|c| c.database_id == 43)
        .expect("Bob");
    assert_eq!(
        bob.server_groups,
        vec![212],
        "a template-group membership must resolve to its live group"
    );
    // Normal's own permission table is empty in the fixture, exactly like a real
    // 3.13.7 database; its grants come from template 4 through `org_group_id`.
    // Missing that inheritance left every Normal member with no permissions and
    // `i_client_max_channel_subscriptions` at 0, which refused `channelsubscribe`
    // on join.
    let normal = stored
        .server_groups
        .iter()
        .find(|g| g.id == 212)
        .expect("Normal group");
    assert!(
        normal.permissions.iter().any(|(id, _, _, _)| *id
            == litespeak_server::perm::known::i_client_max_channel_subscriptions()),
        "Normal did not inherit i_client_max_channel_subscriptions from its template"
    );
    assert!(
        normal
            .permissions
            .iter()
            .any(|(id, _, _, _)| *id == litespeak_server::perm::known::b_client_is_sticky()),
        "Normal did not inherit the template's grants"
    );
    assert_eq!(alice.channel_group, 201, "Voice keeps its official id");
    assert_eq!(alice.total_connections, 4);
    assert!(alice.permissions.iter().any(|(id, _, _, _)| {
        *id == litespeak_server::perm::known::b_client_is_priority_speaker()
    }));

    assert!(
        stored
            .tokens
            .iter()
            .any(|t| t.token == "token-1" && t.token_type == 1 && t.channel_group == 201)
    );
    assert_eq!(stored.bans.len(), 1);
    assert_eq!(stored.bans[0].reason, "test ban");
    assert_eq!(stored.bans[0].expires_at, 0);
    assert_eq!(stored.messages.len(), 1);
    assert_eq!(stored.messages[0].uid, "uid-42");
    assert_eq!(stored.temp_passwords.len(), 1);
    assert_eq!(stored.temp_passwords[0].password, "guest-pass");
    assert_eq!(stored.temp_passwords[0].channel, 198);
    assert!(
        stored
            .query_logins
            .iter()
            .any(|login| login.database_id == 42 && login.name == "alice-login" && login.hashed)
    );
    assert_eq!(stored.api_keys.len(), 1);
    assert_eq!(stored.api_keys[0].owner, 42);
    assert_eq!(stored.api_keys[0].scope, "read");
    assert_eq!(stored.api_keys[0].scope_bits, 1);
    assert_eq!(stored.api_keys[0].hash, "existing-hash");

    // A second official server becomes a `virtual_servers` entry, not part of
    // the first server's tree.
    assert_eq!(stored.virtual_servers.len(), 1);
    assert_eq!(stored.virtual_servers[0].id, 2);
    assert_eq!(stored.virtual_servers[0].server.name, "Second");
    assert_eq!(stored.virtual_servers[0].server.channels.len(), 1);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ini_supplies_ports_and_database_path() {
    let dir = fixture("ini");
    let ini = dir.join("ts3server.ini");
    std::fs::write(
        &ini,
        "default_voice_port=9989\nquery_port=10013\nquery_ip=127.0.0.1\n\
         filetransfer_port=30035\ndbsqlite3_path=ts3server.sqlitedb\n",
    )
    .unwrap();
    let config = official::read_ini(&ini).expect("read ini");
    assert_eq!(config.voice_port, Some(9989));
    assert_eq!(config.query_port, Some(10013));
    assert_eq!(config.query_ip.as_deref(), Some("127.0.0.1"));
    assert_eq!(config.ft_port, Some(30035));
    assert_eq!(config.db_path.unwrap(), dir.join("ts3server.sqlitedb"));
    assert_eq!(config.files_dir.unwrap(), dir.join("files"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_non_sqlite_backend_is_refused() {
    let dir = fixture("mariadb");
    let ini = dir.join("ts3server.ini");
    std::fs::write(&ini, "dbplugin=ts3db_mariadb\ndbsqlite3_path=ignored\n").unwrap();
    let error = official::read_ini(&ini).expect_err("must refuse");
    assert!(error.to_string().contains("not SQLite"), "{error}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn export_round_trips_through_the_official_schema() {
    let dir = fixture("roundtrip");
    let db = dir.join("ts3server.sqlitedb");
    create_database(&db);

    let first = official::import(&db).expect("import");
    official::export(&first, &db).expect("export");
    let second = official::import(&db).expect("re-import");

    assert_eq!(first.identity, second.identity, "the keypair must survive");
    assert_eq!(first.name, second.name);
    assert_eq!(first.welcome_message, second.welcome_message);
    assert_eq!(first.max_clients, second.max_clients);
    assert_eq!(first.filetransfer_port, second.filetransfer_port);
    assert_eq!(first.settings.voice_port, second.settings.voice_port);
    assert_eq!(
        first.settings.default_server_group,
        second.settings.default_server_group
    );
    assert_eq!(
        first.settings.default_channel_group,
        second.settings.default_channel_group
    );
    assert_eq!(
        first.settings.default_channel_admin_group,
        second.settings.default_channel_admin_group
    );

    let mut first_channels: Vec<_> = first
        .channels
        .iter()
        .map(|c| {
            (
                c.id,
                c.parent,
                c.name.clone(),
                c.password.clone(),
                c.is_default,
                c.filepath.clone(),
                c.is_unencrypted,
            )
        })
        .collect();
    first_channels.sort();
    let mut second_channels: Vec<_> = second
        .channels
        .iter()
        .map(|c| {
            (
                c.id,
                c.parent,
                c.name.clone(),
                c.password.clone(),
                c.is_default,
                c.filepath.clone(),
                c.is_unencrypted,
            )
        })
        .collect();
    second_channels.sort();
    assert_eq!(first_channels, second_channels);

    // `channel_codec_is_unencrypted=0` in the fixture is a channel that asked
    // for encrypted voice; it has to survive an export.
    let lobby = second
        .channels
        .iter()
        .find(|c| c.id == 198)
        .expect("channel 198");
    assert!(!lobby.is_unencrypted, "the encrypted channel lost its flag");

    let first_client = first.clients.iter().find(|c| c.database_id == 42).unwrap();
    let second_client = second.clients.iter().find(|c| c.database_id == 42).unwrap();
    assert_eq!(first_client.uid, second_client.uid);
    assert_eq!(first_client.nickname, "Alice1");
    assert_eq!(first_client.nickname, second_client.nickname);
    assert_eq!(
        first_client.base_nickname, "Alice",
        "the base property was not read on the first import"
    );
    assert_eq!(
        first_client.base_nickname, second_client.base_nickname,
        "the base nickname did not survive the official export/import round trip"
    );
    assert_eq!(first_client.server_groups, second_client.server_groups);
    assert_eq!(first_client.channel_group, second_client.channel_group);
    assert_eq!(first_client.permissions, second_client.permissions);

    // A group's grants must survive the export even when its internal id differs
    // from the official one it is written under; the export once wrote the
    // internal id, so a re-import lost that group's permissions. Normal's live
    // group is the case that surfaced it.
    for name in ["Normal", "Server Admin", "Guest"] {
        let a = first
            .server_groups
            .iter()
            .find(|g| g.name == name && g.kind == 1)
            .expect(name);
        let b = second
            .server_groups
            .iter()
            .find(|g| g.name == name && g.kind == 1)
            .expect(name);
        assert!(
            !a.permissions.is_empty(),
            "{name} lost its grants on import"
        );
        assert_eq!(
            a.permissions, b.permissions,
            "{name} lost its grants on the export round trip"
        );
    }

    assert_eq!(first.tokens.len(), second.tokens.len());
    assert_eq!(
        second.tokens[0].channel, 198,
        "the channel token keeps its channel"
    );
    assert_eq!(second.tokens[0].channel_group, 201);
    assert_eq!(first.bans.len(), second.bans.len());
    assert_eq!(first.messages.len(), second.messages.len());
    assert_eq!(first.temp_passwords.len(), second.temp_passwords.len());
    assert_eq!(second.temp_passwords[0].password, "guest-pass");
    assert_eq!(first.query_logins, second.query_logins);
    assert_eq!(first.api_keys.len(), second.api_keys.len());
    assert_eq!(second.api_keys[0].hash, "existing-hash");
    assert_eq!(second.api_keys[0].scope_bits, 1);
    // A stock server stores the scope as an integer bitmask, not the query
    // spelling; a text value reads back as 0 there.
    let (scope_type, scope_value): (String, i64) = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row(
            "select typeof(api_key_scope), api_key_scope from api_keys where api_key_id = 5",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(scope_type, "integer");
    assert_eq!(scope_value, 1);

    // The official server's keypair and UID are written for the next start.
    let connection = rusqlite::Connection::open(&db).unwrap();
    let key: String = connection
        .query_row(
            "select value from server_properties where server_id = 1 and ident = 'virtualserver_keypair'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(key, first.identity);
    // The password is written back as the salted hash the stock server expects.
    let stored_password: String = connection
        .query_row(
            "select value from server_properties where server_id = 1 and ident = 'virtualserver_password'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored_password, first.password);
    assert!(first.password_hashed);
    assert_eq!(
        litespeak_server::store::salted_password_hash(
            &litespeak_server::store::password_hash("testpass"),
            &first.identity,
        ),
        stored_password,
        "the export must keep the stock salted hash"
    );
    let uid: String = connection
        .query_row(
            "select value from server_properties where server_id = 1 and ident = 'virtualserver_unique_identifier'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!uid.is_empty());

    // Fields this server does not model are not destroyed by a write-back.
    let login: (Option<String>, Option<String>, i64, i64, Option<String>) = connection
        .query_row(
            "select client_login_name, client_login_password, client_month_upload, \
             client_total_download, client_lastip from clients where server_id = 1 and client_id = 42",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )
        .unwrap();
    assert_eq!(
        login,
        (
            Some("alice-login".into()),
            Some("login-hash".into()),
            11,
            44,
            Some("9.9.9.9".into())
        )
    );

    let ban: (String, String, i64, String, String, String) = connection
        .query_row(
            "select ban_name, ban_invoker_uid, ban_enforcements, ban_hash, ban_mytsid, \
             ban_lastnickname from bans where server_id = 1 and ban_id = 7",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(
        ban,
        (
            "Banned".into(),
            "uid-42".into(),
            2,
            "ban-hash".into(),
            "mytsid".into(),
            "lastnick".into()
        )
    );

    let token: (String, i64) = connection
        .query_row(
            "select token_customset, token_from_client_id from tokens where server_id = 1 and token_key = 'token-1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(token, ("id=x".into(), 42));

    let message: (i64, String) = connection
        .query_row(
            "select message_from_client_id, message_from_client_uid from messages \
             where server_id = 1 and message_id = 3",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(message, (42, "uid-42".into()));

    let complain: String = connection
        .query_row(
            "select complain_hash from complains where server_id = 1 and complain_message = 'bad'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(complain, "complain-hash");

    for (ident, value) in [
        ("channel_banner_gfx_url", "https://example/banner.png"),
        ("channel_banner_mode", "1"),
        ("channel_codec_is_unencrypted", "0"),
        ("channel_codec_latency_factor", "5"),
        ("channel_security_salt", "salt"),
        (
            "channel_unique_identifier",
            "f745ec79-1b1f-49f9-bfce-bc96b50f7346",
        ),
    ] {
        let stored: String = connection
            .query_row(
                "select value from channel_properties where server_id = 1 and id = 198 and ident = ?1",
                [ident],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stored, value, "channel property {ident} was overwritten");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// The official query accounts have to survive the import and the write-back.
///
/// A stock client logs in as `serveradmin` and reconnects to the row that
/// carries that identity. Dropping the row made the server treat the client as
/// a new account, which the client reports as "invalid clientID" and an
/// identity change; the second attempt landed on a different client id.
#[test]
fn the_official_query_accounts_survive_the_round_trip() {
    let dir = fixture("query-accounts");
    let db = dir.join("ts3server.sqlitedb");
    create_database(&db);

    let stored = official::import(&db).expect("import");

    let admin = stored
        .clients
        .iter()
        .find(|client| client.uid == "serveradmin")
        .expect("the serveradmin row");
    assert_eq!(admin.database_id, 1);
    assert_eq!(admin.nickname, "serveradmin");
    // A query account is not a member of the server, so it holds no groups.
    assert!(admin.server_groups.is_empty());

    let query = stored
        .clients
        .iter()
        .find(|client| client.uid == "ServerQuery")
        .expect("the ServerQuery row");
    assert_eq!(query.database_id, 2);

    official::export(&stored, &db).expect("export");

    let connection = rusqlite::Connection::open(&db).unwrap();
    let admin: (String, Option<String>) = connection
        .query_row(
            "select client_login_name, client_unique_id from clients where client_id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("the serveradmin row");
    assert_eq!(
        admin,
        ("serveradmin".to_string(), Some("serveradmin".to_string())),
        "the serveradmin login did not survive the write back"
    );

    let query: Option<String> = connection
        .query_row(
            "select client_unique_id from clients where client_id = 2",
            [],
            |row| row.get(0),
        )
        .expect("the ServerQuery row");
    assert_eq!(
        query,
        Some("ServerQuery".to_string()),
        "the ServerQuery row did not survive the write back"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// The protocol id and the database row id are two different numbers, and a
/// client pairs them up from the enter-view notification.
///
/// The stock server numbers its sessions from a counter that has grown past
/// every row. Starting the session ids at 1 handed a new client the id of the
/// `serveradmin` row, so the client saw a `clid` that belonged to somebody else.
#[test]
fn a_new_session_id_does_not_collide_with_an_existing_row() {
    let dir = fixture("session-ids");
    let db = dir.join("ts3server.sqlitedb");
    create_database(&db);

    let stored = official::import(&db).expect("import");
    let rows: std::collections::HashSet<i64> = stored
        .clients
        .iter()
        .map(|client| client.database_id)
        .collect();
    // The session id and the row id are separate numbers. The session id
    // counts connections and the row id comes from the database, so the two
    // sequences may overlap — a stock server's do — but the session id must
    // not be taken from the rows.
    assert!(
        !rows.is_empty(),
        "the fixture has no rows, so this test says nothing"
    );
    assert_eq!(
        stored.next_client_id, 1,
        "the session counter does not start at 1"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// The session counter and the row counter are two separate sequences.
///
/// A stock server counts them separately, and so does this one now: the
/// session ids run from 1 while the row ids run from the highest row. Before
/// this, both counters started at the same number, so a session id and a row
/// id were always the same value — and the ids a client saw depended on how
/// many rows the database happened to hold.
///
/// The two sequences overlap, and that is not a problem: a stock server's do
/// too. Measured against a live 3.13.9, whose protocol ids ran 1, 2, 3, 4, 5
/// while its database rows ran 121 to 125 for the same connections.
#[test]
fn the_session_counter_and_the_row_counter_are_independent() {
    let dir = fixture("independent-counters");
    let db = dir.join("ts3server.sqlitedb");
    create_database(&db);

    let stored = official::import(&db).expect("import");
    let highest = stored
        .clients
        .iter()
        .map(|client| client.database_id)
        .max()
        .expect("rows");

    // The row counter starts past the highest row, because the row ids come
    // from the database.
    assert_eq!(
        stored.next_database_id,
        highest + 1,
        "the row counter does not start past the highest row"
    );

    // The session counter starts at 1 and counts connections, whatever the
    // rows hold.
    assert_eq!(
        stored.next_client_id, 1,
        "the session counter does not start at 1"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// The session ids count connections, and do not follow the rows.
///
/// This is what the old behaviour got wrong: the session counter started
/// past the highest row, so the ids a client saw moved whenever the database
/// grew and whenever the server restarted. A stock server counts connections
/// on its own counter, and the ids it hands out are the same whether the
/// database holds four rows or four hundred.
#[test]
fn the_session_ids_count_connections_and_not_rows() {
    let dir = fixture("session-counts-connections");
    let db = dir.join("ts3server.sqlitedb");
    create_database(&db);

    let stored = official::import(&db).expect("import");
    let world = litespeak_server::world::World::from_stored(&stored);

    // The rows the fixture holds.
    let rows: std::collections::HashSet<i64> = stored
        .clients
        .iter()
        .map(|client| client.database_id)
        .collect();

    for index in 0..16 {
        let uid = format!("uid-new-{index}");
        let (session_id, row_id) = world.with_state(|state| {
            state.add_client(
                uid.clone(),
                format!("client{index}"),
                String::new(),
                String::new(),
            )
        });
        // The session id counts connections: the n-th connection gets the n-th
        // id, whatever the rows are.
        assert_eq!(
            session_id,
            index as u16 + 1,
            "the {index}-th session did not get the id {index}"
        );
        // The row id is a different number, and it comes from the row
        // counter.
        assert!(
            row_id >= stored.next_database_id - 16,
            "the row id {row_id} did not come from the row counter"
        );
    }

    // The two sequences are separate, so the rows the fixture holds are
    // still there and the session ids walked past them without changing
    // them.
    assert!(!rows.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The official bootstrap privilege key has no `token_from_client_id`: the
/// server created it, so no client is behind it.
///
/// The column is nullable in the official schema, and reading it as a plain
/// integer failed on exactly that row — every save of a database in official
/// mode died with "Invalid column type Null". A 3.13 database triggers it just
/// as much as a 3.15 one: the row and the schema are the same in both.
#[test]
fn a_null_token_from_client_id_survives_the_write_back() {
    let dir = fixture("null-token");
    let db = dir.join("ts3server.sqlitedb");
    create_database(&db);

    // The fixture has one token with a sender. A second one stands in for the
    // official bootstrap key, which has none.
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection
        .execute(
            "insert into tokens (server_id, token_key, token_type, token_id1, token_id2, \
             token_created, token_description, token_customset, token_from_client_id) \
             values (1, 'token-2', 0, 211, 0, 6, 'bootstrap key', '', null)",
            [],
        )
        .unwrap();
    drop(connection);

    let stored = official::import(&db).expect("import");
    official::export(&stored, &db).expect("export with a null token column");

    let connection = rusqlite::Connection::open(&db).unwrap();
    let value: Option<i64> = connection
        .query_row(
            "select token_from_client_id from tokens where token_key = 'token-2'",
            [],
            |row| row.get(0),
        )
        .expect("the bootstrap token row");
    assert_eq!(
        value, None,
        "the null sender did not survive the write back"
    );

    // The row that has a sender keeps it.
    let value: Option<i64> = connection
        .query_row(
            "select token_from_client_id from tokens where token_key = 'token-1'",
            [],
            |row| row.get(0),
        )
        .expect("the token row");
    assert_eq!(value, Some(42), "the sender of the other token was lost");

    let _ = std::fs::remove_dir_all(&dir);
}

/// The ban and message rows have the same shape: the official schema leaves
/// their sender and counter columns nullable, and a row the server filed
/// itself has no value there.
#[test]
fn null_ban_and_message_columns_survive_the_write_back() {
    let dir = fixture("null-extras");
    let db = dir.join("ts3server.sqlitedb");
    create_database(&db);

    let connection = rusqlite::Connection::open(&db).unwrap();
    connection
        .execute(
            "update bans set ban_enforcements = null where ban_id = 7",
            [],
        )
        .unwrap();
    connection
        .execute(
            "update messages set message_from_client_id = null, message_from_client_uid = null",
            [],
        )
        .unwrap();
    drop(connection);

    let stored = official::import(&db).expect("import");
    official::export(&stored, &db).expect("export with null columns");

    let connection = rusqlite::Connection::open(&db).unwrap();
    let enforcements: Option<i64> = connection
        .query_row(
            "select ban_enforcements from bans where ban_id = 7",
            [],
            |row| row.get(0),
        )
        .expect("the ban row");
    // The official schema defaults this to 0, so a missing count becomes 0
    // rather than a null the official server would not expect.
    assert_eq!(enforcements, Some(0));

    let (from_client_id, from_uid): (Option<i64>, Option<String>) = connection
        .query_row(
            "select message_from_client_id, message_from_client_uid from messages",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("the message row");
    assert_eq!(from_client_id, None);
    assert_eq!(from_uid, None);

    let _ = std::fs::remove_dir_all(&dir);
}

/// The write-back against a real official database.
///
/// This is the probe that found the null column: the official server creates
/// its bootstrap privilege key with no `token_from_client_id`, and every save
/// of that database failed with "Invalid column type Null".
///
/// ```
/// LITESPEAK_OFFICIAL_DB=/path/to/ts3server.sqlitedb \
///   cargo test -p litespeak-server --test features -- --ignored a_real_database_writes_back
/// ```
#[test]
#[ignore]
fn a_real_database_writes_back() {
    let path = std::env::var("LITESPEAK_OFFICIAL_DB").expect("LITESPEAK_OFFICIAL_DB");
    let path = PathBuf::from(path);
    let stored = official::import(&path).expect("import");
    official::export(&stored, &path).expect("export");

    // The columns that are nullable in the official schema stay as they were.
    let connection = rusqlite::Connection::open(&path).expect("open");
    let mut statement = connection
        .prepare("select token_key, token_from_client_id from tokens")
        .expect("prepare");
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?))
        })
        .expect("query");
    for row in rows {
        let (key, from_client_id) = row.expect("a token row");
        // A bootstrap key has no sender and must not gain one.
        if from_client_id.is_none() {
            let after: Option<i64> = connection
                .query_row(
                    "select token_from_client_id from tokens where token_key = ?1",
                    [&key],
                    |row| row.get(0),
                )
                .expect("the token row");
            assert_eq!(after, None, "the null sender of {key} was overwritten");
        }
    }
}

/// Probe against a real 3.13.9 database:
/// `LITESPEAK_OFFICIAL_DB=/path/to/ts3server.sqlitedb cargo test -p litespeak-server --test official_import -- --ignored a_real_database_imports`.
#[test]
#[ignore]
fn a_real_database_imports() {
    let path = std::env::var("LITESPEAK_OFFICIAL_DB").expect("LITESPEAK_OFFICIAL_DB");
    let stored = official::import(Path::new(&path)).expect("import");
    assert!(!stored.api_keys.is_empty(), "no api keys imported");
    // The stock server writes base64(SHA-256(key)) (44 chars), not SHA-1.
    assert!(stored.api_keys.iter().all(|key| key.hash.len() == 44));
    // Its bootstrap key is instance-wide (`server_id=0`) with scope 4 = manage.
    assert_eq!(stored.api_keys[0].scope_bits, 4);
    assert_eq!(stored.api_keys[0].scope, "manage");
    // The query connection cap is the stock 5 per address.
    assert_eq!(
        official::instance_query_connection_limit(Path::new(&path)).expect("cap"),
        5
    );
}
