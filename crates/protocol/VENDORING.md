# Provenance: the protocol stack

The crates under `crates/protocol` (`tsproto`, `ts-bookkeeping`,
`tsproto-packets`, `tsproto-structs`, `tsproto-types`) and the client session at
`crates/client/src/session/` started as a copy of
[tsclientlib](https://github.com/ReSpeak/tsclientlib). They are **first-party
code now**: they are maintained in this repository, formatted and linted with
the product tooling, and are no longer tracked against upstream.

Upstream provenance:

- Repository: <https://github.com/ReSpeak/tsclientlib>
- Commit: `ee3bc6f45a7137db7793ba5593a321df400d53e5` (master, 2026-07-22)
- Last upstream code push: 2026-07-22. The repository is not archived; it is
  simply no longer followed, and no newer code had been pushed when this fork
  was adopted.
- The client session was folded into `litespeak-client` as the internal module
  `crates/client/src/session/`. The protocol crates are workspace members under
  `crates/protocol`; their package names, crate names and public APIs are kept.
- Licence: MIT OR Apache-2.0. Upstream's `LICENSE-APACHE` and `LICENSE-MIT` stay
  in `crates/protocol`, and the attribution is repeated in the root `NOTICE`.

The table below records the changes made while the copy was still described as
a vendored fork. It is a historical import record, not a diff against upstream:
later commits are ordinary repository history. The `Local change (litespeak)`
markers in the source point at the initial divergences.

## Why it was brought in-tree

Three things the myTeamSpeak ID proof needs were not reachable from outside:

1. **The connection's shared IV.** Upstream gates `get_tsproto_client()` behind
   its `unstable` feature; that is the only way to read the value the proof is
   signed over.
2. **That IV's length.** The IV is `alpha ‖ beta`, and `beta` is whatever the
   server negotiates: 10 bytes on the AES-128/SHA-256 handshake, 54 on the
   other. Upstream hardcoded 54 everywhere (`compute_iv_mac`,
   `ConnectedParams`, the `beta` parse), so on a 10-byte server the IV is 20
   bytes and the proof can never match.
3. **The parameters have to ride on `clientinit`.** The proof signs
   `SHA256("30 08" ‖ generation ‖ IV) ‖ "MyTeamSpeakID"`. `clientinit` is the first
   command packet, so its generation is zero — which is what the official
   client, ts3java and huixiang all rely on. Sending the six on
   `updatemytsid` after the connection is up signs a challenge whose counter
   has already advanced, and the server refuses it with
   `invalid signature`. `clientinit` is built inside this crate, so a provider
   hook is the only way in from outside.

A git dependency cannot be edited; a fork would have been a second repository to
keep in step. Keeping the protocol in the tree put the fix next to its reason,
and that is why it became first-party code.

## What was changed at import

Every edit is marked `Local change (litespeak)` in the source.

| file | change |
|---|---|
| `crates/protocol/tsproto/src/connection.rs` | `ConnectedParams::shared_iv` and its constructor take the negotiated length instead of `[u8; 64]`; the test constructor in `crates/protocol/tsproto/src/client.rs` passes `vec![0; 64]` to match |
| `crates/protocol/tsproto/src/algorithms.rs` | `compute_iv_mac` takes `beta: &[u8]` and returns `Vec<u8>`; `create_key_nonce`, `encrypt` and `decrypt` take `&[u8]` |
| `crates/protocol/tsproto/src/client.rs` | the `beta` parse accepts 10 or 54 instead of only 54 |
| `crates/protocol/utils/tsproto-structs/declarations/Messages.toml` | `ClientInit` gains six attributes and six `Field` entries (`myTeamspeakId`, `acTime`, `userPubKey`, `authSign`, `pubSign`, `pubSignCert`), so the generated struct carries them |
| `crates/protocol/utils/tsproto-structs/declarations/Book.toml` | `Client.SignedBadges` (optional string) keeps `client_signed_badges`, which upstream parses and then drops — the book only had the integration list (`Badges`), so no shell could draw the badges a client announced |
| `crates/protocol/utils/ts-bookkeeping/build/MessageDeclarations.tt` | `InMessage::new_response` parses a reply that arrived with no command name, as a type the caller names |
| `crates/protocol/utils/tsproto-structs/declarations/Messages.toml` | `ClientFind`, `PermGet`, `ServerInfoResponse` and `ServerSnapshotCreateResponse` gain declarations; `ServerInfo` was declared with no attributes, so its reply parsed to an empty struct |
| `crates/client/src/session/mod.rs` | `Connection::send_expecting` records the reply type against the `return_code` it writes, and the receive path parses a nameless packet only when a matching request is outstanding |
| `crates/protocol/utils/tsproto-packets/src/packets.rs`, `commands.rs` | the escape table gains `\a` (bell) and `\b` (backspace) in both directions. Writing one used to emit a raw control byte the server reads as a token boundary; reading one back turned `\a` into the letter `a`, which corrupted a name silently |
| `crates/client/src/session/mod.rs` | `ConnectOptions` gains a `MytsProvider` (an `Arc` of `Fn(&[u8]) -> Option<MytsParams>`) called with the IV while `clientinit` is assembled; `MytsParams` and its hand-written `Debug` live here, including `signed_badges` (the account's `CONFIG` badge UUIDs) which fills `client_signed_badges`. It also gains `version_text`/`platform_text` test hooks (unused in production) and `default_token`, which fills the `client_default_token` field upstream hardcoded to `""` |
| `crates/protocol/utils/tsproto-structs/declarations/Messages.toml` | `VersionResponse`, `HostInfoResponse`, `InstanceInfoResponse`, `ServerIdGetByPortResponse`, `PermIdByNameResponse` and `BindingListResponse` gain nameless declarations, plus the fields they use (`version@version`, `build`, `platform`, `instance_uptime`, `host_timestamp_utc`, `virtualservers_*`, `server_id`, `serverinstance_database_version`, `serverinstance_permissions_version`). Without these the replies were parsed nowhere and dropped while the `command_ok` still arrived, so `version`, `hostinfo`, `instanceinfo`, `serveridgetbyport`, `permidgetbyname` and `bindinglist` looked like they worked and produced nothing |
| `crates/protocol/tsproto/src/connection.rs`, `crates/protocol/tsproto/src/packet_codec.rs` | a server's first incoming command window starts at 0, because the official client sends its first command as id 0 while tsproto's own client sends id 1; the codec accepts the first 1 as an in-order start so both clients work |
| `crates/protocol/tsproto/src/packet_codec.rs` | a voice packet that already carries `Flags::UNENCRYPTED` is sent plaintext even when the connection's `voice_encryption` is on. Upstream chose encryption only from the connection-wide flag, so a server could not relay voice unencrypted in a channel whose codec policy says to |
| `crates/protocol/tsproto/src/packet_codec.rs` | client id 0 is treated as unassigned: a stock TeamSpeak 3.6.2 client keeps stamping it after `initserver` assigned another id, so its acks for the first server packets were refused as `wrong client id` and the server retransmitted until timeout. A wrong non-zero id is still refused |
| `crates/protocol/utils/tsproto-types/src/crypto.rs` | `from_tomcrypt`/`from_short` accept the DER shapes a positive coordinate or scalar can take: a 33rd leading `0x00` is stripped and a short value is left-padded to 32 bytes. Previously a random key whose public coordinate had its high bit set failed `from_ts`, and the server silently generated a new identity on the next restart instead of loading the stored one |
| `crates/client/src/session/resolver.rs` | the optional nickname lookup uses `ureq` on a blocking thread instead of `reqwest`, so the vendored crate no longer pulls hyper, tower or an async TLS stack into every shell. tsDNS now sends the hostname (not `host:port`), expands `$PORT` from the requested port, and treats `NORESPONSE` like `404` |

The nameless-reply change is not about myTeamSpeak, but it is the same kind of
gap: upstream's generator only emits parse arms for messages that carry a
`notify` name, so every `response=true, notify=None` reply is dropped. That
covers `clientdbinfo`, `clientinfo`, `channelinfo`, `whoami`, `serverlist`,
`clientlist`, `channelfind`, `serverinfo` and a few more — a whole class of
commands a client cannot use. The fix is deliberately narrow: a nameless packet
is only accepted when a request recorded its `return_code`, so an unsolicited
one is still a parse error and nothing that used to be rejected is now accepted
by accident.

Not every such reply carries its `return_code` in the same place. `serverinfo`
puts the code in the separate `error id=0 msg=ok return_code=N` packet that
follows, and `serversnapshotcreate` sends a named body (`serversnapshot
version=3 data=…`) with no code at all. Matching only on a code found in the
body therefore never found either reply, and both timed out with the request
still outstanding. `parse_nameless` now falls back to the single outstanding
request when the body carries no code: the server answers in order, so with one
request waiting there is nothing else the packet could be. Two requests waiting
is still ambiguous and still rejected, which keeps an unsolicited packet a parse
error.

`serversnapshotdeploy` was listed in this table's client section, and it is not
a client command: a client connection is answered `invalid client type`, while the
same snapshot body deploys fine over ServerQuery. The line is commented out with
that reason next to it. A wrapper built from it was removed from
`crates/client/src` — it could never have worked, and the refusal only became
visible once refused writes started being reported.

The raw-body rule still applies to the query transport and is worth keeping: the
snapshot is the argument list the server itself produced, so wrapping it as
`virtualserver_snapshot=…` adds an `=` the server rejects, and escaping it double-escapes the
`\s` and `\p` it already contains. py-ts3 shipped that bug and documented it
(issue #49). It is not a client concern any more, but a query client would need
exactly that form.

The other `# TODO` entries in that section were probed on 3.13.9 and *are* client
commands: `permreset`, `servercreate`, `serverdelete`, `serverstart`, `serverstop`
and `serverprocessstop` each answer a permission refusal, not a transport one. The
`# TODO` marks upstream's uncertainty about the field sets, not about the transport,
and only `serversnapshotdeploy` turned out to be in the wrong section.

`ChannelPermList` was declared with `permid` required and no `permsid?`, unlike
the other four permission lists. That is why `channelpermissionlist` could never
return permission names: the field to carry them did not exist. It now matches
its siblings.

`instanceedit` and `clientdbedit` were both declared `attributes=[]`/`[cldbid]`
with a `TODO PROPERTIES` comment, which made the commands send a bare name that
the server accepts and ignores. The property sets come from py-ts3, whose
examples are `instanceedit serverinstance_filetransfer_port=1337` and
`clientdbedit cldbid=56 client_description=…`, and from the `instanceinfo` reply
which lists every `serverinstance_*` field. They are declared as optional
attributes here, since both commands send only the properties the caller sets.

`custominfo` and `customsearch` are the same gap from the other side. Both
requests are declared with a `notify` name, but neither reply carries a command
word on the wire, so neither had a parse arm — which is why the commands were
removed once. `CustomInfoResponse` and `CustomSearchResponse` declare the reply
body (`cldbid`, `ident`, `value`) so the nameless routing can reach them.

Four replies had no usable declaration at all: `ClientFind` did not exist,
`ServerInfo` existed with `attributes=[]`, and `permget` and
`serversnapshotcreate` had request entries but no reply types. The declarations
added here use the field sets the protocol comments in the same file document,
so a future upstream that fills them in should be compared against these rather
than assumed equivalent — the names are what the wire carries, and a wrong one
fails to parse rather than failing quietly.

`ServerSnapshotCreateResponse` was first declared with a single `snapshot` field.
That name never appears on the wire: the documented reply is `version=3 data=…`,
plus `salt=` when the snapshot is password protected. The declaration now says
`version`, `salt?`, `data`, and `crates/client/src/conn.rs` renames `data` to
`snapshot` only in the event it emits, so the UI contract is unchanged.

`InitServer` declared `virtualserver_filebase` as required. Neither 3.11 nor
3.13.9 sends it in `initserver` — it belongs to `serverinfo`, which is where the
field is documented — so the handshake reply failed to parse and the connection
died with `InitserverTimeout`, which looks exactly like a network problem. It is
now optional, so a server that does send it still gets the value. The general
form of this mistake is now checked offline: `crates/client/tests/
handshake_contract.rs` parses a captured `initserver` body from each version and
asserts every attribute declared required appears in it.

Nothing else was touched, so a future rebase onto a newer upstream is a small
merge rather than a rewrite. There is no upstream workspace manifest any more:
these crates are members of this workspace, and only their `path` entries were
adjusted for the layout. The `unstable` feature is enabled from our root
`Cargo.toml`.

## Evidence that it works

A local TeamSpeak 3.13.9 server, official binary, Linux and Windows builds:

```text
client connected 'probe'(id:69) using a myTeamSpeak ID from 127.0.0.1
```

The control run — the same path with one byte of `authSign` flipped — produces
`rejecting myteamspeakid: invalid signature`, so the server verifies rather than
ignores the proof.

## Workspace integration

The protocol crates are ordinary workspace members: one lockfile, one `target/`,
one dependency graph. They are first-party and held to the repository tooling:

- Their manifests use edition 2024 and `rust-version.workspace = true` (the
  workspace MSRV is 1.85). They were migrated from 2018 in two steps
  (2018 → 2021 → 2024) with `cargo fix --edition`.
- `tools/fmt.sh` formats them with the repository's default rustfmt style. The
  upstream `.rustfmt.toml` (hard tabs, compressed expressions, nightly-only
  options) was removed when they were adopted.
- CI lints them with the product packages under `-D warnings`, including their
  examples, benches and build scripts (`--all-targets --no-deps`).
- CI still runs their library tests with `--lib`; their examples and benches
  need Criterion, which is a dev-dependency and is not built in the product
  test job.
- `resolver::test::resolve_splamy_de` is `#[ignore]`d: it pins a third-party
  server IP and needs internet access, so it is not a reliable test.
- The client session is an internal module (`litespeak_client::session`), not a
  separate package. No crate outside `litespeak-client` depends on it; its unit
  tests run with `cargo test -p litespeak-client`.

## Upstream relationship

There is no re-vendoring workflow and no automatic upstream tracking. If a
future upstream commit is ever inspected, compare it against the recorded
commit above and port fixes as normal, reviewed commits. Do not copy upstream's
`.rustfmt.toml` back: the crates are formatted with the repository's default
style, and reformatting churn is not a reason to preserve upstream's layout.
