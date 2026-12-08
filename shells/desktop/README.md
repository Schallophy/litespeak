# LiteSpeak desktop (GPUI)

The cross-platform desktop shell (macOS, Windows, Linux), built with GPUI on top
of the shared `litespeak-client`.

## Build

```sh
cd shells/desktop
cargo run
```

Artifacts go to `target/gpui-desktop` at the repository root (see
`.cargo/config.toml`) rather than a `target/` beside this crate, so the existing
`tools/prune-target.py` sees and clears them. Run that script from the
repository root when `target/` grows; it removes the incremental caches and
runs `cargo clean` once the tree passes `--max-gb`.
