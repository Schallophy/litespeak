# LiteSpeak desktop

A GPUI front end for the shared `litespeak-client`, linked directly as a Rust
crate. No C ABI and no dynamic library: the shell polls `Session::snapshot()`
on a 40 ms UI clock and drains the core's event queue for chat.

![connect screen](docs/connect.png)

![session view](docs/session.png)

## Run

GPUI needs a Metal-capable machine. This shell enables GPUI's
`runtime_shaders` feature, so a full Xcode installation is not required — the
Metal shaders are compiled at startup.

```bash
cd shells/desktop
cargo run --release
```

It opens on the connect screen. For a quick session against a local server:

```bash
cargo run -- 127.0.0.1:9987 your-name
```

The address/nickname arguments prefill the form and connect immediately. They
are a development convenience, not saved state.

## What works

| | |
|---|---|
| **Connect** | address + nickname, fresh identity per session |
| **Channels** | server channel tree, nesting, member counts, click to join |
| **Members** | the selected channel's members, away / mute / speaking state |
| **Chat** | channel messages in and out, Enter to send |
| **Voice controls** | mic and speaker mute commands, live talk strip |
| **Leave** | sends the core's goodbye before dropping the session |

Audio device I/O is deliberately out of scope for this first desktop shell:
the core exposes `audio_write` / `audio_read`, while the shell currently draws
and controls the session only. The Android AudioBridge is the reference for a
device implementation.

## Design

[DESIGN.md](DESIGN.md) is the direction: an operator console rather than a
dashboard, a brass signal colour used sparingly, Avenir Next for the interface
and Menlo for technical detail, three columns around a permanent talk strip.
The window has no system titlebar; the native traffic lights sit inline in the
top-left of the ink surface.

Screens are real GPUI frames captured with `screencapture -l <window-id>`.
