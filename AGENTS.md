# AGENTS.md

Repository-specific rules for agents working in `litespeak`.

## Releases

- Every release must update `CHANGELOG.md` before the tag is pushed. The entry
  names the tag and date and covers user-visible changes, migrations, fixes and
  known limitations. If a release changes nothing user-visible, say that
  instead of leaving the entry out.
- Server release assets contain only the platform binaries. Do not attach
  `LICENSE-APACHE`, `LICENSE-MIT`, `NOTICE`, or a `SHA256SUMS` file. Licensing
  and attribution stay in the repository.
- The server release tag prefix is `server-v*`; the Android app keeps `v*`.

## Versioning

- Use plain versions by default: `server-v0.1.1`, `server-v0.1.2`,
  `server-v0.2.0`. Do not add `-alpha`, `-beta` or `-rc` unless the user asks
  for a pre-release.
- Patch releases fix bugs only. New features or user-visible behaviour changes
  bump the minor version.
