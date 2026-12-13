# Running the Rust server

This is the server-side crate (`litespeak-server`). It speaks the TeamSpeak 3
protocol to a stock desktop client and exposes the stock ServerQuery ports. It
is usable for controlled testing; it is **not yet declared production-ready**.
See [TODO.md](../TODO.md).

## Build

```sh
cargo build --release -p litespeak-server --bin litespeak-server
```

The binary is `target/release/litespeak-server` (`.exe` on Windows). It has no
platform runtime dependency beyond the bundled SQLite build.

## Start

With no configuration file:

```sh
LITESPEAK_QUERY_PASSWORD='choose-a-password' \
./target/release/litespeak-server 0.0.0.0:9987
```

With a copied stock configuration and database:

```sh
cp /path/to/ts3server.ini .
cp /path/to/ts3server.sqlitedb .
LITESPEAK_QUERY_PASSWORD='choose-a-password' \
./target/release/litespeak-server --config ts3server.ini 0.0.0.0:9987
```

With `--config` and an existing `ts3server.sqlitedb`, the official SQLite
database is the live state: the server reads it on start and writes every change
back to it in one transaction. Without an existing database it creates a JSON
state next to the ini instead. Keep the original database untouched until the
migration has been verified.

Useful environment variables:

| Variable | Meaning |
|---|---|
| `LITESPEAK_SERVER_STATE` | JSON state path. Default: config directory or `litespeak-server.json`. |
| `LITESPEAK_QUERY_PASSWORD` | Enables raw/SSH query login. Unset means login disabled. |
| `LITESPEAK_QUERY_PORT` | Raw ServerQuery port (default 10011; `0` picks one). |
| `LITESPEAK_QUERY_IP` | Raw ServerQuery bind address (default `0.0.0.0`; ini `query_ip`). |
| `LITESPEAK_HTTP_PORT` | WebQuery port (default 10080; `off` disables). |
| `LITESPEAK_SSH_PORT` | SSH query port (default 10022; `off` disables). |
| `LITESPEAK_FT_PORT` | File-transfer port (default 30033; `0` picks one). |
| `LITESPEAK_FT_IP` | File-transfer bind address (default `0.0.0.0`; ini `filetransfer_ip`). |
| `LITESPEAK_FILES_DIR` | File tree; defaults to the ini's directory or `files/`. |
| `LITESPEAK_LICENSE_FILE` | Optional `licensekey.dat`; an unlicensed server caps slots at 32. |
| `LITESPEAK_DIAGNOSTIC_INTERVAL` | Seconds between per-connection diagnostics (unset means off). See [connection diagnostics](#connection-diagnostics). |
| `LITESPEAK_METRICS` | Optional JSONL metrics path; unset means no sampling. |
| `LITESPEAK_METRICS_INTERVAL` | Seconds between metric samples (default 60, minimum 5). |
| `LITESPEAK_METRICS_MAX_BYTES` | Rotate the metrics file at this size (default 10 MiB; `0` disables). Keeps one `.1` backup. |
| `LITESPEAK_SERVER_VERSION` | Version text sent to clients, e.g. `0.1.19 [Build: 1796500000]`. Default: the stock `3.13.9 [Build: 1794240694]`. Keep the `x.y.z [Build: N]` shape. |

Ports can also come from the stock `ts3server.ini`; environment variables win.

The SSH host key is `ssh_host_rsa_key` next to the state file, or
`LITESPEAK_SSH_KEY` when set. It is generated once and reused. To rotate it,
stop the server, remove the file (or point `LITESPEAK_SSH_KEY` at a new one) and
restart; every SSH client will see a changed host key and must re-trust it.
WebQuery bootstrap keys are ordinary API keys: rotate/revoke with
`apikeyadd`/`apikeydelete` on the raw query port. Deleting all of them and
restarting mints a new one-use bootstrap key.


### Soak metrics

For a deployment soak, set `LITESPEAK_METRICS=/var/lib/litespeak/metrics.jsonl`.
The server appends one JSON line every interval with:

- `rss_kb`, `fd`, `threads` — populated on Linux from `/proc/self`; `null` on
  macOS/Windows;
- `state_bytes`, `db_bytes`, `wal_bytes` — live state/database sizes;
- `save_failures` — consecutive persistence failures;
- `instance_uptime_s` and one entry per virtual server with clients, query
  clients, channels, uptime and file-transfer bytes.

No listener is opened and no extra process is needed. The default sample is
about 0.5-0.7 MiB/day at a 60-second interval; the built-in rotation keeps the
current file plus one `.1` backup, so the default is bounded at roughly 20 MiB.
Set `LITESPEAK_METRICS_MAX_BYTES=0` to turn rotation off, or raise it for a
longer history. Voice audio quality is a client/device concern and is tested
locally, not part of this server metric.

Logs go to standard error; under the systemd unit below they land in journald.
For a non-systemd deployment redirect stderr to a file and rotate it with logrotate
or the supervisor's own rotation. The server does not keep a fixed-size log file.


## Connection diagnostics

Every session that ends logs one line naming what each side last did:

```
session for 203.0.113.9:52015 ended: closed | peer=203.0.113.9:52015 client=3 \
sent=91 recv=10 write_failures=0 last_sent=0.8s ago last_recv=63.0s ago \
rtt=1ms loss=0.0% packets=120 — the peer stopped answering
```

The line answers one question: did the server stop sending, or did the peer
stop answering? `last_sent` and `last_recv` say which. A fresh `last_sent`
next to an old `last_recv` is a peer that went quiet — the network, not the
server. Both old means the server itself stopped writing, which is ours.

A session that hangs never ends, so it never reports. Set
`LITESPEAK_DIAGNOSTIC_INTERVAL=10` to also report every still-running
connection that often:

```
client 3 snapshot: peer=203.0.113.9:52015 client=3 sent=85 recv=31 \
write_failures=0 last_sent=0.0s ago last_recv=24.0s ago — the peer stopped answering
```

The snapshot is off by default: a healthy server has nothing to say every few
seconds, and a line per connection per interval would bury the events that
matter. Turn it on while watching a session, not all the time.

`write_failures` counts the socket writes the OS refused. It is the one number
that names the server as the party at fault; it should stay at zero.


## Release targets

Server releases use the `server-v*` tag prefix (for example
`server-v0.1.19`), which is separate from the Android app's `v*` tags.


Server releases build Linux x86_64/arm64, macOS x86_64/arm64 and Windows
x86_64. macOS universal binaries and Windows arm64 are not built yet. The binaries are not
code-signed or notarized. On macOS, Gatekeeper may require explicitly allowing the
downloaded binary.

## Versioning

The package version is `0.1.19` and the server is still pre-1.0. By default the
protocol `version` verb and `virtualserver_version` report the stock 3.13.9
identity so clients compare it as they would with an official server; the
package version is separate. Set `LITESPEAK_SERVER_VERSION` to send a project
version instead. The state file
carries `format=1`; a newer build may raise it, so back up before upgrading. A
future format change must be explicit rather than silently replacing state.

## Back up and restore

Stop the server, then copy:

- the live state: `ts3server.sqlitedb` when started with `--config`, otherwise
  `litespeak-server.json` (or `LITESPEAK_SERVER_STATE`),
- the `files/` tree (channel files, icons, avatars).

Restoring only the JSON file without the file tree leaves file transfer entries
pointing at missing files. Restoring only the file tree without JSON loses
channels and identities. Keep them as one backup unit.

## systemd example

```ini
[Unit]
Description=LiteSpeak TeamSpeak server
After=network-online.target

[Service]
User=litespeak
WorkingDirectory=/srv/litespeak
Environment=LITESPEAK_SERVER_STATE=/srv/litespeak/state.json
Environment=LITESPEAK_QUERY_PASSWORD=change-me
# A handover child inherits the old process's environment, and systemd reads
# `EnvironmentFile=` only when the service starts. Naming the file here lets
# the handover read it again, so a value that changed since the last start —
# `LITESPEAK_SERVER_VERSION` after an update, for one — reaches the new
# process too.
Environment=LITESPEAK_ENV_FILE=/srv/litespeak/litespeak.env
ExecStart=/usr/local/bin/litespeak-server 0.0.0.0:9987
# `Type=notify` is what lets a handover keep the service alive: the server
# reports readiness once it serves, and a handover tells systemd which process
# is the main one now. With the default `Type=simple` the service would stop
# when the old process exits and the new one would run unmanaged.
Type=notify
ExecReload=/bin/kill -USR2 $MAINPID
TimeoutStopSec=20
Restart=on-failure
RestartSec=2
# The server writes its state and files here.
ReadWritePaths=/srv/litespeak
NoNewPrivileges=true
PrivateTmp=true

[Install]
WantedBy=multi-user.target
```

## Updating without dropping the clients

A restart ends every session, and a stock client takes about forty seconds to
notice and reconnect. `systemctl reload` avoids that: the running server starts
the new binary, hands its socket and its sessions over, and exits.

```sh
# Copy the new binary into place first, then:
systemctl reload litespeak
```

What happens:

1. The old process stops reading the socket. The datagrams that arrive from
   then on wait in the kernel's receive buffer.
2. The sessions publish their state — the negotiated keys and the packet
   numbering — and stop sending, so that numbering cannot move while it is
   being copied.
3. The old process writes the database one last time, then starts the new
   binary and passes it the socket (as a file descriptor) and the state.
4. The new process picks the socket up, rebuilds the sessions, and serves. The
   datagrams that queued up are delivered to it, so nothing is lost.
5. The old process exits, and systemd is told the new process is the main one.

The new process inherits the old one's environment, so the unit names its
`EnvironmentFile` as `LITESPEAK_ENV_FILE`: the handover reads it again before
starting the new binary, and values that changed in the file since the last
real start — the version, for one — reach the new process. Without it a hot
update runs the new binary with the old environment, and `virtualserver_version`
keeps the value from the last `systemctl restart`.

The clients never see the server go away: the socket is the same, the keys are
the same, and the packet numbering continues where the old process left it.

If the handover fails — the new binary does not start, or does not connect —
the old process still exits (that is the point of the reload), so keep the
previous binary at hand. A plain `systemctl restart` is always available and
costs one reconnect cycle.

The handover needs `Type=notify` and `ExecReload` as in the unit above. It is
not used on Windows or macOS, where the process is replaced by restarting it.

## Migration from a stock server

1. Stop the stock server.
2. Copy `ts3server.sqlitedb` and `files/` into a separate directory.
3. Keep a read-only copy of the database.
4. Start this server with `--config` and the copied ini.
5. Connect with the stock client, then with `serveradmin` on 10011.
6. Verify channels, groups, files and bans.
7. Export/round-trip the database before switching a production deployment.

The official server and this server must not run against the same ports or
database at the same time.

## Security

Read [SECURITY.md](../SECURITY.md). Do not expose the query or file-transfer
ports to the internet without an allowlist and a firewall.
