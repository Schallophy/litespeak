# Permission audit: litespeak-server vs TeamSpeak 3.13.9

This report compares what a stock voice client can and cannot do on a real
official TeamSpeak 3.13.9 server and on `litespeak-server`, for two identities:
an ordinary **Guest** (no privilege key) and a **Server Admin**. Every answer
below was measured over the voice protocol (UDP 9987) with `crates/client`, not
guessed from the source. Static comparisons of the stock group tables and the
command gates follow the measurement tables.

## Summary

The permission *model* is close: every stock regular group table (Guest, Normal,
Server Admin, its template, Admin Server Query, Guest Server Query) is now
identical to the official database row for row, the four live channel-group
tables are identical too, and almost every verb answers the same `error id` /
`failed_permid` on both servers. The divergences cluster in four places. (1) A
Guest can do several things on the official server that litespeak refuses:
`complainadd` against another client, direct (`targetmode=1`) text messages,
`ftinitupload`, `getconnectioninfo`, and setting `client_is_channel_commander`.
(2) Several refusals litespeak sends are **unattributed**: the `error id=2568
failed_permid=N` packet is emitted without the request's `return_code`, so a
client cannot tie it to the command it issued — this affects `clientkick`,
`permoverview`, `servertemppasswordlist`, the codec fields of `channelcreate`,
`clientupdate` (channel commander / priority speaker) and all three `ft*` write
verbs. (3) The permission a refusal *names* differs for channel edits: litespeak
names the blanket `i_channel_modify_power` (124) where the official server names
the field's own permission (112 name, 113 topic, 114 description, 115 password).
(4) One instance verb is ungated in litespeak (`serverlist`) and one is gated on
a right the stock Server Admin table wrongly grants (`serversnapshotcreate`),
where the official server refuses both because they live in Admin Server Query.

Clusters (1) and (2) are fixed in the working tree by the refusal-semantics
change described under "Recommended fixes"; clusters (3) and (4) and the
remaining gate/name divergences are also fixed in the working tree (items 4, 6,
7, 8, 10 and 11), so the "still open" notes in the tables below describe the
pre-fix server and are kept for the record. No recommendation in this report is
still open.

One divergence is already known and being fixed in a separate change:
`servergrouplist` / `channelgrouplist` are refused to a Guest on litespeak with
`2568` (`failed_permid` 153 / 156) while the official server serves both. That
measurement is recorded below but is out of scope for this report's fixes.

The measurements below describe the server at the time of the audit. The
refusal-semantics fixes (items 1, 2, 3, 5 and 9 of the recommendations: the
missing `return_code`, the Guest `complainadd` / direct message / upload /
`getconnectioninfo` / channel-commander refusals), the gate/name fixes (items
4, 6, 7, 8 and 11) and the stock-group alignment (items 4 and 10) are applied in
the working tree; the measurement rows are left as recorded so the comparison
stays reproducible.

## Measured verb answers

Guest = anonymous client, default group. Admin = Server Admin (official: the
promoted client `风的尽头是故里`; litespeak: the first client, promoted by the
bootstrap key). `2568 perm=N` is `error id=2568` with `failed_permid=N`; a
plain `2568` without a permission means the error packet carried no
`failed_permid`. Values in the "note" column are observations, not judgements.

