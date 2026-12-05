# Changelog

## Unreleased — server 0.1.0

Not publish-ready. See [TODO.md](TODO.md) for the remaining P0/P1 work.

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
- Server release workflow for Linux/macOS/Windows binaries.

### Changed

- `serveredit` sends only `notifyserveredited` (no second
  `notifyserverupdated`); its declared value fields are still filled for clients
  that do not refetch.
- The join sends the landing channel before the enter view and the full tree
  after it, matching a stock 3.13.9.
- Permission-group tables transcribed from a live 3.13.9, including
  Grant-Powers; the first voice client gets a per-row operator overlay because
  this server has no separate privilege-key/query login flow.

### Not modelled yet

- Official `custom_fields` migration, arbitrary permission-overview rows, the
  exact `logview` text format, and the P0 deployment/soak work tracked in
  [TODO.md](TODO.md).
