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
./scripts/run.sh
./scripts/build-app.sh && open .build/LiteSpeak.app
```

`scripts/run.sh` rather than `swift run`: the window chrome comes from the
binary, and the binary `swift run` builds is missing one stamp that the
shipped app has. See "The window and the system design" below.

Pass an address and a nickname to connect immediately — a development
convenience, not saved state:

```sh
./scripts/run.sh 127.0.0.1:9987 your-name
```

## The window

The top of the window is one strip: the title bar is transparent, the title
itself is hidden, and the sidebar's header carries the server's name next to
the traffic lights. The three columns then run up under it, so the top reads
as one continuous surface instead of a band of its own above the columns.

The microphone and the speaker are in the bottom-left of the sidebar, where
the official client puts them: they are the two controls that get pressed
during a call, and the title bar is the one place on screen that should not
need touching. Your own status wears the member row's badge, from the same
entry, so the two cannot disagree about whether you are muted.

`./scripts/shot.sh` builds the app, opens it and captures the screen into the
home directory. Run it from a terminal in the GUI session: an agent's shell
has no window-server connection and cannot capture a screen even with the
permission granted.

## What works

| | |
|---|---|
| **Connect** | server and nickname, remembered between launches; recent servers in a menu on the address field |
| **Channels** | the server's channel tree in its own order, nesting, member counts, collapsible, double-click to join |
| **Members** | people sit under their channel, with the desktop client's status marks and the speaking ball |
| **Passwords** | a locked channel asks for its password instead of failing quietly |
| **Connect form** | server address, nickname, server password, and — behind "More options" — the channel to land in, its password and a privilege key |
| **Files** | browse a channel's files, download, upload, new folder, rename, delete, with the transfers in flight shown in place |
| **Details** | the right column shows the selected person: UID, groups, audio state, volume, poke, direct message |
| **Chat** | channel messages in and out, day separators, pokes marked, text selection |
| **Direct messages** | a private transcript per person, kept out of the channel log |
| **Voice** | capture and playback through `AVAudioEngine`, 48 kHz mono PCM16 at the ABI's 20 ms frame |
| **Voice controls** | microphone and speaker mute, mic gain, all as commands on the core |
| **Commander** | the marker that makes you a whisper target, and a separate switch that actually routes your voice to the commander group |
| **Moderation** | kick from channel or server, ban with a duration, complain, move somebody, give or take a server group, change a channel group, edit a description |
| **Channel admin** | create a channel or sub-channel, rename it, change topic/description/slots, delete it (with an explicit "move everyone out" path) |
| **Connection info** | round trip, packet loss, server version, client ids, unhandled event kinds |
| **Leave** | sends the core's goodbye before dropping the session |

## Connecting

The form collects what a server can ask for, and the shell keeps each server's
secrets apart:

- **Server address, nickname** — plain fields, kept in `UserDefaults`.
- **Server password** — a credential, so it goes to the Keychain, keyed by
  address. Switching servers swaps the whole set rather than leaving the
  previous server's password in the form.
- **Channel** — the name, a path (`Parent/Child`) or an id (`/12`). The core
  resolves it and moves the client there, because the server does not honour
  the channel in `clientinit` on its own.
- **Channel password, privilege key** — credentials, and so in the Keychain too.

The core asks for the channel list on every connection. Without it the tree
holds the channel the client landed in and nothing else, so the sidebar shows a
server with a single channel in it.

## The window and the system design

macOS draws the window chrome — the title bar, the traffic lights, the
toolbar — from the app's own binary. On macOS 26 that is Liquid Glass, and
whether an app gets it depends on the SDK it was **linked** against, not on
the API it calls:

```
otool -l .build/LiteSpeak.app/Contents/MacOS/LiteSpeak | grep -A5 LC_BUILD_VERSION
    minos 14.0
      sdk 26.0      ← this is the field that decides
