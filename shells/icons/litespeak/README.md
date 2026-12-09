# LiteSpeak icon

`litespeak.svg` is the master: a 1024 canvas with the white rounded plate, its
3px border, the L-shaped mark and the three signal bars.

`litespeak-glyph.svg` is the same mark without the plate, optically centred in
the canvas: the L carries most of the ink, so its bounding box sits slightly
right of the canvas centre. Android's adaptive icon uses it as the foreground;
the launcher adds the white background, the mask and the shadow.

`litespeak-macos.svg` fills the whole 1024 canvas with an opaque white tile.
macOS 26 and 27 mask the icon themselves; a transparent 824-grid margin makes
the system shrink the artwork onto a generic tile ("squircle jail"). The thin
border sits on the edge the system mask cuts.

## Where the border stays

The thin border defines the white plate, so it is part of every standalone
tile: macOS, the Android legacy mipmaps and the master artwork. It is not drawn
into the adaptive foreground or the monochrome layer, because the launcher
already supplies the outline and would otherwise show a rounded rectangle
inside its own mask.

## Outputs

| Path | What it is |
|---|---|
| `LiteSpeak.icns` | macOS icon, built from `litespeak-macos.svg` |
| `litespeak-1024.png` | 1024 preview, also usable as a source for other stores |
| `shells/android/.../mipmap-*/ic_launcher.png` | legacy launcher icons, plate and border included |
| `shells/android/.../mipmap-*/ic_launcher_foreground.png` | adaptive foreground, glyph only |
| `shells/android/.../mipmap-anydpi-v26/ic_launcher.xml` | adaptive icon: white background, glyph foreground and monochrome |

The primary colour is `#0b0b0c`; the plate is `#ffffff`.

## Regenerating

```sh
cargo install resvg --locked        # once
shells/icons/litespeak/generate.sh
```

`resvg` is used instead of macOS Quick Look: `qlmanage` flattens transparent
areas onto white, which turns the macOS grid margin and the Android adaptive
foreground into opaque white squares. The raster outputs are committed so
Android and the desktop bundle do not need to run the script; only rerun it
when the SVG changes.
