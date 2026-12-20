# Changelog

Server releases are recorded here. The Rust client library and the shells
have their own files: [`crates/client/CHANGELOG.md`](crates/client/CHANGELOG.md)
and [`shells/android/CHANGELOG.md`](shells/android/CHANGELOG.md). Entries below
predate that split and may mention client changes because the packages shared
one version then.

## server-v0.6.0 — 2026-12-20

- Follow an established client to a new UDP source address after a network
  outage or NAT rebind, as long as the packet authenticates with the session's
  shared IV (encrypted) or shared MAC (unencrypted) and is inside the receive
  window. The dispatcher now routes an unknown peer's packet to the session by
  client id or shared MAC, updates the route, session/handover table and the
  live member address; the client keeps its connection instead of timing out
  and reconnecting. Stale duplicates from the old address cannot move it back.
- Remove the duplicate 60-second application idle timer from the command loop.
  The transport resender's 30-second timeout is the single liveness timeout;
  the old timer never fired first for an established connection and only made
  the effective timeout look like 60 seconds in logs and comments.
- An outage longer than the client's own transport timeout still drops the
  client (it discards its session keys); roaming covers source-address changes
  while the client still believes the connection is alive.
- No configuration or persistent database migration is needed when upgrading
  from 0.5.8. The hot-upgrade limitation for 0.5.5 and older still applies.

## server-v0.5.8 — 2026-12-20

- Combine a client's server groups by best value instead of summing them. A
  client that was still in Guest after being given Server Admin resolved
  `i_client_needed_move_power` to `25 + 75 = 100`, so another Server Admin
  (move power 75) could not move it and got `insufficient permissions`
  (`i_client_move_power`). The stock rule is the highest positive value in the
  tier, or the lowest negated one. Moving ordinary clients worked because their
  single-group needed power was below 75.
- No configuration or persistent database migration is needed when upgrading
  from 0.5.7. The hot-upgrade limitation for 0.5.5 and older still applies.

## server-v0.5.7 — 2026-12-16

- Refresh the channel-group source after a move even when the group stays the
  same. TeamSpeak clients no longer show the previous channel as the source of
  the default Guest group.
- No configuration or persistent database migration is needed when upgrading
  from 0.5.6. The hot-upgrade limitation for 0.5.5 and older still applies.

## server-v0.5.6 — 2026-12-14

- Carry temporary and semi-permanent channels, live members, and their channel
  subscriptions into a hot handover without persisting transient rooms to disk.
  Receivers of older handover payloads now discard sessions whose room is
  missing rather than advertising invalid member rows to new connections.
- Before the first hot upgrade from 0.5.5 or older, move users out of all
  non-permanent rooms. The old process cannot send those rooms to the new
  process. No persistent database migration is needed.

## server-v0.5.5 — 2026-12-14

- Keep the current channel visible when switching subscription modes. The old
  unsubscribe-all reply could remove the client's own member entry and cause
  audio loss and `invalid clientID`.
- Track channel subscriptions per connection. On a voluntary move, send newly
  visible members before the move notification without an extra unsubscribe.
  Acknowledge the first explicit unsubscribe of the old room and do not
  reintroduce members the client still knows when it moves back.
- No configuration or stored-state migration is needed. The current channel
  remains implicit; explicit subscriptions to other rooms are still supported.

## server-v0.5.4 — 2026-12-13

- Re-read the unit's environment file when handing over. A handover child is
  spawned by the running process and inherits its environment, and systemd
  reads `EnvironmentFile=` only when the service starts — so after
  `systemctl reload` the new binary kept the environment of the last real
  restart. `virtualserver_version` was the visible symptom: after 0.5.2 and
  0.5.3 were deployed by reload, clients still saw the version from 0.5.1.
  The unit names its file as `LITESPEAK_ENV_FILE` and the handover reads it
  before starting the new binary; see the systemd example in
  `docs/install-server.md`.

## server-v0.5.3 — 2026-12-13

- Send the channel a client landed in as the first `channellist`, not the
  default channel. A client that reconnects lands in the channel it was last
  in, and its own enter view names that channel; the two disagreed, so the
  client had no position for itself. The first time it moved it reported
  `Unknown Client moving ... from channelID: 4294967295` and disconnected with
  `invalid clientID`, and the channel tree misplaced the users. Reproduced with
  the stock 3.6.2 client on a reconnect into a non-default channel.