```

A binary with `sdk 14.0` keeps the old design no matter what it does, and
SwiftPM fills that field from the package's deployment target — so the two
normally come as a pair, and targeting macOS 26 to get the design would also
drop every machine older than it.

They do not have to come as a pair. The linker takes the two separately:

```
-platform_version macos 14.0 26.0
```

Plain `swiftc` does this on its own; SwiftPM passes a target triple instead,
and the linker follows the triple for both fields. SwiftPM has no setting for
it, so `scripts/apply-design-sdk.sh` sets the load command after the link,
with `vtool` — Apple's own tool for it:

```
./scripts/apply-design-sdk.sh <binary> [min-os]
```

`scripts/build-app.sh` calls it for the bundled app, and `scripts/run.sh`
builds and runs the shell the same way, so the development binary and the
shipped one have the same chrome.

## Files

The file panel sits under the chat rather than in a sheet: a voice client is
often left open while something transfers, and the progress is the only thing
worth watching.

Two things about the protocol are worth knowing, because both were wrong here
first:

- **The server sends the directory that was listed, not the path of each entry
  in it.** Every entry of a listing of `/` arrives with the path `/`. The path
  of an entry is therefore the directory plus the name, and the core puts them
  together.
- **An empty directory sends nothing at all** — not even a "finished". So the
  listing is cleared when a new one starts; otherwise the files of the previous
  directory stay on screen and look like the files of the new one.

`--files-check` walks the same steps the panel does against a real server:
list, upload, open a directory, download it back.

## Audio

`AudioEngine` owns capture and playback; the core only sees PCM16 at 48 kHz mono
in 20 ms frames. Everything hard about voice — device formats, resampling, the
mute, the meter — lives on this side, because that is where the platform is.

Three decisions are worth knowing before changing it:

- **The device is the clock.** The output node pulls a buffer and the render
  callback tops up from the core's queue by exactly that much. Pushing frames on
  a timer instead would drift against the hardware, and drift sounds like a
  stutter rather than a gap.
- **A starved queue repeats the last frame, not silence.** Silence between
  syllables is an audible click at 50 frames per second.
- **Speaker mute is applied here, not in the core.** `set_output_muted` only
  records the flag for the snapshot; the playback queue keeps filling either way.
- **The tap goes on before the engine starts.** Adding a tap to a running
  engine reconfigures the graph, and a reconfigured running engine stops calling
  the render callback — playback dies silently while capture starts. The engine
  is stopped, tapped and started as one step.

`PlaybackBuffer` holds the arithmetic and is tested without an audio device, since
CI has none. `swift run LiteSpeakDesktop --audio-check [seconds]` drives the real
engine and prints what actually happened — capture peak, render callbacks, and
whether the permission was ever granted. It reports failure rather than starting
the GUI, so a broken path cannot be mistaken for a working one.

### Run the check from a GUI session

**CoreAudio is per-session.** A process without a window-server connection sees
no devices at all, even on a machine whose hardware is perfectly fine — the HAL
reports zero devices and `AVAudioEngine` has nothing to open. An agent shell,
an SSH session or a CI runner are all such processes.

The symptom is misleading: the machine has speakers, but the check says "No
speaker is available". The difference is visible from the process:

```swift
CGSessionCopyCurrentDictionary() == nil   // no window server, no audio
```

So run the check from the `.app`, which LaunchServices puts in the session that
owns the speakers:

```
./scripts/build-app.sh
open .build/LiteSpeak.app --args --audio-check 8
```

A session that *can* see the hardware reports `playback=ok capture=ok`.

## Design

macOS first. The window is a `NavigationSplitView` for the sidebar, with the chat
and the details pane in an `HSplitView` beside it, so it collapses, resizes and
takes keyboard focus the way every other Mac app does. No custom chrome, no fake
titlebar: the traffic lights, the toolbar and the sidebar are the system's own
controls.

- **Semantic colours only.** Light and dark mode both work because nothing is
  hard-coded except one accent: a muted amber that reads as a voice client and
  resolves per appearance. Selection, the speaking ring and the send button use
  it; everything else is `.primary`, `.secondary` and the system materials.
- **The icons are the Android shell's icons.** Both shells draw the TeamSpeak
  icon pack (`dark.ts3_iconpack`, BSD-3-Clause), not SF Symbols: `mic.slash` and
  `speaker.slash` are one silhouette in two tints, while the pack's grey
  microphone, red cross and blue ball are distinct marks for distinct states. The
  SVGs are copied out of the Android shell's release artifact by
  `scripts/import-icons.sh`; the mute marks sit on the same fixed dark plate the
  Android mic bar uses, because the pack was drawn for a dark client.
- **The member row is the Android shell's row.** People are listed under their
  channel, and the left slot holds one status mark, not an avatar: away, then the
  speaker, then the microphone, with a switched-off device outranking the mute
  button, and the player ball — bright while talking — when nothing is wrong. The
  order lives in one place so the row and the details pane cannot disagree.
- **The right column is the official client's info panel.** Selecting somebody
  shows the same facts in the same order and the same words: the name with its
  status mark and badges, `Version: 3.6.2 [Stable] Windows`, `Online since: 5
  hour(s) 11 minute(s) 15 second(s)`, `Badge Showcase` with each badge's artwork
  and name, `Server Groups`, `Channel Group`, and the audio state. Two things are
  ours because the server has no say in them: the playback volume and the poke /
  direct-message buttons. Selecting a channel clears the person, so the column
  answers one question at a time.
- **Chat reads like Messages.** Own lines sit right in an accent-tinted bubble,
  other people's sit left with an avatar and a name. Pokes get an orange border
  instead of a separate panel.
- **Nothing is drawn that the core does not report.** `inputMuted` is the mute
  button and `inputHardwareEnabled` is the client's own capture switch; both are
  shown, because a client that disabled its microphone sends no audio while
  `inputMuted` stays false.
- **Admin controls are not hidden behind a guess.** They are drawn for every
  member and the server decides: a client can hold a single permission without
  belonging to a group called "Admin", so hiding the menu would hide a button
  that works. A refusal comes back as the server's own wording in a banner.
- **Three of the official client's menu entries are absent on purpose.** Priority
  speaker, force-mute and request-talk-power have no working command on a 3.13.9
  server — the fields are `invalid parameter` even for an admin. Drawing a button
  that always fails would be worse than leaving it out; the details are in
  `docs/events.md`.
- **A marker is not a mode.** "Channel commander" only makes you a *target* for
  someone else's whisper; your own voice keeps going to your channel. Sending it
  to the commander group is a second, separate switch, because that is what the
  official client needs too — the flag plus a whisper hotkey.

Errors and confirmations appear as a floating banner over the window, never as a
row inserted into the layout, so a failed command does not push the member list
down.

## Layout

```
┌───────────────┬──────────────────────────────────┬───────────────────┐
│ Channels    5 │  general                         │ AU  Aurelia       │
│ ▾ general  3  │  Anything that is not a raid…    │     back at eight │
│   🔇 MUTECZ   │  ─────────────────────────────   │                   │
│   ○ Schall…   │  chat, grouped by day            │ Unique ID         │
│   🚶 Aurelia  │                                  │ Client ID         │
│ ▾ ops      1  │                                  │ ───────────────── │
│   🎤 Kestrel  │                                  │ mic · speaker     │
│   ▸ raid      │                                  │ volume            │
│   music       │                                  │ groups            │
│ 🔒 afk        │  ─────────────────────────────   │ ───────────────── │
│               │  message                    ↑    │ Message   Poke    │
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

