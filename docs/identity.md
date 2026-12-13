# Identity strings

`litespeak_identity` returns one string, and that string is what a shell stores
and hands back as `identity` on the next connect. This file is the contract for
that string: what it must look like, why, and what the tests pin.

Code: `crates/client/src/lib.rs::identity_to_ts_str`. Tests:
`crates/client/tests/identity_contract.rs`.

## The format

```
<counter>V<key>
```

`counter` is a decimal integer, `V` is a literal uppercase V, and `key` is the
obfuscated encoding of the private key. Two encodings of the key both parse
upstream, but only one is *ours* to emit:

| key part | what it is | who writes it |
|---|---|---|
| plain | `base64(tomcrypt DER)` | `tsproto`'s `to_ts()`; readable, not what a real client stores |
| **obfuscated** | XOR-obfuscated then base64 | **the official TeamSpeak client's `settings.db`, and us** |

`identity_to_ts_str` emits the obfuscated form. That is not cosmetic:

* A user migrating from the official client can paste its stored string in
  verbatim, and `new_from_str` accepts it.
* A string we report can be pasted back into that client without it deciding
  the identity is corrupt.
* Two live identities were decoded and re-encoded byte-for-byte during the
  myTeamSpeak research; the encoder here reproduces the stored strings exactly
  (`research/myts-login/explore/identity_doc_check.mjs`: 2/2 exact, and a
  tampered inner key no longer re-encodes to the stored string).

Upstream `import_str` tries plain base64 first, then obfuscated, so a shell that
already persisted the plain form from an older build keeps working. That
backwards compatibility is tested explicitly — do not break it.

## Parsing: do not split on the first `V`

The key part is base64, and base64's alphabet **contains `V`**. Splitting on
`strchr(.., 'V')` or `indexOf("V")` cuts the key in half and yields a garbage
counter. Anchor the prefix instead:

```js
/^(\d+)V/
```

The research implementation hit exactly this bug (`myts-identity.mjs`); it
silently produced wrong levels until the regex anchor replaced the split.

## What the obfuscation is

```text
out = bytes(key_text)
for i in 0..min(len,100):  out[i] ^= OBFUSCATION[i]        // 128-byte constant
tail = out[20:]
n    = index of NUL in tail, or tail.len
hash = sha1(out[20:20+n])
for i in 0..20:            out[i] ^= hash[i]
return base64(out)
```

Decoding is the same two XOR steps in the other order. The constant is
`b9dfaa7b…a0983e6e` (128 ASCII bytes, kept as `*b"..."` upstream). It is not a
secret — it ships inside `tsproto` and the client — it only stops casual
copy-paste of a private key.

## The DER inside

The plain form is a tomcrypt key blob, not a PKCS#8 or SPKI structure:

```text
30 <len>
  03 02 07 80        BIT STRING, 7 unused bits, 0x80 = private key present
  02 01 20           INTEGER 32
  02 <n> <X>         INTEGER X
  02 <n> <Y>         INTEGER Y
  02 <n> <priv>      INTEGER priv
```

The **public** form differs in one byte: `03 02 07 00`, no "private key
present" bit. Write `0x80` where the public encoder wants `0x00` and the UID
changes, which the server sees as a different user. Both encoders live in
`myts-identity.mjs::buildTomcryptDer` / `buildPublicTomcryptDer` and were checked
against `tsproto-types`' own output.

Note also that INTEGERs get a `0x00` prefix when the top bit is set (DER sign
padding) — a naive fixed-width writer produces a key the client will reject.

## UID

```text
uid = base64( sha1( ascii(to_ts(public_key)) ) )
```

Hash the **ASCII text** of the public tomcrypt blob, not its bytes, and not the
private key. `tsproto`'s `EccKeyPubP256::get_uid` does exactly this; getting it
wrong yields a UID the server has never seen.

## The counter, and the golden value

`counter` is a hash-cash level: the client scans offsets until the SHA-1 level
of the public key reaches 8. Inputs without a counter therefore get one
computed for them, deterministically.

The test fixture is `tsproto-types`' public `TEST_PRIV_KEY`, and
`upgrade_level(8)` picks **354** for it. Pinning that number turns any change in
the hash-cash algorithm into a test failure instead of a silent identity change.

```text
identity_to_ts_str(fixture) ==
354VOfydZwzLwCCWm3smUImF+mI+6W1fV1lhW1UpASZABXEQe1h0XnoPAA8ZEABhJXoDSF4Id2FYdj82Un0GfFZ5X1Nce18DCUoFDCFJBlcSCgN6AmNCT0AGVlYBcUUBLGMBLGRFcC81MENJQThNNW5tREJubURNL2daLy80QUFBQUFBQUFBQUFBQUFBQUFBQUFaUnpPSQ==
```

The fixture's DER was independently confirmed to round-trip through the
canonical re-encoder, and `x/y == pub`, so the golden value is not circular.

## Three tests, and what each protects

| test | fails when |
|---|---|
| `identity_string_uses_the_obfuscated_form` | someone switches back to plain output, or the hash-cash counter drifts |
| `identity_string_survives_a_round_trip` | emitting changes the key/UID/counter, i.e. storage would drift across launches |
| `plain_der_input_is_still_accepted` | old persisted plain-form identities stop parsing |

```sh
cargo test -p litespeak-client
cargo clippy -p litespeak-client --all-targets      # must stay silent
```

