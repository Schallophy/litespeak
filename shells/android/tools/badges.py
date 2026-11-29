#!/usr/bin/env python3
"""Turn `badges/*.svg` into Android VectorDrawables.

    tools/badges.py <svg-dir> <out-dir>

Each badge is named by its myTeamSpeak UUID, and the output keeps it:
`badge_<uuid with '-' -> '_'>.xml`. The shell looks a badge up by UUID, so the
name is the mapping — there is no table to keep in step.

The source files are the badge artwork myTeamSpeak serves, fetched once and
checked in (see `badges/README.md`). The converter reads Illustrator class fills,
turns each scale/translate/rotate chain into a nested `<group>`, and expands
basic shapes to path data, which covers 88 of the 91 badges. The other three use
an elliptical radial gradient, an embedded raster image, or a gradient stroke;
they are rendered once and checked in under `badges/raster/`, and this script
copies them as PNG drawables under the same name. Every badge therefore has a
picture: 88 vectors and 3 rasters.
"""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import svg2vector  # noqa: E402


def main(src, out):
    os.makedirs(out, exist_ok=True)
    written = skipped = 0
    # The three SVGs VectorDrawable cannot express are rendered once and checked
    # in under `raster/`. They are copied as PNG drawables, not approximated.
    raster_dir = os.path.join(src, "raster")
    raster = set()
    if os.path.isdir(raster_dir):
        for name in sorted(os.listdir(raster_dir)):
            if not name.endswith(".png"):
                continue
            uuid = name[: -len(".png")]
            raster.add(uuid)
            resource = "badge_" + uuid.replace("-", "_")
            with open(os.path.join(raster_dir, name), "rb") as f:
                data = f.read()
            with open(os.path.join(out, resource + ".png"), "wb") as f:
                f.write(data)
            written += 1

    for name in sorted(os.listdir(src)):
        if not name.endswith(".svg"):
            continue
        uuid = name[: -len(".svg")]
        if uuid in raster:
            continue
        resource = "badge_" + uuid.replace("-", "_")
        try:
            text, warns = svg2vector.convert(os.path.join(src, name), uuid, badge=True)
        except SystemExit as e:
            print(f"  skip {uuid}: {e}")
            skipped += 1
            continue
        with open(os.path.join(out, resource + ".xml"), "w") as f:
            f.write(text + "\n")
        for w in warns:
            print(f"  warn {uuid}: {w}")
        written += 1
    print(f"{out}: {written} badges, {skipped} skipped")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit("usage: badges.py <svg-dir> <out-dir>")
    main(sys.argv[1], sys.argv[2])
