#!/usr/bin/env python3
"""Generate `crates/server/src/official_ids.rs` from a live permission list.

The input is `permid,permname` rows captured from a 3.13.9 server's
`permissionlist` command (`tools/official-permissionlist.csv`). The generated
table is what the wire uses; internal storage keeps the client CSV order.
"""

import csv
import os

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SOURCE = os.path.join(ROOT, "tools", "official-permissionlist.csv")
TARGET = os.path.join(ROOT, "crates", "server", "src", "official_ids.rs")

rows = []
with open(SOURCE, newline="") as handle:
    for row in csv.DictReader(handle):
        rows.append((row["permname"], int(row["permid"])))
rows.sort(key=lambda pair: pair[1])

with open(TARGET, "w") as handle:
    handle.write(
        "//! Numeric permission ids as the official 3.13.9 server reports them.\n"
        "//!\n"
        "//! Generated from `tools/official-permissionlist.csv` by\n"
        "//! `tools/gen-official-ids.py`. The server's internal table\n"
        "//! (`permissions::NAMES`) is the client CSV order; these ids are used on\n"
        "//! the wire so a real client and a stock tool see the numbering they\n"
        "//! expect.\n\n"
        "/// `(permname, permid)` in official order.\n"
        "pub const OFFICIAL_IDS: &[(&str, u32)] = &[\n"
    )
    for name, permid in rows:
        handle.write(f'    ("{name}", {permid}),\n')
    handle.write("];\n")
print(f"wrote {TARGET} with {len(rows)} entries")
