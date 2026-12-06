# LiteSpeak server TODO

Status: **not publish-ready.** The server is usable for controlled testing
against the official desktop client and ServerQuery, but the protocol parity,
security, packaging and operational work below is still open. Last full suite:
745 passed / 0 failed, clippy clean; the release-profile binary was built,
smoke-tested locally, and the official 3.6.2 client connected and reconnected
on macOS. The GitHub CI test matrix (Linux, macOS, Windows) passes. Built-in
JSONL soak metrics and the multi-platform server release matrix are in place. See the git log for the latest commit.

## P0 — required before any public deployment

### Verification

- [x] Official TeamSpeak 3.6.2 desktop client reached `Connection established`
      against the release binary via a `ts3server://` URL. The join-time
      `notifyserverupdated` is gone.
- [x] Join uses one full `channellist` before the enter view. A stock 3.13.9's
      landing-list-plus-full-tree order makes the 3.6.2 client reject the second
      list with `invalid channelID`, so this is recorded as an accepted
      divergence in `docs/server.md`.
- [x] macOS official-client connection and reconnect verified: 3.6.2 reached
      `Connection established` against the release binary via `ts3server://`,
      and reconnected with the same database id. `docs/manual-client-check.md`
      holds the full exercise list and matrix.
- [ ] Windows/Linux official-client runs, plus the channel-create/edit and
      file-transfer GUI exercises on all three OSes.
- [x] Raw, SSH and WebQuery live tests pass in the workspace suite; raw query
      was also verified against an imported official database. The other two
      transports share the same dispatcher and were smoke-tested clean.
- [x] Channel files survive a restart with `LITESPEAK_FILES_DIR` (checked a
      real file through two server starts). The database/restart path is
      verified against a real 3.13.9 database.
- [x] Icons survive a restart under `files/virtualserver_1/icons/` (checked
      `iconlist` before/after). Avatars use the sibling `avatars/` directory
      with the same storage code.

### Security and operations

- [x] Query login stays disabled unless a password is configured; a unit test
      covers it. `SECURITY.md` and the install guide warn against exposing
      10011/10022/10080 without an allowlist.
- [x] All listeners are configurable: voice via the positional address; raw
      query via `LITESPEAK_QUERY_IP`/`query_ip`; file transfer via
      `LITESPEAK_FT_IP`/`filetransfer_ip`; SSH/HTTP already had theirs. The
      install guide documents ports and firewalling.
- [x] Documented SSH host-key location and rotation (`ssh_host_rsa_key` or
      `LITESPEAK_SSH_KEY`) and WebQuery API-key rotation/revocation through
      the API-key verbs, including bootstrap-key minting.
- [x] Channel file paths reject `..` segments, absolute paths and symlinks in
      the path or any ancestor; listings skip symlinks. A Unix test covers an
      external symlink. Quota/permission/oversized-file tests still open.
- [ ] Define server-side rate limits/anti-flood for voice, query and file
      transfer, and verify them under load. Client command antiflood, query
      flood and the per-IP query cap exist; load verification is open.
- [x] Dependency license audit: `cargo tree -p litespeak-server` resolves to
      permissive licenses only (MIT/Apache-2.0/BSD/ISC; one dual
      Apache-2.0-or-GPL-2.0 crate chosen as Apache). No missing license
      metadata.
- [x] OSV scan over the 188 server dependency packages: zero known
      vulnerabilities after upgrading `rusqlite`/`libsqlite3-sys` from
      `0.32`/`0.30.1` to `0.41`/`0.39.1`, which fixes SQLite
      CVE-2026-119375 / RUSTSEC-2026-0459. Keep `NOTICE` current as
      dependencies move.
- [x] Added `SECURITY.md` with deployment guidance and a private advisory
      reporting route.

### Data lifecycle

- [x] Declared the two supported backends and documented them: JSON state
      without `--config`, official SQLite as the live state with `--config`.
      Backup/restore/rollback is covered in `docs/install-server.md`.
- [x] A read-only official database now refuses at startup with a clear
      `not writable` error instead of serving edits that cannot be saved.
- [x] A failed save now stops the process after three consecutive failures
      instead of accepting edits that cannot be persisted (verified by making
      the database read-only after startup). Also fixed the export's API-key
      primary-key collision when the instance key and server key coexist.
