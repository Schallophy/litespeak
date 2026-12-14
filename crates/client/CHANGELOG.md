# Changelog

Rust client library releases. This covers `litespeak-client`,
`litespeak-client-base`, the C ABI (`litespeak`) and the JNI shim
(`litespeak-jni`). Shells version and release themselves.

The shared history before independent versioning is in the root
[`CHANGELOG.md`](../../CHANGELOG.md) under the server tags. No client-only
release has been tagged yet.

## Unreleased

- Keep cached members separate from the visible channel tree in selective
  subscription mode. Moving changes the implicit current channel without
  treating the previous room as explicitly subscribed.
