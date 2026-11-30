#!/usr/bin/env bash
# Copies the icon-pack SVGs this shell draws out of the Android shell's icon pack.
#
#   ./scripts/import-icons.sh
#
# The pack (`shells/android/iconpack/dark.ts3_iconpack`) is the single source of
# truth: the Android shell converts it to VectorDrawables at build time, and this
# shell copies the handful of files it uses into its resource bundle. Copying
# rather than referencing keeps the SwiftPM package self-contained, and this
# script is what keeps the copies honest — rerun it instead of hand-editing.
#
# The files are the published release artifact, unmodified:
#   randomhost/teamspeak-dark v1.0.1, BSD-3-Clause, see Resources/LICENSE-TEAMSPEAK-ICONS

set -euo pipefail

cd "$(dirname "$0")/.."

PACK="../android/iconpack/dark.ts3_iconpack"
OUT="Sources/LiteSpeakDesktop/Resources/Icons"

if [[ ! -f "$PACK" ]]; then
    echo "missing $PACK" >&2
    echo "the pack lives in shells/android/iconpack; this script does not download it" >&2
    exit 1
fi

# Everything the shell draws. Adding an icon here is the whole change: the Swift
# side looks it up by the same name.
ICONS=(
    player_on
    player_off
    player_commander_on
    player_commander_off
    away
    input_muted
    output_muted
    hardware_input_muted
    hardware_output_muted
    capture
    volume
    group_100
    group_200
    group_300
    group_500
    group_600
)

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

unzip -q "$PACK" 'gfx/dark/*.svg' -d "$work"

rm -rf "$OUT"
mkdir -p "$OUT"

for name in "${ICONS[@]}"; do
    src="$work/gfx/dark/$name.svg"
    if [[ ! -f "$src" ]]; then
        echo "the pack has no $name.svg" >&2
        exit 1
    fi
    cp "$src" "$OUT/$name.svg"
done

cp ../android/app/src/main/assets/licenses/LICENSE-TEAMSPEAK-ICONS \
    Sources/LiteSpeakDesktop/Resources/LICENSE-TEAMSPEAK-ICONS

echo "imported ${#ICONS[@]} icons into $OUT"
