# LiteSpeak desktop (GPUI)

The cross-platform desktop shell (macOS, Windows, Linux), built with GPUI on top
of the shared `litespeak-client`.

## Build

GPUI's pre-release snapshots use unstable std APIs, so this workspace pins
`nightly-2026-12-07` in `rust-toolchain.toml`; the rest of the repository stays
on its stable toolchain. Cargo picks the nearest toolchain file automatically.

```sh
cd shells/desktop
cargo run
```

`gpui-pre` and `gpui-pre-platform` are pinned to the same exact patch
(`=0.3.16`). `gpui-kit` 0.13 pins that same snapshot; upgrade the three
together, because the pre-release API changes often.

The connection form uses GPUI Kit's styled `Input`; the rest of the window,
including the titlebar and sidebar splitter, is still drawn by this shell.

Artifacts go to `target/gpui-desktop` at the repository root (see
`.cargo/config.toml`) rather than a `target/` beside this crate, so the existing
`tools/prune-target.py` sees and clears them. Run that script from the
repository root when `target/` grows; it removes the incremental caches and
runs `cargo clean` once the tree passes `--max-gb`.

## macOS updates

In a packaged release, choose **LiteSpeak → Check for Updates…**. Sparkle
checks the signed update feed and offers to install and relaunch when a newer
build is available. Copy LiteSpeak to Applications before using the updater.
The 0.1.0 preview needs one manual upgrade to a release that includes Sparkle.

To package an Apple Silicon release, use the official Sparkle 2.11.0 SDK
and set `SPARKLE_SDK` to its absolute path. On the release Mac, create the
Sparkle signing key once with `"$SPARKLE_SDK/bin/generate_keys" --account
litespeak-desktop` and keep the same key for future releases. Set
`LITESPEAK_SIGN_IDENTITY` to the Developer ID Application identity and
`LITESPEAK_NOTARY_PROFILE` to the credentials profile for `xcrun notarytool`.

For each desktop release, update the Cargo package version, increase the
integer `CFBundleVersion` in `Info.plist`, and add the matching changelog
entry. Run `./scripts/package-update.sh` from the desktop directory. Upload
the ZIP from `.build/desktop-vX.Y.Z/` to the matching GitHub release, then
publish the generated `appcast.xml` unchanged at the root of the public
`desktop-updates` branch. The feed points at the release ZIP and must be
published after the ZIP is downloadable.