- Let a Guest read a channel description. Reading is a power compared against
  the channel's `i_channel_needed_description_view_power`; the dispatcher also
  required the permission to be `>= 1`, which refused every Guest and made the
  desktop client print "No permissions to view the description of channel ..."
  on every switch.
- Tell a replaced connection why it is going away. A fast reconnect replaces
  the old session; a client that is silently cut off reconnects and replaces
  the new one in turn, so several tabs fight forever. The old connection now
  receives a kick (`reasonid=5`, "another connection replaced this one") and
  stops reconnecting.

## server-v0.5.2 — 2026-12-13

- Fix `invalid clientID` on a reconnect, reproduced with the stock client. A
  fast reconnect replaced the member but not its session: the old connection
  stayed in the session table until the 60-second idle timeout, and a handover
  carried it (`froze 4 sessions` with one member online). The new process then
  resumed connections with no client behind them and announced their
  departures to clients that never saw them, which the stock client refuses as
  `invalid clientID` and disconnects. A session now ends when its member is
  gone, a handover carries only sessions with a live member, and a handed-over
  peer is claimed once instead of being reopened on every packet.
- The capture records the peer address on every line, so a packet can be
  attributed to the connection it went to.

## server-v0.5.1 — 2026-12-13

- Hand over after the binary has been replaced. A deploy moves the new binary
  into place, which unlinks the file the running process was started from;
  Linux then reports that path as `<binary> (deleted)`, and starting it fails
  with `NotFound`. The handover exited without handing anything over and the
  service restarted, dropping the clients. The deleted suffix is stripped and
  the binary that is there now — the one a reload wants to start — is used.
- Connect to the new process before stopping the dispatcher. A child that
  cannot be started now leaves the old process serving instead of taking the
  server down with it.

## server-v0.5.0 — 2026-12-13

- `LITESPEAK_CAPTURE=<path>` writes every decrypted command in both directions
  to a file, one per line. The stock client is hard to automate and a fault it
  alone reports is hard to reproduce without its traffic; this makes what the
  server actually sent it readable. Off unless the variable is set.
- Pin the identity invariants the stock client enforces, which is what it
  reports as `invalid clientID`: a client's own session id is in the member
  list, no two members share one, an account keeps its database row across a
  reconnect, and a joining member is announced once. Five tests in
  `crates/server/tests/identity.rs` drive the real client against the real
  server, including a reconnect storm and an observer watching others churn.
- `docs/identity.md` records which of these are real invariants and which only
  look like one — a session id equal to another member's row is fine, measured
  against a live 3.13.9, and so is a new session id after a reconnect.

## server-v0.4.1 — 2026-12-13

- Make a second handover work. The socket a handover listens on was left
  behind after the first one, so the next `systemctl reload` connected to a
  listener nobody was behind, failed with `ConnectionRefused`, and fell back
  to a restart that dropped the clients. The path is removed once the state
  has arrived, and a connect that finds a stale socket waits for the real
  one instead of giving up.
- Carry a session that has not published its state yet. A session published
  on its one-second tick, so a handover that arrived sooner saw no sessions
  and carried none. Sessions now register when they start, and the handover
  waits for every registered session.
- Start a handed-over session immediately instead of on its first packet. A
  client that is connected but idle sends nothing, so its session did not
  exist until it spoke — and the next handover had nothing to carry.

## server-v0.4.0 — 2026-12-13

- Hand a running server's sessions to a new process, so an update no longer
  drops the clients that are connected. `systemctl reload` starts the new
  binary, which takes the socket and the sessions over; the old process
  exits. The socket is the same, the negotiated keys are the same, and the
  packet numbering continues, so a client never sees the server go away —
  measured against a client that stayed connected through the whole
  handover.
- The handover needs `Type=notify` and `ExecReload=/bin/kill -USR2 $MAINPID`
  in the unit; see the systemd example in `docs/install-server.md`. Without
  them the service still restarts, but the clients reconnect as before.

## server-v0.3.1 — 2026-12-12

- Number the sessions on their own counter again, the way a stock server
  does. The session id and the database row id are two different numbers,
  and the import had started both counters at the same place, so a session
  id and a row id were always the same value. The ids a client saw then
  depended on how many rows the database happened to hold, so every restart
  and every new account moved them. Measured against a live 3.13.9: its
  session ids ran 1, 2, 3, 4, 5 while its database rows ran 121 to 125 for
  the same connections, and its session ids restarted at 1 on every start.

