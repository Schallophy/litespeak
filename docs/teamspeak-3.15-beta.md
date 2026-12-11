# TeamSpeak 3 Server 3.15.0-beta1 compatibility check

Checked against the official `v3.15.0-beta1` release on macOS. All server data
in this investigation was synthetic: `Alice`/`Bob`, loopback addresses, a
throwaway empty database and a copy of that database. No production database,
account data or live service was used.

## Platform and artefact

- Host: macOS 27.2.1, Darwin 27.2.0, arm64.
- Asset: `teamspeak3-server-macos-arm64.tar.xz`, 16,378,948 bytes, SHA-256
  `39c9fa09ede1be3ddb6add770869fad42b439649486a78d9dddb5067ae5965b8`.
- The native binary ran without the Linux fallback. No privilege or
  compatibility shim was needed.
- Runtime version string: `3.15.0-2882b89 [Build: 1796926782]`. The release tag
  says `beta1`, but the server, log and ServerQuery report only `3.15.0`.

## Beta server setup

Started once with query enabled on loopback and high ports:

```text
ts3server --accept-license --daemon --pid-file <run>/ts3server.pid \
  --default-voice-port 19987 --voice-ip 127.0.0.1 \
  --filetransfer-port 31033 --filetransfer-ip 127.0.0.1 \
  --query-raw-enable=1 --query-raw-port 11011 --query-raw-ip 127.0.0.1 \
  --query-ssh-enable=1 --query-ssh-port 11022 --query-ssh-ip 127.0.0.1 \
  --query-http-enable=1 --query-http-port 11080 --query-http-ip 127.0.0.1 \
  --db-sql-path <dist>/sql --log-path <run>/logs \
  --query-admin-password <synthetic-password>
```

Observed:

- The server starts without a licence key: `max virtualservers: 1`,
  `max slots: 32`, issuer `Anonymous`.
- Voice listened on `127.0.0.1:19987`, file transfer on `127.0.0.1:31033`,
  raw query on `11011`, SSH query on `11022`, HTTP query on `11080`.
- Log files are now named `tsserver_<timestamp>_0.log` and `_1.log`.
- The instance log reports
  `TeamSpeak Server 3.15.0-2882b89 (2026-12-10 18:19:42)`.
- `--accept-license` is the new flag; the old positional `name=value` syntax is
  rejected with `The following argument was not expected:
  default_voice_port=19991`.

A second fresh instance was started **without** any query flags. It opened only
the voice and file-transfer ports. The raw, SSH and HTTP query ports were not
listeners of the new process. Ports `10011`, `10022` and `10080` happened to be
occupied by an unrelated local `ts3server` process throughout this test; that
process was not touched, and the result was confirmed from the new process's
own listener set rather than by connecting to the default ports.

## Database schema

`--db-sql-path` pointed at the release's SQL directory. A fresh database
contained:

- `serverinstance_database_version = 35`
- `serverinstance_permissions_version = 24`
- one virtual server, one channel, two client rows (`serveradmin` and a query
  guest), eight server groups, eight channel groups, one privilege token and
  one API key.

The v34-to-v35 update script
(`sql/update_sqlite_35.sql`) only creates `revocation_lists` and drops the old
`revocations` table:

```sql
CREATE TABLE IF NOT EXISTS revocation_lists (
  list_type INTEGER UNSIGNED NOT NULL PRIMARY KEY,
  downloaded_at INTEGER UNSIGNED NOT NULL,
  expires_at INTEGER UNSIGNED NOT NULL,
  list_signature TEXT NOT NULL,
  list_certificate TEXT NOT NULL,
  list_body TEXT NOT NULL
);
DROP TABLE IF EXISTS revocations;
```

The columns of every table LiteSpeak's importer reads (`servers`, `channels`,
`clients`, `groups_*`, `perm_*`, `tokens`, `bans`, `messages`, `complains`,
`temporary_passwords`, `instance_properties`, `server_properties`, `api_keys`,
`custom_fields`) matched the v34 shape. The importer does not read
`revocation_lists` and does not check `serverinstance_database_version`.

## LiteSpeak client against the beta

Built `litespeak-cli` and a temporary smoke example with a separate
`CARGO_TARGET_DIR`. Connection to `127.0.0.1:19987` with nickname `Alice`
reached `connected: true`; the snapshot reported:

- server version `3.15.0-2882b89 [Build: 1796926782]`, platform `macOS`,
  `maxClients: 32`;
- the default channel and the synthetic `AliceChannel`/`BobChannel`;
- the expected server/channel groups and the client's own Guest membership.

