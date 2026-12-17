#!/usr/bin/env bash
# Build the Apple Silicon desktop release and its signed Sparkle appcast.
# Run from a release Mac with a Developer ID identity and a notarytool profile.
set -euo pipefail
cd "$(dirname "$0")/.."

: "${SPARKLE_SDK:?Set the absolute path to the extracted Sparkle 2.11.0 SDK}"
: "${LITESPEAK_SIGN_IDENTITY:?Set the Developer ID Application identity}"
: "${LITESPEAK_NOTARY_PROFILE:?Set the notarytool keychain profile}"

if [[ "$(uname -m)" != arm64 || "$LITESPEAK_SIGN_IDENTITY" != "Developer ID Application:"* ]]; then
    echo "Use an Apple Silicon Mac and a Developer ID Application identity." >&2
    exit 1
fi
version="$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml)"
tag="desktop-v$version"
if ! rg -q "^## ${tag//./\\.} — [0-9]{4}-[0-9]{2}-[0-9]{2}$" CHANGELOG.md; then
    echo "Add a dated changelog entry for $tag before packaging." >&2
    exit 1
fi

export LITESPEAK_UPDATE_PUBLIC_KEY
key_account="litespeak-desktop"
LITESPEAK_UPDATE_PUBLIC_KEY="$("$SPARKLE_SDK/bin/generate_keys" --account "$key_account" -p)"
[[ "$LITESPEAK_UPDATE_PUBLIC_KEY" =~ ^[A-Za-z0-9+/]{43}=$ ]]
export LITESPEAK_UPDATE_FEED="https://raw.githubusercontent.com/Schallophy/litespeak/desktop-updates/appcast.xml"
download_prefix="https://github.com/Schallophy/litespeak/releases/download/$tag/"
output=".build/$tag"
[[ ! -e "$output" ]]
mkdir -p .build
stage="$(mktemp -d .build/package-update.XXXXXXXX)"
trap 'rm -rf "$stage"' EXIT
archive="$stage/LiteSpeak-$version-macos-arm64.zip"

cargo build --release --locked --bin LiteSpeak
app="$stage/LiteSpeak.app"
./scripts/bundle.sh release "$app"
[[ "$(lipo -archs "$app/Contents/MacOS/LiteSpeak")" == arm64 ]]
ditto -c -k --sequesterRsrc --keepParent "$app" "$archive"
xcrun notarytool submit "$archive" --keychain-profile "$LITESPEAK_NOTARY_PROFILE" --wait
xcrun stapler staple "$app"
xcrun stapler validate "$app"
rm "$archive"
ditto -c -k --sequesterRsrc --keepParent "$app" "$archive"
rm -rf "$app"

"$SPARKLE_SDK/bin/generate_appcast" --account "$key_account" --maximum-deltas 0 \
    --download-url-prefix "$download_prefix" "$stage"
[[ -s "$stage/appcast.xml" ]]
mv "$stage" "$output"
echo "Release archive and signed appcast: $output"
