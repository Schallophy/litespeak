#!/usr/bin/env bash
# Stamps the macOS 26 SDK into a built binary, keeping its deployment target.
#
#   ./scripts/apply-design-sdk.sh <binary> [min-os]
#
# Why this exists: macOS draws the window chrome — the title bar, the traffic
# lights, the toolbar — from the app's own binary, and whether it uses Liquid
# Glass depends on the SDK the binary was **linked** against, not on the API it
# calls. Apple's own wording in `NSSavePanel.h` is "for applications that link
# on 26.0 and later". That is the `sdk` field of `LC_BUILD_VERSION`.
#
# SwiftPM fills that field from the package's deployment target, so a package
# targeting macOS 14 keeps the old design on a macOS 26 machine no matter what
# it calls. The linker takes the two fields separately, though:
#
#   -platform_version macos <min-os> <sdk>
#
# so the app can still run on the oldest macOS it supports and be linked
# against the newer SDK. Plain `swiftc` does this on its own; SwiftPM passes a
# target triple instead, and the linker follows the triple for both fields.
#
# `vtool` is Apple's own tool for the load command and sets them apart.
#
# The SDK version is read from the SDK on disk rather than written down, so
# this keeps working when the toolchain moves on.

set -euo pipefail

BINARY="${1:-}"
MIN_OS="${2:-14.0}"

if [[ -z "$BINARY" || ! -f "$BINARY" ]]; then
    echo "usage: $0 <binary> [min-os]" >&2
    exit 1
fi

DESIGN_SDK="$(xcrun --show-sdk-version 2>/dev/null || echo 26.0)"

# The linker records its own version in the load command; vtool drops it
# unless it is told, and a binary that lost it would look hand-edited.
LD_VERSION="$(vtool -show-build "$BINARY" | awk '/tool LD/{getline; print $2}')"

tmp="$(mktemp -t litespeak-design-sdk)"
trap 'rm -f "$tmp"' EXIT

if [[ -n "$LD_VERSION" ]]; then
    vtool -set-build-version macos "$MIN_OS" "$DESIGN_SDK" -tool ld "$LD_VERSION" \
        -output "$tmp" "$BINARY"
else
    vtool -set-build-version macos "$MIN_OS" "$DESIGN_SDK" -output "$tmp" "$BINARY"
fi

cat "$tmp" > "$BINARY"
rm -f "$tmp"
trap - EXIT

# `vtool` rewrites the binary, which invalidates the signature that was
# computed over the old bytes. An invalid signature is not a warning on
# macOS: the process is killed before it runs. So the binary is signed again
# here, and the bundle's own signing step comes later and does the same for
# the app.
codesign --force --sign - "$BINARY" 2>/dev/null || true

vtool -show-build "$BINARY" | sed 's/^/  /'
