# Security policy

LiteSpeak is not yet declared production-ready. See [TODO.md](TODO.md) for the
open verification drops before a public deployment.

## Reporting a vulnerability

Open a private GitHub security advisory at
<https://github.com/Schallophy/litespeak/security/advisories/new>, or contact the
maintainer through the repository profile. Do not publish an exploit before a
fix is available.

Please include:

- the affected commit or tag,
- the listener/transport involved (voice UDP, file transfer, raw/SSH/HTTP query),
- a minimal reproduction, and whether authentication was required.

## Running the server safely

- Set `LITESPEAK_QUERY_PASSWORD`; without it the raw query login is disabled,
  which is the safe default. Never expose 10011 / 10022 / 10080 to the open
  internet without an allowlist.
- Keep the file-transfer port (usually 30033) behind the same firewall as the
  voice port. Channel files are stored as plain files on disk.
- Run as a dedicated, unprivileged user. `files/` and the state directory must
  not be world-writable.
- Back up the state file and `files/` together; a half-restored pair is not a
  consistent server.
- Treat imported `ts3server.sqlitedb`, icons, avatars and channel files as
  untrusted input. Use a copy, never the only copy of a production database.
- The SSH host key is `ssh_host_rsa_key` next to the state (or
  `LITESPEAK_SSH_KEY`); deleting it and restarting rotates it. WebQuery keys
  are ordinary API keys managed with `apikeyadd`/`apikeydelete`; the bootstrap
  key is minted when none exists. Protect both like any other credential.

The server does not provide TLS for voice or file transfer. Put it behind a
reverse proxy/VPN when the network is not trusted.