## server-v0.3.0 — 2026-12-12

- Report what each side of a connection last did. A session that ends now
  logs one line naming the verdict — "the peer stopped answering" or "the
  server stopped sending" — together with the last send and receive time, the
  round-trip time, the loss and the number of refused socket writes. The
  error before it ("Connection timed out: Packet was not acked") says the
  peer went quiet, but not whether the server had already stopped writing;
  the two have very different causes.
- Report a still-running connection as well, every `LITESPEAK_DIAGNOSTIC_INTERVAL`
  seconds. A session that hangs never ends, so it never reports; the
  snapshot is what tells a stuck server apart from a stuck network. The
  interval is unset by default, because a healthy server has nothing to say
  every few seconds.

## server-v0.2.7 — 2026-12-11

- Fix the client identity in the official-database mode. An official client
  logs in as `serveradmin` and reconnects to the row that carries that
  identity; the import dropped that row, so the server answered with a
  different client id and the client reported "invalid clientID" and an
  identity change. The two official query accounts are imported now.
- Number the sessions past the rows the database already holds. The
  protocol id and the database row id are two different numbers, and the
  import started the session counter at 1, so a new session took the id
  of the `serveradmin` row. A stock server keeps the two apart by
  numbering its sessions past every row.
- The write-back no longer loses the `ServerQuery` row.

## server-v0.2.6 — 2026-12-11

- Fix a save that failed in the official-database mode. The official server
  creates its bootstrap privilege key with no sender, because the server made
  the key and no client is behind it, and the official schema leaves that
  column nullable. The write-back read it as a plain integer, so every save
  of such a database failed with `Invalid column type Null` and the server
  stopped rather than run with edits it would lose. The nullable columns are
  now read as optional and written back unchanged. A 3.13 database triggers
  this just as much as a 3.15 one: the schema and the row are the same in
  both.

## server-v0.2.5 — 2026-12-09

- Confirm a clean manual disconnect to the departing client itself:
  `clientdisconnect` now sends the client's own `notifyclientleftview` (and
  keeps the transport alive until it is acknowledged) instead of only the
  `error` reply. Without it a stock client waited out its five-second
  teardown timeout and reported "connection lost".
- Handle a disconnect that arrives during the join window with the same
  goodbye instead of answering `command not found`.
- Client: a requested disconnect no longer redials the server afterwards, and
  a stream error during that teardown is reported as a normal disconnection.

## server-v0.2.4 — 2026-12-09

- Acknowledge `clientdisconnect` with `error id=0 msg=ok` before closing the
  socket. A stock client reports "connection lost" on a clean manual
  disconnect when the server closes without that reply. The acknowledgement is
  flushed before the session ends; `quit` keeps its direct close.

## server-v0.2.3 — 2026-12-09

- Fix the 0.2.2 idle-timeout regression. Command/audio items reach
  `connection.next()`, but Pong/Ping/Ack packets are consumed by the resender
  and only change its inbound counters. The idle timer now also notices those
  counters, so an idle-but-alive client is not dropped every 60 seconds; a
  client that really stops sending packets still times out.

## server-v0.2.2 — 2026-12-09

- Fix the transport idle timeout: the local `NetworkStatsUpdated` event no
  longer resets the 60-second deadline, so a client that stopped sending
  packets is removed even while the server keeps sending keepalives. Only
  inbound commands, audio, acknowledgements and handshake packets count as
  peer traffic. `client_idle_time` reports 0 until the first command instead
  of the Unix epoch.
- Keep group lists in sync: bookkeeping replaces the group table from the full
  list, and the server broadcasts the updated list after create, rename, copy
  and delete instead of sending it only to the caller.
- Client: use an empty default hwid so two installations are clones rather
  than replacements; preserve the server-assigned nickname and the current
  channel name across reconnect; treat `notifyclientneededpermissions` as a
  positive effective-permission table; expose the classic avatar encoded UID,
  myTeamSpeak fields and the avatar fields in `client_info`, `client_db_info`
  and the snapshot.

## server-v0.2.1 — 2026-12-09

