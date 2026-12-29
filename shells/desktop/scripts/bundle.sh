#!/usr/bin/env bash
# Build a minimal .app around the Cargo binary. macOS only uses the bundle's
# localisations for the menus it adds itself (window tiling, full screen,
# close, ...), so running the bare executable keeps those in English even on
# a Chinese system.
#
#   ./scripts/bundle.sh            # debug
#   ./scripts/bundle.sh release

set -euo pipefail

cd "$(dirname "$0")/.."
PROFILE="${1:-debug}"
ROOT="$(cd ../.. && pwd)"
BIN="${CARGO_TARGET_DIR:-$ROOT/target/gpui-desktop}/$PROFILE/LiteSpeak"
APP="${2:-.build/LiteSpeak.app}"
PLIST="$APP/Contents/Info.plist"
VERSION="$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml)"

if [[ -n "${SPARKLE_SDK:-}" ]]; then
    : "${LITESPEAK_UPDATE_PUBLIC_KEY:?Set the Sparkle public key}"
    : "${LITESPEAK_UPDATE_FEED:?Set the Sparkle HTTPS appcast URL}"
    [[ "$LITESPEAK_UPDATE_FEED" == https://* ]]
    [[ -d "$SPARKLE_SDK/Sparkle.framework" ]]
fi

if [[ ! -x "$BIN" ]]; then
    echo "missing $BIN; cargo build first" >&2
    exit 1
fi

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/zh-Hans.lproj" "$APP/Contents/Resources/en.lproj"

cp Info.plist "$APP/Contents/Info.plist"
plutil -replace CFBundleShortVersionString -string "$VERSION" "$PLIST"
cp "$ROOT/shells/icons/litespeak/LiteSpeak.icns" "$APP/Contents/Resources/LiteSpeak.icns"
cp "$BIN" "$APP/Contents/MacOS/LiteSpeak"
cp "$ROOT/shells/icons/teamspeak-dark/LICENSE-TEAMSPEAK-ICONS" "$APP/Contents/Resources/"
cp LICENSE-NNNOISELESS "$APP/Contents/Resources/"
printf '"CFBundleName" = "LiteSpeak";\n"NSMicrophoneUsageDescription" = "语音聊天需要使用麦克风。";\n' > "$APP/Contents/Resources/zh-Hans.lproj/InfoPlist.strings"
printf '"CFBundleName" = "LiteSpeak";\n"NSMicrophoneUsageDescription" = "Voice chat needs the microphone.";\n' > "$APP/Contents/Resources/en.lproj/InfoPlist.strings"

identity="${LITESPEAK_SIGN_IDENTITY:--}"
sign=(codesign --force --sign "$identity")
if [[ "$identity" != "-" ]]; then
    sign+=(--options runtime --timestamp)
fi

if [[ -n "${SPARKLE_SDK:-}" ]]; then
    plutil -insert SUFeedURL -string "$LITESPEAK_UPDATE_FEED" "$PLIST"
    plutil -insert SUPublicEDKey -string "$LITESPEAK_UPDATE_PUBLIC_KEY" "$PLIST"
    mkdir -p "$APP/Contents/Frameworks"
    framework="$APP/Contents/Frameworks/Sparkle.framework"
    ditto "$SPARKLE_SDK/Sparkle.framework" "$framework"
    cp "$SPARKLE_SDK/LICENSE" "$APP/Contents/Resources/LICENSE-Sparkle"

    current="$framework/Versions/Current"
    "${sign[@]}" "$current/Autoupdate"
    for service in "$current"/XPCServices/*.xpc; do
        [[ ! -d "$service" ]] || "${sign[@]}" "$service"
    done
    "${sign[@]}" "$current/Updater.app"
    "${sign[@]}" "$current"
fi

"${sign[@]}" "$APP"
codesign --verify --deep --strict "$APP"

echo "$APP"
