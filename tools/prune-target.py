#!/usr/bin/env python3
"""Keep `target/` from growing without bound.

Two different things make the tree grow, and two scripts deal with them.

*One copy per build configuration.* Cargo 1.100 keeps each compilation unit's
output — the `.rlib`, every test executable and all its `.rcgu.o` files — in
`target/<profile>/build/<crate>/<hash>/out/`, and a new hash means a new
directory that Cargo never removes. `tools/prune-fingerprints.py` collects
those; run it first, and run it often. It keeps the copies still in use, so the
next build still hits the cache.

*The caches.* The `incremental` directories hold the per-crate state that makes
the next build fast. They are cheap to regenerate and never shared between
builds, so dropping them is always safe; it costs one slow build. They do not
grow without bound on their own, but they hold whatever was left behind by an
older layout, and they are a large part of the tree.

*When the tree is too big.* When `target/` is above `--max-gb`, run `cargo
clean` — the one operation that discards artifacts and fingerprints together,
so the tree stays consistent. Deleting arbitrary old files is *not* safe:
Cargo's fingerprints do not always notice that a build script's output
disappeared, and the next build then fails on a missing generated file.

Usage:
    tools/prune-target.py                 # clean only if above 20 GiB
    tools/prune-target.py --max-gb 15
    tools/prune-target.py --clean         # always `cargo clean`
    tools/prune-target.py --dry-run
"""

from __future__ import annotations

import argparse
import os
import subprocess
import sys
from pathlib import Path


def human_size(size: int) -> str:
    for unit, scale in (("GiB", 1 << 30), ("MiB", 1 << 20), ("KiB", 1 << 10)):
        if size >= scale:
            return f"{size / scale:.1f} {unit}"
    return f"{size} B"


def target_size(target: Path) -> int:
    total = 0
    for root, _dirs, files in os.walk(target):
        for name in files:
            try:
                total += os.lstat(os.path.join(root, name)).st_size
            except OSError:
                pass
    return total


def cargo_is_running() -> bool:
    """Do not pull files out from under a build."""
    for process in ("cargo", "rustc"):
        try:
            if subprocess.run(
                ["pgrep", "-x", process],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            ).returncode == 0:
                return True
        except FileNotFoundError:
            # Windows has no pgrep. The developer and the scheduled job can
            # simply avoid running this during a build.
            return False
    return False


def remove(path: Path) -> None:
    try:
        if path.is_dir() and not path.is_symlink():
            for root, dirs, files in os.walk(path, topdown=False):
                for name in files:
                    os.unlink(os.path.join(root, name))
                for name in dirs:
                    os.rmdir(os.path.join(root, name))
            os.rmdir(path)
        else:
            path.unlink()
    except FileNotFoundError:
        pass


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", default="target", help="target directory")
    parser.add_argument(
        "--max-gb",
        type=float,
        default=20,
        help="run `cargo clean` when the tree is larger than this",
    )
    parser.add_argument(
        "--clean", action="store_true", help="run `cargo clean` unconditionally"
    )
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()

    repo = Path(__file__).resolve().parent.parent
    target = (repo / args.target).resolve()
    if not target.is_dir():
        print(f"no {target}; nothing to do")
        return 0

    if cargo_is_running():
        print("cargo or rustc is running; skipping")
        return 0

    before = target_size(target)
    limit = int(args.max_gb * (1 << 30))

    if args.clean or before > limit:
        print(
            f"{human_size(before)} is over {args.max_gb:g} GiB; cargo clean"
            if not args.clean
            else "cargo clean requested"
        )
        if not args.dry_run:
            subprocess.run(
                ["cargo", "clean", "--target-dir", str(target)], cwd=repo, check=True
            )
        after = 0
    else:
        # Incremental caches are always safe to discard.
        removed = 0
        for root, dirs, _files in os.walk(target):
            for name in list(dirs):
                if name == "incremental":
                    path = Path(root) / name
                    size = target_size(path)
                    if not args.dry_run:
                        remove(path)
                    print(f"incremental  {human_size(size):>10}  {path}")
                    removed += size
                    dirs.remove(name)
        after = target_size(target) if not args.dry_run else before - removed

    print(f"{human_size(before)} -> {human_size(after)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
