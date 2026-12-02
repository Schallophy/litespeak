# The Rust server

`crates/server` is a TeamSpeak 3 server written from the client's side of the
protocol. It exists because everything in this repository up to now spoke *to* a
server; nothing answered as one. The crate reuses the protocol engine in
`vendor/tsclientlib/tsproto` and implements the half that engine does not: what
to say, and in what order.

Run it with:

```text
cargo run -p litespeak-server --bin litespeak-server -- 0.0.0.0:9987
```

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
mirrors is `vendor/tsclientlib/tsproto/src/client.rs`:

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

which the server can compute because it holds both. `licence.rs` builds that
chain under a root the server generates, and a test pins that the client's
derivation and the server's private key land on the same point.

The chain is sent with a `root` argument so the client does not fall back to
TeamSpeak's key. Without it the client refuses a chain this server signed, which
is the correct behaviour for an unlicensed server — and exactly why a server has
to send its own root.

## The world

`world.rs` holds channels, clients and the two group lists behind one mutex. That
is the whole consistency story: TeamSpeak has one authoritative list, so every
session reads and writes the same one instead of keeping a copy to reconcile.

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
the same code the client runs on every packet.

## Voice

`session::relay_audio` rewrites the client's `C2S` packet into the `S2C` form the
listener expects. The codec payload passes through untouched, so the speaker's
Opus settings are the listener's, and `from` is filled with the speaker's id.

Two things are deliberately not relayed: a whisper (it names its own targets, and
passing it through would let a speaker reach clients the server never checked)
and the speaker's own voice (a client plays what it receives, so a loopback would
double their audio).

## What is not here yet

- **Permissions.** Every client is treated as an administrator.
- **ServerQuery.** The TCP protocol, not the UDP one a client uses.
- **File transfer.** The TCP side of icons and channel files.
- **Persistence.** The world lives in memory; a restart is a fresh server.

## Tests

| File | What it pins |
| --- | --- |
| `handshake.rs` (unit) | Init1 echo, the puzzle, the IV length, identity reuse |
| `licence.rs` (unit) | The chain derives to the key the server holds |
| `world.rs`, `commands.rs`, `socket.rs` (unit) | Ids, broadcasts, routing, reply shapes |
| `tests/handshake_live.rs` | A real client completes the handshake |
| `tests/live_world.rs` | The channel tree, server info and member list reach the client |
| `tests/broadcast_live.rs` | One client's change reaches another |
| `tests/reply_contract.rs` | Every reply parses with the client's own parser |
| `tests/voice.rs` | Voice reaches the channel and nothing else |

The live tests run the real `litespeak-core` client against the server. A mock
would encode the same assumptions as the server and agree with it; the real
client is what has to be convinced.