| verb | guest official | guest litespeak | admin official | admin litespeak | note |
|---|---|---|---|---|---|
| `serverinfo` | 2568 perm=25 | 2568 perm=25 | ok | ok | same |
| `channellist` | 2568 perm=27 | 2568 perm=27 | ok | ok | same |
| `clientlist` | 2568 perm=29 | 2568 perm=29 | ok | ok | same |
| `clientdblist` | 2568 perm=31 | 2568 perm=31 | ok | ok | same |
| `servergrouplist` | ok | ok | ok | ok | litespeak fixed in working tree; HEAD refused a guest 153. See note below |
| `channelgrouplist` | ok | ok | ok | ok | same caveat as above (HEAD refused 156) |
| `channelinfo` | ok | ok | ok | ok | same |
| `clientinfo` (self) | ok | ok | ok | ok | same |
| `channelfind` | 2568 perm=28 | 2568 perm=28 | other: 768 invalid_channelID | other: 1281 empty | same gate; body differs on no match |
| `clientfind` | 2568 perm=30 | 2568 perm=30 | other: 512 invalid_clientID | other: 1281 empty | same gate |
| `clientdbfind` | 2568 perm=32 | 2568 perm=32 | other: 1281 empty | other: 1281 empty | same |
| `serverrequestconnectioninfo` | 2568 perm=26 | 2568 perm=26 | ok | ok | same |
| `getconnectioninfo` (self) | **ok** | 2568 perm=26 | ok | ok | **guest allowed on official, refused on litespeak**; official gates only the instance-wide `serverrequestconnectioninfo` (26), not this per-client verb |
| `getconnectioninfo` (peer) | ok | 2568 perm=26 | not tested | not tested | same divergence |
| `permoverview` (self) | 2568 perm=192 | 2568 perm=193 (unattributed) | ok | ok | **different permission**: official names `_view` (192), litespeak names `_own` (193) and drops `return_code` |
| `servergroupclientlist` | 2568 perm=155 | 2568 perm=155 | ok | ok | same |
| `channelgroupclientlist` | 2568 perm=158 | 2568 perm=158 | other: 1281 empty | ok | same gate; admin body differs (official has no channel-group rows to list, litespeak returns its own) |
| `iconlist` | other: 256 command_not_found | other: 1281 empty | other: 256 command_not_found | other: 1281 empty | **litespeak implements a verb 3.13.9 does not have** |
| `ftgetfilelist` | other: 1281 empty | other: 1281 empty | other: 1281 empty | other: 1281 empty | same on an empty directory; both return `ok` when the directory has a file |
| `ftgetfileinfo` (missing file) | other: 2052 file_input/output_error | other: 2051 invalid_id | other: 2052 | other: 2051 | same gate (guest allowed on both); only the error code differs |
| `banlist` | 2568 perm=211 | 2568 perm=211 | other: 1281 empty | other: 1281 empty | same |
| `complainlist` | 2568 perm=208 | 2568 perm=208 | other: 1281 empty | other: 1281 empty | same |
| `logview` | 2568 perm=44 | 2568 perm=44 | ok | ok | same |
| `hostinfo` | 2568 perm=2 | 2568 perm=2 | 2568 perm=2 | 2568 perm=2 | same; even Server Admin lacks it |
| `instanceinfo` | 2568 perm=2 | 2568 perm=2 | 2568 perm=2 | 2568 perm=2 | same |
| `permissionlist` | ok | ok | ok | ok | same (voice client gets its own table) |
| `version` | ok | ok | ok | ok | same |
| `whoami` | ok | ok | ok | ok | same |
| `serverlist` | 2568 perm=3 | **ok** | 2568 perm=3 | **ok** | **guest/admin both allowed on litespeak, refused on official**; now gated on 3, operator overlay carries it |
| `bindinglist` | 2568 perm=4 | 2568 perm=4 | 2568 perm=4 | 2568 perm=4 | same |
| `apikeylist` | other: 1281 empty | 2568 perm=42 | other: 1281 empty | ok | **guest refused on litespeak, allowed on official; admin gate differs too** |
| `queryloginlist` | other: 2 not_implemented | 2568 perm=16 | other: 2 not_implemented | 1281 empty | **verb not implemented on 3.13.9 at all** |
| `servertemppasswordlist` | 2568 perm=78 | 2568 perm=77 (unattributed) | other: 1281 empty | other: 1281 empty | **different permission and no `return_code`** |
| `ftlist` | 2568 perm=234 | 2568 perm=234 | other: 1281 empty | other: 1281 empty | same |
| `tokenlist` / `privilegekeylist` | 2568 perm=38 | 2568 perm=38 | other: 1281 empty | ok | same gate; empty-list body differs |
| `servergroupsbyclientid` | ok | ok | ok | ok | same |
| `clientgetnamefromdbid` | ok | ok | ok | ok | same |
| `clientgetdbidfromuid` | other: 512 invalid_clientID | other: 1281 empty | not tested | not tested | both refuse an unknown uid, different code |
| `clientgetids` | other: 1281 empty | other: 1281 empty | not tested | not tested | same |
| `complainadd` (peer) | **ok** | **2568 perm=206** | ok | ok | **guest allowed on official, refused on litespeak** |
| `sendtextmessage targetmode=2` | ok | ok | ok | ok | same |
| `sendtextmessage targetmode=3` | 2568 perm=218 | 2568 perm=218 | ok | ok | same |
| `sendtextmessage targetmode=1` (self) | **ok** | **2568 perm=216** | not tested | not tested | **guest DM allowed on official, refused on litespeak** |
| `sendtextmessage targetmode=1` (peer) | ok | 2568 perm=216 | not tested | not tested | same as above |
| `clientpoke` | ok | ok | ok | ok | same |
| `clientkick` reasonid=5 | 2568 perm=199 | 2568 perm=198 (unattributed) | not tested | not tested | **different permission id, no `return_code`** |
| `clientkick` reasonid=4 | 2568 perm=201 | 2568 perm=200 (unattributed) | not tested | not tested | **different permission id, no `return_code`** |
| `clientmove` (self, to another channel) | ok | ok | ok | ok | same |
| `clientmove` (someone else) | 2568 perm=204 | 2568 perm=204 | not tested | not tested | same gate |
| `clientedit` (own description) | 2568 perm=229 | 2568 perm=230 | not tested | not tested | **different permission** (`_own` 229 vs `_dbproperties` 230); fixed, now names 229 |
| `clientedit` (peer description) | 2568 perm=229 | 2568 perm=230 | not tested | not tested | same divergence; official names `_own` even for a peer; fixed, now names 229 |
| `clientdbedit` (peer description) | 2568 perm=230 | 2568 perm=230 | not tested | not tested | same |
| `clientupdate client_away=1` | ok | ok | ok | ok | same |
| `clientupdate client_is_channel_commander=1` | ok | 2568 perm=186 (unattributed) | ok | ok | **guest allowed on official, refused on litespeak** |
| `clientupdate client_is_priority_speaker=1` | other: 1538 invalid_parameter | 2568 perm=180 (unattributed) | not tested | not tested | official rejects the field for a query-style caller; litespeak gates it |
| `channelcreate` (temporary, top level) | ok | ok | ok | ok | same |
| `channelcreate` (permanent) | 2568 perm=89 | 2568 perm=89 | ok | ok | same |
| `channelcreate` (child of 1) | 2568 perm=88 | 2568 perm=88 | ok | ok | same |
| `channelcreate` (codec 5, opus music) | 2568 perm=97 | 2568 perm=97 (unattributed) | ok | ok | same gate, litespeak no `return_code` |
| `channeledit` (topic on own channel) | 2568 perm=113 | 2568 perm=124 | ok | ok | **litespeak named the blanket modify power (124)**; fixed, now names 113 |
| `channeledit` (name) | 2568 perm=112 | 2568 perm=124 | ok | ok | **same divergence**; fixed, now names 112 |
| `channeledit` (description) | 2568 perm=114 | 2568 perm=124 | ok | ok | **same divergence**; fixed, now names 114 |
| `channeledit` (password) | 2568 perm=115 | 2568 perm=124 | ok | ok | **same divergence**; fixed, now names 115 |
| `channeldelete` (default channel) | other: 775 invalid_channel_flags | 2568 perm=128 | not tested | not tested | official reaches its flag check first; litespeak refuses on delete power |
| `channelmove` | 2568 perm=107 (cpid=0) / 2568 perm=88 (cpid=channel) | 2568 perm=124 | ok | ok | **different permission**: official names `b_channel_modify_parent` (107) or the target parent's create right (88); litespeak named `i_channel_modify_power` (124). Fixed, now names 107/88 |
| `banadd` | 2568 perm=212 | 2568 perm=212 | ok | ok | same |
| `serveredit` (name) | 2568 perm=52 | 2568 perm=52 | ok | ok | same |
| `instanceedit` | 2568 perm=21 | 2568 perm=21 | 2568 perm=21 | other: 257 unable_to_bind_network_port | same gate for a guest; the litespeak operator overlay grants `b_serverinstance_modify_settings` (21) to the first admin, so it reaches the handler and fails on the busy port, while a stock admin never gets that far |
| `ftcreatedir` | 2568 perm=246 | 2568 perm=245 (unattributed) | ok | ok | **different permission (needed vs power) and no `return_code`**; fixed, now names 246 |
| `ftdeletefile` | 2568 perm=240 | 2568 perm=239 (unattributed) | ok | ok | **same pattern**; fixed, now names 240 |
| `ftinitupload` | **ok** | 2568 perm=235 (unattributed) | ok | ok | **guest allowed on official, refused on litespeak** |
| `setclientchannelgroup` | 2568 perm=168 | 2568 perm=174 | ok | ok | **different permission** (`i_group_member_remove_power` vs `i_client_permission_modify_power`); fixed, now names 168 |
| `clientaddservergroup` / `servergroupaddclient` | other: 2564 default group forbidden | 2568 perm=166 | not tested | not tested | official has a dedicated refusal for the default group |
| `servergroupadd` | 2568 perm=162 | 2568 perm=162 | ok | ok | same |
| `channelgroupadd` | 2568 perm=163 | 2568 perm=163 | ok | ok | same |
| `servergrouppermlist` | 2568 perm=154 | 2568 perm=154 | ok | ok (empty) | same gate |
| `channelgrouppermlist` | 2568 perm=157 | 2568 perm=157 | ok | ok (empty) | same gate |
| `tokenadd` / `privilegekeyadd` | 2568 perm=39 | 2568 perm=39 | not tested | ok | same gate |
| `custominfo` | 2568 perm=197 | 2568 perm=197 | not tested | not tested | same |
| `customsearch` | 2568 perm=35 | 2568 perm=35 | not tested | not tested | same |
| `customset` | 2568 perm=230 | **ok** | not tested | not tested | **ungated on litespeak**; fixed, now gated on 230 |
| `permget` | 2568 perm=193 | **ok** | not tested | not tested | **ungated on litespeak**; fixed, now gated on 193 |
| `permidgetbyname` | 2568 perm=5 | 2568 perm=6 | not tested | not tested | **different permission** (`b_serverinstance_permission_list` vs `_find`); fixed, now names 5 |
| `servergroupautoaddperm` / `servergroupautodelperm` | 2568 perm=171 | 2568 perm=154 | not tested | not tested | **different permission**; fixed, now names 171 |
| `serversnapshotcreate` | 2568 perm=49 | 2568 perm=49 | **2568 perm=49** | **ok** | **admin allowed on litespeak, refused on official**; fixed, the stock Server Admin no longer grants it |
| `serversnapshotdeploy` | 2568 perm=50 | 2568 perm=50 | 2568 perm=50 | other: 1542 missing parameter | same guest gate; admin reaches the handler on litespeak (no body) |
| `channelsubscribe` / `channelsubscribeall` | ok | ok | ok | ok | same |
| `clientgetvariables` | ok | ok | ok | ok | same |