- Remove the hard-coded one-off base-nickname migration from the official
  import. The server no longer carries a production-specific name or database
  id and does not rewrite legacy rows. The base is only the stored
  `client_properties.litespeak_base_nickname`; a fresh client connection or
  rename records it, a reconnect uses it, and suffixes are allocated from it.
  Rows without a base use their assigned name until a client restarts from its
  bookmark or an operator sets the property. No server-side nickname migration
  is performed.
- Replace live client and server values in fixtures, docs and history with
  synthetic ones. No real nickname, UID, avatar hash, server keypair or
  database row is kept; `AGENTS.md` records the rule for future work.

## server-v0.2.0 — 2026-12-09

- A TS6 client's myTeamSpeak account fields are relayed to other clients:
  `client_myteamspeak_id`, `client_myteamspeak_avatar`, `client_integrations`
  and `client_active_integrations_info`. The account ID is accepted only after
  the `clientinit` `authSign` proof; the avatar is relayed verbatim and never
  fetched or validated by the server. `updatemytsdata` can update the avatar
  after the join. Known limitation: `authSign` proves possession of a key, not
  that `myTeamspeakId` belongs to that key; `pubSign`, certificate-chain and
  revocation checks are still not implemented.
- An account keeps a base nickname. A reconnect that asks for the
  server-assigned suffixed name uses the base when it is free, and suffixes are
  allocated from the base (`name1`, `name2`), never appended to the assigned
  name, so `Alice11` no longer appears. A same-installation fast reconnect
  with the same non-empty `hwid` replaces the stale session; a different or
  empty `hwid` still suffixes. The known `cldbid 1` row (`Alice11`) is
  initialized with base `Alice` on import; other legacy rows without a
  base keep their assigned name until an operator sets one.
- The server is built with Rust 1.100.1 and edition 2024. The protocol stack
  under `crates/protocol` is first-party edition 2024, forked from
  `ReSpeak/tsclientlib` at `ee3bc6f` (2026-07-22; no newer upstream code
  pushes). It no longer tracks upstream; the upstream licence and the initial
  local-change history remain in `crates/protocol/VENDORING.md`.
- Known limitations: `serversnapshotdeploy` does not carry the base nickname
  property; fast reconnect replacement happens after the capacity/channel
  checks, so an already full server/channel can still refuse it while the
  stale session occupies the seat; `hwid` is client-supplied and a same-account
  client can replace its own other session.

## server-v0.1.25 — 2026-12-08

- Redeeming a privilege key no longer requires a reconnect. The server updated
  the client's group list but not the cached permission table the stock client
  uses to enable its dialogs, so "Set Server Group" stayed disabled until the
  next join. The effective permissions are now sent again after a token use,
  and all live connections of the same identity are updated.
- A server- or channel-group change is now broadcast to every client instead of
  only the target. The acting client's user list updates immediately; the stock
  client still has no popup for a group change, which is expected. A group
  change also refreshes the target's permission cache.
- `setchannelgroup` used to change the row and the live client without telling
  anyone, so even the target kept the old group until it reconnected. It now
  sends `notifyclientupdated` and the permission table.

## server-v0.1.24 — 2026-12-08

- The live **Server Admin** group keeps its `b_group_is_permanent` grant, so a
  stock client no longer appends "(Temp)" to it in the "Set Server Group"
  menu. The live-group table was transcribed without the row even though the
  template table has it; the import's baseline merge added the rest of the
  stock set but not this flag, the live group reported `savedb=0`, and the
  client drew it as a temporary group. The live Server Admin grants now carry
  the row, which also repairs an imported database on the next start, and a
  regression test pins it.

## server-v0.1.23 — 2026-12-08

- A stock TeamSpeak 3.6.2 client can complete the handshake again when its
  `clientek` and its acknowledgement of `initivexpand2` arrive in that order.
  The acknowledgement is fake-encrypted; once `clientek` had installed the
  shared key the server tried to real-decrypt it, failed the MAC check, and
  dropped the session with `Ack Packet 0:0 has a wrong mac` — the client showed
  `failed to connect to server`. The first acknowledgement is now tried with the
  fake key on either side, with a real decrypt as the fallback, so the packet
  order no longer decides whether a connection succeeds.

## server-v0.1.22 — 2026-12-08

- A client that is listed under a *template* group keeps its group after the
  import. A stock database lists some clients under the instance-level
  template (`server_id = 0`) rather than the live group that inherits from it,
  and the import mapped only the live ids, so the membership was dropped and
  the client joined with no permissions at all — refused with `insufficient
  client permissions (failed on i_client_max_channel_subscriptions)`. The
  membership now resolves to the live group, and a client whose row has no
  group gets the default one at join time instead of joining powerless.

