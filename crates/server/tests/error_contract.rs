//! Every error code this server sends is a real code from the protocol table.
//!
//! The codes are hand-written constants, and the failure mode is silent: a wrong
//! number still goes on the wire, and the client prints whatever *that* code
//! means. This caught a real one — a banned client was refused with `0x0402`,
//! which is "server is shutting down", so it showed the wrong sentence and no
//! shell could tell it apart from a real shutdown.
//!
//! The check re-reads `Errors.csv`, the table the client's own error strings come
//! from, and asserts each constant names the code with that meaning.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use litespeak_server::admission::error as admission;
use litespeak_server::commands::{
    Dispatcher, ERROR_CHANNEL_INSUFFICIENT_TALK_POWER, ERROR_CHANNEL_INVALID_ID,
    ERROR_CHANNEL_INVALID_PASSWORD, ERROR_CHANNEL_MAX_CLIENTS, ERROR_CHANNEL_NOT_EMPTY,
    ERROR_CLIENT_INVALID_ID, ERROR_COMMAND_NOT_FOUND, ERROR_DATABASE_EMPTY_RESULT,
    ERROR_FILE_ALREADY_EXISTS, ERROR_FILE_INVALID_NAME, ERROR_FILE_INVALID_TRANSFER_ID,
    ERROR_FILE_NO_FILES, ERROR_FILE_NOT_EMPTY, ERROR_FILE_NOT_FOUND, ERROR_FILE_SERVER_QUOTA,
    ERROR_GROUP_IS_DEFAULT, ERROR_GROUP_NOT_EMPTY, ERROR_INSUFFICIENT_PERMISSIONS,
    ERROR_INVALID_GROUP_ID, ERROR_NOT_IMPLEMENTED, ERROR_OK, ERROR_PARAMETER_MISSING,
    ERROR_PARAMETER_QUOTE, ERROR_SLOT_LIMIT, ServerConfig,
};
use litespeak_server::world::World;
use tsproto_packets::packets::OutPacket;

/// `name -> code` from the vendored declarations.
fn csv_codes() -> BTreeMap<String, u32> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../protocol/utils/tsproto-structs/declarations/Errors.csv");
    let text = std::fs::read_to_string(&path).expect("the error declarations");

    text.lines()
        .filter(|line| !line.trim().is_empty())
        // A doc column may contain commas, so the code is the last field.
        .filter_map(|line| {
            let mut fields = line.rsplitn(2, ',');
            let code = fields.next()?;
            let name = fields.next()?.split(',').next()?;
            let code = u32::from_str_radix(code.trim_start_matches("0x"), 16).ok()?;
            Some((name.to_string(), code))
        })
        .collect()
}

/// Asserts that `constant` is the code the table gives `name`.
fn pin(codes: &BTreeMap<String, u32>, name: &str, constant: u32) {
    let expected = codes
        .get(name)
        .unwrap_or_else(|| panic!("`{name}` is not in the error table"));
    assert_eq!(
        constant, *expected,
        "the constant for `{name}` is {constant:#06x}, but the table says {expected:#06x}"
    );
}

#[test]
fn the_command_errors_match_the_declarations() {
    let codes = csv_codes();
    pin(&codes, "ok", ERROR_OK);
    pin(&codes, "command_not_found", ERROR_COMMAND_NOT_FOUND);
    pin(&codes, "not_implemented", ERROR_NOT_IMPLEMENTED);
    pin(&codes, "client_invalid_id", ERROR_CLIENT_INVALID_ID);
    pin(&codes, "channel_invalid_id", ERROR_CHANNEL_INVALID_ID);
    pin(&codes, "parameter_quote", ERROR_PARAMETER_QUOTE);
    pin(&codes, "parameter_missing", ERROR_PARAMETER_MISSING);
    pin(&codes, "database_empty_result", ERROR_DATABASE_EMPTY_RESULT);
    pin(&codes, "accounting_slot_limit_reached", ERROR_SLOT_LIMIT);
    pin(&codes, "file_invalid_name", ERROR_FILE_INVALID_NAME);
    pin(&codes, "file_already_exists", ERROR_FILE_ALREADY_EXISTS);
    pin(&codes, "file_not_found", ERROR_FILE_NOT_FOUND);
    pin(
        &codes,
        "file_invalid_transfer_id",
        ERROR_FILE_INVALID_TRANSFER_ID,
    );
    pin(&codes, "file_no_files_available", ERROR_FILE_NO_FILES);
    pin(&codes, "file_already_in_use", ERROR_FILE_NOT_EMPTY);
    pin(
        &codes,
        "permission_default_group_forbidden",
        ERROR_GROUP_IS_DEFAULT,
    );
    pin(
        &codes,
        "permissions_client_insufficient",
        ERROR_INSUFFICIENT_PERMISSIONS,
    );
    pin(
        &codes,
        "channel_maxclients_reached",
        ERROR_CHANNEL_MAX_CLIENTS,
    );
    pin(&codes, "channel_not_empty", ERROR_CHANNEL_NOT_EMPTY);
    pin(
        &codes,
        "file_transfer_server_quota_exceeded",
        ERROR_FILE_SERVER_QUOTA,
    );
    pin(&codes, "permissions_group_not_empty", ERROR_GROUP_NOT_EMPTY);
    pin(
        &codes,
        "channel_invalid_password",
        ERROR_CHANNEL_INVALID_PASSWORD,
    );
    pin(
        &codes,
        "permission_invalid_group_id",
        ERROR_INVALID_GROUP_ID,
    );
    pin(
        &codes,
        "permissions_client_insufficient",
        ERROR_CHANNEL_INSUFFICIENT_TALK_POWER,
    );
}

