#!/usr/bin/env python3
"""Regenerate `crates/server/src/permissions.rs` from the protocol declarations.

The permission table is not invented here: it is the same CSV the client uses to
turn a `permsid` into a `permid`. Copying it into Rust by hand would drift, so it
is generated and a test re-reads the CSV to catch the drift.

The `permid` is the row's 0-based position in the CSV. That is pinned by the
protocol notes in `Messages.toml`, which record `b_serverinstance_help_view` as
`permid=1` — its row index exactly.

Run from the repository root:

    python3 tools/gen-permissions.py
"""

import csv
import pathlib

ROOT = pathlib.Path(__file__).resolve().parent.parent
CSV = ROOT / "vendor/tsclientlib/utils/tsproto-structs/declarations/Permissions.csv"
OUT = ROOT / "crates/server/src/permissions.rs"

HEADER = '''//! The permission table, generated from the protocol declarations.
//!
//! **Generated — do not edit by hand.** `tools/gen-permissions.py` writes this
//! file from `vendor/tsclientlib/utils/tsproto-structs/declarations/Permissions.csv`,
//! which is the same table the client uses to turn a `permsid` into a `permid`.
//! `crates/server/tests/permissions_contract.rs` re-reads the CSV and fails if
//! the two drift.
//!
//! The id is the row's 0-based position in that file: `unknown` is 0,
//! `b_serverinstance_help_view` is 1, and so on. That is not an invention — the
//! protocol notes in `Messages.toml` pin `b_serverinstance_help_view` to
//! `permid=1`, which is exactly its row index.

/// Every permission name, indexed by its `permid`.
pub const NAMES: &[&str] = &[
'''

FOOTER = '''];

/// The `permid` for a name, if the name is known.
pub fn id(name: &str) -> Option<u32> {
    NAMES.iter().position(|n| *n == name).map(|i| i as u32)
}

/// The name for a `permid`, or `"unknown"` when it is out of range.
pub fn name(id: u32) -> &'static str {
    NAMES.get(id as usize).copied().unwrap_or("unknown")
}

/// `true` when `id` names a real permission.
pub fn is_known(id: u32) -> bool { (id as usize) < NAMES.len() }

/// The official 3.13.9 numeric id for this server's internal permission id.
///
/// Internal ids are the CSV row order; a real client and stock tools expect the
/// server's own numbering. Everything on the wire goes through this function.
pub fn wire_id(permid: u32) -> u32 {
    if let Some(id) = crate::official_ids::OFFICIAL_IDS
        .iter()
        .find(|(name, _)| *name == name_for_wire(permid))
        .map(|(_, id)| *id)
    {
        return id;
    }
    permid
}

fn name_for_wire(permid: u32) -> String {
    if permid >= crate::world::GRANT_POWER_BASE {
        let base = name(permid - crate::world::GRANT_POWER_BASE);
        if base == "unknown" {
            String::new()
        } else {
            format!("i_needed_modify_power_{base}")
        }
    } else {
        name(permid).to_string()
    }
}

/// Translate an official numeric id from a command back to the internal one.
///
/// A numeric id this server does not know is treated as an internal id only as a
/// last resort, so old clients that already sent CSV numbers keep working.
pub fn internal_id(permid: u32) -> Option<u32> {
    if let Some((name, _)) = crate::official_ids::OFFICIAL_IDS
        .iter()
        .find(|(_, id)| *id == permid)
    {
        if let Some(base) = name.strip_prefix("i_needed_modify_power_") {
            return crate::world::grant_power_key(base);
        }
        return id(name);
    }
    if (permid as usize) < NAMES.len() {
        return Some(permid);
    }
    None
}

/// One past the highest official id, for `notifypermissionlist`'s table size.
pub fn official_end() -> u32 {
    crate::official_ids::OFFICIAL_IDS
        .iter()
        .map(|(_, id)| *id)
        .max()
        .unwrap_or(0)
        + 1
}
'''


def main() -> None:
    with CSV.open(newline="") as f:
        rows = list(csv.reader(f))
    assert rows[0] == ["name", "doc"], rows[0]
    names = [r[0] for r in rows[1:]]

    # The official 3.13.9 permission list has a handful of base permissions the
    # client CSV does not (API keys, query-login management, channel banners).
    # They are appended after the CSV rows so the CSV ids never move.
    official = ROOT / "tools/official-permissionlist.csv"
    if official.exists():
        with official.open(newline="") as f:
            known = {row["permname"] for row in __import__("csv").DictReader(f)}
        extras = [
            name
            for name in known
            if name not in names and not name.startswith("i_needed_modify_power_")
        ]
        names.extend(sorted(extras))
        assert names[1] == "b_serverinstance_help_view", names[1]

    # The two anchors the protocol notes give us.
    assert names[0] == "unknown", names[0]
    assert names[1] == "b_serverinstance_help_view", names[1]

    body = "".join(f'    "{n}",\n' for n in names)
    OUT.write_text(HEADER + body + FOOTER)
    print(f"wrote {len(names)} permissions to {OUT.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