## server-v0.1.21 — 2026-12-08

- A member of the stock **Normal** group can subscribe to channels again. A
  real 3.13.7 database leaves the live group's `perm_server_group` rows empty
  and resolves them through `org_group_id`; the import read only the live rows,
  so `Normal` arrived with no grants, `i_client_max_channel_subscriptions`
  resolved to 0, and joining a server failed with `insufficient client
  permissions (failed on i_client_max_channel_subscriptions)`. A live group now
  copies its template's grants when it has none of its own, and `Normal` gets
  the stock baseline like `Guest` and `Server Admin`.
- The export wrote each group's grants under its internal id instead of the
  mapped official one, so a group whose ids differed lost its permissions on
  the next import. `Server Admin` and `Guest` kept theirs only because the two
  ids happen to match; `Normal` did not. The export now uses the mapped id, and
  a re-import keeps every group's set.
- `server-v0.1.20` already carries the two fixes below; use this release, which
  includes them and the group fix.

## server-v0.1.20 — 2026-12-08

- The server password works again. A client sends `base64(SHA-1(plaintext))` in
  `client_server_password`, and a stock server stores
  `base64(SHA-1(that + virtualserver_keypair))`; the join compared the two
  directly, which can never match. Every client that typed the right password
  was refused with `invalid server password` (0x0404), and only identities
  holding `b_virtualserver_join_ignore_password` could join. The check now
  appends the keypair and hashes once more, `serveredit
  virtualserver_password=` stores that same salted hash, and the official
  import/export and the snapshot carry it unchanged, so a stock server started
  on the same database keeps the password. A JSON state from an older build
  stored the plaintext and is converted on load.
- Temporary passwords were checked the same wrong way: the client's hash was
  compared to the stored plaintext. A live temporary password now opens a
  locked server.
- A nickname is reserved only by a live connection, the way a stock server
  checks it. An offline client's database row no longer blocks the name, so a
  new identity no longer takes `name1` on its first connection just because an
  older row still holds `name`. The suffix now appears only while another
  connection is actually online with that name, and a rename follows the same
  rule. `server-v0.1.19` also reserved stored names, which left `Bob1`,
  `Eve1` and `Alice2` stuck in the database.

## server-v0.1.19 — 2026-12-07

- `notifycliententerview` now carries the reason a stock server uses. The
  initial rows — the joining client's own row and the replay of members already
  online — use `reasonid=2` (subscription) and stay silent. A live join uses
  `reasonid=0`, which the stock client prints as "connected to channel".
  `server-v0.1.18` used `0` for every row: a 3.6.2 client asserts
  (`clientID != m_clientID`) on its own row and crashes on connect. Patch
  release; `server-v0.1.19` replaces `0.1.18`.

## server-v0.1.18 — 2026-12-07

- **Withdrawn.** Sent every `notifycliententerview` with `reasonid=0`, including
  the client's own row. A 3.6.2 client asserts (`clientID != m_clientID`) and
  crashes on connect; use `server-v0.1.19`.
- Failed file transfers are a network matter on this deployment, not a server
  change: clients reach 9987 but the host does not accept TCP 30033 from the
  public address. The server-side listener works from localhost.

## server-v0.1.17 — 2026-12-07

- A stock client no longer disconnects with `invalid channelID` when it joins
  while another client is in a different channel. The server replayed member
  enter views before the rest of the channel tree, so the joining client knew
  only the landing channel and rejected the member's `ctid`. Members are now
  announced after the full tree, pinned by a `join_order` regression test.
- The connection pane finishes an empty file list. A stock server answers an
  empty `ftgetfilelist` with `database_empty_result`, not with an empty
  `ftlistfinished`; the client now turns that answer into `file_list_finished`
  instead of a `command_error` and a file pane that never stops loading.
- Connection statistics use the server's explicit per-connection outgoing
  packet loss, including a real zero, and report ping from the client's own
  Ping/Pong samples rather than from command acknowledgements that waited for a
  retransmission. A lossy link no longer looks slow.
- Internal: the repository is organized as `crates/client`, `crates/protocol`
  and `crates/server`. The protocol fork is in the workspace instead of a
  separate `vendor` workspace, the client session is folded into
  `litespeak-client` as `src/session/`, and `litespeak-core` is renamed to
  `litespeak-client` (a breaking package rename for out-of-tree consumers). The
  Android Kotlin package and its JNI symbols are unchanged.

