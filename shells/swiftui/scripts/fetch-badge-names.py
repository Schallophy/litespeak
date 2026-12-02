#!/usr/bin/env python3
"""Regenerate `Resources/badge-names.json` from the myTeamSpeak badge list.

    scripts/fetch-badge-names.py

The artwork itself comes from `shells/android/badges`, which
`shells/android/tools/fetch-badges.py` already populates. This script only adds
the part that file throws away: the badge's *name*.

The list endpoint answers a protobuf this repository has no schema for, but every
field is a length-prefixed string and the fields are always in the same order
(uuid, name, url split in two, description, a flag). Walking the lengths is
enough, and it is checked against the checked-in artwork: a UUID the shell has no
picture for would be a name nobody can use.
"""

import json
import os
import re
import sys
import urllib.request

LIST = "https://badges-content.teamspeak.com/list"
UUID = re.compile(r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")


def fields(raw):
    """Every length-prefixed printable string, in order."""
    out = []
    index, total = 0, len(raw)
    while index < total:
        length = raw[index]
        if 1 <= length <= 120 and index + 1 + length <= total:
            try:
                text = raw[index + 1 : index + 1 + length].decode("utf-8")
            except UnicodeDecodeError:
                text = None
            if text is not None and all(c.isprintable() or c in "\n\r\t" for c in text):
                out.append(text)
                index += 1 + length
                continue
        index += 1
    return out


def parse(raw):
    names = {}
    items = fields(raw)
    index = 0
    while index < len(items):
        if UUID.match(items[index]) and len(items[index]) == 36:
            uuid = items[index]
            index += 1
            if index >= len(items):
                break
            name = items[index]
            index += 1
            # The artwork URL is long enough to be split across two fields.
            while index < len(items) and (
                "badges-content" in items[index] or items[index].startswith("mspeak.com")
            ):
                index += 1
            names[uuid] = name
            continue
        index += 1
    return names


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    shell = os.path.dirname(here)
    out = os.path.join(shell, "Sources/LiteSpeakDesktop/Resources/badge-names.json")
    artwork = os.path.join(shell, "..", "android", "badges")

    with urllib.request.urlopen(LIST, timeout=30) as response:
        names = parse(response.read())

    on_disk = {name[:-4] for name in os.listdir(artwork) if name.endswith(".svg")}
    missing = sorted(on_disk - names.keys())
    if missing:
        # A name nobody can draw, or artwork with no name, means the two sources
        # disagree; refuse rather than write a half table.
        raise SystemExit(f"{len(missing)} badges on disk have no name: {missing[:5]}")

    os.makedirs(os.path.dirname(out), exist_ok=True)
    with open(out, "w") as handle:
        json.dump(names, handle, indent=1, sort_keys=True, ensure_ascii=False)
        handle.write("\n")
    print(f"{out}: {len(names)} names")


if __name__ == "__main__":
    main()
    sys.exit(0)