## Icons and badges

The status marks are the TeamSpeak icon pack, not SF Symbols. The source of
truth is the Android shell's release artifact
(`shells/android/iconpack/dark.ts3_iconpack`), and this shell copies the files it
draws out of it:

```sh
./scripts/import-icons.sh     # after changing the icon list
```

The myTeamSpeak badges come from `shells/android/badges` — the same 91 SVGs the
Android shell ships — plus a UUID-to-name table that no protocol message carries:

```sh
./scripts/import-badges.sh       # the artwork
./scripts/fetch-badge-names.py   # the names, from the myTeamSpeak list endpoint
```

`client_signed_badges` is UUIDs only, so a details pane that printed the name had
to get it from somewhere; the list endpoint the artwork already comes from is
that somewhere. A UUID with no picture is skipped rather than drawn as a
placeholder, and `swift test` fails when the two imports disagree.

`PackIcon.allCases` is the list; adding one is a single enum case plus a line in
the script. `swift test` fails if a file is missing, because `PackIconView` draws
a gap rather than a placeholder — a wrong mark next to the real ones reads as a
mistake, but a gap is easy to miss.

The pack is BSD-3-Clause and its licence text ships in the bundle as
`Resources/LICENSE-TEAMSPEAK-ICONS`.

## Checks

```sh
swift test        # chat routing, and that every pack icon is in the bundle
```

Two headless entry points, because neither a screenshot nor a click can be
scripted on a machine whose display is asleep:

```sh
# Drives the same Bridge the app drives; prints what a shell would render.
swift run LiteSpeakDesktop --smoke 127.0.0.1:9987 smoke-check 10

# ...and poke plus direct-message every other client in the channel.
swift run LiteSpeakDesktop --smoke 127.0.0.1:9987 smoke-check 16 --peer

# Draws the screens to PNG without opening a window.
swift run LiteSpeakDesktop --render-shots ./shots
```

`--smoke` is the one that matters: it proves the Swift wrapper sees the server,
which is the layer most likely to break silently. `--peer` covers the private
path, where the reply comes back as an event and a wrong target shows up as a
missing line rather than as an error.

## Threading

`Bridge` is not `Sendable`, so every call runs on the main actor and the poll
loop hops back to it. Two things are deliberately off the main thread:

- **The Keychain read**, with a two-second deadline. A locked login keychain
  blocks `SecItemCopyMatching` until somebody types the password, and awaiting
  that would leave the app on the connect screen for as long as the user is away.
  The file copy is read synchronously instead, so there is always something to
  connect with.
- **The Keychain and file writes**, because a connection must not wait for a disk
  or a lock.

The poll loop also starts from the app's initializer rather than a view's
`.task`: a window does not appear until the session is unlocked, and a connection
that waits for the user to look at it is backwards for a voice client.

## Notes on the core

Unknown event kinds are kept in `SessionModel.unhandledEventTypes` and shown in
the connection info sheet, not dropped. `docs/events.md` requires that, and a
newer core emitting a kind this build has no case for is exactly when it
matters.
