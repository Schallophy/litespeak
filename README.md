# LiteSpeak

A TeamSpeak 3 implementation in Rust: a **server** and a **client**, in one
checkout.

The **server** (`crates/server`) speaks the TeamSpeak 3 protocol to the stock
desktop client and to stock ServerQuery tools. It is written from the client's
side of the protocol: the same engine the client uses, plus the half the engine
does not have — what to say, and in what order. It can take over an official
server's `ts3server.sqlitedb` and `files/` unchanged.

The **client** side is a platform-neutral session (`crates/client`) with shells on top:
Android, a GPUI desktop app and a SwiftUI macOS app. The client library holds the
protocol stack, the connection, the state, the Opus codec and the file
transfers, and has no UI and no platform dependency.

```
                          crates/client
                    (client session, no UI)
                             │
Android ── liblitespeak_jni.so ──┤
macOS   ── liblitespeak.dylib ──┼── session + Opus
Windows ── litespeak.dll      ──┤
Linux   ── liblitespeak.so    ──┘

              crates/server
      (TeamSpeak 3 server: world,
       permissions, voice, files)
                 │
                 └── tsproto (the protocol engine, shared)
```

The server and the client share `crates/protocol/tsproto`, so a change to
the protocol shows up on both sides at once — and a mismatch between them is a
test failure rather than a surprise in production. The server implements the
half the engine does not have: what to say, and in what order.

## The server

| | |
|---|---|
| **Compatibility** | The official TeamSpeak 3 desktop client (3.6.2) connects, and the official ServerQuery verbs answer with the stock reply shapes. The join sequence, the channel tree and the permission table were checked against a live 3.13.9. |
| **Migration** | Point it at a copy of the official `ts3server.ini`, `ts3server.sqlitedb` and `files/`. The official database stays the live state, so the official server can be started again on the same data. |
| **Protocol** | Handshake, licence chain, join, channel tree, groups and permissions, bans and bans lists, privilege keys, channel files, voice relay, ServerQuery over raw TCP, SSH and HTTP. |
| **Not yet** | Slot licensing, the TS6 protocol, and a production sign-off — see [TODO.md](TODO.md) for what is open. |

```sh
cargo build --release -p litespeak-server --bin litespeak-server

# a fresh server
LITESPEAK_QUERY_PASSWORD='choose-a-password'   ./target/release/litespeak-server 0.0.0.0:9987

# an official server's data, migrated
./target/release/litespeak-server --config /srv/teamspeak/ts3server.ini 0.0.0.0:9987
```

[docs/install-server.md](docs/install-server.md) has the ports, the backup and
restore procedure, the systemd unit and the migration checklist.
[docs/server.md](docs/server.md) has the protocol details and what is
deliberately out of scope.

## The client

**Target: TeamSpeak 3.** TS6 is not a supported target. What has been checked:
connecting, the state and the myTeamSpeak ID proof were exercised against an
official `teamspeak6-server` 6.0.0-beta14, and both worked — the server
negotiates the same 64-byte handshake IV as TS3 and accepts the proof
(docs/myteamspeak.md records the client field and the corrupted-proof control
that proves it is verified). Nothing here is TS6-specific, no registry test runs
against a TS6 server, and TS6 may change after any release, so this is a
measurement rather than a promise.

One `.so` / `.dylib` / `.dll` per platform containing everything — the protocol
stack (the folded `session` module), the Opus codec, and this project's own
session logic.
Nothing else needs to be installed on the target machine.

## Layout

### The server

| Path | What it is |
|---|---|
| `crates/server` | The TeamSpeak 3 server: handshake, world state, permissions, bans, persistence, channel files, ServerQuery and voice relay, reusing `tsproto` without the client session. |
| `docs/server.md` | The protocol: handshake order, the licence chain, the world, reply shapes, permissions, persistence, ServerQuery, files, and what is deliberately out of scope. |
| [`docs/install-server.md`](docs/install-server.md) | Build, run, back up, migrate and run the server as a service. |
| [`docs/manual-client-check.md`](docs/manual-client-check.md) | The release gate: what the official 3.6.2 client has to do before a release. |
| [`TODO.md`](TODO.md) | What is still missing before the server is safe to publish. |

### The client

