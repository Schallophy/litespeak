#!/usr/bin/env python3
"""Drop build artifacts that have not been used recently.

Cargo never garbage-collects `target/`. Every edit to a crate changes the
metadata hash of the test binaries that link it, so an integration-test binary
is written under a new name on each run and the old one stays behind. After a
week of work that is tens of gigabytes of `.o` and executable files.

This keeps recent artifacts (so the next build is still incremental) and
removes only things last modified more than `--days` ago. Cargo rebuilds what
it actually needs; nothing here can produce a wrong binary.

Incremental caches are removed unconditionally: they are large, cheap to
regenerate, and never shared between builds.

Usage:
    tools/prune-target.py                 # older than 7 days
    tools/prune-target.py --days 2        # older than 2 days
    tools/prune-target.py --days 0        # same as `cargo clean` for target/
    tools/prune-target.py --dry-run
"""

from __future__ import annotations

import argparse
import os
import subprocess
import sys
import time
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
    """Do not pull files out from under a build.

    `pgrep` is available on macOS and Linux; on Windows the check is skipped
    and the caller is expected not to run it mid-build.
    """
    for process in ("cargo", "rustc"):
        try:
            if subprocess.run(
                ["pgrep", "-x", process],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            ).returncode == 0:
                return True
        except FileNotFoundError:
            # Windows: no pgrep. The developer and the scheduled job can simply
            # avoid running this during a build.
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
        "--days",
        type=float,
        default=7,
        help="delete files last modified more than this many days ago",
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
    removed = 0

    # Incremental caches are always safe to discard.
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

    # Everything else follows the age cutoff. `CACHEDIR.TAG` marks the tree for
    # backup tools; leave it even if it is old.
    for root, _dirs, files in os.walk(target):
        for name in files:
            if name == "CACHEDIR.TAG":
                continue
            path = Path(root) / name
            try:
                age = time.time() - os.lstat(path).st_mtime
                size = os.lstat(path).st_size
            except OSError:
                continue
            if age <= args.days * 86400:
                continue
            if not args.dry_run:
                try:
                    path.unlink()
                except OSError as error:
                    print(f"could not remove {path}: {error}", file=sys.stderr)
                    continue
            removed += size

    # Prune directories left empty. Keep the target root itself.
    if not args.dry_run:
        for root, dirs, files in os.walk(target, topdown=False):
            if Path(root) == target:
                continue
            if not dirs and not files:
                try:
                    os.rmdir(root)
                except OSError:
                    pass

    after = target_size(target) if not args.dry_run else before - removed
    print(
        f"{human_size(before)} -> {human_size(after)} "
        f"(removed {human_size(removed)} older than {args.days:g} day(s))"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
