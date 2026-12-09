# LiteSpeak server TODO

Status: **controlled production, not public-release-ready.** `server-v0.1.25`
is running on the production host against the official SQLite live state (a live channel tree and many clients). The local workspace suite is **879 passed / 0 failed** across
71 suites; live and soak tests are `#[ignore]`d by default and clippy is clean.
All five native targets have built, smoke-started and published for
`server-v0.1.1` through `server-v0.1.25`. The open items below are what still
separates this from a public release.

## Recent fixes (0.1.20 – 0.1.25)

- **0.1.20** — the server and temporary passwords use the official salted hash;
  a nickname is reserved only by a live connection, not an offline row.
- **0.1.21** — a live group with no permission rows of its own inherits its
  template's grants; the export writes grants under the mapped official id.
- **0.1.22** — a client listed under a template group resolves to the live
  group; a row with no group gets the default one at join instead of joining
  powerless.
- **0.1.23** — the first acknowledgement of `initivexpand2` is accepted whether
  `clientek` installed the shared key first, so a stock 3.6.2 client reconnects.
- **0.1.24** — the live Server Admin group carries `b_group_is_permanent`, so a
  stock client no longer labels it `(Temp)`.
- **0.1.25** — a redeemed token re-sends the effective permission table and
  updates every live connection of the identity; server/channel group changes
  are broadcast; `setchannelgroup` notifies and refreshes.

## P0 — required before public deployment

### Client verification

- [x] macOS official 3.6.2 client connected and reconnected against the release
      binary; `docs/manual-client-check.md` holds the exercise list.
- [x] Windows official 3.6.2 client connected to the production host.
- [ ] Linux official 3.6.2 client, plus the channel create/edit and
      file-transfer GUI exercises on all three OSes.
- [x] Raw, SSH and WebQuery live tests pass in the workspace suite; raw query
      was also verified against an imported official database.
- [x] Channel files and icons survive a restart with the configured files
      directory (checked a real file and an icon list across two starts).
- [ ] Formal GUI matrix for the channel and file-transfer exercises on
      Windows/Linux.

### Security and operations

- [x] Query login stays disabled unless a password is configured; all
      listeners are configurable; channel file paths reject `..`, absolute
      paths and symlinks; SSH host-key and API-key rotation are documented.
- [ ] Server-side rate limits/anti-flood for voice, query and file transfer,
      verified under load. Client command antiflood, query flood and the per-IP
      query cap exist; load verification is open.

### Data lifecycle

- [x] Both backends are documented; a read-only official database is refused
      at startup; a failed save stops the process after three failures; saves
      use a unique temp, fsync and rename; the API-key export collision is fixed.
- [x] Reopened a live 3.13.9 database, restarted it, and a stock 3.13.9 listed
      the same channels from the exported copy. Large history is still untested.
- [ ] Kill during an official-SQLite export and disk-full handling; file
      permissions and crash recovery after a kill during save.
- [ ] Disk-full behavior and the backup retention policy on the release target.

### Packaging and release

- [x] `server-release.yml` builds and smoke-starts Linux x86_64/arm64, macOS
      x86_64/arm64 and Windows x86_64, then attaches binaries only; release
      notes come from `CHANGELOG.md`. It has run on `server-v0.1.1` through
      `server-v0.1.25`.
- [ ] macOS universal binaries, Windows arm64 and signing/notarization when the
      runners and credentials are available.
- [ ] A multi-day soak with reconnects, temporary channels and file transfers,
      using the built-in metrics to review RSS/fd/threads/state/WAL growth.

## P1 — known protocol/behaviour differences

### Notifications and bookkeeping

- [x] Token use refreshes the cached permission table and updates all live
      connections of the same identity (0.1.25).
- [x] Server and channel group changes broadcast and refresh the target; the
      acting client's user list updates immediately (0.1.25).
- [x] The live Server Admin group reports `savedb=1` (0.1.24).
- [x] `client_base64HashClientUID` is the official avatar file name (`a`..`p`
      over the decoded uid), and `client_flag_avatar` is the avatar file's hex
      MD5.