`set_nickname` to `Alice2` and `send_text` to the channel both succeeded. The
client emitted `user_renamed` and `text_message` events with the new nickname.
No handshake or packet failure was observed, and the same handshake worked
against the query-disabled instance.

Every connection did emit two non-fatal `command_error` events:

```text
insufficient client permissions missing_permission=Permission(29)
insufficient client permissions missing_permission=Permission(27)
```

These are `b_virtualserver_client_list` and `b_virtualserver_channel_list`.
The fresh beta's Guest group has neither permission. LiteSpeak's snapshot still
filled from the server's `channel_created`/`user_joined` notifications, so the
tree and member list were complete in this test. The failed list commands are
noise, not a handshake failure, but a client that relies on the replies rather
than the notifications would lose state.

## Official-database import

A consistent copy of the beta's v35 database was made with SQLite's `.backup`.
The importer's real-database test was run against that copy:

```text
LITESPEAK_OFFICIAL_DB=<copy>/official-v35.sqlitedb \
  cargo test -p litespeak-server --test features -- \
  --ignored a_real_database_imports
```

Result: **1 passed**. The importer read schema 35, loaded the API key and the
stock query connection cap of 5. A live start with
`litespeak-server --config <synthetic ts3server.ini>` also imported the
database:

```text
loaded `TeamSpeak ]I[ Server` (1 channels, 2 known clients)
```

So the **read path** accepts v35. The current official-database mode uses the
official database as live state (`Store::official`) and writes back through
`official::export`. That write failed immediately:

```text
failed to write <copy>/official-v35.sqlitedb: Invalid column type Null at
index: 2, name: token_from_client_id
```

The server retried, then stopped:

```text
failed to write ... (3 consecutive failure(s)): Invalid column type Null at
index: 2, name: token_from_client_id
state cannot be persisted; stopping instead of accepting edits that would be
lost
```

Root cause: the beta creates its bootstrap privilege key with
`tokens.token_from_client_id = NULL`, which is valid for the stock nullable
column. `read_token_extras` in `crates/server-core/src/official.rs` reads that
column as a plain `i64`, so export fails before it can commit. On a throwaway
copy, setting the synthetic row's value to `0` made the same start, import and
write succeed, including a later `Bob` client insert, with the schema still
reporting 35. That confirms this is a nullable-value handling bug in the
export/read-extra path, not a v35 column change.

End-to-end migration of a stock v35 database is therefore **blocked by the
export step**, even though the importer itself works. A database whose
`tokens.token_from_client_id` rows are all non-NULL would get further; other
nullable optional columns should be audited in the same way.

## Differences worth acting on

- **Schema 35 import works; live persistence does not.** Add a v35 fixture from
  a stock fresh beta database to the importer tests and handle
  `token_from_client_id IS NULL`. The release notes' warning that 3.13 cannot
  open v35 was not independently verified here because no 3.13 binary was used.
- **Query defaults changed.** 3.15 enables raw/SSH/HTTP query only with explicit
  `--query-*-enable=1` flags; 3.13 enabled all three. LiteSpeak still targets
  3.13.9 defaults. If the product is meant to replace a 3.15 server, the query
  defaults, hints default and `tsserver_*` log naming should be revisited.
- **Configuration changed.** 3.15 no longer reads `ts3server.ini`,
  `TS3SERVER_*` variables or the old positional syntax; it reads
  `tsserver.yaml` and `TSSERVER_*`. LiteSpeak's `--config <old ini>` path still
  works for importing 3.13 data, but a 3.15 installation gives it no old ini to
  read. A YAML-config or direct-database import path would avoid that gap.
- **Guest list permissions.** The fresh beta's Guest group lacks
  `b_virtualserver_client_list` and `b_virtualserver_channel_list`, producing
  the two command errors above. This may be stock 3.15 behaviour rather than a
  regression; it is worth comparing with 3.13 if clients depend on the list
  replies.
- **File-transfer hardening was not exercised.** The release requires delete
  permission to replace, append to or rename onto an existing file, and
  LiteSpeak's transfer path was not tested against it.

## Residual uncertainty

- Only macOS arm64 was used; no Linux/FreeBSD asset or 3.13 binary was run.
- Only a fresh v35 database was imported. An upgraded database with bans,
  messages, temporary passwords and older tokens could expose more nullable
  columns than the one found here.
- SSH and Web Query were enabled in the first instance but only raw query was
  exercised. File transfer and audio were not exercised.
- A database written by LiteSpeak was not started under the official 3.15
  server to test the reverse direction.
- Ports `10011`/`10022`/`10080` were occupied by an unrelated local process
  during the run, so default-port availability was not tested directly.
