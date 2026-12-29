#!/usr/bin/env bash
# Package a release binary built with cargo build --release --locked.
set -euo pipefail

output="${1:?Pass an output directory}"
mkdir -p "$output"
output="$(cd "$output" && pwd)"
cd "$(dirname "$0")/.."
version="$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml)"
dmg="$output/LiteSpeak-$version-macos-arm64.dmg"
temp="$(mktemp -d)"
stage="$temp/stage"
mount="$temp/mount"
mkdir -p "$stage" "$mount"
mounted=false

cleanup() {
    if "$mounted"; then
        hdiutil detach "$mount" >/dev/null || return
    fi
    rm -rf "$temp"
}
trap cleanup EXIT

bash scripts/bundle.sh release "$stage/LiteSpeak.app"
ln -s /Applications "$stage/Applications"
hdiutil create -quiet -format UDZO -fs HFS+ -volname "LiteSpeak $version" \
    -srcfolder "$stage" "$temp/LiteSpeak.dmg"
hdiutil verify "$temp/LiteSpeak.dmg"
hdiutil attach -quiet -readonly -nobrowse -mountpoint "$mount" "$temp/LiteSpeak.dmg"
mounted=true

app="$mount/LiteSpeak.app"
test "$(readlink "$mount/Applications")" = /Applications
test "$(plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist")" = "$version"
test "$(lipo -archs "$app/Contents/MacOS/LiteSpeak")" = arm64
codesign --verify --deep --strict "$app"

hdiutil detach "$mount" >/dev/null
mounted=false
mv "$temp/LiteSpeak.dmg" "$dmg"
echo "$dmg"