- [ ] `serverinfo` `connection_*` values need a real-traffic comparison; the
      field set/order match, the numbers are server-measured.

### Protocol areas not audited end to end

- [ ] Voice: encryption modes, codec negotiation, whisper, priority speaker,
      forced silence, packet-loss behavior and relay edge cases.
- [ ] File transfer: success lists, per-client quotas, password-protected
      channels, resume/cancel behavior. Icon and avatar storage are covered.
- [ ] Privilege keys: channel-group tokens, one-use versus unlimited keys and
      recovery-key bootstrap. Server-group create/redeem/delete and the
      permission refresh are covered.
- [x] myTeamSpeak account avatars (`client_myteamspeak_id` and
      `client_myteamspeak_avatar`): `clientinit`/`updatemytsdata` fields are
      stored after the `authSign` proof verifies and relayed in `initserver`,
      `clientinfo`/`clientdbinfo` and the enter view, together with
      `client_integrations` and `client_active_integrations_info`. Badge
      upload/report and signed badges are covered; the classic server-side
      avatar file is covered under file transfer.
- [ ] myTeamSpeak account state beyond the relayed client fields (bookmarks,
      contacts and integration data).
- [ ] Licensing: unlicensed slot limits, licence-chain handling and the exact
      refusal/error surface. Paid-licence parsing is not implemented; the server
      runs on the built-in fallback chain.
- [ ] Anti-flood, query flood and per-IP connection caps under parallel load.
- [ ] IPv6 and dual-stack binding, binding list and advertised addresses.
- [ ] SSH query PTY/non-PTY behavior and WebQuery error/JSON shapes beyond the
      currently tested paths.
- [ ] Persistence: JSON snapshot compatibility across versions, temporary and
      semi-permanent channel semantics across restart, and import/export edge
      cases.

### Query and client data

- [x] `custom_fields` import/export; `permfind`; `logview` line shape;
      `ftgetfilelist`/`ftgetfileinfo`; `clientdbinfo`/`clientdbfind`; `banlist`,
      `tokenlist`, `apikeylist`; `clientinfo` timestamps and traffic totals;
      `channellist` and `serverlist` options.
- [x] `client_base64HashClientUID`; the real-traffic `connection_*` fields
      above remain open.

## P2 — product/completeness

- [ ] Decide whether the server should keep a live official SQLite database
      instead of migrating to JSON, or document JSON as the supported format.
- [ ] Multi-server UX: create/start/stop/delete over query, per-server ports and
      the default landing server.
- [ ] Admin recovery story: first-client promotion, bootstrap privilege key,
      how to remove or reset the last admin.
- [ ] Optional HTTP health/Prometheus endpoint (the built-in JSONL metrics are
      in place).
- [ ] Localization/error-text audit against the official client's messages.
- [ ] Fuzz the command parser, snapshot decoder and file path code.
- [ ] A conformance test that starts a stock 3.13.9 and this server and diffs
      the reply field sets for a fixed command list.

## Blocked on the user or external environment

- [ ] Windows and Linux runs of the official 3.6.2 client, plus the GUI
      channel-create/edit and file-transfer exercises on all three OSes.
- [ ] Signing/notarizing the macOS release, or an explicit decision to ship
      unsigned binaries. This needs Apple Developer credentials.
- [ ] A multi-day soak and a real disk-full/crash-during-export test on the
      target filesystem. The short soak and the read-only/fail-stop probe cover
      the code paths, not elapsed time or every filesystem.

## Definition of publish-ready

- [ ] No open P0 items.
- [ ] Official desktop client smoke test passed on all supported OSes.
- [ ] Server release artifacts, install docs, changelog, security policy and
      dependency audit are in place.
- [ ] A clean deployment can be backed up, restored and migrated from/to a
      stock database without hand-editing files.
- [ ] A multi-day soak has no leaks, crashes or unbounded growth.
- [ ] The remaining P1 differences are either fixed or explicitly documented as
      accepted behaviour.
