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
SCRIPTS="$PWD/scripts"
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
# SwiftPM builds the resource bundle beside the executable, and `Bundle.module`
# looks for it in `Bundle.main.resourceURL` (Contents/Resources for a .app) or in
# `Bundle.main.bundleURL` (the .app itself) — *not* beside the executable. Putting
# it in Contents/MacOS made every pack icon crash the app with "unable to find
# bundle" the moment a session started; `swift run` looked fine because there the
# executable's own directory *is* `Bundle.main.bundleURL`.
# `.build/release` is a symlink into `.build/out/Products/Release`, and plain
# `find` does not descend into it — hence `-L`.
RESOURCES="$(find -L .build/release -maxdepth 1 -name '*.bundle' -print -quit)"

if [[ ! -x "$BINARY" || -z "$DYLIB" ]]; then
    echo "build did not produce $BINARY or a dylib in $FRAMEWORK" >&2
    exit 1
fi

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Frameworks" "$APP/Contents/Resources"

cp "$BINARY" "$APP/Contents/MacOS/LiteSpeak"
cp "$DYLIB" "$APP/Contents/Frameworks/liblitespeak.dylib"
cp Support/Info.plist "$APP/Contents/Info.plist"

# The window chrome comes from the app's own binary, and whether it is drawn
# in Liquid Glass depends on the SDK the binary was linked against. The
# deployment target and that SDK are two different things, so they are set
# apart here; `scripts/apply-design-sdk.sh` explains why.
MIN_OS="14.0"
"$SCRIPTS/apply-design-sdk.sh" "$APP/Contents/MacOS/LiteSpeak" "$MIN_OS" >/dev/null

if [[ -n "$RESOURCES" ]]; then
    cp -R "$RESOURCES" "$APP/Contents/Resources/"
else
    echo "no SwiftPM resource bundle found; the icon pack will be missing" >&2
    exit 1
fi

# The framework's install name is @rpath/liblitespeak.dylib. SwiftPM already
# adds a loader path for `swift run`; the bundle needs its own.
if ! otool -l "$APP/Contents/MacOS/LiteSpeak" | grep -q "@executable_path/../Frameworks"; then
    install_name_tool -add_rpath "@executable_path/../Frameworks" \
        "$APP/Contents/MacOS/LiteSpeak"
fi

# Sign inside out: a nested bundle with its own code directory cannot be signed
# as part of the app afterwards.
codesign --force --sign - "$APP/Contents/Frameworks/liblitespeak.dylib"
if [[ -n "$RESOURCES" ]]; then
    codesign --force --sign - "$APP/Contents/Resources/$(basename "$RESOURCES")"
fi
codesign --force --sign - "$APP"

echo "built: $APP"
