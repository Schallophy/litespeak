#!/usr/bin/env bash
# Open the desktop shell on a synthetic "connected" server.
#
# No network, no credentials: the window is filled with a demo snapshot —
# channels, members, a chat history and a connection log — so the connected
# layout can be looked at or shown to someone without standing up a server.
#
#   ./scripts/demo.sh
#
# `-n` starts a second instance rather than activating the one already open,
# because the flag is read once at launch.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build
"./scripts/bundle.sh" debug >/dev/null

open -n .build/LiteSpeak.app --args --demo