Notes on the two group-list verbs: the working tree already removes them from
`required_permission`, so the measured `ok` on litespeak reflects the
uncommitted fix. At `HEAD` they are gated on `b_virtualserver_servergroup_list`
(153) and `b_virtualserver_channelgroup_list` (156) and a Guest is refused, which
is the divergence another agent is fixing. Both servers serve them to a Guest,
and the official Guest group (live id 8) contains neither grant, so the verbs are
effectively ungated on the official server for voice clients.

Verbs that could not be tested through the available client, and why:

- `logview`/`hostinfo`/`instanceinfo`/`permissionlist`/`version` on the official
  server intermittently answered `524 client_is_flooding` when a batch exceeded
  its antiflood budget. Each was re-run alone at a 1.3 s gap and the real answer
  is recorded above. On litespeak no antiflood triggered at a 0.3-0.5 s gap.
- `clientkick` on the official server cannot be aimed at a client on the same
  connection, so a second probe held a victim open with `--hold-ms` and the kick
  named its id. The litespeak numbers were taken the same way.
- `serveredit` and `instanceedit` with `properties` are reachable through
  `command::parse`, but the exact `virtualserver_*` / `serverinstance_*` key
  names are not all exposed as typed fields; only the typed forms (name, welcome
  message, max clients, password, filetransfer port) were measured.
