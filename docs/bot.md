# LiteSpeak bot

`litespeak-bot` is a resident TeamSpeak client. It joins one server, runs a
music queue, answers information commands and can optionally expose moderation
commands. It links `litespeak-client` directly, like a shell does, rather than
using ServerQuery.

The bot is an internal tool: it has no release tag or package version of its own.
Build it from the workspace:

```text
cargo build --release -p litespeak-bot
```

`audio-probe` remains available as a separate diagnostic binary:

```text
cargo run -p litespeak-bot --bin audio-probe -- 127.0.0.1:9987 12
```

## Configuration

The binary takes `--config <path>` (default `bot.toml`). Relative `identity_file`
and `media_dir` paths are resolved against the config file's directory.

See [`crates/bot/bot.toml.example`](../crates/bot/bot.toml.example) for a
starting point. The important parts:

- `[bot]`: address, nickname, identity file, prefix, log level and optional
  server/channel passwords. Passwords and the identity file are secrets; keep
  the config and identity file at mode `600`.
- `[plugins]`: `music`, `info` and `moderation`. Music and info are on by
  default; moderation is off.
- `[permissions]`: `mode = "allow-all"` by default. `mode = "groups"` uses
  `owners` (UIDs) plus server/channel group IDs.
- `[music]`: target channel, idle channel, queue/time limits, volume, the
  optional `media_dir`, the `ffmpeg` program and the `login_file` that holds the
  music account.

The bot never logs a password, privilege key or the identity string.

## Commands

The prefix defaults to `!`.

### Music

```text
!play <歌名 歌手>   !search <关键词>   !pick <序号>
!queue               !np
!pause               !resume           !skip
!stop                !volume [0-100]
!join [频道]         !leave
```

`!play` searches and plays the first match, the way a music app does. `!search`
lists five results without playing; `!pick <序号>` plays one of them. The
results expire after two minutes.

`!stop` stays in the channel and clears the queue. `!leave` stops playback and
moves to `music.idle_channel`; it is an error when that is not configured.

Music commands must be sent from the channel the bot is in.

### The music account

The source is Kugou. Playback needs a login, so the bot asks for one:

```text
!login <手机号>   →  the code is sent to that phone
!code <验证码>    →  the code completes the login
!logout          →  forgets the login, so another account can be used
```

Anyone can log in, and the login is global to the bot: whoever logs in last is
the account the bot plays with, and `!logout` hands the bot back to the pool.
The phone number is never stored — it is only in the request that asks for the
code, and it is gone once the code comes back.

The stored state is the token, the user id and the device identity the upstream
binds the token to. It lives in `music.login_file` with mode 600 and is never
logged. The device identity survives a logout, so the next login is the same
device rather than a new one.

The upstream token lasts about 30 days. The bot renews it three days before it
expires, and a failed renewal is not fatal: the current token keeps working
until it really is gone.

The bot does not report plays back to the upstream, so it does not appear in the
account's listening history.

A track that the account does not hold the rights to is reported as such
instead of failing silently.

### Information

```text
!help [command]    !ping       !status
!whoami            !groups
```

`!groups` lists the server and channel group IDs/names so they can be copied
into `[permissions]`. It does not list member UIDs.

### Moderation

Moderation is off by default. When enabled:

```text
!kick <client> [reason]
!move <client> <channel>
!ban <client> [duration] [reason]
```

`<client>` is a unique nickname or `#client_id`. Durations accept `10m`, `1h`,
`1d`, or `0` for permanent.

There is deliberately no `!mute`: in TeamSpeak, `client_input_muted` is a
client-owned flag. The server records and broadcasts it, but a bot cannot set a
peer's microphone mute. Channel force-silence and talk power are different
mechanisms with different scope, so `!mute` is not advertised.

## Permissions

Default mode is `allow-all`: every command registered by an enabled plugin is
available to every client. Moderation stays off in that mode unless
`permissions.allow_all_moderation = true` is set explicitly.

The group mode maps capabilities:

| role | source | capabilities |
|---|---|---|
| owner | `permissions.owners` UIDs | everything |
| admin | server group IDs | everything |
| dj | server group IDs, or channel group IDs in the bot's channel | info, play, music control |
| user | everyone else | info, play |

Owner UIDs are deliberately separate from server groups: a server
administrator can change groups, but cannot remove the bot's owner UID from its
config.

Command checks are capability-based. The core always calls the authorizer before
calling a plugin, so the allow-all default is a policy, not a bypass.

## Service

### systemd

Install the binary and the unit from `packaging/systemd/`, then:

```text
sudo useradd --system --home /var/lib/litespeak --shell /usr/sbin/nologin litespeak
sudo install -d -o litespeak -g litespeak /var/lib/litespeak
sudo install -m 600 crates/bot/bot.toml.example /etc/litespeak/bot.toml
sudo install -m 644 packaging/systemd/litespeak-bot.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now litespeak-bot
```

Use `/var/lib/litespeak/bot.identity` for `identity_file` and
`/var/lib/litespeak/media` for `media_dir`. The unit runs as `litespeak`, keeps
the state directory writable and makes the rest of the system read-only.

### launchd

`packaging/launchd/io.github.schallophy.litespeak.bot.plist` is a LaunchAgent
template. Adjust the paths, install it in `~/Library/LaunchAgents`, and load it
with `launchctl bootstrap gui/$(id -u) <plist>`. For a system-wide daemon, move
it to `/Library/LaunchDaemons`, set `UserName`, and keep the config and identity
outside a user home.

### Lifecycle

- `SIGTERM` / `SIGINT`: stop audio, disconnect, exit. The service manager can
  stop the process cleanly.
- `SIGHUP`: reload the config file. Permission mode, prefix and music limits are
  applied live. Adding/removing a plugin, or changing the address, identity file
  or channel selection, requires a restart.
- Network loss: the bot retries in process with exponential backoff. A crashed
  process is restarted by systemd/launchd.
- The identity file is created after the first successful connection and reused
  on every later start. This is what keeps the bot's UID and groups stable.

## Security notes

- Keep `bot.toml` and the identity file at mode `600`.
- Run as a dedicated unprivileged user.
- Prefer `media_dir` over unrestricted filesystem paths.
- Leave `allow_urls = false` unless the server is trusted and the bot is allowed
  to make arbitrary `http(s)` requests.
- Do not enable moderation with `allow-all` on a public server. Use group mode,
  or keep moderation disabled.
- The bot never exposes a chat shutdown command; stop it through the service
  manager.
