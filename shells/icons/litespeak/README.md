# LiteSpeak icon

`litespeak.svg` is the master: a 1024 canvas with the white rounded plate, its
3px border, the L-shaped mark and the three signal bars.

`litespeak-glyph.svg` is the same mark without the plate, optically centred in
the canvas: the L carries most of the ink, so its bounding box sits slightly
right of the canvas centre. Android's adaptive icon uses it as the foreground;
the launcher adds the white background, the mask and the shadow.

`litespeak-macos.svg` scales the plate to Apple's 824 grid inside 1024 and adds
a soft drop shadow, so the icon sits at the same visual weight as other macOS
icons.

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
shells/icons/litespeak/generate.sh
```

The script uses macOS Quick Look (`qlmanage`) because the repository does not
carry an SVG rasteriser as a build dependency. The raster outputs are committed
so Android and the desktop bundle do not need to run it; only rerun it when the
SVG changes.
