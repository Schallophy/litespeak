#!/usr/bin/env sh
# Format this workspace's members only.
#
# `cargo fmt --all` would reach through path dependencies into
# `vendor/tsclientlib`, which is upstream's own workspace with upstream's
# formatting (hard tabs, compressed expressions). Reformatting it would turn
# every future re-vendor into a conflict in every file. `cargo fmt` without
# `--all` stays inside this workspace, and new members are picked up
# automatically — the old `-p` allowlist missed `litespeak-server` and
# `litespeak-music-bot`.
set -eu
cd "$(dirname "$0")/.."
cargo fmt "$@"