- ServerQuery on 10011 was reachable (`version` answered), but no working
  `serveradmin` login was available (`login serveradmin <password>` returned
  `520 invalid loginname or password`), so no verb was measured over query.

## Group-grant table differences

`crates/server/src/stock_groups.rs` was diffed against `perm_server_group` in the
official `ts3server.sqlitedb`, per group. Live groups are `server_id=1`; the
templates and query groups are `server_id=0`.

| Rust function | Official group | rows rust | rows official | difference |
|---|---|---|---|---|
| `guest()` | live Guest, id 8 | 31 | 31 | identical |
| `normal()` | live Normal, id 7 | 61 | 61 | identical |
| `server_admin()` | live Server Admin, id 6 | 413 | 413 | identical |
| `server_admin_template()` | template Server Admin, id 3 | 413 | 413 | identical |
| `admin_server_query()` | Admin Server Query, id 2 | 470 | 470 | identical |
| `guest_server_query()` | Guest Server Query, id 1 | 17 | 17 | identical |

The stock channel-group tables in `world::default_channel_groups` were diffed the
same way against `perm_channel_groups` for the official live groups (5 Channel
Admin, 6 Operator, 7 Voice, 8 Guest): all four grant sets are identical (33, 11, 7
and 2 rows). The grant *content* matches, but the ids differ — litespeak creates
its live channel groups as 199-202 and its live server groups as 211-213, where a
stock 3.13.9 uses 5-8 and 6-8. That id difference shows up in `servergrouplist` /
`channelgrouplist` output but not in any permission decision.

