//! The generated permission table matches the protocol declarations.
//!
//! `crates/server/src/permissions.rs` is generated, so the failure mode is drift:
//! the vendored CSV gets updated and the table silently keeps the old names and
//! ids. That is not a cosmetic problem — every permission command answers with a
//! `permid`, and a wrong id means a client grants or checks the wrong permission.
//!
//! The check re-reads the CSV the client itself uses and compares row for row.

use std::path::Path;

use litespeak_server::permissions;

/// The CSV rows, as `(permid, name)`, from the vendored declarations.
fn csv_rows() -> Vec<(u32, String)> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../vendor/tsclientlib/utils/tsproto-structs/declarations/Permissions.csv");
    let text = std::fs::read_to_string(&path).expect("the permission declarations");

    text.lines()
        .skip(1) // header: name,doc
        .filter(|line| !line.trim().is_empty())
        .enumerate()
        // The doc column may contain commas, so only the first field matters.
        .map(|(i, line)| {
            let name = line.split(',').next().expect("a name field").to_string();
            (i as u32, name)
        })
        .collect()
}

/// The generated table is the CSV, in order.
#[test]
fn the_table_matches_the_declarations() {
    let expected = csv_rows();
    assert!(
        !expected.is_empty(),
        "the declarations file produced no rows"
    );
    assert!(
        permissions::NAMES.len() >= expected.len(),
        "the generated table has {} names but the declarations have {}",
        permissions::NAMES.len(),
        expected.len()
    );

    for (id, name) in expected {
        assert_eq!(
            permissions::NAMES[id as usize],
            name,
            "permid {id} is `{}` in the declarations but `{}` in the table",
            name,
            permissions::NAMES[id as usize]
        );
        assert_eq!(
            permissions::id(&name),
            Some(id),
            "`{name}` does not resolve"
        );
    }
}

/// The official-only names appended after the CSV still resolve.
#[test]
fn the_official_extras_resolve() {
    for name in [
        "b_serverquery_login_create",
        "b_serverquery_login_delete",
        "b_serverquery_login_list",
        "b_virtualserver_apikey_add",
        "b_virtualserver_apikey_manage",
        "b_channel_create_with_banner",
        "b_channel_modify_banner",
    ] {
        assert!(permissions::id(name).is_some(), "{name} does not resolve");
    }
}

/// The anchors the protocol notes give us.
///
/// `Messages.toml` records `b_serverinstance_help_view` as `permid=1` and
/// `permidgetbyname` as answering `permid=6` for `b_serverinstance_permission_list`.
/// Those two numbers are the only external evidence for the numbering, so they
/// are asserted directly rather than inferred from the CSV.
#[test]
fn the_documented_anchors_hold() {
    assert_eq!(permissions::id("b_serverinstance_help_view"), Some(1));
    assert_eq!(permissions::name(1), "b_serverinstance_help_view");
    assert_eq!(permissions::id("b_serverinstance_permission_list"), Some(6));
}

/// An unknown id is reported as such, not silently mapped to a real name.
#[test]
fn an_out_of_range_id_is_not_a_permission() {
    let past_the_end = permissions::NAMES.len() as u32;
    assert!(!permissions::is_known(past_the_end));
    assert_eq!(permissions::name(past_the_end), "unknown");
    assert_eq!(permissions::id("no_such_permission"), None);
}
