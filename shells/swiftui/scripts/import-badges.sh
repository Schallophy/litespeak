#!/usr/bin/env bash
# Copies the myTeamSpeak badge artwork and its names into this shell.
#
#   ./scripts/import-badges.sh
#
# The artwork is the same set the Android shell ships (`shells/android/badges`),
# fetched from the myTeamSpeak CDN by `shells/android/tools/fetch-badges.py` and
# checked in so a client can draw a member's badges offline. The names come from
# the same list endpoint; the Android shell only needs the UUID (the resource
# name is the UUID), but a details pane prints the badge's name next to it, and
# that is not in any protocol message.
#
# Copying rather than referencing keeps the SwiftPM package self-contained; this
# script is what keeps the copies honest.

set -euo pipefail

cd "$(dirname "$0")/.."

SRC="../android/badges"
OUT="Sources/LiteSpeakDesktop/Resources/Badges"
NAMES="Sources/LiteSpeakDesktop/Resources/badge-names.json"

if [[ ! -d "$SRC" ]]; then
    echo "missing $SRC" >&2
    echo "the badges live in shells/android/badges; this script does not download them" >&2
    exit 1
fi

rm -rf "$OUT"
mkdir -p "$OUT"

# The three badges VectorDrawable cannot express are committed as PNGs in
# `raster/`; AppKit reads SVG directly, but they are copied anyway so the set is
# complete whatever a future renderer supports.
count=0
for file in "$SRC"/*.svg "$SRC"/raster/*.png; do
    [[ -e "$file" ]] || continue
    cp "$file" "$OUT/"
    count=$((count + 1))
done

if [[ ! -f "$NAMES" ]]; then
    echo "missing $NAMES" >&2
    echo "it is checked in next to this script; regenerate it with scripts/fetch-badge-names.py" >&2
    exit 1
fi

echo "imported $count badge files into $OUT"
