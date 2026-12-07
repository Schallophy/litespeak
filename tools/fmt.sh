#!/usr/bin/env sh
# Format the product crates only.
#
# `cargo fmt --all` reaches through path dependencies into the protocol fork
# (`crates/protocol`), which keeps upstream's `.rustfmt.toml`: hard tabs,
# compressed expressions and nightly-only options. Reformatting it would turn
# every future upstream comparison into a conflict in every file, so it is
# intentionally left alone here. The folded client session now lives in
# `crates/client/src/session/` and is formatted with this crate's style.
#
# The package list has to be explicit because a plain `cargo fmt` formats every
# workspace member, including the protocol fork.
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
    "$@"
cargo fmt "$@"