## server-v0.1.16 — 2026-12-07

- The group permission editor saves every permission it sends. The stock client
  batches an edit into one `|`-separated command whose later parts carry only
  `permid`; the server applied only the first part and answered `ok`, so a
  checked option reverted on Reload. Every part of the `addperm`/`delperm`
  commands for channel, server, client and channel-client groups now lands.
- A permission list with no rows no longer sends a packet with no parts. A TS3
  client parses that as `parameter not found` and drops the connection; a voice
  client now gets `ok`, while ServerQuery still gets `database_empty_result`
  (0x0501). The same empty-result split applies to `permoverview`.
- Permission-list notifications lead with the owner id (`cgid`/`sgid`/`cid`/
  `cldbid`), matching the declared order. With the id last the group editor
  could not attach the rows to the group, which showed up as
  "This group will be set as: Unknown".
- The ping the client shows is real again. A `Pong` triggered by the client's
  `Ping` sat in the outgoing queue until the next packet or timer woke the
  connection, so the client measured that wait and a loopback connection showed
  100 ms or more. Queued acks and pongs are flushed before the connection
  sleeps.
- Connection info reports `connection_ping` and `connection_ping_deviation` as
  whole milliseconds; the stock client prints the value without rounding, so the
  transport's four-decimal float looked like false precision.
- Packet loss is reported per direction. Client→server loss now comes from the
  server's own packet-id gaps; server→client loss stays whatever the client
  measured and reported. Previously both fields carried the client's report,
  and the periodic statistics sync also cleared it.
- The server-wide connection counters and loss totals are filled in.
  `serverrequestconnectioninfo` sums packets, bytes and bandwidth over the
  connections and reports the instance uptime; `serverinfo` and
  `notifyserverupdated` report average packet loss and ping over the voice
  clients instead of `0.0000`, leaving ServerQuery connections out of the
  average.
- The client's periodic `connectioninfoautoupdate` is applied instead of only
  acknowledged. The stock client reports its measured server→client loss there
  once a minute; ignoring the body discarded the only measurement of that
  direction, so the connection pane's incoming loss did not reflect the packets
  the client saw missing.
- `notifyconnectioninfo` reports the client's real UDP source port. It was
  hard-coded to `0`, so the stock connection pane showed `127.0.0.1:0` as the
  client address.
- The reported ping now comes from the server's own Ping/Pong samples instead of
  every command acknowledgement. On a lossy connection a command ack waits for
  the retransmission of an earlier packet, and averaging those samples showed
  seconds of ping on a link with a few milliseconds of latency. The keepalive
  Ping is now registered, so its Pong is the sample that updates the value.

## server-v0.1.15 — 2026-12-07

- The TeamSpeak 3 file browser opens on an empty folder. `ftgetfilelist` rows
  now carry the request's `return_code`, and an empty directory is answered with
  `database_empty_result` (0x0501) like a stock 3.13.9 instead of `ok`; a TS3
  client waits for rows forever on a success reply. TS6 was not affected.

## server-v0.1.14 — 2026-12-07

- TeamSpeak 6 clients show their myTeamSpeak badges again. A TS6 client uploads
  the signed badge blob with `updatemytsdata`; the server acknowledged it but
  dropped the payload, so every row went out with empty `client_badges`. The
  badge UUIDs are now extracted from the blob and reported as
  `client_signed_badges=<uuid,list>` and `client_badges=badges=<uuid,list>`,
  the shape a stock 3.13.9 uses, including on the client's join row.

## server-v0.1.13 — 2026-12-07

- A command the desktop client sends during the join is answered as that client,
  not as client 0. The stock client sends `clientupdate` right after
  `initserver`; the server holds the first post-init command for up to 100 ms,
  and answering it as the unassigned query identity returned
  `client_invalid_id` (0x0200), which the official client shows as
  "invalid clientID". File-transfer commands in the same window now use the
  client's id too.

## server-v0.1.12 — 2026-12-06

