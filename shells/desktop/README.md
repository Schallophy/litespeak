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
(`=0.3.16`). Upgrade both together; the pre-release API changes often.

Artifacts go to `target/gpui-desktop` at the repository root (see
`.cargo/config.toml`) rather than a `target/` beside this crate, so the existing
`tools/prune-target.py` sees and clears them. Run that script from the
repository root when `target/` grows; it removes the incremental caches and
runs `cargo clean` once the tree passes `--max-gb`.
