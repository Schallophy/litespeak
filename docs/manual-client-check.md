# Manual official-client check

This is the release gate that automated tests cannot cover: the stock TeamSpeak
3.6.2 desktop client against a release binary. Run it on each OS and keep the
client log. Record pass/fail in the matrix below.

## Setup

```sh
cargo build --release -p litespeak-server --bin litespeak-server
rm -rf /tmp/litespeak-check
mkdir -p /tmp/litespeak-check/files
LITESPEAK_SERVER_STATE=/tmp/litespeak-check/state.json \
LITESPEAK_FILES_DIR=/tmp/litespeak-check/files \
LITESPEAK_QUERY_PORT=10022 \
LITESPEAK_QUERY_PASSWORD=check \
LITESPEAK_FT_PORT=30036 \
LITESPEAK_HTTP_PORT=off \
LITESPEAK_SSH_PORT=off \
./target/release/litespeak-server 127.0.0.1:29499
```

The server prints a one-use `litespeak-admin-token` on a fresh state. Keep it
for joining as Server Admin if you want to test admin actions; a normal Guest
join works without it.

## Connect

- On macOS: `open "ts3server://127.0.0.1?port=29499&nickname=probe"`.
- On Windows/Linux: open the same URL with the installed 3.6.2 client, or add
  a bookmark for `127.0.0.1:29499`.

Expected client log:

```
Connect status: Connecting
Connect status: Connected
Connect status: Establishing connection
Connect status: Connection established
```

No `invalid channelID`, no `Got command data while disconnected`, no
myTeamSpeak-ID warning.

## Exercise

- [ ] Join the default channel, see the channel tree and your own member row.
- [ ] Switch to a second channel and back.
- [ ] Create a temporary channel, move into it, leave it, wait for the delete
      delay and see it disappear.
- [ ] Edit a channel name/topic/codec/description as an admin.
- [ ] Upload a file, list it, download it, rename it, delete it.
- [ ] Disconnect and reconnect with the same identity; the database id and
      nickname should return.
- [ ] Restart the server, reconnect, and verify channels/files/bans survive.
- [ ] `serveredit` a name or welcome message; check a second connected client
      sees the change.
- [ ] Query the raw port with `serveradmin` / the configured password; `use`,
      `serverinfo`, `clientlist`, `channellist -secondsempty` and `quit`.
- [ ] Connect over SSH query and WebQuery (with an API key) on their ports.

## Matrix

| OS | Client | Result | Notes |
|---|---|---|---|
| macOS 26 (arm64) | 3.6.2 [Build: 1695203293] | **Connection established + reconnect** | release binary, `ts3server://` URL; same dbid 1 on reconnect, 2026-12-05 |
| Windows | 3.6.2 | not run | needs a Windows machine |
| Linux | 3.6.2 | not run | needs a Linux desktop |

Automated evidence for the macOS connection:

```
13:15:05 ClientUI | Connect status: Connecting
13:15:05 ClientUI | Connect status: Connected
13:15:05 ClientUI | Connect status: Establishing connection
13:15:05 ClientUI | Connect status: Connection established
```

If any step fails, keep the client log and the server log together; the
`invalid channelID` / `not connected` class of failures is usually a packet
order or book-state issue, not a transport failure.