- A TeamSpeak 6 client can complete the handshake and stay connected. Three
  separate defects dropped it 30 s after it started:
  - The RSA puzzle modulus was an even number about half the time. A TS6 client
    refuses an even modulus (`Error solving puzzle 16`), never answers `Init4`,
    and the server retransmitted `Init3` until the ack timeout. The modulus is
    now odd, as an RSA modulus must be.
  - The join push sent `notifycliententerview` before any `channellist` to every
    client whose version did not start with `3.6`. A TS6 client refuses a book
    notification before `channellist` has moved it to "establishing", answers
    `not connected`, stops acknowledging and times out. The enter view now
    follows the landing `channellist`, in the order a stock 3.13.9 uses.
  - The client's `client_meta_data` blob (its account token) was stored as the
    `client_description` and sent back under that name. The blob is too large
    for the description field, so the client answered `invalid parameter size`
    (0x0605) and dropped the connection. The two are now separate fields, and
    the metadata blob is only sent on the client's own connection.
- tsproto's own `tracing` events (packet resends, receive-window rejections)
  now reach the log, so `RUST_LOG=tsproto=trace` shows a stuck packet instead of
  a silent timeout.
- A peer whose session has ended no longer starts a new session for every packet
  it still sends. A client that moved to a fresh UDP port kept its old one busy,
  and each stale datagram produced a wrong-MAC error; only an `Init0` can open a
  session now.

## server-v0.1.11 — 2026-12-06

- A retransmitted `Init4` no longer ends the connection. When a client retries
  its `Init4` after the session that issued the puzzle ended, the new session
  answered `the client sent 4 when it should have sent Init2 first` and
  dropped the connection, and the client retried into the same wall. The
  session now sends a fresh `Init3`, and the client solves it and continues.

## server-v0.1.10 — 2026-12-06

- A voice client asking for `permissionlist` is answered with the client's own
  permission table instead of being refused. The instance permission
  (`b_serverinstance_permission_list`, official id 5) gates the ServerQuery
  form of the command; a stock server sends the client table to a voice client.
  Refusing it left the official client showing "invalid permission 0x5" on
  every connect.

## server-v0.1.9 — 2026-12-06

- A channel switch is broadcast once instead of twice. The move was sent for
  the channel left and the channel entered, and a voice client subscribes to
  nothing, so it received both copies. The official client applies the second
  one, answers "already member of channel" and drops the connection — so one
  person's channel switch could disconnect everyone else on the server.

## server-v0.1.8 — 2026-12-06

- Moving into the channel a client is already in is refused with
  `channel_already_in` (0x0302), the way a stock server refuses it. The
  desktop and TS6 clients send that move when they are told to enter the
  channel they are in, and the acceptance made them report "already member of
  channel".

## server-v0.1.7 — 2026-12-06

- A reconnecting client keeps the nickname the server gave it. The server
  treated every same-account connection as a clone and suffixed it, so a
  client that was given `name1` came back with `name1` and was handed
  `name11`, then `name111` — the suffix grew on every attempt. A clone (the
  same account on a second machine, while the first is still online) still
  gets the next suffix.
- A nickname that is only in the database counts as taken. It comes back when
  that client reconnects, and a rename onto it now collides with the stored
  row.
- `updatemytsdata`, `clientupdate` and `connectioninfoautoupdate` are answered
  before the channel tree instead of being deferred. A TS6 client sends
  `updatemytsdata` right after `initserver` and waits for its reply; deferring
  it made the server push the tree first, so the client saw a notification
  before the reply it was waiting for, stopped acknowledging, and the session
  timed out 30 seconds later.

## server-v0.1.6 — 2026-12-06

- The guest-permission test checked the wrong thing. A stock Guest holds
  `b_channel_create_temporary`, so a guest may make a temporary channel; the
  test only passed because the create was deferred and the assertion looked at
  the client's snapshot before the notification arrived. It now checks an
  action a guest really may not do — deleting a permanent channel — so it does
  not depend on packet timing.

## server-v0.1.5 — 2026-12-06

- The join now sends the channel tree the way a stock 3.13.9 does: the landing
  channel alone before the client's enter view, then the rest of the tree in
  batches of four rows after it, then `channellistfinished`. The official
  desktop client renders the tree in the order the rows arrive across those
  packets, so one packet with every row produced a reversed tree.
- An imported channel keeps the official `channel_unique_identifier`. The
  desktop client keys its channel tree by that id; a made-up one made the client
  order the tree by its own rules.

## server-v0.1.4 — 2026-12-06