- [ ] Kill during an official-SQLite export and disk-full handling still need
      an explicit test; the JSON atomic-save path is covered.
- [x] Saves use a unique temporary sibling, fsync the file before the rename
      and fsync the parent directory on Unix; failures remove the temporary.
- [ ] Verify file permissions and crash recovery after a kill during a save on
      the release target; the official-SQLite export path still needs the same
      review.
- [x] Reopened a live 3.13.9 database with this server (`--config`), restarted
      it and saw the official channels; then started the stock 3.13.9 against
      the exported copy and it listed the same channels. This used a real,
      small database. Large-scale history is still untested.
- [x] Documented log rotation (stderr/journald or the supervisor's rotation)
      and the backup set in `docs/install-server.md`.
- [ ] Verify disk-full behavior and backup retention policy on the release
      target.

### Packaging and release

- [x] Added `.github/workflows/server-release.yml` for Linux x86_64/arm64,
      macOS x86_64/arm64 and Windows x86_64; it builds and smoke-starts native
      targets, then attaches the binaries to a `server-v*` tag. Release notes
      come from the matching `CHANGELOG.md` section; a missing section fails
      the job.
      It has not yet been run on a real tag.
- [x] Added `docs/install-server.md` (build, run, backup/restore, migration,
      systemd, security) and `CHANGELOG.md`.
- [x] Release matrix covers Linux x86_64/arm64, macOS x86_64/arm64 and
      Windows x86_64; unsigned binaries only. Documented in
      `docs/install-server.md`.
- [ ] Add macOS universal binaries, Windows arm64 and signing/notarization
      when the required runners/credentials are available.
- [x] Version policy recorded: package `0.1.14` pre-1.0, plain patch/minor
      releases by default, protocol version
      reports stock 3.13.9 by default and `LITESPEAK_SERVER_VERSION` can brand
      it, state `format=1`, back up before upgrades. Workspace
      `publish = false` until the API/state format are stable.
- [x] Added built-in optional JSONL metrics (`LITESPEAK_METRICS`): process
      RSS/fd/threads on Linux, state/db/WAL sizes, save failures, per-server
      clients/channels/uptime and file-transfer bytes, sampled every interval.
      Off by default, no network listener, no extra process. The file rotates
      at `LITESPEAK_METRICS_MAX_BYTES` (default 10 MiB, one `.1` backup), so a
      long soak cannot fill the disk with metrics alone.
- [x] Added `tools/server-soak.py` for local load generation; a 200-cycle
      query reconnect soak used RSS 4.7 MiB -> 5.4 MiB and stayed at 16 file
      descriptors with no exits.
- [ ] Run a multi-day soak with reconnects, temporary channels and file
      transfers, using the built-in metrics file (or an equivalent external
      collector) to review RSS/fd/threads/state/WAL growth.
- [x] CI already runs the workspace tests on Linux/macOS/Windows; added a
      `server-smoke` job that builds the binary, starts it and speaks
      ServerQuery.

## P1 — known protocol/behaviour differences

### Notifications and client bookkeeping

- [x] `serveredit` sends only `notifyserveredited` (no second
      `notifyserverupdated`); its declared value fields are an accepted
      superset over the stock invoker/reason packet so our own client updates
      without a refetch. Documented as a deliberate superset.
- [x] Operator overlay is accepted product behaviour: a fresh server has no
      separate query logins for the voice operator, so the first client gets
      the Admin Server Query verbs on its own row. On an imported official
      database the first Server Admin to join the run gets it; a guest cannot.
      The group table itself stays the stock 211 table.

### Query/client data

- [x] `customset` / `custominfo` / `customsearch` / `customdelete` model
      arbitrary `ident`/`value` fields and persist them in the JSON state.
- [x] Import and export the official `custom_fields` table, keyed by the
      stored client database id; the official import test round-trips it.
- [x] `permfind` requires `permid`/`permsid`, uses the stock type map and is
      nameless for a query; an empty request is 1539.
- [x] `logview` uses the stock line shape
      (`YYYY-MM-DD HH:MM:SS.micro|INFO    |VirtualServerCategory|server  |text`)
      and the query form is nameless with one `l` per line.
- [x] `ftgetfilelist`/`ftgetfileinfo` require `cpw`, answer an empty
      directory with `ok`, and use the stock query row shape (verified with
      a real file).
- [x] `clientdbinfo`/`clientdbfind` use the stock row shape/order and read
      offline database rows, not only live clients (verified with a voice
      client against a live 3.13.9).
- [x] `custominfo` with a real custom field matches; `banlist` for an IP ban,
      `tokenlist` for a server-group token and `apikeylist` with one key match.
- [x] Compared `banlist` with nickname and UID bans, a channel-group token,
      two API keys and two query logins against the live server. Field sets and
      order match; only the number of existing rows differs.
- [x] `clientinfo`: `client_created`, `client_lastconnected` and
      `client_totalconnections` now come from the client's database row.
- [x] Client traffic totals are accumulated when a session ends and stored in
      the JSON state; the official database columns are imported/exported and
      `clientinfo`/`clientdbinfo` report them.
- [ ] `client_base64HashClientUID` is still empty; its algorithm/source is not
      modelled.
- [x] `channellist` `-uid`, `-phonetic` and `-banner` were probed against a live
      3.13.9; it ignores them and adds no columns, so no implementation is
      needed.
- [x] Official 3.13.9 also resets `seconds_empty` on restart (Alpha showed 1
      before and 2 after), so this server's clock starting again at the first
      sweep is the stock behaviour.
- [x] `serverlist -short`/`-uid` pinned by a test; the same builder handles
      the registry's multiple servers and stopped state.
- [ ] Check `serverinfo` `connection_*` values against a voice client with real
      traffic; the field set/order now match, the numbers are server-measured.

### Protocol areas not yet audited end to end

- [ ] Voice: encryption modes, codec negotiation, whisper, priority speaker,
      forced silence, packet-loss behavior and relay edge cases.
- [ ] File transfer: success lists, per-client quotas, icon/avatar storage,
      password-protected channels, resume/cancel behavior.
- [ ] Privilege keys: creation/redeem/delete, channel-group tokens, one-use and
      unlimited keys, recovery-key bootstrap.
- [ ] myTeamSpeak: avatars, badges, signed badges, integrations and account
      state on the server side.
- [ ] Licensing: unlicensed slot limits, licence chain handling and the exact
      refusal/error surface.
- [ ] Anti-flood, query flood and per-IP connection caps under parallel load.
- [ ] IPv6 and dual-stack binding, binding list and advertised addresses.
- [ ] SSH query PTY/non-PTY behavior and WebQuery error/JSON shapes beyond the
      currently tested paths.
- [ ] Persistence: JSON snapshot compatibility across versions, temp
      channel/semi-permanent semantics across restart, and import/export edge
      cases.

## P2 — product/completeness

- [ ] Decide whether the server should keep a live official SQLite database
      instead of migrating to JSON, or document JSON as the supported format.
- [ ] Multi-server UX: create/start/stop/delete over query, per-server ports,
      and the default landing server.
- [ ] Admin recovery story: first-client promotion, bootstrap privilege key,
      how to remove/reset the last admin.
- [x] Built-in optional JSONL metrics are available; an HTTP health/Prometheus
      endpoint is still optional and not implemented.
- [ ] Localization/error-text audit against the official client's expected
      messages.
- [ ] Fuzz the command parser, snapshot decoder and file path code.
- [ ] Add a conformance test that starts a stock 3.13.9 and this server and
      diffs the reply field sets automatically for a fixed list of commands.

## Blocked on the user or external environment

These cannot be completed from this checkout alone:

- [ ] Windows and Linux runs of the official 3.6.2 client, plus the GUI
      channel-create/edit and file-transfer exercises on all three OSes.
- [ ] Signing/notarizing the macOS release, or an explicit decision to ship
      unsigned binaries. This needs Apple Developer credentials.
- [x] Ran `server-release.yml` by `workflow_dispatch` on `main`, then on the
      alpha tags and the plain `server-v0.1.1` tag: all five native targets
      built, smoke-started, packaged and published. Release assets are binaries
      only, and the release body comes from `CHANGELOG.md`.
- [ ] A multi-day soak and a real disk-full/crash-during-export test on the
      target filesystem. The short soak and the read-only/fail-stop probe
      cover the code paths but not elapsed time or every filesystem.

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