Every regular group table is now row for row identical to the live database. The
three differences the earlier diff found are fixed in the working tree:

- Live Server Admin (id 6) now carries `i_client_max_clones_uid = 10` and
  `i_needed_modify_power_channel_create_private = 75`, and no longer grants
  `b_virtualserver_snapshot_create` / `b_virtualserver_snapshot_deploy`. Those two
  rights live in Admin Server Query (100 each on the live server), so a stock
  Server Admin is refused `serversnapshotcreate` and a query login is allowed it.
- The Server Admin template (id 3) and Admin Server Query (id 2) each gained
  `i_needed_modify_power_channel_create_private` (75 and 100).

The one honest limitation is the Grant-Power for `b_channel_create_private`:
`b_channel_create_private` has no entry in the official 3.13.9 `permissionlist`
(so no official numeric id), yet the live group tables still carry its
Grant-Power. This server stores it under the synthetic key
`GRANT_POWER_BASE + 88` (100088) so the Grant-Power ceiling works, but
`permissions::is_wire_known` stays false for that key: the permission lists a
group editor reads (`servergrouppermlist` and friends) and snapshots drop the
row, and `wire_id` is never asked to invent a number for it. The bare name
`b_channel_create_private` still resolves to no Grant-Power, so a write for the
permission cannot land on its Grant-Power key. (`permoverview`/`permfind` call
`wire_id` directly and so render the synthetic key as its raw number, the same
way they already render any id-less permission; the stored-row lists do not.)

## Gating-table differences

`required_permission` and `field_refusal` in `crates/server/src/commands.rs` were
read against the measured answers. The gates that disagreed with the official
server (all fixed in the working tree; the entries record the divergence):

- **Ungated on litespeak, gated on official.** (All fixed.)
  - `serverlist`: no entry, so anyone may run it; official needs
    `b_serverinstance_virtualserver_list` (3). The verb is now gated on it, and
    the operator overlay carries the right so the voice admin and the desktop
    client's server list still work.
  - `serversnapshotcreate`: gated on `b_virtualserver_snapshot_create` (49), which
    the stock Server Admin table wrongly granted (above); official puts it in
    Admin Server Query, so a stock Server Admin is refused. Now fixed by removing
    the two snapshot grants from `server_admin()`; the query group keeps them.
  - `customset`: no entry; official needs `b_client_modify_dbproperties` (230).
    Now gated on it.
  - `permget`: no entry; official needs `b_client_permissionoverview_own` (193)
    for a self-query. Now gated on it.
