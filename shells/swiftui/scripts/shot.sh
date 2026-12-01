#!/usr/bin/env bash
# Builds the app, opens it, and captures the screen into the home directory.
#
#   ./scripts/shot.sh
#
# The capture lands in the home directory rather than /tmp because /tmp is
# per-session on macOS: a file written by a process in the GUI session is not
# readable by a process in an agent's session, and the home directory is
# shared by both.
#
# Run it from a terminal in the GUI session — a terminal app, not an agent's
# shell. The agent's shell has no window-server connection, so it cannot
# capture a screen even with the permission granted.

set -euo pipefail

cd "$(dirname "$0")/.."

OUT="$HOME/litespeak_shot.png"
LOG="$HOME/litespeak_shot.log"

./scripts/build-app.sh > "$LOG" 2>&1
open .build/LiteSpeak.app
sleep 8

if /usr/sbin/screencapture -x -o "$OUT" >> "$LOG" 2>&1; then
    echo "wrote $OUT"
else
    echo "the capture failed; see $LOG" >&2
    tail -5 "$LOG" >&2
    exit 1
fi
