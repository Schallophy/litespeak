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
'''


def main() -> None:
    with CSV.open(newline="") as f:
        rows = list(csv.reader(f))
    assert rows[0] == ["name", "doc"], rows[0]
    names = [r[0] for r in rows[1:]]

    # The two anchors the protocol notes give us.
    assert names[0] == "unknown", names[0]
    assert names[1] == "b_serverinstance_help_view", names[1]

    body = "".join(f'    "{n}",\n' for n in names)
    OUT.write_text(HEADER + body + FOOTER)
    print(f"wrote {len(names)} permissions to {OUT.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