- **Gated on litespeak, allowed on official.** (All five fixed in the working
  tree.)
  - `complainadd`: was gated on `i_client_complain_power` (206) as a boolean; the
    official server treats it as a *power* compared against the target's
    `i_client_needed_complain_power`, and a Guest (both 0) is allowed. The gate
    is gone; the handler comparison decides.
  - `sendtextmessage targetmode=1`: was gated on
    `i_client_private_textmessage_power` (216) as a boolean; official compares it
    against the target's needed power and allows a Guest-to-Guest direct message.
    The gate is gone; `send_text` compares.
  - `ftinitupload`: the `ft_gate` required the power to be present
    (`caller >= 1`), so a Guest (no `i_ft_file_upload_power`) was refused;
    official allows a Guest upload (the needed power is 0 and presence is not
    required). `ft_gate` now takes a `presence` flag that only upload clears;
    `ftcreatedir`/`ftdeletefile` keep the rule and still refuse a Guest, as
    official does.
  - `getconnectioninfo`: shared the `serverrequestconnectioninfo` arm and was
    gated on `b_virtualserver_connectioninfo_view` (26), so a Guest was refused;
    official answers this per-client verb to a Guest and gates only the
    instance-wide `serverrequestconnectioninfo`. The arm is split and
    `getconnectioninfo` is ungated.
  - `clientupdate client_is_channel_commander`: `client_update` gated it on
    `b_client_use_channel_commander` (186) inline (not in
    `client_field_permission`); official accepts the field from a Guest. The
    inline check is gone; the priority-speaker flag keeps its own permission.
- **Right verb, wrong permission named.** (All fixed.)
  - `channeledit`: was gated on `i_channel_modify_power` (124) for every field;
    official names `b_channel_modify_name` (112), `_topic` (113),
    `_description` (114) and `_password` (115) per field. The command-level gate
    is gone; `field_refusal` decides per field. The separate channel-tier check
    (`i_channel_modify_power` against `i_channel_needed_modify_power`) stays in
    the handler and still names 124 when it fires.
  - `channelmove`: was gated on `i_channel_modify_power` (124); official names
    `b_channel_modify_parent` (107) when the new parent is the root, and the
    target parent's `b_channel_create_child` (88) when it is another channel. The
    gate is now in the handler, resolved against the target parent's context.
  - `clientedit`: was gated on `b_client_modify_dbproperties` (230); official
    names `b_client_modify_own_description` (229) — measured for both your own and
    a peer's description. The command gate is gone and `field_refusal` names 229
    for `clientedit` unconditionally. `clientdbedit` keeps the
    `b_client_modify_dbproperties` (230) gate on both servers.
  - `clientkick`: the handler named `i_client_kick_from_server_power` (198) or
    `_channel_` (200); official names the *needed* power (199 / 201), which is the
    side the comparison failed on. The handler now names the needed side.
  - `setclientchannelgroup`: was gated on `i_client_permission_modify_power`
    (174); official names `i_group_member_remove_power` (168) (or add, 166). The
    gate now uses the remove power.
  - `permidgetbyname`: was gated on `b_serverinstance_permission_find` (6);
    official names `b_serverinstance_permission_list` (5). The gate now uses 5;
    `permidbyname` (the litespeak alias) shares it.
  - `servergroupautoaddperm` / `servergroupautodelperm`: were gated on
    `b_virtualserver_servergroup_permission_list` (154); official names
    `b_permission_modify_power_ignore` (171). The shared arm is split:
    `servergrouppermlist` keeps 154, the batch verbs use 171, and the operator
    overlay carries 171 so the voice admin can still use them.
  - `ftcreatedir` / `ftdeletefile`: the `ft_gate` named the *power* (245 / 239);
    official names the *needed* power (246 / 240). The gate now names the needed
    permission for every `ft*` verb.
- **Missing `return_code` on the refusal.** `missing_permission_packet` takes the
  request's `return_code` and was called with `""` in 18 places. A client that sent
  `return_code` could not match the answer, so `crates/client` reports the command
  as `no-answer` and the error arrives as an unattributed `command_error`. This
  was observed for `clientkick`, `permoverview`, `servertemppasswordlist`, the
  codec fields of `channelcreate`, `clientupdate` (channel commander / priority
  speaker) and all three `ft*` write verbs. Fixed: `Dispatcher::handle` echoes the
  request's `return_code` on the refusal packet the handler pushed, so the call
  sites no longer need it.
- **Verbs litespeak implements that 3.13.9 does not.** `iconlist` answers
  `database_empty_result` on litespeak and `256 command not found` on official.
  `queryloginlist` is `2 not_implemented` on official and gated on
  `b_serverquery_login_list` (16) on litespeak.