| Path | What it is |
|---|---|
| `crates/client` | Platform-neutral session: connection loop, snapshot, events, Opus, file transfers. Zero FFI, zero platform types. |
| `crates/c` | The C ABI. `cdylib` + `staticlib`, one opaque handle, JSON everywhere except audio. |
| `crates/jni` | The Android shim. `JNI_OnLoad`, `android_logger`, `ndk-context` for DNS, `HashMap[]` events. |
| `crates/cli` | Smoke binary that links the client library directly, with no FFI in between. |
| `crates/music-bot` | A client that joins a server and plays a file into its channel, so the far end can be checked for audibility. |
| `shells/android` | The Android client: Compose UI in Kotlin over the JNI shim, plus the Gradle tasks that compile the client library for arm64. |
| `shells/desktop` | The GPUI desktop client: links `litespeak-client` directly and currently provides the two-column window, settings page and live language switching. |
| `shells/swiftui` | The SwiftUI macOS client: a SwiftPM executable over the `swift/` package, native split-view window, no Xcode project. |
| `crates/account-demo` | Local web page for trying the account side by hand: log in, read bookmarks, back up. Links the client library exactly as a shell does. |
| `crates/web-demo` | Local web page for trying the session window's layout against a real server. The content of the window, not its chrome — see below. |
| `include/litespeak.h` | The C contract, with the JSON shapes documented inline. |
| `swift/` | SwiftPM package that wraps the dylib for SwiftUI. |

### Shared

| Path | What it is |
|---|---|
| `crates/protocol`, `crates/client/src/session` | Upstream `tsproto` and `tsclientlib` (the latter folded into `litespeak-client` as an internal module), vendored so the handshake IV can be made variable — see [its VENDORING.md](crates/protocol/VENDORING.md). Every local change is marked `Local change (litespeak)` and listed there; the rest is upstream verbatim. |
| `docs/events.md` | Event names and fields — the cross-language contract. |
| `docs/identity.md` | The `counterVkey` identity string: format, obfuscation, DER, UID, golden value. |
| `docs/myteamspeak.md` | myTeamSpeak account side: key chain, sync items and what may be written. |
| `docs/testing.md` | How this is tested, and the traps that made passing tests verify nothing. |
| [`SECURITY.md`](SECURITY.md) | Reporting a vulnerability and safe deployment defaults. |
| [`CHANGELOG.md`](CHANGELOG.md) | User-visible changes. |
| `tools/` | Build and smoke-test scripts. |

## Design in one paragraph

The server answers with the stock reply shapes, field for field, because the
client that has to work is not ours: the official desktop client and the
official ServerQuery tools. Every divergence from the official server is a
known, documented one, and the join sequence, the channel tree and the
permission table were checked against a live 3.13.9 rather than against the
documentation.

The client library exposes exactly one command entry point (`exec(name, args_json)`) and
two pull-based reads (`snapshot_json`, `poll_events_json`). Adding a feature
costs a match arm in `command.rs`, not a new exported symbol — so the ABI does
not grow, and a shell built last year still works. Events are pulled on the
shell's own 20 ms clock instead of pushed from a callback, because a callback
means the client library has to re-enter the host's language on its own thread, which is
where cross-language clients usually break.

Two things deliberately stay outside the client library:

* **Audio device I/O.** Echo cancellation, noise suppression and device routing
  are per-platform APIs. The client library only sees PCM16 in and PCM16 out (`write`,
  `read`, `reset`), so each shell brings its own quality.
* **Identity storage.** The client library hands out the identity string; the shell
  decides whether it goes in Keychain, DPAPI, or a file. `litespeak_identity`
  returns "the key this session is using", so a fresh identity is persisted on
  the first connect and reused afterwards. The format is pinned in
  [docs/identity.md](docs/identity.md) — emit the obfuscated key, not the plain
  DER one, or the string will not survive a round trip through the official
  client.

The myTeamSpeak account side is **inside** the client library: login, the key chain, and
the synchronisation items (bookmarks, identities, addons, config). It lives on
its own session — `Session::account_only` — not on a connection, so it works
before the first join, keeps working when a server connection comes and goes, and
can back several connections in turn. Its commands are the `account_*` /
`sync_*` entries in `include/litespeak.h`. Results arrive in `snapshot.account`
and in one `account_status` event per command. The contract —
the item cipher, and why a write is backed up and re-read — is
[docs/myteamspeak.md](docs/myteamspeak.md). Four things about it are worth
knowing before writing a shell:

* **It is a standalone client.** Sign in with an email and password; the item
  key is the account key that comes back in the login response. Nothing is read
  from an installed TeamSpeak client unless the caller explicitly asks for a
  one-time `fromTs3Client` login migration.
* **Nothing blocks.** A command is accepted, not executed: the call returns
  immediately and the answer arrives later through the snapshot and the event.
* **Every write is preceded by a backup file and followed by a byte comparison.**
  The reply's `300 IN_SYNC` is not treated as proof; the stored blob is.
