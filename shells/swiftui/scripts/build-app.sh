#!/usr/bin/env bash
# Builds LiteSpeak.app from the SwiftPM executable.
#
# SwiftPM produces a bare Mach-O. A desktop app needs a bundle so AppKit can
# find its Info.plist, and the SwiftUI process needs the core dylib inside the
# bundle instead of an absolute path into this checkout.
#
#   ./scripts/build-app.sh
#   open .build/LiteSpeak.app
#
# Run `./tools/build-macos.sh` from the repository root first; it produces the
# XCFramework this package links against.

set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$(cd ../.. && pwd)"
FRAMEWORK="$ROOT/swift/Vendor/litespeak.xcframework"

if [[ ! -d "$FRAMEWORK" ]]; then
    echo "missing $FRAMEWORK" >&2
    echo "run ./tools/build-macos.sh from the repository root first" >&2
    exit 1
fi

swift build -c release

BINARY=".build/release/LiteSpeakDesktop"
APP=".build/LiteSpeak.app"
DYLIB="$(find "$FRAMEWORK" -name liblitespeak.dylib -print -quit)"

if [[ ! -x "$BINARY" || -z "$DYLIB" ]]; then
    echo "build did not produce $BINARY or a dylib in $FRAMEWORK" >&2
    exit 1
fi

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Frameworks" "$APP/Contents/Resources"

cp "$BINARY" "$APP/Contents/MacOS/LiteSpeak"
cp "$DYLIB" "$APP/Contents/Frameworks/liblitespeak.dylib"
cp Support/Info.plist "$APP/Contents/Info.plist"

# The framework's install name is @rpath/liblitespeak.dylib. SwiftPM already
# adds a loader path for `swift run`; the bundle needs its own.
if ! otool -l "$APP/Contents/MacOS/LiteSpeak" | grep -q "@executable_path/../Frameworks"; then
    install_name_tool -add_rpath "@executable_path/../Frameworks" \
        "$APP/Contents/MacOS/LiteSpeak"
fi

codesign --force --sign - "$APP/Contents/Frameworks/liblitespeak.dylib"
codesign --force --sign - "$APP"

echo "built: $APP"
