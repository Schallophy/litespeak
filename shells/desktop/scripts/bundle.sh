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
BIN="$ROOT/target/gpui-desktop/$PROFILE/LiteSpeak"
APP=".build/LiteSpeak.app"

if [[ ! -x "$BIN" ]]; then
    echo "missing $BIN; cargo build first" >&2
    exit 1
fi

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/zh-Hans.lproj" "$APP/Contents/Resources/en.lproj"

cp Info.plist "$APP/Contents/Info.plist"
cp "$ROOT/shells/icons/litespeak/LiteSpeak.icns" "$APP/Contents/Resources/LiteSpeak.icns"
cp "$BIN" "$APP/Contents/MacOS/LiteSpeak"
cp "$ROOT/shells/icons/teamspeak-dark/LICENSE-TEAMSPEAK-ICONS" "$APP/Contents/Resources/"
printf '"CFBundleName" = "LiteSpeak";\n"NSMicrophoneUsageDescription" = "语音聊天需要使用麦克风。";\n' > "$APP/Contents/Resources/zh-Hans.lproj/InfoPlist.strings"
printf '"CFBundleName" = "LiteSpeak";\n"NSMicrophoneUsageDescription" = "Voice chat needs the microphone.";\n' > "$APP/Contents/Resources/en.lproj/InfoPlist.strings"

codesign --force --sign - "$APP" >/dev/null 2>&1 || true

echo "$APP"