* **A server accepts the myTeamSpeak ID.** The account's Ed25519 key comes out of
  the item envelope, and the six `clientinit` parameters are signed over the
  connection's own challenge. A local 3.13.9 server logs
  `client connected … using a myTeamSpeak ID`; one flipped byte in `authSign`
  makes it log `rejecting myteamspeakid: invalid signature` instead, so the proof
  is really verified. Sign in first, then connect with
  `Session::connect_with_myts` — the parameters have to ride on `clientinit`,
  which is why the protocol stack is vendored.
* **An expired session is replaced, not reported.** Every read path notices
  `102 SESSION_EXPIRED`, signs in again with the credential hash the last login
  already accepted, and repeats once. A refused credential comes back as an
  error rather than a loop. `tests/replay_contract.rs` drives this against a
  recorded `127.0.0.1` server, so the whole login → read → decrypt → write path
  is testable with no account and no network.

## Build

```sh
cargo build --release                 # host platform: liblitespeak.{so,dylib} / litespeak.dll
cargo test -p litespeak-client -p litespeak-server   # ABI tests, event contract, server suite
cargo run -p litespeak-cli -- host 20  # connect with no FFI, print events + snapshots

cargo build --release -p litespeak-server   # the server binary
cargo test --lib \
  -p tsproto -p tsproto-packets -p tsproto-types \
  -p tsproto-structs -p ts-bookkeeping   # protocol fork unit tests

cd shells/android
./gradlew :app:assembleDebug          # debug APK; compiles the JNI library with cargo-ndk
./gradlew :app:testDebugUnitTest      # JVM tests; no NDK, no device

./tools/build-macos.sh                # produces swift/Vendor/litespeak.xcframework
cd shells/swiftui
swift test                            # chat routing + icon pack, no server needed
swift run                             # SwiftUI shell, straight from SwiftPM
./scripts/build-app.sh                # or a signed-for-local .app bundle
```

`release` is the shipping profile (fat LTO). For a local optimised build use
`cargo build --profile local` — thin LTO, sixteen codegen units — and for the
Android debug APK litespeak uses `android-dev`, which is a debug build with
`opt-level = 1` and no LTO. `dev` and `test` keep line tables only and strip
debug info from dependencies, because full DWARF is what made `target/` tens of
gigabytes.

The account side has a local page for trying it by hand, which links the client library
exactly the way a shell does:

```sh
cargo run -p litespeak-account-demo              # http://127.0.0.1:8787
cargo run -p litespeak-account-demo -- --port 9000 --legacy-db "C:\...\TS3Client\settings.db"
```

It is loopback-only, origin-checked, and read-only: login, refresh, backup and
logout. The password travels over `127.0.0.1` and is never logged. Creating or
deleting items is implemented in the library and covered by tests, but the page
deliberately does not expose it — leaving that button open on a real account is
how a test ends with somebody's bookmarks gone.

`audiopus` compiles Opus from C source, so a C toolchain is required (CMake or
`cc`). On Windows the CMake it finds must be on `PATH` — the Visual Studio
toolchain alone is not enough — and with CMake 4.x set
`CMAKE_POLICY_VERSION_MINIMUM=3.5`, because Opus's `CMakeLists.txt` still
declares a pre-3.5 minimum. Neither is a source change; it is Opus's own build
file being old.

Platform packaging:

```sh
./tools/build-android.ps1              # arm64 .so into out/android/
./tools/build-linux.sh                # x86_64 + aarch64, soname liblitespeak.so.1
./tools/build-macos.sh                # universal dylib -> Vendor/litespeak.xcframework
./tools/smoke.ps1 [-Release]          # C ABI smoke test (Windows, MSVC)
```

The smoke test compiles `tools/smoke.c` and runs it against `target\debug`
(or `target\release` with `-Release`). It checks the calls a shell makes before
it has a server — version, info, NULL-handle behaviour, malformed config — and
never connects, because a test that needs a server is not a smoke test.

Also note that a `cargo build` needs `cmake` on `PATH` for Windows release builds
of Opus; with CMake 4.x the `CMAKE_POLICY_VERSION_MINIMUM=3.5` above is required
too. Neither is a source change: it is Opus's own `CMakeLists.txt` being old.

The Linux `.so` exports only the C ABI (a version script in `crates/c/build.rs`
hides everything else) and carries `soname liblitespeak.so.1`, so a binary linked
against it keeps working across patch releases. Windows has no linker version
script, so its export table can be a superset of the header; nothing links to
those extra names.

Android is the exception to "one library": `cargo ndk` produces
`liblitespeak_jni.so`, the same client library behind a JNI shim, because the app reaches it
through `System.loadLibrary`.

## CI

Seven jobs, because the things that break here break in different places:

