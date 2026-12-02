#!/usr/bin/env bash
# Runs the shell the way the shipped app runs it.
#
#   ./scripts/run.sh [arguments for the app]
#
# The difference from `swift run` is one stamp on the binary: the window chrome
# is drawn by the system from the app's own binary, and whether it uses Liquid
# Glass depends on the SDK the binary was linked against rather than on the
# deployment target. `swift run` builds the binary without that stamp, so the
# window comes up in the old design even on a machine that has the new one.
#
# `scripts/apply-design-sdk.sh` explains the mechanism.

set -euo pipefail

cd "$(dirname "$0")/.."
SCRIPTS="$PWD/scripts"

swift build
BINARY="$(swift build --show-bin-path)/LiteSpeakDesktop"

# The stamp is applied to the binary SwiftPM just built, so the next build
# starts from the linker again and this stays correct when the toolchain moves.
"$SCRIPTS/apply-design-sdk.sh" "$BINARY" >/dev/null

exec "$BINARY" "$@"
