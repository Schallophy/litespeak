## server-v0.1.0-alpha.5 — 2026-12-06

- Preserve the official linked-list channel order. `channel_order` points at
  the previous sibling, not a sort index; import/export used to rebuild the
  chain from id order, which silently reordered a Docker server's channels.
  `channellist` now sends the tree in that order, and new channels are placed
  after the last sibling.
- Report the effective default channel group when a migrated client row has
  group 0. The Windows desktop client showed
  `%%CLIENT_CHANNEL_GROUP_ICON%%`/`%%CLIENT_CHANNEL_GROUP_NAME%%` because that
  field was 0; macOS happened to fall back.
- GitHub release notes now come from the matching `CHANGELOG.md` section. A
  missing section fails the release job instead of publishing empty notes.

## server-v0.1.0-alpha.4 — 2026-12-06

- Fix a latent identity round-trip bug in the vendored crypto parser: a DER
  coordinate or scalar with its high bit set can be 33 bytes, which was
  rejected. A fresh random identity could therefore fail to load after a
  restart, and the server silently generated a new UID. The parser now
  normalizes both shapes, with a 128-key round-trip test.

## server-v0.1.0-alpha.3 — 2026-12-06

- `LITESPEAK_SERVER_VERSION` lets a deployment report a project version in
  `virtualserver_version` and the ServerQuery `version` verb, for example
  `0.1.0-alpha.3 [Build: <unix>]`. The default remains the stock
  `3.13.9 [Build: 1794240694]`; a stock 3.6.2 desktop client connected and
  reached `Connection established` with the branded string.
- Server release assets now contain only the platform binaries. LICENSE,
  NOTICE and SHA256SUMS are no longer attached.

## server-v0.1.0-alpha.2 — 2026-12-06

Migration fix. Server Admin accounts in an imported official database were
refused instance-level verbs such as `permissionlist` (official permission
0x5), because the fresh-server promotion path only ran when no admin existed.
The first Server Admin to join each run now receives the same per-client
Admin Server Query overlay; a guest cannot claim it. Alpha.1 remains
available.

# Changelog

## server-v0.1.0-alpha.1 — 2026-12-06

Server-only alpha. Usable for controlled testing, not a stable release; see
[TODO.md](TODO.md) for the remaining P0/P1 work. Binaries are unsigned and
published with `SHA256SUMS`.

### Added

- Rust TeamSpeak 3 server: handshake, world state, groups and permissions,
  bans, privilege keys, channel files, ServerQuery (raw/SSH/WebQuery), voice
  relay, stock client join, myTeamSpeak ID verification and official database
  import/export.
- Stock 3.13.9 reply shapes for the audited client and ServerQuery paths:
  `initserver`, `notifycliententerview`, `channellist`, group and permission
  lists, `serverinfo`, `instanceinfo`, `hostinfo`, `serverlist`, `clientinfo`,
  `channelinfo`, `banlist`, `tokenlist`, `apikeylist`, `permfind`,
  file-list/file-info and the edit notifications.
- Persistent `serveradmin` query identity, measured connection counters, channel
  empty-time tracking, arbitrary client custom fields and atomic JSON saves.
- Symlink/traversal guards for the channel file tree.
- Optional JSONL soak metrics (`LITESPEAK_METRICS`) with bounded rotation:
  process RSS/fd/threads on Linux, state/database/WAL sizes, save failures and
  per-server clients/channels/uptime/file-transfer bytes.
- Server release workflow for Linux x86_64/arm64, macOS x86_64/arm64 and
  Windows x86_64. Each target is smoke-started and queried before packaging;
  binaries and `SHA256SUMS` attach to a `server-v*` tag.

### Changed

- `serveredit` sends only `notifyserveredited` (no second
  `notifyserverupdated`); its declared value fields are still filled for clients
  that do not refetch.
- The join sends one full `channellist` before the enter view. The stock
  landing-list-plus-full-tree order made the official 3.6.2 client reject the
  second list with `invalid channelID`, so this divergence is deliberate.
- Permission-group tables transcribed from a live 3.13.9, including
  Grant-Powers; the first voice client gets a per-row operator overlay because
  this server has no separate privilege-key/query login flow.

### Accepted differences

- `client_base64HashClientUID` is sent empty.
- `notifyserveredited` also carries the edited values as a superset.
- The first client on an empty server, or the first Server Admin to join an
  imported database in a run, gets a per-row operator permission overlay; the
  Server Admin group table itself stays stock.
- The join packet order is the single full `channellist` described above.

The remaining deployment, official-client-on-Windows/Linux, multi-day soak and
signing work is tracked in [TODO.md](TODO.md).