## Scope: identity is not the myTeamSpeak account key

These are two unrelated secrets and a shell should not conflate them.

| | what it is | where it comes from |
|---|---|---|
| TS3 identity | P-256 private key + hash-cash counter, gives the server-visible UID | generated locally on first launch |
| myTeamSpeak account key | 32 B AES key, unwrapped from `login.key` with the account's wrapping key | server login response |

The account key does not contain the identity private key. See
`docs/myteamspeak.md` for the account side.

## `invalid clientID`: what the stock client refuses

The stock client keys its member book by the session id (`clid`) and pairs each
entry with an account row (`client_database_id`). "invalid clientID" is the
family name for a reply that breaks one of those pairs. The server has to keep
five things true; each one, when broken, is a report of that error:

| # | invariant | the stock client's reaction |
|---|---|---|
| 1 | the client's own `clid` (from `initserver`) is in the member list | "you are not connected to this server" |
| 2 | two members never share a `clid` | the second silently overwrites the first, then an update refers to the wrong one |
| 3 | a `clid` is announced (enter-view) once per session | `clientID != m_clientID` assertion |
| 4 | an account (`uid`) keeps its row across a reconnect | identity changed |
| 5 | an account never has two live sessions with one row | identity changed, or a stale session's leave removes the live one |

Two things that look like violations and are **not**:

* A `clid` equal to *another* member's row id. Measured on a live 3.13.9: its
  `clid`s ran 1–161 while its rows ran 1–125, so the two sets overlap and the
  stock client is fine with it — the enter-view pairs them explicitly.
* A different `clid` after a reconnect. Session ids are per connection; only
  the row is per account.

The server's own counters must therefore be independent: `next_client_id`
starts at 1 on every launch and has nothing to do with the database's row ids.
Binding the two was the original bug (`server-v0.3.1`).

## Checking it without the stock client

`crates/server/tests/identity.rs` drives the real client against the real
server and checks the invariants above, so a regression fails in CI instead of
on a user's screen:

| test | what it pins |
|---|---|
| `a_reconnect_keeps_the_account_row` | the same identity lands on the same row |
| `two_devices_share_an_account_without_confusing_ids` | one account, two machines: distinct `clid`s, one row |
| `many_fresh_clients_get_distinct_ids` | fresh accounts get distinct rows and `clid`s |
| `a_reconnect_storm_keeps_the_row` | eight immediate reconnects keep the row |
| `churn_never_confuses_a_watching_client` | an observer sees every join and leave by the announced `clid` |

Verified that the checks bite: giving every connection a fresh row fails the
first test with `the reconnect landed on a different account row`, and making
session ids collide fails two others.

## Seeing what the server actually sent

A bug that only the stock client reports is hard to reproduce without its
traffic. `LITESPEAK_CAPTURE=<path>` writes every decrypted command in both
directions, one per line:

```sh
LITESPEAK_CAPTURE=/tmp/commands.log litespeak-server 127.0.0.1:9987
# 1797107156 C2S clientinit client_nickname=Alice ...
# 1797107156 S2C initserver virtualserver_name=... client_id=1 ...
# 1797107156 S2C notifycliententerview clid=1 client_database_id=1 ...
```

Handshake packets are encrypted before they reach the command layer, so they
appear as `<n bytes, not a readable command>`; everything after the handshake
is plaintext. It is off unless the variable is set.

The file holds command text, which includes what the commands carry: nicknames,
UIDs, channel names. Treat it like a server log — turn it on for the debugging
window, then turn it off and delete it.

## Reproducing it with the stock client

The invariants above are inferred; the error itself is reproduced with the real
client, which is the only thing that reports it. The client is a Qt app, so the
connection is driven through its URL handler:

```sh
# 1. A server of our own, with the capture on.
LITESPEAK_CAPTURE=/tmp/commands.log litespeak-server 127.0.0.1:29988

# 2. Connect the stock client. `open` hands the URL to the app.
open "ts3server://127.0.0.1?port=29988&nickname=StockProbe"

# 3. Connect again — the client reconnects, which is the case that broke.
open "ts3server://127.0.0.1?port=29988&nickname=StockProbe"

# 4. It prints the error in its own log, not on the console.
grep 'invalid clientID' ~/Library/Application\ Support/TeamSpeak\ 3/logs/*.log
```

Observed before the fix (`server-v0.5.1`):

```
SCHandler |1 | Error while parsing packet: invalid clientID
ClientUI  |1 | Disconnected from server, no autoreconnect: invalid clientID
```

and in the capture, a departure for a member the new connection never saw:

```
S2C notifyclientleftview clid=6   ← the replaced session, sent to the new one
S2C initserver ... aclid=7
```

Two things made that happen, both fixed in `server-v0.5.2`:

* a fast reconnect replaced the *member* but left its *session* running, so the
  old connection stayed in the session table for up to the 60-second idle
  timeout and a handover carried it (`froze 4 sessions` with one member
  online). A session now ends when its member is gone, and the state it
  published is dropped with it.
* a handover carried sessions whose member no longer existed, so a new process
  resumed connections with no client behind them and announced their
  departures. A handover now carries only sessions that have a live member, and
  a resumed peer is claimed once instead of being re-opened on every packet.

After the fix the same steps produce no `invalid clientID`, and the capture has
no client-view notification for a `clid` the receiving connection was never
told about.
