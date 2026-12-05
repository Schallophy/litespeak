# AGENTS.md

Repository-specific rules for agents working in `litespeak`.

## Releases

- Every release must update `CHANGELOG.md` before the tag is pushed. The entry
  names the tag and date and covers user-visible changes, migrations and known
  limitations. If a release changes nothing user-visible, say that instead of
  leaving the entry out.
- Server release assets contain only the platform binaries. Do not attach
  `LICENSE-APACHE`, `LICENSE-MIT`, `NOTICE`, or a `SHA256SUMS` file. Licensing
  and attribution stay in the repository.
- The server release tag prefix is `server-v*`; the Android app keeps `v*`.
