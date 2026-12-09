# The Rust server

`crates/server` is a TeamSpeak 3 server written from the client's side of the
protocol. It exists because everything in this repository up to now spoke *to* a
server; nothing answered as one. The crate reuses the protocol engine in
`crates/protocol/tsproto` and implements the half that engine does not: what
to say, and in what order.

Run it with:

```text
cargo run -p litespeak-server --bin litespeak-server -- 0.0.0.0:9987
```

or, to migrate from an official server, with its ini:

```text
cargo run -p litespeak-server --bin litespeak-server -- --config /srv/teamspeak/ts3server.ini
```

## Configuration

The voice address is the positional argument. `--config ts3server.ini` reads an
official ini for the ports and the SQLite database, and is described under
[Migrating from an official server](#migrating-from-an-official-server).
Everything else is an environment variable, so a service manager can set them
without rewriting a command line.

| Variable | Default | What it does |
| --- | --- | --- |
| `LITESPEAK_SERVER_STATE` | `litespeak-server.json` | The JSON state file when no `--config` is given. |
| `LITESPEAK_VOICE_PORT` | `9987` | The voice UDP port. `0` asks the OS. Overrides the ini. |
| `LITESPEAK_FT_PORT` | `30033` | The file-transfer port. `0` asks the OS. Overrides the ini. |
| `LITESPEAK_FILES_DIR` | `files` | Where channel file trees live. Overrides the ini's directory. |
| `LITESPEAK_QUERY_PORT` | `10011` | The ServerQuery port. `0` asks the OS. Overrides the ini. |
| `LITESPEAK_QUERY_USER` | `serveradmin` | The ServerQuery login name. |
| `LITESPEAK_QUERY_PASSWORD` | *(unset)* | The ServerQuery password. **Unset disables login.** |
| `LITESPEAK_QUERY_ALLOWLIST` | *(none)* | Query IP allowlist file. With `--config`, the ini directory's `query_ip_allowlist.txt` is used. |
| `LITESPEAK_QUERY_DENYLIST` | *(none)* | Query IP denylist file; the ini directory's `query_ip_denylist.txt` is used with `--config`. |
| `RUST_LOG` | `info` | Log filter; `litespeak_server=debug` for the command trace. |

With port `0` the server prints the port it bound on stdout (`litespeak-port`,
`litespeak-ft-port`, `litespeak-query-port`), which is what a supervisor needs to
read back.

## Why `tsproto` but not `tsclientlib`

`tsproto` is direction-agnostic. `Connection::new(is_client, …)` drives either
end, and the packet codec, resender, encryption, licence parsing and packet
constructors all work for a server unchanged. `tsclientlib` is not: its
`Connection` is a *client session* — connect, follow the book, send commands —
and a server needs the opposite state machine.

So the crate depends on `tsproto` and implements the session itself. The split is
the same one upstream uses: `tsproto` is the protocol, `tsclientlib` is one user
of it.

## The handshake

The exchange is in `crates/server/src/handshake.rs`, and the client half it
mirrors is `crates/protocol/tsproto/src/client.rs`:

```text
  client                          server
  Init0  version, ts, random0  ->
                                 <-  Init1  random1, random0_r
  Init2  version, random1, r0r ->
                                 <-  Init3  x, n, level, random2   (RSA puzzle)
  Init4  y, alpha, omega, ip    ->
                                 <-  initivexpand2  l, beta, omega, proof, root
  clientek ek, proof            ->
                                 <-  initserver
```

Two things about the order are load-bearing, and both were wrong first:

- **The IV cannot be computed at `Init4`.** The client picks its ephemeral key
  only after reading `initivexpand2`, so `answer_init4` returns the packet and
  `answer_clientek` derives the IV later. Getting this wrong is not a compile
  error — it silently derives an IV the client never agrees with, and every later
  packet fails its MAC.
- **`c_id` stays 0 until `initserver`.** The client stamps 0 on everything until
  that packet tells it its id. The server checks the header against
  `ConnectedParams::c_id`, so assigning the id earlier rejects the next packet.

### The licence

The client verifies two things in `initivexpand2`:

1. `proof` is the server's long-term key's ECDSA signature over `l`.
2. The ephemeral key derived from `l` is the one used for the shared secret.

The second is the subtle one. A licence block stores a *public* key, and the
point a chain derives to is

```text
derived_pub = block_pub * hash_key + parent_pub
```

so the server cannot simply put its ephemeral public key in the block and keep
the matching private key. It does what TeamSpeak does: the block carries a seed
public key, and the private key that belongs to the derived point is

```text
derived_priv = seed_priv * hash_key + root_priv
```

A chain built under a root this server generates is only usable by a client that
honours the `root` argument. tsproto does; the stock 3.6.2 desktop client does
not — it always derives from TeamSpeak's hardcoded root, which is why a
self-signed chain produced a wrong-MAC there.

So this server sends the same chain a stock **unlicensed** 3.13.9 sends: the
fixed Server block TeamSpeak embeds in the official binary (issuer `Anonymous`,
type `Default`, 32 slots, valid 2022-02-01..2027-07-01), followed by a fresh
Ephemeral block per handshake. The fixed block's derived private scalar, `K1`,
is also embedded in that binary and is what makes the derivation work:

```text
derived_priv = ephemeral_seed * sha512(ephemeral_block) + K1
```

This is TeamSpeak's fallback material, not a licence granted to this project.
The choice to use it is the operator's; a real `licensekey.dat` remains the
legally clean path, and a future official build may change the block. Unit tests
pin that the client's derivation and our private key land on the same point, and
that `proof` verifies against the server identity. If the fixed block is
unusable (expired), `licence.rs` falls back to a self-signed chain and logs it;
stock clients then reject that chain again.

## The world

`world.rs` holds channels, clients and the two group lists behind one mutex. That
is the whole consistency story: TeamSpeak has one authoritative list, so every
session reads and writes the same one instead of keeping a copy to reconcile.

A virtual server's own settings — host message, banner, flood limits, default
groups, quotas, log flags — live in `settings.rs` as one `ServerSettings` block.
`serveredit` writes it and `serverinfo` and `initserver` read it, so a property a
shell sets is the property a client sees; the alternative is answering `ok` and
then reporting the stock value forever. Every field is `#[serde(default)]`, so a
state file written before a setting existed still loads with that setting at its
stock value.

Settings that change behaviour are not decorative:

- `default_server_group` / `default_channel_group` decide what a new client
  joins.
- `virtualserver_maxclients` is capped at 32, the unlicensed 3.13.9 limit:
  `serveredit` above that answers `accounting_slot_limit_reached` (0x0b01)
  instead of silently clamping, which is what a stock server does.
- `codec_encryption_mode`: 0 lets each channel's `channel_codec_is_unencrypted`
  decide, 1 forces voice unencrypted, 2 forces it encrypted. The value lives in
  world state, so a `serveredit` is announced in `notifyserveredited` and
  replies change immediately; anything outside 0..2 is refused with
  `invalid parameter`. The per-channel flag is stored, survives create/edit and
  the database round trip, and turning encryption on needs
  `b_channel_modify_make_codec_encrypted`. On the wire the relay sets the
  `UNENCRYPTED` header flag when the policy says plaintext (each listener's
  shared MAC, no encryption), and keeps encrypting per listener otherwise; an
  unencrypted uplink is dropped when the target channel requires encryption
  instead of being silently re-encrypted. The payload is never decoded or
  re-encoded.
- `reserved_slots` adds seats only a client with `b_client_use_reserved_slot`
  may take.
- `needed_identity_security_level` refuses a weak key with
  `client could not validate identity`, carrying the level in `msg` so the
  client can raise its own.
- `complain_autoban_count` / `complain_autoban_time` / `complain_remove_time`
  turn standing complaints into a time-limited ban.
- `upload_quota` refuses an upload that would exceed it with
  `file transfer server quota exceeded`, and the byte totals it is checked
  against are reported by `serverinfo`.
- `download_quota` refuses a download the same way, checked against the download
  total.
- `channel_temp_delete_delay_default` is copied into a new temporary channel that
  does not name its own `channel_delete_delay`. A permanent channel gets `0`.
  Deletion itself is not timed: a session's end removes a client, not a timer.
- `min_clients_in_channel_before_forced_silence` mutes a channel that holds
  **more** clients than it allows. The direction is the easy thing to get
  backwards: a stock server reports 100 and still carries voice in a two-person
  channel, and the documented way to *remove* forced silence is to raise it to
  99999. `channel_forced_silence` in `channellist` / `channelinfo` is computed
  from the same predicate, so the tree and the audio agree. `0` disables the
  check rather than muting everything. A priority speaker and a client granted
  `client_is_talker` are exempt: both flags exist so their holder is heard in a
  crowded channel, so silencing them would make the flag decorative.
- `max_download_bandwidth_total` / `max_upload_bandwidth_total` pace the
  file-transfer loop: the copy is done in chunks and each chunk waits until the
  running byte count divided by the cap has elapsed. The value is read per
  transfer, so `serveredit` changes it live. `0` is unlimited.
- `log_client` / `log_query` / `log_channel` / `log_permissions` / `log_server` /
  `log_filetransfer` decide which lines `logview` can return. `log.rs` is a
  bounded ring of the last 1024 lines; channel, client, permission and
  file-transfer changes are recorded with their category, and `log_server` is the
  catch-all that covers the specific ones. `logview` reports `last_pos`,
  `file_size` and the lines, so a shell can page and detect whether it has
  everything.

## Settings the client acts on

Two groups of settings are stored, persisted and reported, and the *client* is
what gives them meaning. They are not unenforced work: the server's whole job
for them is to hold the value and hand it over, and each is pinned by a test
that edits it and reads it back.

| Setting | Who acts on it |
| --- | --- |
| `priority_speaker_dimm_modificator` | The client. A gain in **dB** applied to every speaker *except* the priority speaker while one is talking; the stock value is `-18.0` (about an eighth of the linear amplitude, so the priority speaker is clearly louder). The server cannot apply it: it relays encoded Opus packets untouched, and scaling loudness means multiplying a *decoded* sample stream — decoding and re-encoding every packet for every listener would add latency, lose quality, and cost CPU per listener. So the client mixes, and the server's job is to hold the value and hand it over in `serverinfo` / `initserver`. That is all the value itself needs. The *flag* is a different matter and the server does enforce it: `client_is_priority_speaker` needs `b_client_is_priority_speaker` to set, and a priority speaker is exempt from forced silence (see below). |
| `weblist_enabled`, `hostmessage`, `hostbanner_*`, `hostbutton_*`, `icon_id`, `nickname`, `name_phonetic`, `autostart` | The client. Banners, buttons, the host message, the icon and the phonetic name are drawn by the client from what `serverinfo` / `initserver` report. `autostart` is stored and reported the same way, gated on `b_virtualserver_modify_autostart`. `min_client_version` is gated on `b_virtualserver_modify_min_client_version` *and enforced*: a client whose announced `[Build: N]` is below it is refused with `client_version_outdated` (0x020a), which is why it is not in this table's store-only category. `serveredit` stores the whole set and a test round-trips every field, so a property added to one side and forgotten in the other fails there. |

There is no third category. A setting that changes what the *server* does is
enforced, and the list above is only the settings where the server is a
store-and-forward for the client.

### The priority-speaker dimm factor

TeamSpeak spells "dim" as `dimm`, and the field is
`virtualserver_priority_speaker_dimm_modificator`, an `f32` in decibels. The
stock value is `-18.0`: while a priority speaker talks, every other voice in the
channel is attenuated by 18 dB, which is roughly an eighth of the linear
amplitude. It is the same number a real 3.13.9 sends in `initserver`, and the
tests pin that.

The server stores it (`ServerSettings`, `#[serde(default)]` so an old state file
still loads), accepts it on `serveredit`, and reports it in `serverinfo` and
`initserver` to four decimal places. It cannot *apply* it, and that is a property
of the audio path rather than a missing feature: the server forwards Opus packets
byte for byte (see [Voice](#voice)), and a gain is a multiplication on decoded
samples. Applying it server-side would mean decoding each packet, scaling it
differently for every listener, and re-encoding — latency, quality loss, and CPU
that grows with the listener count, for an effect the client already produces
correctly at playback time.

What the server *does* enforce is who may be a priority speaker and what the flag
is worth: setting `client_is_priority_speaker` needs
`b_client_is_priority_speaker`, and a priority speaker (like a client granted
`client_is_talker`) is exempt from
`min_clients_in_channel_before_forced_silence`. A crowded channel quiets normal
speech; the priority speaker is exactly who it is meant to let through.

`servernotifyregister` / `servernotifyunregister` are enforced on the query
transport. A query connection starts with no subscriptions, registers a
category (`server`, `channel` with an optional `id`, `textserver`,
`textchannel`, `textprivate`) and from then on receives only matching
notifications, written to its socket between command answers.
`event=server` is the superset of `event=channel`, and `event=channel` without
an `id` is every channel. An unknown event name, `textchannel` without an `id`,
or a registration before `login` is refused rather than accepted-and-ignored.
A *client* connection is still refused with `invalid client type`, which is what
a real server does: a client subscribes with `channelsubscribe` and its book
already receives every broadcast, so accepting the query command there would
claim a registration that does not exist.

Text messages need one more distinction. A connected client is never filtered —
that is what makes its book correct — so a channel chat sent with
`broadcast_event` would reach clients in *other* channels. Channel and private
chat therefore go to the recipients by id (as before) plus
`World::notify_queries`, which delivers only to query subscribers of that
category.

`setconnectioninfo` stores the client's own connection measurements, so
`getconnectioninfo` reports them instead of zeros.

## Broadcasts

`serveredit` answers with one `notifyserveredited` broadcast to the edited
server's clients, carrying the invoker and `reasonid=10` exactly as a stock
server does. This server also fills the declared name/welcome/encryption
fields in that packet, so a client that does not refetch `serverinfo` still
shows the new values. `servervariables` / `servergetvariables` answer
`notifyserverupdated` — not `serverinfo`, whose field set is different, so a
client parsing the reply with the notification's shape would drop it.

Broadcasts cannot go through a `Connection` the world does not own. Each session
registers a queue with the world and selects on it next to its own stream; that
is the only place a `Connection` is touched.

A joining client is replayed the members who were already there, because
broadcasts only reach registered sessions — two clients that finish their
handshakes close together would otherwise each miss the other.

## Replies

`commands.rs` answers the lists a client asks for on connect, plus moves,
nickname and mute changes, channel create/edit/delete, lookups and chat. Two
details decide whether a reply is usable at all:

- **Nameless replies.** A `response=true` message declared without a `notify`
  name is sent as a bare argument list. It cannot start with `name=value`:
  `CommandParser::new` reads the leading alphanumeric run as the command name, so
  the first argument is eaten and a required field goes missing. `wire::nameless`
  writes the leading separator a real server writes.
- **Required attributes.** Those replies need every attribute the declaration
  marks required. `ServerInfoResponse` alone has 73, and one missing or
  unparsable value (`-1` for an unsigned bandwidth field) drops the whole answer.

`tests/reply_contract.rs` pins both against `ts-bookkeeping`'s generated parser —
the same code the client runs on every packet. It also pins the *list shapes* that
a single-row or empty fixture hides: `count` belongs on the first row rather than
in a `|`-part of its own, and a ban with no address still needs a parseable `ip`.
Both were real defects that made a whole list unreadable once the fixture had the
right shape.

## Voice

`session::relay_audio` rewrites the client's `C2S` packet into the `S2C` form the
listener expects. The codec payload passes through untouched, so the speaker's
Opus settings are the listener's, and `from` is filled with the speaker's id.

Two things are deliberately not relayed: a whisper (it names its own targets, and
passing it through would let a speaker reach clients the server never checked)
and the speaker's own voice (a client plays what it receives, so a loopback would
double their audio).

## Permissions

The table in `permissions.rs` is generated from `Permissions.csv` by
`tools/gen-permissions.py`; its internal ids are the 0-based data-row index.
Resolution follows the documented order: a client's own
grants beat its server groups, which beat its channel group, which beats the
channel's own. Each entry can be negated (subtract) or set to stop resolution.

On the wire, numeric ids are the official 3.13.9 numbering
(`official_ids.rs`, generated from a live `permissionlist`, 496 entries including
Grant-Powers). A command may name a permission by `permsid` (a name, the safest
form) or by the official `permid`; permlists, `permissionlist`, `permfind`,
`permoverview` and `failed_permid` all report the official ids a real client
expects. The generated CSV table is still the internal storage key, so old JSON
state keeps working.

`Dispatcher::handle` checks a command's permission *before* its handler runs, so
a refused command never touches the world. The answer is
`error id=2568 … failed_permid=…`, the shape a client turns into "you need
permission X". Moving *yourself* is deliberately not gated on
`i_client_move_power`; otherwise a client could never change channel.

`required_permission` is the command-level gate. A command whose *fields* each
have their own permission is checked field by field as well: `serveredit`,
`channeledit`, `channelcreate`, `clientedit` and `clientdbedit` go through
`field_refusal`, which walks the arguments that were actually sent and refuses
the first one the caller lacks. Renaming a server and changing its password are
therefore separate powers, not one blanket right. The mappings live in
`server_edit_permission`, `channel_field_permission`, `channel_create_permission`
and `client_field_permission`, one row per field, and are transcribed from the
official table.

Two of those maps are not a straight rename of the other:

* `channelcreate` uses the `b_channel_create_with_*` permissions, not the
  `b_channel_modify_*` ones that edit the same attribute afterwards. A stock Guest
  holds several of the create ones (topic, password, maxclients) and none of the
  modify ones, so mapping create onto modify would refuse a guest a channel it is
  allowed to make.
* A client's description is the one field whose permission depends on *whose* it
  is: editing your own needs `b_client_modify_own_description`, editing someone
  else's needs `b_client_modify_description`. `field_refusal` decides that from
  the target's `clid` / `cldbid`.

The codec a channel is created with has its own right, chosen from the codec
number: `b_channel_create_modify_with_codec_*` for the six codecs the protocol
names. A stock Guest holds only the Opus-voice one, so a guest can make a voice
channel but not a music one. The codec's *quality* is bounded by
`i_channel_create_modify_with_codec_maxquality` and its *latency* floored by
`i_channel_create_modify_with_codec_latency_factor_min`, both compared against
the value the client sent — not against the protocol default, because a stock
Guest's cap (7) is below that default (10) and a real 3.13.9 still lets a guest
create a channel without naming a quality. These are caps, so they resolve to the
*highest* value across a client's sources (`State::highest_permission`), not the
sum: two groups granting 7 and 10 mean 10, not 17.

A private channel (`channel_flag_private`) is stored and honoured: it is left out
of `channellist` and out of the tree `channelsubscribeall` pushes, unless the
viewer is in it. A real 3.13.9 hides it the same way — a guest on a stock server
does not see a private channel it has not joined. Creating one needs
`b_channel_create_private`.

Some gates are in the handler rather than in `required_permission`, because they
depend on what the command is aimed at:

* `clientupdate client_is_priority_speaker=1` needs `b_client_is_priority_speaker`.
  The flag exempts its holder from forced silence, so it is not a cosmetic
  self-set field.
* `clientedit client_is_talker=1` needs `i_client_talk_power`. That is the
  approve step of the talk-request dance; a client can *ask* with
  `client_talk_request`, but only a holder of the power can *grant*.
* `channeledit`/`channelcreate` with a non-zero `channel_needed_talk_power` need
  `b_channel_modify_needed_talk_power`, so a guest cannot lock a channel or open
  one that was gated.
* `clientinfo` shows a peer's address only to a holder of
  `b_client_remoteaddress_view`; the rest of the row is readable.

A handler that refuses pushes the same `error id=2568` packet, so the wire form
is identical whether the check ran before the handler or inside it.

### The needed-power rule

The `i_*_power` permissions are thresholds, not booleans. Acting on another
client compares the invoker's power against the *target's* `i_*_needed_*_power`:

```text
invoker[i_client_kick_from_server_power] >= target[i_client_needed_kick_from_server_power]
```

The comparison is **equal or greater**, which is the server's own wording in
`doc/permissiondoc.txt`: "You can only successfully issue the action the
permission controls if your power is equal or greater than the associated needed
power", and its kick example repeats "if you have equal or greater power, you
will be able to kick this client". A live 3.13.9 agrees: an admin (kick power 75)
kicks another admin (needed power 75).

An earlier version of this server used strict `>`, on the reasoning that 0 should
not beat 0. That was wrong, and it was caught by the probe rather than by
reading: `tests/probe_power_rules.rs` records the real server's answers. A guest
is kept out by the *needed* side, not by making the comparison strict — a stock
Guest holds `i_client_needed_kick_*` = 25, so a guest's kick power of 0 is below
a peer's floor of 25, while 0 against a floor of 0 is allowed.

`State::can_act_on` is that comparison. It is used by `clientkick` (server and
channel kicks have different powers), `clientpoke`, `clientmove` when moving
someone else, and `banclient`. A kick of yourself never reaches it; a ban of
yourself is allowed, as on a stock server. Complaints and direct messages use the
same rule in their handlers, against `i_client_needed_complain_power` and
`i_client_needed_private_textmessage_power`.

File transfer has one extra condition. `i_ft_*_power` must be *granted* as well
as reach the threshold: a stock Guest resolves `i_ft_file_upload_power` to 0 and
a real 3.13.9 refuses it an upload even though the needed power is also 0. So
`ft_gate` requires the caller's power to be at least 1 **and** at least the
needed power. This is the one place where presence, not just the comparison,
matters.

### The permission audit

`tools/permission-audit.py` lists every permission in `Permissions.csv` and every
one the server actually consults (`known::…()` or `id("…")` outside `perm.rs` and
`permissions.rs`). At the last run it was **245 of 249**. The 3 that are not
consulted fall into families, and each family has a reason:

**ServerQuery verbs (enforced).** A query connection now carries the Admin Server
Query grant set (`admin_server_query_grants`, the server-admin set plus the
instance verbs) instead of running as the bypassing client 0. Its query-only
verbs are gated on that set: `login` on `b_serverquery_login`, `help` on
`b_serverinstance_help_view`, `version` on `_version_view`, `serverlist` on
`_virtualserver_list`, `logview` / `logadd` on `_log_view` / `_log_add`, and
`serverstart` / `serverstop` on `b_virtualserver_start` / `_stop`. Each was
verified by removing the grant and watching the verb refused with
`insufficient client permissions`.

`b_virtualserver_change_template` and `b_virtualserver_modify_integrations` are
read as this server's own `serveredit` fields — `virtualserver_template_id` and
`virtualserver_integrations` — stored and reported. A stock 3.13.9 has no
server-level field for either (templates are assigned through the *instance*), so
these two are additive properties gated on the real query-role permissions; see
the machine-id note below.

**Features this server does not implement (2).** `b_client_issue_client_query_command`
and `b_client_force_push_to_talk`. A permission for a feature that does not exist
cannot be enforced without inventing the feature; granting it would be the
decoration this audit is meant to catch. Both are stored and reported (an admin
can hand them out) but no code path reads them; the removed one is not grantable
at all, see below. That is recorded here rather than implied to work.

`b_client_issue_client_query_command` is not a permission of the 3.13.9 server:
the running server's `permissionlist` has 496 entries and this name is not among
them, and the changelog removed it in 3.7.0. The client-query interface is local
to the client, so no server command carries it. Its internal CSV row number is
184, which is `b_client_ignore_antiflood` on the wire, so it is filtered out of
`permidbyname`, permission writes and permission lists: accepting it would hand
out a different permission.

`b_channel_create_private` is in the same position for its Grant-Power: it is
absent from the 3.13.9 `permissionlist` (so it has no official numeric id), yet
the live Server Admin and Admin Server Query group tables still carry
`i_needed_modify_power_channel_create_private`. This server stores that
Grant-Power under the synthetic key `GRANT_POWER_BASE + 88` so the ceiling works.
The key is never wire-known, so the stored grant lists and snapshots drop the
row and no numeric id is invented for it; a write by the raw number is refused.
A lookup (`permidgetbyname`/`permget`) still renders the synthetic key as its
number, the same way it renders every other Grant-Power by its official id.

`b_client_force_push_to_talk` is a client-side convention, not a server check.
Measured: a client was granted the permission while connected to a 3.13.9; the
server sent no event about it and `clientinfo` was unchanged, so the client
applies it from the permission list it already receives. The server stores and
serves the grant but has no action to gate.

`i_group_auto_update_max_value` is a **caller-side ceiling** on permission
edits, not migration metadata. The stock defaults put it only on the admin
classes (Server Admin 45, Admin Server Query 100) beside their
`i_group_auto_update_type`; the server refuses a caller that tries to set
`i_group_auto_update_type` above its own `i_group_auto_update_max_value`, and
refuses raising that maximum above the same value. `b_permission_modify_power_ignore`
does not lift it. This server implements that in `grant_refusal`, before the
ignore escape, and applies it to server-group, channel-group, channel, client and
channel-client permission writes.

An earlier note here called it unread because four probes "failed". Those probes
were run as `serveradmin`, which is Admin Server Query with a maximum of 100, so
a target of 45 or 50 was under the *caller's* cap and correctly succeeded: they
tested the target group's value rather than the invoker's. The ceiling was
confirmed from the stock grants and the permission documentation, not from a
live refusal, because no 3.13.9 was running at that point; a live check is the
obvious follow-up.

The group display fields are real. `i_group_sort_id` and
`i_group_show_name_in_tree` are the group's grants, and `servergrouplist`
reports them as `sortid` and `namemode` — a 3.13.9 does the same: setting
`i_group_sort_id=42` on a group makes its listed `sortid` 42. An earlier note
here claimed the opposite; it was wrong, because the probe had used the wrong
permid. `b_group_is_permanent` is now read: `servergrouplist`'s `savedb` is that
grant. A 3.13.9 reports `savedb=0` for the stock Server Admin and Guest (neither
holds the grant), `1` for Normal (it does), and `1` for a `servergroupadd`-created
group, because creation sets the grant. This server matches that: absence reads
as 0, creation sets it to 1.

**Channel and codec attribute permissions (0).** The per-codec create rights
(`b_channel_create_modify_with_codec_*`), `b_channel_create_private`,
`b_channel_create_modify_with_force_password`, `b_channel_modify_make_temporary`,
`_make_codec_encrypted`, `b_channel_group_inheritance_end`, and the
`i_channel_create_modify_with_codec_*` quality/latency caps were all listed here
as unenforced. They are now consulted: `channelcreate` and `channeledit` gate the
codec on its own `b_channel_create_modify_with_codec_*` right, compare the
requested quality against `i_channel_create_modify_with_codec_maxquality` and the
latency against `..._latency_factor_min`, and refuse a password, a private
channel, a temporary flag, an encrypted codec or an inheritance break without the
matching permission.

**Power pairs with no counterpart (0).** All nine that were listed here are now
enforced. `i_channel_join_power` is compared against the channel's
`i_channel_needed_join_power` on `clientmove`, alongside the lifetime permission;
`i_channel_needed_modify_power` and
`i_channel_needed_permission_modify_power` are the tier checks for editing a
channel and its permissions; `i_client_needed_talk_power` is a per-channel talk
floor checked next to `channel_needed_talk_power`; a client of type 1 (the
ServerQuery) is hidden from a `clientlist` caller below its
`i_client_needed_serverquery_view_power`; and the two
`i_ft_quota_mb_*_per_client` quotas cap a client's uploads and downloads in
megabytes, on top of the server-wide byte quotas.

**Icons (implemented).** `b_icon_manage` and `i_max_icon_filesize` were the
largest unimplemented family and are now real: `uploadicon` / `deleteicon` /
`iconlist` store icons under the virtual server's `virtualserver_<id>/icons/`, `serveredit
virtualserver_icon_id=` requires `b_icon_manage` and an icon that exists, and a
client fetches one as a file transfer from channel 0 at `/icon_<id>` — which is
how a real client asks for it. `i_max_icon_filesize` refuses an oversized
upload.

`i_icon_id` is read: `servergrouplist`'s `iconid` is that grant. Measured on a
3.13.9, setting `i_icon_id=42` on a group makes its listed `iconid` 42, so the
group's icon is the grant value. The stored `icon_id` on the group is the fallback
for a group with no grant, which keeps the stock channel-group icons.

**Grant powers (the `i_needed_modify_power_*` family, 223 names).** Not in
`Permissions.csv`, so they have no `permid` and are not in the count above. They
*are* enforced: stored under `GRANT_POWER_BASE + permid` and checked by
`grant_refusal`, which implements rules 1–5 of `doc/permissiondoc.txt`. A client
with no Grant-Power for a permission cannot hand it out, which is the escalation
this audit was opened for.

The count is deliberately reported rather than rounded up. "Every permission is
enforced" was false when this thread started (27 of 249) and is still not the
literal truth; what is true is that every permission for a feature this server
implements is enforced, and the rest are listed here with the reason.

### The list commands each need their permission

A stock 3.13.9 does **not** answer the connect-time reads to an anonymous client.
Its Guest group holds none of the `*_view` / `*_list` grants, and a real server
refuses `clientlist`, `channellist`, `serverinfo`, `clientdblist`, `banlist`,
`complainlist`, the `*find` verbs and the group-client lists, each naming the
permission it wants. `version` is the one read it allows.

The two *group* lists are the exception. A 3.13.9 with the stock Guest default
answers `servergrouplist` and `channelgrouplist` to a Guest even though its Guest
group holds neither `b_virtualserver_servergroup_list` (153) nor
`b_virtualserver_channelgroup_list` (156); `channellist` and `clientlist` on the
same connection are refused with `2568` naming perms 27 and 29. So those two
verbs are effectively ungated for a voice client, and this server leaves them out
of `required_permission` rather than granting the rights to Guest — a grant would
also make `notifyclientneededpermissions` advertise two rights the official group
does not hold.

This corrects an earlier, wrong decision in this document. The old text said the
stock server answers these to anyone, and cited `tests/probe_guest_reads.rs` as
the proof. That probe was run against a real server whose default server group
had been left at **Server Admin (211)**, so the "anonymous" client was in fact an
admin and every read succeeded. Re-run against a server with the stock Guest
default (213), the same probe records a refusal for every one of them. The
mistake is fixed in the probe, which now takes an optional
`LITESPEAK_TEST_PASSWORD` and prints the `failed_permid` each refusal names.

A client still draws its tree. `channelsubscribeall` is not gated, and a real
server answers it by pushing one `notifychannelcreated` per channel; the desktop
client builds its channel list from those events, not from `channellist`. This
server now does the same: `channelsubscribeall` sends the tree, while a single
`channelsubscribe cid=` sends only `notifychannelsubscribed`. Sending the tree
for the single-channel form would make a fully-subscribed client re-subscribe to
each channel it is told about, forever — which is exactly what happened when the
tree was sent unconditionally.

`clientinfo` and `channelinfo` are gated by `b_client_info_view` /
`b_channel_info_view` like everything else, and `clientinfo` additionally hides a
peer's address without `b_client_remoteaddress_view`. What a client still sees
without any list permission is what the server pushes: `notifycliententerview`
for everyone who joins, and the channel tree on subscribe. A real Guest receives
`user_joined` for other members too, so broadcasting those is correct.

The regular group tables are transcribed row for row from a real 3.13.9
database: `normal()` and `guest()` for groups 212/213, and `server_admin()` for
group 211. The values matter — several are negative or `skip`, the
`i_*_power` ones are 75, not 1, and the `i_needed_modify_power_*` Grant-Powers
are part of the table. The instance template groups are separate tables
(`server_admin_template()`, `admin_server_query()`, `guest_server_query()`), so
Admin Server Query holds the instance and start/stop verbs a stock server keeps
out of Server Admin. The two snapshot verbs are one of those: Admin Server Query
holds `b_virtualserver_snapshot_create` / `_deploy`, the stock Server Admin group
does not, so a voice Server Admin is refused `serversnapshotcreate` and the
query front end is allowed it.

A stock server hands those query verbs to a ServerQuery login, and this server
does the same: the query front end runs with `admin_query_grants()`. The one
remaining divergence is the operator overlay. On an empty server the first
client is promoted to Server Admin; on an imported database the first Server
Admin to join this run is selected instead. In both cases the selected row gets
the query verbs in `operator_permissions`, not group 211. The group table itself
stays the stock 211 set, so a client later added to Server Admin gets exactly
the stock permissions. A guest never claims the overlay. The overlay is what
keeps `serverlist`, `gm` and the two snapshot verbs reachable for a voice
operator, since a stock 3.13.9 keeps every one of them in Admin Server Query.

### Machine id and instance group types

`serveredit virtualserver_machine_id` is a real field: measured on a 3.13.9, it
stores the string and `serverinfo` reports it. It is gated on
`b_virtualserver_change_machine_id`, which a stock Server Admin does **not**
hold — only Admin Server Query does — so a voice admin needs an explicit grant,
exactly as the stock server behaves.

Creating a **template** group (`servergroupadd type=0`) needs
`b_serverinstance_modify_templates`, and a **query** group (`type=2`) needs
`b_serverinstance_modify_querygroup`; a regular group (`type=1`) needs only
`b_virtualserver_servergroup_create`. A template or query group is an instance
object, not a regular server group, which is why the instance permissions gate
their creation.

### Group auto-update

`servergroupautoaddperm` / `servergroupautodelperm` are real batch verbs: `sgtype`
selects a group *class* by the group's `i_group_auto_update_type` value (15 Server
Guest, 30 Server Normal, 45 Server Admin, 50 Query Admin, …), and the permission
is added to or removed from **every regular** server group in that class at once.
That reads `i_group_auto_update_type`. A group with no value, or a template/query
group (kind 0 or 2), is never touched — measured against a live 3.13.9, where
`sgtype=45` wrote to the regular Server Admin group and `sgtype=50` (Query Admin)
wrote to no regular group at all. A stock 3.13.9 gates both verbs on
`b_permission_modify_power_ignore` (171), the same "root" right that bypasses the
Grant-Power ceiling; the operator overlay carries it so the voice admin can still
use them.

The default groups' `kind` now matches a stock 3.13.9: Guest and Server Admin are
regular (kind 1), not template/query as they were here. Without that, a
`sgtype=45` that is meant to hit Server Admin would have matched nothing.

### File-transfer settings and the voice port

`serveredit` now separates the two file-transfer permissions the protocol
distinguishes: the *quotas* (`virtualserver_upload_quota`,
`virtualserver_download_quota`) need `b_virtualserver_modify_ft_quotas`, while
the *bandwidth caps* (`virtualserver_max_upload_total_bandwidth`,
`virtualserver_max_download_total_bandwidth`) need
`b_virtualserver_modify_ft_settings`. They were both gated on the quota permission
before, so a client allowed to change a quota could also change the cap. The cap
is enforced live — the transfer loop reads it per chunk — so this was a real
escalation, not a naming detail.

`virtualserver_port` is stored in `ServerSettings` and reported by
`serverinfo` / `initserver`, gated on `b_virtualserver_modify_port`. Setting it
also moves the listener: the process installs a rebind hook, and `serveredit`
binds a fresh UDP socket on the requested port and starts a second dispatch loop
on it. The original loop keeps running, so clients already connected stay on their
port while new clients use the advertised one — a port change does not drop the
sockets people are talking on. A bind failure is reported as
`unable to bind network port` instead of silently storing a dead port. Measured
end to end: after `serveredit virtualserver_port=9944`, a fresh client connected
to 9944 succeeded while the session on the old port stayed up.

### Antiflood

`antiflood_points_to_command_block` is now a real limit: every command charges a
point, points decay by `antiflood_points_tick_reduce` per second, and a caller
over the threshold is refused with `client is flooding` (0x020c) before the
command reaches its handler. `b_client_ignore_antiflood` exempts a caller — an
operator's script is not throttled by a limit meant for misbehaving clients.
`0` disables the limit, which is why it can be turned off per server.

### Exemption flags

Some permissions do not unlock an action; they *exempt* a client from a check
that would otherwise apply. Each is now read where the check lives:

* `b_client_ignore_bans` lets a banned uid connect anyway. Checked in `admit`
  before the ban itself, so an operator can keep a trusted identity reachable.
* `b_virtualserver_join_ignore_password` lets a uid skip the server password.
  The same "service identity must get back in" case, at the server rather than
  the ban list.
* `b_ft_ignore_password` lets a file command touch a password-protected channel
  without sending `cpw`. A real 3.13.9 refuses `ftgetfileinfo` on a locked
  channel with `invalid channel password` (0x030d); this server now does too, for
  every FT verb, unless the caller holds this.
* `b_client_skip_channelgroup_permissions` drops the client's channel-group
  grants from permission resolution. It is itself resolved from the client's own
  and server-group grants, not from the channel group it bypasses.
* `b_client_custom_info_view` gates `custominfo`, the verb that reads a client's
  custom fields (`customsearch` finds them and has its own search right).
* `b_client_request_talker` gates `client_talk_request=1`. The stock Guest holds
  it, so a guest may still ask to speak.

### Client flags and limits

Several client flags are permissions, not cosmetics:

* `client_is_channel_commander` needs `b_client_use_channel_commander`. A stock
  Guest is refused it, which a real 3.13.9 confirms by naming permid 186.
* `client_is_sticky` pins a client to its channel. Setting it on yourself needs
  `b_client_is_sticky`; a sticky client that tries to move needs
  `b_client_ignore_sticky`, which is also the right an operator needs to move it.
* `i_client_max_idletime` is a per-client window in seconds. The command loop
  stamps `last_activity` on every command, and a 30-second sweep drops a client
  whose window has passed, with a `notifyclientleftview` first. `0` or `-1`
  disables it, which is the stock value.
* `i_client_max_avatar_filesize` caps an avatar upload. An avatar is uploaded to
  channel 0 as `/avatar_<encoded>`, where `<encoded>` is the official
  `client_base64HashClientUID`: the decoded uid's bytes written as `a`..`p`
  nibble pairs. The file lives at
  `files/virtualserver_<id>/internal/avatar_<encoded>`. The bare `/avatar` form
  is still accepted for older clients. A stock server grants 200000 bytes.
* `client_flag_avatar` is the hex MD5 of the avatar file, empty when there is no
  non-empty file; clients use it to decide whether their cached picture is stale.
* `b_client_avatar_delete_other` is required to delete someone else's avatar
  (`ftdeletefile cid=0 name=/avatar targetuid=…` or
  `name=/avatar_<encoded>`); your own needs only the file delete power.

### Temporary passwords

`servertemppasswordadd` / `list` / `del` split own-vs-any, like bans and
complaints. The broader `b_virtualserver_modify_temporary_passwords` manages
anyone's entries; the own variant `b_virtualserver_modify_temporary_passwords_own`
manages only the entries the caller created. A temp password records its creator
so the split can be decided, and the list filters to the caller's own when they
hold only the own right. A caller with neither is refused, naming the broad one.

### Bans

`i_client_ban_max_bantime` is required to ban at all, not merely a limit on a
ban that is already allowed: a 3.13.9 refuses `banadd` for a caller holding
`b_client_ban_create` but not the cap, naming the cap. `-1` means no limit, a
finite value caps the duration, and a permanent ban (`time=0`) is only allowed
when the cap is `-1`. `banclient` follows the same rule. Both record the ban's
author, so the person who set a ban can lift it with
`b_client_ban_delete_own` even without `b_client_ban_delete`. The same own-vs-any
split applies to `complaindel` (`b_client_complain_delete_own`) and to
`permoverview` (`b_client_permissionoverview_own`), where asking for your own
data is a different right from asking for someone else's.

### Talk power

`client_talk_power` is not a stored field; it is the resolved value of
`i_client_talk_power` for the client in its current channel, recomputed whenever
the client's groups, its channel group, a relevant grant, or its channel changes.
A move checks it against the destination's `channel_needed_talk_power` before the
move, so a client that cannot talk there cannot sit there and listen either. The
Guest group grants 75, which is what makes a fresh client able to enter the
default channels; an admin grant raises it.

`client_is_talker` is the server's answer to a request, reached through
`clientedit`, and it is deliberately *not* writable through `clientupdate` — that
would let a client grant itself speaking rights. Granting clears the pending
request. A granted talker and a priority speaker are both exempt from
`min_clients_in_channel_before_forced_silence`: the setting exists to quiet a
crowded channel, and both flags exist to be heard in one.

The first client to ever join an empty server is promoted to Server Admin, and
its row gets the query-only instance verbs a stock server would keep in Admin
Server Query. On a migrated official database, the first Server Admin to join
this run gets the same overlay; a guest cannot claim it. A server nobody can
administer is unusable, and the operator answers the security question with a
password.

## Migrating from an official server

`--config ts3server.ini` makes the official `ts3server.sqlitedb` the live state
rather than a one-time import. Every start reads it and every save writes it
back, so the same database can be used alternately by the official server and
this one: stop one, start the other, and channels, groups, clients, bans, tokens
and settings are all there. The write is transactional.

The ini supplies `default_voice_port`, `query_port`, `filetransfer_port` and
`dbsqlite3_path`; an unsupported `dbplugin` (MariaDB/PostgreSQL) is refused
instead of silently starting with no data. The file root becomes the ini's
`files` directory. Its `virtualserver_<id>/channel_<cid>` layout is the one this
server uses. Official channel ids and `channel_filepath` are kept as they are,
so files, channel ids and scripts do not move. A symlink is only made if a
channel path ever has to differ from the id-based one. Channel files, icons and
avatars now live under each virtual server's own `virtualserver_<id>/` tree, so
two servers no longer share one file namespace.

What is carried both ways:

- the channel tree, ids, parentage, order, passwords, codec, limits, talk power,
  default/temporary flags and channel permissions;
- server and channel groups with their permissions and grant powers, **keeping
  the official ids** (Server Admin 211, Normal 212, Guest 213, channel groups
  199–202) and the instance-level query groups/templates (1/2 and 3–5). A fresh
  JSON server now uses the same ids and the same template/query groups, so a
  stock client and tool see the numbers it expects on both fresh and migrated
  servers. A live group inherits its template's grants through `org_group_id`
  when its own `perm_server_group` rows are empty, which is the normal layout
  for a stock database; without that the live `Normal` group imported with no
  permissions and its members were refused `channelsubscribe` on join. A
  membership stored under a *template* group resolves to the live group that
  inherits from it, because the stock server treats the two as one group and
  the ids differ;
- client identities (database id, UID, nickname, description, icon, phonetic
  name), server-group memberships, channel group and client permissions. The
  account's base nickname is stored as the `litespeak_base_nickname`
  client_properties entry, which the stock server carries through;
- privilege keys, bans, offline messages, complaints and temporary passwords;
- the server private key (`virtualserver_keypair`), so the UID does not change
  and client bookmarks keep working;
- the server password. The official schema stores
  `base64(SHA-1(base64(SHA-1(plaintext)) + virtualserver_keypair))`, and a client
  sends only the inner hash, so a join appends the keypair and hashes once more.
  `serveredit virtualserver_password=` stores that same salted value, so a stock
  server started on this database keeps the password.

Fields this server does not model are carried through instead of being
overwritten: client login name/password, traffic counters, last IP, channel
banner/encryption/salt/unique identifier and unknown channel/client properties
keep their old values. Runtime custom fields (`customset`/`custominfo`) are
modelled and persisted in the JSON state; the official `custom_fields` table is
not yet imported or exported, so those rows are carried through as before. Ban
hashes, enforcements and invoker data, token custom sets and senders, message
senders and complaint hashes are preserved as well. Properties whose owner was
deleted are dropped.

It does **not** make both servers run at once. The official server caches its
state and would not see writes made while it runs, the two would fight for the
same ports and file tree, and the licence accounting refuses two local
instances. Only one runs at a time.

The official `serveradmin` query login is stored in the database and therefore
survives a switch back. This server's own query port uses
`LITESPEAK_QUERY_PASSWORD` for the operator account and also accepts logins in
the store. A login minted with `clientsetserverquerylogin`, `queryloginadd` is
stored as the official base64(SHA-1) hash and written back into the owning
client's login fields, so it works on the official server too.

When no imported voice client is a Server Admin (the official `serveradmin` is a
query identity), the bootstrap key described under [Getting in](#getting-in) is
printed on the first start.

## Persistence

Without `--config`, `store.rs` writes the world to one JSON file, atomically
(temp file, then rename), every five seconds and at shutdown; with `--config`,
the same save writes the official SQLite database instead. A corrupt file is refused rather
than replaced: starting fresh would silently delete every channel the operator
built. A newer `format` is refused for the same reason.

Live connections are not stored — a restart means everyone reconnects — but the
client database (uid → database id, nickname, groups), the channel tree, bans,
tokens, offline messages and temporary passwords are.

## ServerQuery

`query.rs` speaks the TCP line protocol on its own port: a greeting, one command
per line, `error id=0 msg=ok` at the end. It shares the UDP dispatcher, so a
query sees the same world a client does. Read-only commands work without a login;
anything that changes state needs one. With no `LITESPEAK_QUERY_PASSWORD`, login
is *disabled* rather than open, so a default install does not expose an
unauthenticated administrative port.

Once logged in, a raw or SSH query is registered as a `client_type=1` client
(Admin Server Query, nickname `serveradmin`) in the world it selected. A stock
server does the same: the query shows up in `clientlist`, counts in
`virtualserver_clientsonline` and `virtualserver_queryclientsonline`, and sits in
the default channel, so `channellist`'s `total_clients` includes it. It is not
announced with `notifycliententerview`, so voice clients do not draw it in the
member list; they see it only through `clientlist` when their
`i_client_serverquery_view_power` reaches its
`i_client_needed_serverquery_view_power`. The query account keeps one
persistent `serveradmin` database row across logins, so its
`client_database_id` stays stable; the live client is removed when the
connection ends (or `logout`s), and moving with `use sid=` moves it to that
server's world. `whoami` reports the live query client's id, channel,
nickname, database id and `client_login_name=serveradmin` in the stock field
order.

Reply shapes follow the connection type. A voice client gets the named
notifications (`channellist`, `notifyservergrouplist`, ...) with the field set
its declaration requires. A ServerQuery gets the stock query shape: nameless
rows, `channellist`/`clientlist` limited to the columns the `-topic`/`-uid`/...
switches ask for, `clientinfo` and `channelinfo` in the query order, and
`servergroupadd`/`channelgroupadd` answering `sgid=`/`cgid=` instead of the
group list. The field sets and switch maps were compared with a live 3.13.9.

The same split applies to the other readers: `serverlist` honours `-short`
and `-uid` and reports the stock column set; `version` reports the 3.13.9
identity; `hostinfo` carries the 12 aggregate connection columns (not the
per-class breakdown `serverinfo` uses); the permission lists are nameless and
put the owner id first for a query; `clientdblist` uses the stock order and
`client_login_name`; `serverrequestconnectioninfo` is nameless for a query.

The counters are measured, not client-claimed: the UDP resender's per-class
packet/byte/bandwidth totals are copied into the client before every command
and once a second, so `clientinfo`'s `connection_*` columns and the 24
`connection_*` columns a stock `serverinfo` appends carry the live numbers.
Channel empty time is tracked too: `channellist -secondsempty` and `channelinfo`
report the real age, and the temporary-channel sweep uses the same clock.

The official command set is covered: `apikeyadd/del/list` store keys (hash only,
like the official database) and write them back to `api_keys`. The hash is
`base64(SHA-256(key))` and the scope is the official integer bitmask (1 read,
2 write, 4 manage) — a stock server stores neither the SHA-1 spelling nor a text
scope, and rejects either. Keys belonging to the instance (`server_id = 0`) are
imported alongside the server's own; `queryloginadd/del/list` manage the same
login store. Query connections are filtered by the official
`query_ip_allowlist.txt` / `query_ip_denylist.txt` (exact IPs and CIDR blocks),
loaded from the ini directory with `--config`. With `--config`, the query flood
limit is read from the official `instance_properties` (10 commands per 3 seconds
in a stock database) and an over-limit burst is answered with `error id=524` and
closed; the per-address connection cap
(`serverinstance_serverquery_max_connections_per_ip`, stock 5) is enforced on
both the raw and the HTTP listener, and a cap of 0 (a JSON-only server) leaves
it unlimited.

### WebQuery

`webquery.rs` is the official HTTP query on port 10080
(`LITESPEAK_HTTP_PORT`, `LITESPEAK_HTTP_IP`; `0` picks an ephemeral port and
prints `litespeak-http-port`, `off` disables it). One request per connection,
`Connection: close`, GET or POST; anything else answers
`invalid verb, only GET and POST are allowed.`

Routes are `/{command}`, `/{sid}/{command}`, `/byid/{sid}/{command}` and
`/byport/{port}/{command}`. A port that maps to more than one virtual server is
an error rather than a guess. Query parameters become command arguments
(`?-topic&-icon` are flags, `api-key` is stripped), and the JSON body is an
object, an array of objects (several commands), or an array value (a repeated
argument). The reply is
`{"body":[{"field":"value","count":"1"}],"status":{"code":0,"message":"ok"}}`
with every body value a JSON string; an error omits `body`.

Authentication is `X-API-KEY` or `?api-key`, never the body. Missing → 401
`5124 missing apikey`, wrong → 401 `5122 invalid api key`, both at once → 400
`5123 api key has been specified more then once`. Keys are verified against the
stored `base64(SHA-256(key))`; a legacy 20-byte hash is accepted too. The scope
bitmask is enforced (1 read, 2 write, 4 manage; manage implies the others), and
an out-of-scope command answers 403 `5120 command not in api key scope`. A
state with no key mints one manage key at first start and prints
`litespeak-api-key <plaintext>` once. With `--config`, `query_http_port`,
`query_http_ip` and `query_protocols` from the official ini are honoured (`http`
absent from the list disables it); the environment variables above win.

`whoami` is answered from the key's owner because HTTP has no live client;
`apikeyadd` without `cldbid` uses that owner. `ft*`, `login`, `logout`, `quit`
and `servernotify*` are refused (1538); `help` and `use` are out of scope.

### SSH query

`ssh_query.rs` is the official SSH query on port 10022 (`LITESPEAK_SSH_PORT`,
`LITESPEAK_SSH_IP`; `0` picks an ephemeral port and prints `litespeak-ssh-port`,
`off` disables it). It is SSH-2.0 with **password authentication only**: the
password is checked against the same query account and client-created query
logins as port 10011, and a successful login *is* the query session, so a shell
starts authenticated (`use`, not `login`). A PTY gets the `serveradmin> ` prompt
and echo; a non-PTY channel stays a clean line stream for scripts. Every line
goes through the same session, flood gate, permission checks and allow/deny
rules as the raw port.

The RSA host key is `LITESPEAK_SSH_KEY` or `<state dir>/ssh_host_rsa_key`; an
existing OpenSSH or official PKCS#1 PEM is read, otherwise a 2048-bit key is
generated once (mode 0600) so `known_hosts` stays valid across restarts.

With `--config`, the listener honours `query_ssh_port`, `query_ssh_ip` and
`query_protocols` from the official ini (`ssh` absent from the list disables
it); `LITESPEAK_SSH_PORT`/`LITESPEAK_SSH_IP` still win over the file.

The WebQuery listener reads `query_http_port`, `query_http_ip` and
`query_protocols` from the same ini, with `LITESPEAK_HTTP_PORT`/`IP` taking
precedence.

## Files

`files.rs` owns the per-channel file tree and its path rules. A client path is
the one place the server writes to disk from untrusted input, so `..` segments,
absolute paths and symlinks that escape the channel root are refused with an
error code rather than written somewhere else.

`transfer.rs` is the TCP side: a random, single-use key with a 60-second TTL, an
upload capped at the declared size. The key is **fixed length** on purpose — the
client sends it with no terminator and follows immediately with file data, so
reading until a newline eats the first bytes of the file.

The listening socket lives in the transfer table rather than in the accept loop,
so `instanceedit serverinstance_filetransfer_port=…` can move it while the server
runs. The move binds the new port first: a port that is already taken is answered
`unable to bind network port` (0x0101) and the old port keeps serving, so a typo
in a script cannot silently switch file transfers off. The accept loop takes the
socket out, accepts once, and puts it back; a move installs the replacement and
bumps a generation, which the loop notices after the pending accept returns or is
woken by it.

## Snapshots

`serversnapshotcreate` now emits the official 3.13.9 shape:
`version=3 data=<base64(zstd(text))>`. The text is the pipe-separated document a
real server sends: a server header, `begin_channels`/`end_channels`,
`begin_clients`/`end_clients`, then a permissions section with server-group and
channel-group rows, per-channel grants and the empty flat sections.

The permission section follows the real layout exactly: the section marker
(`server_groups`/`channel_groups`) is on the first group only, later groups are
bare `id=...` rows, the first grant sits on the group's header row and the rest
follow one per row, and the order is groups, `end_group`, `end_groups`,
`end_relations`. The four stock channel groups (199–202) carry their real
3.13.9 grants; the templates (1–4) are not part of a snapshot.

`serversnapshotdeploy` accepts both that official payload and the old plain-text
snapshot this server used before. For an official payload it decodes zstd and
restores the header (name, welcome message, limit, password, default groups),
the channel tree with ids/parents/codec/limits/flags/passwords, the server and
channel groups with their permission rows, per-channel grants, the client
database rows (renumbered, with the old ids mapped so relation rows still
apply) and the channel-group memberships. A live 3.13.9 snapshot (four
channels, group 211/199 grants, clients, memberships) deploys into this state in
the ignored `a_real_snapshot_deploys` probe; the create→deploy round trip is a
unit test.

The reverse direction works too: a real 3.13.9 accepts our payload
(`serversnapshotdeploy` → `error id=0`) and restores 211 server-group grants and
33/11/7/2 channel-group grants from it. The one thing that must hold is the
zstd framing: the payload is compressed with `zstd::bulk::compress`, which
declares the uncompressed size. A streamed frame without a content-size field is
refused as `invalid parameter` before a single row is parsed, whatever the
text says — that was the last difference, not the document itself.

A deploy keeps every channel id it can. Renumbering is only for a missing or
already-taken id — deploying a snapshot onto the server it came from must not
move `cid` out from under a client that is holding it. When something *does*
move, `-mapping` reports the `ocid`/`ncid` pairs so a caller can follow the
change.

Unlike the official server, which the docs warn deploys without a permission
check, this one requires `b_virtualserver_snapshot_deploy` — a snapshot is the
obvious way to hand yourself a group you were not given.

## Getting in

The first client ever to join an empty server is promoted to Server Admin (with
the operator overlay described above). On an imported database, the first Server
Admin to join this run receives the overlay. After that, the database remembers
who that was, so a restored server — or one whose admin identity is gone — has
no way in. On start, if no Server Admin exists, the binary prints a one-use
bootstrap key:

```text
litespeak-admin-token <key>
```

Connect with it as `client_default_token` and that client becomes an admin. The
key is unlimited-use until it is deleted with `privilegedelete`, because it is
the operator's recovery path, not a guest invite.

## The join's channel tree

A stock 3.13.9 pushes the tree in three steps: the landing channel alone as one
`channellist`, then the client's own `notifycliententerview`, then the rest of
the tree in packets of four rows, then `channellistfinished`. The desktop
client renders the tree in the order the rows arrive across those packets, so
the split is part of the contract: one packet with every row makes the client
show the tree reversed.

The rows inside a packet follow `channel_order`, which is the id of the
previous sibling rather than a sort index. An imported channel also keeps the
official `channel_unique_identifier`: the client keys its tree by that id, and
a made-up one makes it order the tree by its own rules.

## Nickname collisions

A nickname is unique among live connections. The server also keeps an
account-level **base nickname** on the client database row: the name the
account originally asked for, from which every suffix is allocated. In the
official SQLite database it is the `litespeak_base_nickname` client property;
in the JSON state it is `StoredClient::base_nickname`. The stock server carries
unknown client properties through, so the base survives switching between this
server and an official one.

A first join, or a request that differs from the name the server last assigned
this account, is a rename: the requested name becomes the new base. If the base
is already held, the server assigns the first free `base1`, `base2`, ... and
keeps the requested name as the base. A client that comes back with the name it
was given is a *reconnect*: the server looks up the stored base and prefers it.
If the base is free it gets the base back (`Alice1` requested ->
`Alice`); if it is held it allocates from the base (`Alice` held ->
`Alice1`, then `Alice2`), never by appending another suffix to the
assigned name.

This is a deliberate divergence from stock TeamSpeak, which has no base and
appends the suffix to the requested name. A stock server therefore turns a
reconnect that asks for its assigned `Alice1` into `Alice11` while the
old connection is still live; this server cannot produce `name11` or `name111`
from that path.

A fast reconnect on a new UDP source port still looks like a second connection
until the old session ends. If the name being chosen is held by a live
connection with the **same uid and the same non-empty `hwid`** from
`clientinit`, the server replaces that stale session and keeps the name. A
different or empty `hwid` is a clone: it gets the next suffix and the older
connection stays online. The hardware id is kept only on the live client and is
never persisted.

A name that is only in the database is not taken. It belongs to an offline
client, and a stock server lets a new identity reuse it; the stored row is
not a claim on the name. A different uid asking for a *live* name on a first
join or rename is refused with `client_nickname_inuse` (0x0201), which is the
case the desktop client retries itself; a reconnect whose base is held by
another uid allocates a free suffix instead and never impersonates.
`i_client_max_clones_uid` caps how many extra connections a uid may hold (0
means no limit here, matching the stock Guest value).

Rows written before the base existed have an empty base and use their assigned
name as the base until one is set. The server deliberately does not guess a
base by stripping trailing digits: a legitimate name can end in a digit, and
the old allocator's suffix is indistinguishable from the name itself. A fresh
client connection or rename sends the name from the client's bookmark and
records it as the base; an operator can also set one explicitly:

```sql
insert into client_properties (server_id, id, ident, value)
values (1, <cldbid>, 'litespeak_base_nickname', '<base>');
```

The old allocator left names such as `name1` in the database; a client that
restarts from its `name` bookmark sends the real base once, and the server
records it for future autoreconnects. No server-side nickname migration is
performed.

A `serversnapshotdeploy` does not carry the base property; it restores the
assigned nickname, which becomes the base until it is corrected. The official
database property is the durable store used by production.

## Verified against a real client

The repository's own `live_commands`, `live_server`, `live_delete` and
`live_parallel` suites run against this server, not a mock: ~40 read commands and
~38 write commands, each on its own connection. Running them is what turned up
the reply bugs the offline contract test could not see — a missing required
field, a group reply that was one row instead of the list, a fire-and-forget
command that answered `ok` and did nothing.

```text
LITESPEAK_TEST_SERVER=127.0.0.1:9987 \
LITESPEAK_TEST_TOKEN=<bootstrap key> \
LITESPEAK_TEST_DESTRUCTIVE=1 \
  cargo test -p litespeak-client --test live_parallel -- --ignored --test-threads=1
```

### The official desktop client

The client installed for this test is TeamSpeak 3.6.2. Connecting it to a fresh
server exposed four real protocol gaps, all now fixed:

- it sends its first command with packet id **0**; the server window now starts
  at 0 and still accepts tsproto's first id 1 (documented local vendor change);
- its `initserver` parser is positional and requires the full client echo block;
  the field list and order now match a live 3.13.9 (including
  `virtualserver_capability_extensions`, `virtualserver_ip`, the client state
  echo and trailing `virtualserver_icon_id`);
- `initivexpand2` must carry `ot`, `proof`, `tvd` and `time` in that order, and
  the puzzle level must be 10000 rather than 1000;
- the licence must be a **Server + Ephemeral** chain with an `Anonymous` issuer,
  not the one-block Intermediate shape tsproto accepts.

With the built-in chain, 3.6.2 decrypts the handshake, encrypts `clientinit` and
reports `Connect status: Connected`; the wrong-MAC error is gone. The join then
follows the client's state machine: its connection status only moves from
"connected" to "establishing" on a `channellist` command and to "established" on
`channellistfinished`, and every book notification is refused with
`not connected` below that status. The join sends one full `channellist`
before the enter view, then `channellistfinished`. A stock 3.13.9 sends a
one-row landing list before the enter view and the full tree after it; the
3.6.2 client answers the second list with `invalid channelID`, so this server
keeps the single-list order. It answers the client's `servergetvariables` with
the full `serverinfo` fields, keeps
`notifychannelcreated` for genuinely new channels only (a second add of a
channel id is `invalid channelID`), and terminates with
`channellistfinished` after the client's own enter view. A real 3.6.2 client
reaches `Connection established` and stays connected. The client's myTeamSpeak ID is verified locally: `clientinit` carries
`myTeamspeakId`, `userPubKey` and `authSign`, the server rebuilds the challenge
from the connection's `shared_iv`, checks the standard Ed25519 signature and
stores the ID on the connection. `initserver`, `clientinfo`, `clientdbinfo`
and the enter view report it together with the account avatar, the client
integrations and `client_active_integrations_info` the client sent; the avatar
and integrations are only stored when that proof verified. That is why a
signed-in client shows no "could not validate your myTeamSpeak ID" warning
against this server, matching a stock unlicensed 3.13.9. Revocation-list and
public-signature certificate checking are the external parts and are not done,
which makes the server more permissive rather than protocol-breaking. The server sends an S2C `Ping` every 20 seconds; without it the stock client
drops a healthy session after about 30 seconds. `servervariables` answers the
named `notifyserverupdated`, `clientgetvariables` answers
`notifyclientupdated`, and `channellistfinished` is bare, so the client log has
no `Received unknown packet` lines.

The remaining join-packet work uses two dev tools so a trial costs seconds, not
a rebuild: `LITESPEAK_EXPERIMENT` on the server selects a packet-order variant
(see `session.rs`), `crates/client/tests/join_probe.rs` is a headless structural
prefilter that fails a variant our own client cannot parse, and
`tools/trial_matrix.py` runs both stages while reusing one TeamSpeak client
process. Two
follow-ups remain in the command exchange: the client stamps client-id `0` on
its C2S packets even after `initserver`, so acknowledgements for the fragmented
`notifycliententerview` were rejected as a wrong client id (the vendored codec
now accepts 0 as "not assigned yet"), and the first enter-view fragment then
has to be checked against the client's `not connected` parser state. Those are
protocol/ordering issues, not licence cryptography.

## Whisper

A whisper is addressed to specific clients, channels or groups by the speaker, so
the server resolves the targets rather than forwarding the packet. Classic
whispers carry client and channel ids; a *group* whisper carries only the group
and a scope, because membership changes — the speaker cannot know who is in the
group when the packet is sent, and a member who joins a second later should still
hear it.

Every listener is checked against `i_client_whisper_power` (the speaker's) and
`i_client_needed_whisper_power` (the listener's), and the speaker is never echoed.
An unknown group type or scope reaches nobody rather than everyone, so a client
cannot invent a scope that fans out to the whole server.

## Plugins

`plugincmd` is relayed, not refused. The protocol's plugin command is a transport:
the server forwards it to the target clients (current channel, whole server,
named clients, or the channel's subscribers) with the invoker's identity, and
each client's own plugin decides what to do. There is no plugin *host* to run,
and the transport does not need one.

## Many virtual servers

A TeamSpeak *instance* hosts any number of virtual servers behind one UDP, file
and query port. `registry.rs` is the table: each server has its own identity,
name, channels, clients and groups, and two clients on different servers never
see each other.

- `servercreate virtualserver_name=X` adds one and answers its `sid`.
- `serverdelete sid=N` removes one. The server you are connected to, and the last
  remaining server, are refused with `invalid serverID`.
- `serverstart` / `serverstop sid=N` flip whether it accepts new joins. The flag
  is updated on the live server, so channels, clients and a `serveredit` name
  survive the flip.
- `serveredit sid=N` edits another server's name, welcome message, limit or
  password; without `sid` it edits the server you are on. The announcement goes
  to that server's clients only.
- `serverlist` reports every server with its name, counts and UID, read from the
  live world so a rename shows up without a restart.

A client lands on the first server that accepts joins, because `Init0` carries no
server id. The session then describes *that* server: `initserver`, `whoami` and
`serverinfo` carry its name, identity and limit, not the first server's.
ServerQuery picks one with `use sid=N`, and every command after that runs against
that server's world.

The state file's own fields describe the first server, unchanged, so a build that
only knows one server can still read a file this one wrote; the others live in
`virtual_servers`. A created server survives a restart with its identity intact.

## Tests

| File | What it pins |
| --- | --- |
| `handshake.rs` (unit) | Init1 echo, the puzzle, the IV length, identity reuse |
| `licence.rs` (unit) | The chain derives to the key the server holds |
| `admission.rs` (unit) | Passwords, capacity, nicknames, bans, tokens, channel limits |
| `world.rs`, `commands.rs`, `socket.rs`, `settings.rs`, `log.rs` (unit) | Ids, broadcasts, routing, reply shapes, settings defaults, notification filtering, the log ring and `logview` |
| `server-live-tests/handshake_live.rs` | A real client completes the handshake |
| `server-live-tests/live_world.rs` | The channel tree, server info and member list reach the client; a channel keeps its codec; deleting an occupied channel needs `force`; multi-id `clientinfo` answers every id |
| `server-live-tests/broadcast_live.rs` | One client's change reaches another |
| `server-live-tests/permissions_live.rs` | A guest is refused where an admin is allowed |
| `tests/permission_matrix.rs` | Each gate is the *named* permission: take it away, the command is refused with `failed_permid=<that one>`; put it back, it succeeds. 84 cases: the `serveredit` / `channeledit` / `channelcreate` / `clientedit` field maps, the `i_client_needed_*` rule, the join and channel powers, the grant-power rules 1–5, the group tier and membership powers, the join/talk/channel-modify/permission-modify powers, the ServerQuery view floor, icons end to end, the per-codec create rights, quality/latency caps and private channels, the list commands each naming their own permission, the tree arriving on `channelsubscribeall`, the ban duration cap, the own-vs-any ban / complaint / permission-overview splits, channel commander, sticky, the avatar size and delete gates, the ban/join/ft/file exemptions, custom-field view, channel-group skipping, the group display fields, the talker-flag gate, the permission-edit override, the autostart / min-client-version server properties, the antiflood exemption, the file-transfer bandwidth-cap gate, the voice-port gate, the group auto-update batch semantics, the voice-port rebind hook, and the group `savedb` flag, the machine-id field, the template/query group-type gates, the group `iconid` grant, and the integrations/template-id fields |
| `server-live-tests/fresh_join_reads.rs` | A real client joins and every read it sends on connect is answered — the end-to-end check that no gate broke the join |
| `server-live-tests/probe_guest_reads.rs` | `#[ignore]`d probe against a real 3.13.9: records which reads a Guest may make and the `failed_permid` each refusal names. Run it with the server's default group at Guest (213), not Admin, or the "anonymous" client is an admin and every read succeeds |
| `server-live-tests/probe_power_rules.rs` | `#[ignore]`d probe against a real 3.13.9: records whether the needed-power comparison is `>` or `>=` (it is `>=`), and what a guest may do to a peer |
| `server-live-tests/persistence_live.rs` | A channel, a server setting and the identity survive a restart |
| `server-live-tests/files_live.rs` | An upload lands on disk, a download returns it, the byte counter moves, the download quota refuses an over-quota transfer, and a moved file port serves the next upload |
| `tests/query_live.rs` | ServerQuery login and a listing; `servernotifyregister` delivers only the registered categories, and unregistering stops them; a snapshot round-trips through `serversnapshotdeploy` over TCP |
| `tests/command_coverage.rs` | Every command the generated parser declares *and* every command the ServerQuery docs list reaches a handler; no dispatch arm is a silent `ok` |
| `tests/command_behaviour.rs` | Every command that takes arguments does what it says: a valid argument set, then the data or state change it promises — including the ones the docs used to call unverified |
| `tests/reply_contract.rs` | Every reply parses with the client's own parser, including the multi-row list shapes a small fixture hides |
| `tests/error_contract.rs` | Every error code matches `Errors.csv` |
| `server-live-tests/kick_live.rs` | A kicked session ends and its owner is told |
| `server-live-tests/direct_message_live.rs` | A direct message reaches its target only |
| `server-live-tests/voice.rs` | Voice, whisper targeting, the whisper permission check, and forced silence on both sides of the limit |
| `commands.rs` unit tests | Talk power resolved from `i_client_talk_power` and recomputed on change; the in-handler permission gates (priority speaker, talker grant, needed talk power); a priority speaker heard over the forced-silence limit; the channel-kick and needed-power checks |
| `server-live-tests/multi_server_live.rs` | A second server is created, edited by `sid`, listed and deleted; a client lands on a running one and sees its name; server settings round-trip |

The live tests run the real `litespeak-client` client against the server. A mock
would encode the same assumptions as the server and agree with it; the real
client is what has to be convinced.

The end-to-end tests live in `crates/server-live-tests`, not in `crates/server`.
That is deliberate: they are the only reason the server would otherwise need the
client's dependency tree — the audio codec, the TLS stack, the DNS resolver — and
`cargo test -p litespeak-server` would pay for it on every run. Keeping them
apart makes the server's own test loop about four times faster. Run them with
`cargo test -p litespeak-server-live-tests`; `cargo test --workspace` still runs
both. Their shared fixtures (`spawn_server`, `connect`, `wait_until`, …) live in
that crate's `src/lib.rs`, so a new test starts with `use
litespeak_server_live_tests::*;` instead of another copy of the boot code.

## Known limitations

These are deliberate or still-open rather than hidden failures; the release gate
in [TODO.md](../TODO.md) tracks the work.

- `notifyclientupdated` does not carry the avatar hash, so an avatar uploaded
  during a session reaches other clients through `clientinfo`/`clientdbinfo` or
  the next join view.
- The join uses one full `channellist` before the enter view, not the stock
  3.13.9 landing-list-plus-full-tree order. The official 3.6.2 client answers
  the second list with `invalid channelID`.
- `serveredit` puts the edited name/welcome/encryption fields in
  `notifyserveredited` (as optional fields) so our client updates without a
  refetch; a stock server sends only the invoker and reason.
- The first client on an empty server, or the first Server Admin to join an
  imported database in a given run, receives the Admin Server Query verbs as a
  row overlay; the Server Admin group itself is the stock table and a guest
  cannot claim the overlay.
- Voice, file-transfer edge cases, myTeamSpeak account state and licence
  accounting have live smoke coverage but not an exhaustive official
  conformance matrix.
- The myTeamSpeak account avatar is relayed from the client
  (`client_myteamspeak_avatar` on `clientinit`/`updatemytsdata`) after its
  `authSign` proof verifies. The server neither fetches it from myTeamSpeak nor
  validates the certificate chain that binds `myTeamspeakId` to `userPubKey`;
  a client that sends no value leaves the field empty for the other clients to
  resolve by account ID.
- With `--config`, the official SQLite database is the live state. After three
  consecutive save failures the process stops rather than serving edits it
  cannot persist; kill-during-export and disk-full are still tested manually.