## Recommended fixes

Ordered by user impact (most visible breakage first). Every item is marked
**done**: the refusal-semantics and gate/name fixes were applied by earlier
changes, and the stock-group alignment (items 4 and 10) by this one.

1. **done** — Echo `return_code` on every permission refusal.
   `Dispatcher::handle` now patches the request's `return_code` onto the refusal
   packet the handler pushed, so all the `missing_permission_packet(…, "")` call
   sites are covered without threading the code through each handler. The
   talk-power refusal (which pushes nothing) still gets it from `error_packet`.
2. **done** — Allow a Guest to `complainadd` and to send a direct message. The
   command-level boolean gates are gone; `complain_add` and `send_text` compare
   `i_client_complain_power` / `i_client_private_textmessage_power` against the
   target's needed power, which a Guest (both 0) passes.
3. **done** — Dropped the "power must be present" rule for `ftinitupload` only;
   `ftcreatedir` / `ftdeletefile` keep it and still refuse a Guest, matching the
   official server.
4. **done** — Gate `serverlist` on
   `b_serverinstance_virtualserver_list` (3), with the right added to the
   operator overlay, and removed the two snapshot grants from the live Server
   Admin table so `serversnapshotcreate` matches the stock refusal. The rights
   live in Admin Server Query, which keeps 100 on both; the overlay carries them
   too, so the voice operator keeps the verbs the missing query login would
   otherwise take away. `b_serverinstance_textmessage_send` (`gm`) joined the
   overlay for the same reason.
5. **done** — Stopped gating the per-client `getconnectioninfo`; only
   `serverrequestconnectioninfo` needs `b_virtualserver_connectioninfo_view` (26).
6. **done** — Name the field's own permission for `channeledit` (112/113/114/115)
   and `b_channel_modify_parent` (107) / the parent's `b_channel_create_child`
   (88) for `channelmove`, instead of `i_channel_modify_power` (124).
7. **done** — Gate `customset` on `b_client_modify_dbproperties` (230) and
   `permget` on `b_client_permissionoverview_own` (193).
8. **done** — Name `b_client_modify_own_description` (229) for `clientedit`, the
   needed kick power (199/201) for `clientkick`, and
   `i_group_member_remove_power` (168) for `setclientchannelgroup`.
9. **done** — Let a Guest set `client_is_channel_commander`; the flag is no longer
   gated on `b_client_use_channel_commander`. The priority-speaker flag keeps its
   own permission.
10. **done** — Added `i_client_max_clones_uid = 10` and
    `i_needed_modify_power_channel_create_private = 75` to the live Server Admin
    table, and the Grant-Power to the Server Admin template (75) and Admin Server
    Query (100). The Grant-Power for `b_channel_create_private` is stored under
    the synthetic key `GRANT_POWER_BASE + 88` so the ceiling works; it has no
    official id, so it is never sent (`is_wire_known` is false for it).
11. **done** — Align the remaining permission *names* on refusal:
    `permidgetbyname` (5 not 6), `servergroupautoaddperm`/`delperm` (171 not 154),
    and `ftcreatedir`/`ftdeletefile` (needed 246/240, not power 245/239).

## How this was measured

Both servers were driven by `crates/client`'s lower-level `session::Connection`,
because `Handle`'s command surface does not expose every verb (for example
`servergrouplist` is sent only during the join, and `iconlist`/`queryloginlist`
have no typed command). A throwaway example,
`crates/client/examples/permission_audit_probe.rs` (deleted after use), connected,
waited for the book, and then sent each line of a script verbatim with a
`return_code`, printing `RESULT <name> ok` or
`RESULT <name> err id=<n> perm=<p> msg=<m>` per command. It substituted `$SELF`,
`$SELFDB`, `$SELFCHANNEL` and `$CH:<channel name>` so the same script works on
both servers.

