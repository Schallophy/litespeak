# TeamSpeak Dark icon pack

`dark.ts3_iconpack` is the upstream release artifact, committed verbatim:

- release: `v1.0.1` — <https://github.com/randomhost/teamspeak-dark/releases/tag/1.0.1>
- asset: `dark.ts3_iconpack`
- sha256: `1c6d4958372f88a2011616ee4fe21bc60c291c8b97c4d4259af430475000d3bd`

It is the TeamSpeak addon format: a zip with `package.ini` and `gfx/dark/*.svg`.
Do not re-zip it — the point of committing the published file is that its bytes
can be compared against the release. The 197 SVGs are identical to the ones in
the repository at `66d732f2`, so either source produces the same icons.

This directory is the single source for every shell that draws the pack. Each
shell converts it to its own format; the zip itself is not read at runtime.

## Consumers

- `shells/android` — `./gradlew :app:buildIconpack` runs
  `tools/svg2vector.py --pack`, turning each `gfx/dark/*.svg` into
  `build/generated/iconpackRes/drawable/icon_<name>.xml`. The whole pack ships.
  One icon, `moderated`, is converted from
  `tools/iconpack-overrides/moderated.svg` instead: the pack draws its "M" as
  `<text>` in a macOS-only font, which cannot be outlined portably.
- `shells/swiftui` — `scripts/import-icons.sh` extracts the marks the shell
  draws into `Sources/LiteSpeakDesktop/Resources/Icons`.
- `shells/desktop` — not wired yet; it reads the same zip when it starts
  drawing the pack.

The pack is BSD-3-Clause. `LICENSE-TEAMSPEAK-ICONS` here is the canonical text;
the Android shell also copies it into its APK assets, and the SwiftUI shell
copies it into its resource bundle.