/// The refusal codes are the ones a client turns into a sentence.
#[test]
fn the_admission_errors_match_the_declarations() {
    let codes = csv_codes();
    pin(&codes, "client_nickname_inuse", admission::NICKNAME_IN_USE);
    pin(&codes, "server_maxclients_reached", admission::SERVER_FULL);
    pin(
        &codes,
        "server_invalid_password",
        admission::INVALID_SERVER_PASSWORD,
    );
    pin(
        &codes,
        "privilege_key_invalid",
        admission::INVALID_PRIVILEGE_KEY,
    );
    pin(&codes, "channel_invalid_id", admission::CHANNEL_INVALID);
    pin(
        &codes,
        "channel_invalid_password",
        admission::INVALID_CHANNEL_PASSWORD,
    );
    pin(
        &codes,
        "channel_maxclients_reached",
        admission::CHANNEL_FULL,
    );
    pin(&codes, "connect_failed_banned", admission::BANNED);
    pin(
        &codes,
        "client_could_not_validate_identity",
        admission::IDENTITY_LEVEL,
    );
    pin(&codes, "parameter_missing", admission::PARAMETER_MISSING);
}

/// A Guest and an admin in one world, with the admin's stock group table.
fn world_with_guest_and_admin() -> (Arc<World>, Dispatcher, u16, u16) {
    let world = World::new();
    let (guest, admin) = world.with_state(|state| {
        let (guest, guest_db) = state.add_client(
            "guest-uid".into(),
            "guest".into(),
            String::new(),
            String::new(),
        );
        state.database.insert(
            "guest-uid".into(),
            litespeak_server::store::StoredClient {
                database_id: guest_db,
                uid: "guest-uid".into(),
                nickname: "guest".into(),
                base_nickname: "guest".into(),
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
        let (admin, admin_db) = state.add_client(
            "admin-uid".into(),
            "admin".into(),
            String::new(),
            String::new(),
        );
        state.database.insert(
            "admin-uid".into(),
            litespeak_server::store::StoredClient {
                database_id: admin_db,
                uid: "admin-uid".into(),
                nickname: "admin".into(),
                base_nickname: "admin".into(),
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
        state.promote_to_admin(admin_db);
        (guest, admin)
    });
    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
    (world, dispatcher, guest, admin)
}

fn body(packets: &[OutPacket]) -> String {
    packets
        .iter()
        .map(|p| String::from_utf8_lossy(p.content()).into_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

/// A permission refusal echoes the request's `return_code`.
///
/// The refusal packet is built by `missing_permission_packet`, which the
/// handlers call without the request's code. `Dispatcher::handle` patches the
/// request's `return_code` onto the last packet instead, so a client that sent
/// one can attribute the `error id=2568` to its command. Without it the client
/// reports the command as unanswered and the refusal arrives as an
/// unattributed `command_error`.
#[test]
fn a_permission_refusal_echoes_the_return_code() {
    let (_world, d, guest, admin) = world_with_guest_and_admin();

    // A handler-level power refusal: a Guest (kick power 0) cannot kick an
    // admin (needed kick power 75).
    let kicked = d.handle(
        guest,
        format!("clientkick clid={admin} reasonid=5 return_code=7").as_bytes(),
    );
    let text = body(&kicked);
    assert!(
        text.contains("error id=2568"),
        "the kick was not refused with 2568: {text}"
    );
    assert!(
        text.contains("return_code=7"),
        "the kick refusal dropped the return_code: {text}"
    );

    // A file-transfer refusal: a Guest lacks the directory-create power, and
    // unlike upload this verb keeps the presence rule.
    let created = d.handle(guest, b"ftcreatedir cid=1 dirname=docs return_code=7");
    let text = body(&created);
    assert!(
        text.contains("error id=2568"),
        "the directory create was not refused with 2568: {text}"
    );
    assert!(
        text.contains("return_code=7"),
        "the ftcreatedir refusal dropped the return_code: {text}"
    );

    // A refusal without a request code stays bare rather than inventing one.
    let bare = d.handle(
        guest,
        format!("clientkick clid={admin} reasonid=5").as_bytes(),
    );
    assert!(
        !body(&bare).contains("return_code="),
        "a refusal without a request code echoed one: {}",
        body(&bare)
    );
}