| job | what it proves |
|---|---|
| `lint` | `cargo fmt --check` on the product crates and `cargo clippy --all-targets --no-deps` clean under `-D warnings` |
| `test` | product tests plus the protocol fork's library tests on ubuntu, macOS **and** Windows; that is the only cross-platform compile check |
| `c-abi` | the shared library builds, the C smoke test links and runs against it, and the exported symbols equal `include/litespeak.h` (Linux; the Windows export table is a documented superset) |
| `android` | the arm64 JNI `.so` cross-compiles and its exported functions equal what `crates/jni` declares |
| `android-unit` | the JVM tests: the event table, the ABI number and the JNI symbol names against this checkout, plus the licence texts |
| `android-apk` | `assembleDebug` compiles the client library with cargo-ndk and the packaged `.so` is byte-identical to what Gradle built |
| `server-smoke` | the server binary starts, answers a ServerQuery login, and reports its own name and state |

`rust-toolchain.toml` pins the compiler (`1.97.1`), so a green CI run and a
working laptop mean the same toolchain judged the code. There is no job that
publishes an XCFramework: `tools/build-macos.sh` runs locally, and a CI artifact
would need a release process nothing consumes yet.

## Use from C

```c
#include "litespeak.h"

LiteSpeakSession *h = litespeak_create("{\"address\":\"ts.example.com\",\"nickname\":\"ann\"}");
for (;;) {
    char *events = litespeak_poll_events_json(h);   /* always owns a string */
    puts(events);
    litespeak_string_free(events);
}
```

Every returned `char *` belongs to the library and is released with
`litespeak_string_free`; `free()` would be a heap mismatch. The complete
signature list is in `include/litespeak.h`, which is the ABI — `LITESPEAK_ABI_VERSION`
is checked at startup by every well-behaved shell.

## Use from Swift

The Swift package is only meaningful after `tools/build-macos.sh` has produced
`swift/Vendor/litespeak.xcframework` (it is a build artifact, not checked in).

```swift
import LiteSpeak

let session = try Bridge(config: BridgeConfig(address: "ts.example.com", nickname: "ann"))
for event in session.pollEvents() { print(event) }
```

`Bridge` owns the handle and frees it in `deinit`; it is the only place a
returned C string is touched, so a 50 Hz poll loop cannot leak. The raw C API is
also importable (`import litespeak`) if a caller would rather do it by hand.

## Android

`shells/android` compiles the client library itself: `app:buildCoreJniDebug` runs
`cargo ndk -t arm64-v8a -o ... build --profile android-dev -p litespeak-jni`,
and `buildCoreJniRelease` uses the shipping `release` profile. No `.so` is
checked in anywhere, so the library and the sources in this commit cannot drift.

```sh
cd shells/android
./gradlew :app:assembleDebug          # debug APK
./gradlew :app:testDebugUnitTest      # JVM tests, no NDK needed
```

`tools/build-android.ps1` still exists for building the JNI library outside
Gradle; its output lands in `out/android/` and nothing consumes it.

The JNI symbol names are the ones Kotlin already declares
(`Java_io_github_schallophy_litespeak_core_Native_*`), so an ordinary client-library change needs no Kotlin
edits. The exception is an ABI bump: Kotlin hard-codes `Native.EXPECTED_ABI` and
compares it with `nativeAbiVersion()` at startup, which is what turns a stale
`.so` into a message instead of confusing half-working behaviour. litespeak's
`NativeAbiTest` reads `LITESPEAK_ABI_VERSION` out of this repository's header and
fails the build if the two numbers disagree, so the bump cannot be forgotten in
only one place.

The one piece of Android state the client library does not own is the identity file:
Kotlin reads `identity.ini`, passes it as `identity` and writes back whatever
`litespeak_identity` reports. That is deliberate — the client library never touches the
filesystem for user data.

## Releases

The server ships on its own, from the `server-v*` tags:

| platform | file |
|---|---|
| Linux x86_64 / arm64 | `litespeak-server-linux-<arch>` |
| macOS x86_64 / arm64 | `litespeak-server-macos-<arch>` |
| Windows x86_64 | `litespeak-server-windows-x86_64.exe` |

Each release is built natively on its own runner and started before it is
packaged, so a binary that cannot run is never published. The release notes
are the matching section of [CHANGELOG.md](CHANGELOG.md).

The client shells are released from the `v*` tags and through the Android app
store.

## License

MIT OR Apache-2.0. Third-party components and their attribution are in
[NOTICE](NOTICE). `tsclientlib` is Apache-2.0 OR MIT and is statically linked
into every artifact, so the notice has to ship with the binary too.