Official server: `local/ts3server/teamspeak3-server_mac/ts3server` on
`127.0.0.1:9987`, already running and left untouched except for the temporary
channels, groups, complaints, bans, tokens and client rows this audit created, all
of which were deleted afterwards through the protocol and verified against
`ts3server.sqlitedb` (`channels`, `groups_server`, `groups_channel`,
`perm_server_group`, `perm_channel_groups`, `complains`, `bans`, `tokens` all
back to their original contents). The Server Admin identity is the client already
promoted in that database (`风的尽头是故里`, uid
`OlWxwHgy9gBK6YjhfPON7X/iZ2A=`), read from the stock client's `settings.db`. Note
that this live server uses the stock 3.13.9 group ids (6 Server Admin, 7 Normal,
8 Guest); the `local/ts3server/backups/` copy uses 211/212/213, which are the ids
`litespeak-server` assigns, so it is not a stock reference and was not used as
one.

litespeak server: built with `cargo build -p litespeak-server` and run as a
throwaway instance:

```text
rm -rf /tmp/ls-audit3 && mkdir -p /tmp/ls-audit3/files
LITESPEAK_SERVER_STATE=/tmp/ls-audit3/state.json \
LITESPEAK_FILES_DIR=/tmp/ls-audit3/files \
LITESPEAK_QUERY_PORT=0 LITESPEAK_FT_PORT=0 \
LITESPEAK_HTTP_PORT=off LITESPEAK_SSH_PORT=off \
./target/debug/litespeak-server 127.0.0.1:29492
```

The admin probes used a Server Admin that holds the per-client **operator
overlay** (the instance verbs: `hostinfo`, `instanceinfo`, `instanceedit`,
`bindinglist`, `serverlist`, `gm`, the two snapshot verbs, `apiserver*`). That
overlay is granted to the first Server Admin
to join a run, i.e. the client that is promoted when the server starts empty;
a Server Admin who only redeemed the bootstrap key does **not** get it, so their
`instanceedit`/`hostinfo` come back `2568` instead of reaching the handler. The
admin column above is the overlay-carrying admin, which is the one a stock client
gets after a normal first join. Guest probes ran on the same instances after an
admin already existed, so they were never accidentally promoted (an earlier run
that reused the single-use token did measure guests as admins; those numbers were
discarded and re-measured on clean instances).

Probe invocations:

```text
P=./target/debug/examples/permission_audit_probe
$P --gen-identity                     # generate a persistent identity
$P --uid <counterVkey>                # print the identity's uid
$P 127.0.0.1:9987  --nick audit-guest --gap-ms 1300 --commands script.txt
$P 127.0.0.1:9987  --nick '风的尽头是故里' \
   --identity "$(cat admin_identity.txt)" --gap-ms 1300 --commands script.txt
$P 127.0.0.1:29492 --nick ls-admin \
   --identity "$(cat admin_identity.txt)" --gap-ms 400 --commands script.txt
$P 127.0.0.1:9987  --nick audit-victim --hold-ms 90000   # a peer to act on
```

The script used `$SELF`, `$SELFDB`, `$SELFCHANNEL`, `$CH:<name>` and
`$ADMINGROUP` (6 on the official server, 211 on litespeak) so one script could be
run unchanged on both. A refusal that arrives without a `return_code` is printed
as `RESULT <name> no-answer (unattributed err id=<n> perm=<p>)`: the probe reads
the error packet directly instead of matching it to the request, which is exactly
the condition the report flags.

The official server's antiflood budget required a 1.3 s gap between commands and
occasionally a retry; the litespeak instance tolerated 0.3-0.5 s. Group tables
were diffed with a Python script that parsed the `Row` arrays out of
`stock_groups.rs` and `world::default_channel_groups`, and compared them against
`select server_id, id1, perm_id, perm_value, perm_negated, perm_skip from
perm_server_group` and `perm_channel_groups` in the read-only SQLite database.

Every throwaway litespeak instance was stopped, `/tmp/ls-*` was removed, and the
probe example (`crates/client/examples/permission_audit_probe.rs`) was deleted;
`crates/client/examples/` went with it because the probe was its only file.
`git status --short` shows only `docs/permission-audit.md` as new, plus the
pre-existing unrelated changes in `shells/desktop`, `crates/client/src/conn.rs`,
`crates/server/src/commands.rs`, `crates/server/tests/permission_matrix.rs` and
`docs/server.md`. The `commands.rs` and `docs/server.md` edits are another
agent's concurrent work on the two group-list verbs; this audit did not touch
them.
