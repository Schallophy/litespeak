#!/usr/bin/env python3
"""List every permission and whether the server consults it.

This is the audit that started the permission work: 249 rows in
`Permissions.csv`, 27 consulted. Run it to see the current split and the
permissions that are still never checked.

    python3 tools/permission-audit.py

A permission is "consulted" when `crates/server/src/*.rs` (other than the
generated table and the constants module) names it through `known::X()` or
`id("X")`. That is the same shape a check has, so a permission that is stored and
reported but never read shows up as missing — which is the point.
"""

import csv
import glob
import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CSV = os.path.join(
    ROOT, "vendor/tsclientlib/utils/tsproto-structs/declarations/Permissions.csv"
)
SRC = os.path.join(ROOT, "crates/server/src")


def main() -> int:
    with open(CSV, newline="") as handle:
        rows = list(csv.reader(handle))[1:]
    names = [row[0] for row in rows if row and row[0]]

    consulted = set()
    for path in glob.glob(os.path.join(SRC, "*.rs")):
        base = os.path.basename(path)
        if base in ("perm.rs", "permissions.rs"):
            continue
        text = open(path).read()
        consulted |= set(re.findall(r"known::([a-z_0-9]+)\(\)", text))
        consulted |= set(re.findall(r'id\("([a-z_0-9]+)"\)', text))

    checked = [n for n in names if n in consulted and n != "unknown"]
    missing = sorted(n for n in names if n not in consulted and n != "unknown")

    print(f"permissions:        {len(names)}")
    print(f"consulted:          {len(checked)}")
    print(f"never consulted:    {len(missing)}")
    print()
    for name in missing:
        print(name)
    return 0


if __name__ == "__main__":
    sys.exit(main())
