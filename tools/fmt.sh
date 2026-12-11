#!/usr/bin/env sh
# Format every workspace crate with the repository's default rustfmt style.
#
# The protocol crates under `crates/protocol` were imported from upstream
# tsclientlib with upstream's own `.rustfmt.toml` (hard tabs and nightly-only
# options). They are first-party now, so that configuration is gone and they
# are formatted like the rest of the tree. The package list stays explicit so a
# new crate is added here deliberately rather than silently pulled in by
# `cargo fmt --all`.
set -eu
cd "$(dirname "$0")/.."
set -- \
    -p litespeak-client \
    -p litespeak-server \
    -p litespeak-cli \
    -p litespeak-music-bot \
    -p litespeak \
    -p litespeak-jni \
    -p litespeak-account-demo \
    -p litespeak-web-demo \
    -p xtask \
    -p tsproto \
    -p ts-bookkeeping \
    -p tsproto-packets \
    -p tsproto-structs \
    -p tsproto-types \
    "$@"
cargo fmt "$@"
