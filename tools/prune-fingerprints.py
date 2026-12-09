#!/usr/bin/env python3
"""Delete stale per-unit build directories under `target/`.

Cargo 1.100 puts every compilation unit's output — the `.rlib`, each test
executable and all its `.rcgu.o` files — in
`target/<profile>/build/<crate>/<hash>/out/`. The hash changes whenever the
unit's build changes: a different `RUSTFLAGS`, a different feature set, clippy
instead of rustc, or a dependency whose own fingerprint moved. A new hash means
a new directory, and Cargo never removes the old one. On this repository that
reached thousands of directories and several gigabytes.

The one thing this script must not do is delete a copy Cargo still needs, so it
does not try to decide which configuration is "current". It keeps the newest
few copies of each unit and deletes the rest. The default is two: the build in
use and the one before it. Deleting a directory Cargo wanted only costs one
recompile of that unit, which the next build pays once; deleting nothing costs
the disk. Two is the balance.

Run from the repository root:

    tools/prune-fingerprints.py                # show what would go
    tools/prune-fingerprints.py --apply        # delete it
    tools/prune-fingerprints.py --keep 1       # keep only the newest copy
    tools/prune-fingerprints.py --min-age 7d   # only copies untouched that long
"""

import os
import shutil
import sys
import time

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "target")


def unit_of(fingerprint_dir: str):
    """The compilation unit a hash directory holds, e.g. `lib-aes`."""
    for name in sorted(os.listdir(fingerprint_dir)):
        if name == "invoked.timestamp" or name.endswith(".json"):
            continue
        return name
    return None


def directory_size(path: str) -> int:
    total = 0
    for dirpath, _, files in os.walk(path):
        for name in files:
            try:
                total += os.path.getsize(os.path.join(dirpath, name))
            except OSError:
                pass
    return total


def parse_age(text: str) -> float:
    """`7d`, `12h`, `30m` as seconds."""
    unit = text[-1]
    value = float(text[:-1])
    return value * {"d": 86400, "h": 3600, "m": 60}[unit]


def main() -> int:
    apply = "--apply" in sys.argv
    keep_count = 2
    min_age = 0.0
    args = sys.argv[1:]
    for i, arg in enumerate(args):
        if arg == "--keep" and i + 1 < len(args):
            keep_count = int(args[i + 1])
        elif arg == "--min-age" and i + 1 < len(args):
            min_age = parse_age(args[i + 1])

    if not os.path.isdir(ROOT):
        print(f"no target directory at {ROOT}", file=sys.stderr)
        return 1

    # Profiles sit at `target/<profile>` or, when a build sets its own
    # `target-dir`, at `target/<name>/<profile>` — `target/gpui-desktop/debug`
    # is the desktop shell's.
    build_dirs = []
    for dirpath, dirnames, _ in os.walk(ROOT):
        if os.path.basename(dirpath) == "build":
            build_dirs.append(dirpath)
            dirnames[:] = []
        else:
            dirnames[:] = [d for d in dirnames if d not in ("fingerprint", "out", "incremental")]

    now = time.time()
    by_unit = {}
    for build in sorted(build_dirs):
        profile = os.path.relpath(os.path.dirname(build), ROOT)
        for crate in sorted(os.listdir(build)):
            crate_dir = os.path.join(build, crate)
            if not os.path.isdir(crate_dir):
                continue
            for hash_dir in sorted(os.listdir(crate_dir)):
                path = os.path.join(crate_dir, hash_dir)
                fingerprint = os.path.join(path, "fingerprint")
                if not os.path.isdir(fingerprint):
                    continue
                unit = unit_of(fingerprint)
                if unit is None:
                    continue
                key = (profile, crate, unit)
                by_unit.setdefault(key, []).append(
                    (os.path.getmtime(fingerprint), path)
                )

    stale = []
    for copies in by_unit.values():
        copies.sort(reverse=True)
        for mtime, path in copies[keep_count:]:
            if min_age and now - mtime < min_age:
                continue
            stale.append(path)

    freed = sum(directory_size(path) for path in stale)
    verb = "deleting" if apply else "would delete"
    print(
        f"{len(by_unit)} units, keeping {keep_count} newest copy/copies each; "
        f"{len(stale)} directories, {verb} {freed / 1e6:.0f} MB"
    )
    if apply:
        for path in stale:
            shutil.rmtree(path, ignore_errors=True)
        print("done")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