- The join pushes the channel tree in the official linked-list order. The
  desktop client builds its tree from the *row order* of the join's
  `channellist`, so sending the rows in id order while carrying the correct
  `channel_order` values made the official 3.6.2 client render a reversed
  tree. The ServerQuery path was already correct.

## server-v0.1.3 — 2026-12-06

- The server now suffixes a second connection from the same account itself:
  `name`, `name1`, `name2`, ... The older machine stays online instead of being
  kicked, and the Windows desktop client no longer shows
  `nickname already in use`. The first free base name is reused once it is
  available. A different uid asking for a taken name is still refused so the
  client can choose.

## server-v0.1.2 — 2026-12-06

- The same account on a second machine no longer kicks the first connection.
  A duplicate nickname is refused and the client retries as `name1`, `name2`,
  ... (`name` again once it is free), which is the stock desktop-client
  behaviour. The server no longer replaces a live connection just because the
  uid and nickname match.

## server-v0.1.1 — 2026-12-06

First plain-versioned server release. This entry consolidates the earlier
`0.1.0-alpha.1` through `0.1.0-alpha.5` releases; those tags remain for
history, but there is no separate alpha changelog any more. Binaries are
unsigned; release assets contain only the platform binaries.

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
  empty-time tracking, arbitrary client custom fields, client traffic totals
  and atomic JSON saves.
- Symlink/traversal guards for the channel file tree, atomic unique-temp saves
  with fsync, read-only database refusal at startup and fail-stop after
  repeated save failures.
- Optional JSONL soak metrics (`LITESPEAK_METRICS`): process RSS/fd/threads on
  Linux, state/database/WAL sizes, save failures and per-server
  clients/channels/uptime/file-transfer bytes, with bounded rotation.
- `LITESPEAK_SERVER_VERSION` for the version shown in `virtualserver_version`
  and the ServerQuery `version` verb. The default remains the stock
  `3.13.9 [Build: 1794240694]`; a branded string was verified with the official
  3.6.2 desktop client.
- Server release workflow for Linux x86_64/arm64, macOS x86_64/arm64 and
  Windows x86_64. Every target is built natively and smoke-started before
  packaging.

### Changed

- `serveredit` sends only `notifyserveredited` (no second
  `notifyserverupdated`); its declared value fields are still filled for clients
  that do not refetch.
- The join sends one full `channellist` before the enter view. The stock
  landing-list-plus-full-tree order made the official 3.6.2 client reject the
  second list with `invalid channelID`, so this divergence is deliberate.
- Permission-group tables are transcribed from a live 3.13.9, including
  Grant-Powers. The first client on an empty server, or the first Server Admin
  to join a migrated database in a run, gets a per-row operator overlay; the
  Server Admin group itself stays the stock table.
- Channel order follows the official linked list: `channel_order` is the id of
  the previous sibling, not a sort index. `channellist` sends the tree in that
  order, and import/export preserve it across restarts.
- A migrated client row with channel group 0 reports the server's default
  channel group instead, so the Windows desktop client no longer draws
  `%%CLIENT_CHANNEL_GROUP_ICON%%`/`%%CLIENT_CHANNEL_GROUP_NAME%%`.
- Server release assets contain only the platform binaries. LICENSE, NOTICE
  and SHA256SUMS are not attached. Release notes come from this changelog, and
  a missing section fails the publish job.

### Fixed

- Imported Server Admin accounts were refused instance-level verbs such as
  `permissionlist` (official permission 0x5). The first Server Admin to join
  each run now receives the Admin Server Query overlay; a guest cannot claim it.
- A DER coordinate or scalar with its high bit set could be 33 bytes and was
  rejected by the vendored crypto parser. A random identity could then fail to
  load after a restart and the server silently generated a new UID. Both DER
  shapes are normalized now, with a 128-key round-trip test.
- Exporting an official database rebuilt `channel_order` from id order, which
  silently reordered a Docker server's channels on the first save.
- Windows official clients showed channel-group placeholders because the
  migrated row reported group 0; macOS happened to fall back.

### Accepted differences

- `client_base64HashClientUID` is sent empty.
- `notifyserveredited` also carries the edited values as a superset.
- The operator overlay is stored per client; the Server Admin group table
  itself stays stock.
- The join packet order is the single full `channellist` described above.

The remaining deployment, official-client-on-Windows/Linux, multi-day soak and
signing work is tracked in [TODO.md](TODO.md).
