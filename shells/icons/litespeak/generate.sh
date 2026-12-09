#!/usr/bin/env sh
# Regenerate the raster icons from the SVG masters.
#
# `resvg` is the renderer: Quick Look (`qlmanage`) flattens transparent areas
# onto white, which turns the macOS grid margin and the Android adaptive
# foreground into opaque white squares. Install it once with:
#
#   cargo install resvg --locked
#
# Usage:
#   shells/icons/litespeak/generate.sh
set -eu
cd "$(dirname "$0")/../../.."

command -v resvg >/dev/null 2>&1 || {
    echo "resvg is required: cargo install resvg --locked" >&2
    exit 1
}

SVG=shells/icons/litespeak/litespeak.svg
MACOS=shells/icons/litespeak/litespeak-macos.svg
GLYPH=shells/icons/litespeak/litespeak-glyph.svg
ANDROID=shells/android/app/src/main/res

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

render() { # <svg> <size> <output>
    resvg -w "$2" -h "$2" "$1" "$3"
}

# macOS: Apple's 1024 grid, plate at 824 with transparent margins.
iconset="$tmp/LiteSpeak.iconset"
mkdir -p "$iconset"
render "$MACOS" 16   "$iconset/icon_16x16.png"
render "$MACOS" 32   "$iconset/icon_16x16@2x.png"
cp "$iconset/icon_16x16@2x.png" "$iconset/icon_32x32.png"
render "$MACOS" 64   "$iconset/icon_32x32@2x.png"
render "$MACOS" 128  "$iconset/icon_128x128.png"
render "$MACOS" 256  "$iconset/icon_128x128@2x.png"
cp "$iconset/icon_128x128@2x.png" "$iconset/icon_256x256.png"
render "$MACOS" 512  "$iconset/icon_256x256@2x.png"
cp "$iconset/icon_256x256@2x.png" "$iconset/icon_512x512.png"
render "$MACOS" 1024 "$iconset/icon_512x512@2x.png"
iconutil -c icns "$iconset" -o shells/icons/litespeak/LiteSpeak.icns
cp "$iconset/icon_512x512@2x.png" shells/icons/litespeak/litespeak-1024.png

# Android legacy launcher icons: the plate and its border stay, because these
# launchers draw the PNG as-is.
for pair in mdpi:48 hdpi:72 xhdpi:96 xxhdpi:144 xxxhdpi:192; do
    density=${pair%%:*}
    size=${pair##*:}
    mkdir -p "$ANDROID/mipmap-$density"
    render "$SVG" "$size" "$ANDROID/mipmap-$density/ic_launcher.png"
done

# Android adaptive foreground: glyph only, transparent. The white background
# and the shape mask are supplied by the launcher.
for pair in mdpi:108 hdpi:162 xhdpi:216 xxhdpi:324 xxxhdpi:432; do
    density=${pair%%:*}
    size=${pair##*:}
    render "$GLYPH" "$size" "$ANDROID/mipmap-$density/ic_launcher_foreground.png"
done

echo "wrote LiteSpeak.icns, litespeak-1024.png and the Android mipmaps"
