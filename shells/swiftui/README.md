# LiteSpeak for macOS

A native SwiftUI client for TeamSpeak 3, built on the shared core.

It uses the Swift package in `swift/`, which wraps the C ABI in the prebuilt
`litespeak.xcframework`. No Rust is linked into this target and there is no
`.xcodeproj`: it is a SwiftPM executable, and `scripts/build-app.sh` wraps it in
a `.app`.

## Build

The XCFramework is a build artifact. Produce it once from the repository root:

```sh
./tools/build-macos.sh
```

Then run from SwiftPM, or build a bundle:

```sh
cd shells/swiftui
swift run
./scripts/build-app.sh && open .build/LiteSpeak.app
```

Pass an address and a nickname to connect immediately — a development
convenience, not saved state:

```sh
swift run LiteSpeakDesktop 127.0.0.1:9987 your-name
```

## What works

| | |
|---|---|
| **Connect** | server and nickname, remembered between launches; recent servers in a menu on the address field |
| **Channels** | the server's channel tree in its own order, nesting, member counts, double-click to join |
| **Passwords** | a locked channel asks for its password instead of failing quietly |
| **Members** | who is in the selected channel, speaking / muted / away state, away messages |
| **Chat** | channel messages in and out, day separators, pokes marked, text selection |
| **Voice controls** | microphone and speaker mute, mic gain, all as commands on the core |
| **Connection info** | round trip, packet loss, server version, client ids, unhandled event kinds |
| **Leave** | sends the core's goodbye before dropping the session |

Audio device I/O is out of scope: the core exposes `audio_write` / `audio_read`
and each platform brings its own capture, echo cancellation and routing. This
shell draws and controls the session. The Android `AudioBridge` is the reference
implementation.

## Design

macOS first. The window is a `NavigationSplitView` with a sidebar, a chat detail
and an inspector, so it collapses, resizes and takes keyboard focus the way every
other Mac app does. No custom chrome, no fake titlebar: the traffic lights, the
toolbar, the search field and the sidebar are the system's own controls.

- **Semantic colours only.** Light and dark mode both work because nothing is
  hard-coded except one accent: a muted amber that reads as a voice client and
  resolves per appearance. Selection, the speaking ring and the send button use
  it; everything else is `.primary`, `.secondary` and the system materials.
- **State is a dot, not a word.** A member's status is a small coloured dot with
  an accessibility label. It is the same at a glance as a word and does not make
  the list jitter when someone speaks.
- **Chat reads like Messages.** Own lines sit right in an accent-tinted bubble,
  other people's sit left with an avatar and a name. Pokes get an orange border
  instead of a separate panel.
- **Nothing is drawn that the core does not report.** `inputMuted` is the mute
  button and `inputHardwareEnabled` is the client's own capture switch; both are
  shown, because a client that disabled its microphone sends no audio while
  `inputMuted` stays false.

Errors and confirmations appear as a floating banner over the window, never as a
row inserted into the layout, so a failed command does not push the member list
down.

## Layout

```
┌───────────────┬──────────────────────────────────┬───────────────────┐
│ sidebar       │  # general                       │ In this channel   │
│  search       │  topic                           │  ● MUTECZ         │
│  ▸ general 3  │  ─────────────────────────────   │  ● Schallophy     │
│  ▸ ops     1  │  chat, grouped by day            │  ● Aurelia        │
│    ▸ raid     │                                  │                   │
│  ▸ music      │                                  │ Channel           │
│  ▸ afk        │  ─────────────────────────────   │  name, topic      │
│               │  message                    ↑    │ Your groups       │
├───────────────┴──────────────────────────────────┴───────────────────┤
│ ● Schallophy · general                                  mic   speaker │
└──────────────────────────────────────────────────────────────────────┘
```

## Identity

The core hands out the identity string and never writes it. This shell stores it
in the login Keychain (`io.github.schallophy.litespeak.desktop`) and, as a
fallback for an unsigned local build, in
`~/Library/Application Support/LiteSpeak/identity.txt` with mode `0600`. Both
writes happen off the main thread: a locked Keychain must not freeze the first
frame. Losing the string makes the server register the user as a new person, so
it is saved as soon as the core reports it.

## Checks

Two headless entry points, because neither a screenshot nor a click can be
scripted on a machine whose display is asleep:

```sh
# Drives the same Bridge the app drives; prints what a shell would render.
swift run LiteSpeakDesktop --smoke 127.0.0.1:9987 smoke-check 10

# Draws the two screens to PNG without opening a window.
swift run LiteSpeakDesktop --render-shots ./shots
```

`--smoke` is the one that matters: it proves the Swift wrapper sees the server,
which is the layer most likely to break silently.

## Notes on the core

Unknown event kinds are kept in `SessionModel.unhandledEventTypes` and shown in
the connection info sheet, not dropped. `docs/events.md` requires that, and a
newer core emitting a kind this build has no case for is exactly when it
matters.
