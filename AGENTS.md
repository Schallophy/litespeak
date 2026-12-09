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

## History rewrites

- A force-pushed history rewrite is still a push event and will start CI and
  release workflows. Before pushing rewritten history, disable `CI`, `Release`
  and `Server release`, push the rewritten refs, then re-enable them.
- CI ignores documentation-only paths, so a rewrite whose only tree change is
  `AGENTS.md`, `CHANGELOG.md`, `docs/` or the licence files does not start a
  test run.

## No real user data

- Code, tests, fixtures, docs, `CHANGELOG.md`, commit messages, pull request
  bodies, release notes and comments must not contain real client or user
  data: nicknames, unique identifiers or UIDs, account IDs, IP or host
  addresses, email addresses, avatars, database/client ids, tokens, passwords,
  private keys, or screenshots of a live server.
- Use synthetic fixtures: `Alice`/`Bob`, `name`/`name1`, `uid-1`,
  `127.0.0.1`, `example.com`, `cldbid=1`. Build a production-shaped test case
  from a fixture, never by copying a live row.
- Describe a live incident by its class ("one client", "two devices"); include
  a nickname, UID or other identifying value only with the owner's explicit
  consent.
- Maintainer attribution, the repository URL/owner and the licence/NOTICE
  identity are the only real identities allowed. A maintainer's own client
  identity, account sync items, server address or database rows must not be
  used as test data.

## Versioning

- Use plain versions by default: `server-v0.1.1`, `server-v0.1.2`,
  `server-v0.2.0`. Do not add `-alpha`, `-beta` or `-rc` unless the user asks
  for a pre-release.
- Patch releases fix bugs only. New features or user-visible behaviour changes
  bump the minor version.

## Build cache

- Cargo never garbage-collects `target/`. Editing a crate changes the metadata
  hash of every test binary that links it, so every run leaves a new executable
  and its object files behind; a week of work can reach tens of gigabytes.
- Run `tools/prune-target.py` when `target/` grows. It drops all incremental
  caches and runs `cargo clean` once the tree exceeds `--max-gb` (default 20).
  It refuses to run while `cargo` or `rustc` is active; `--dry-run` shows the
  current size; `--clean` forces the reset.
- Do not delete old files from `target/` by modification time. Cargo does not
  always notice that a build script's output disappeared and the next build
  fails on a missing generated file; `cargo clean` is the safe reset.
- Do not commit `target/`.

## Commits

- Every commit subject uses Conventional Commits: `type(scope): subject`.
  Allowed types: `build`, `chore`, `ci`, `docs`, `feat`, `fix`, `perf`,
  `refactor`, `revert`, `style`, `test`.
- Use a scope when it names the area: `server`, `core`, `query`, `voice`,
  `files`, `android`, `desktop`, `protocol`, `release`, `deps`, `ci`,
  `docs`, `tests`. Omit the scope when no single area fits.
- The subject is imperative, lowercase after the colon, has no trailing period
  and stays within 72 characters. `fix(server): reject a read-only database`
  is the shape; `Fixed the database` is not.
- Put a blank line after the subject, then the body. Explain what changed and
  why, wrap prose at about 72 characters, and keep trailers at the end.
- Use `BREAKING CHANGE: <description>` for an incompatible change and
  `Refs: #123` (or a commit or issue URL) to link context.
- One commit is one logical change. Split unrelated work; do not mix
  formatting churn with behaviour changes.
- Merge commits also follow the format: `chore: merge <description>` or
  `chore(merge): <description>`.
- Do not add `Co-authored-by` trailers for AI tools or agents such as Copilot
  or Claude. Only human co-authors belong in that trailer.
- History is expected to be conventional. Keep it that way; do not land
  commits that ignore this section.
