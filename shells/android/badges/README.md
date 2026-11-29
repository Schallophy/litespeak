# Badges

The myTeamSpeak badge artwork, one SVG per badge UUID.

`tools/fetch-badges.py` regenerates this directory from the same source the
official client uses:

- index: `https://badges-content.teamspeak.com/list` (a protobuf list of
  `uuid` / name / url)
- artwork: that url with `.svg` appended

Nothing here is invented or redrawn. The badge art belongs to TeamSpeak /
myTeamSpeak; it is checked in so a client can show a member's badges offline
instead of hotlinking their CDN. `tools/badges.py` converts each SVG into an
Android VectorDrawable at build time and names the resource after the UUID, so
the shell looks a badge up by the id it already has.

All 91 checked-in badges have a picture. 88 are VectorDrawables; the three
whose SVG uses an elliptical radial gradient, an embedded raster image, or a
gradient stroke cannot be expressed that way. Those three are rendered once
from the same SVG at 256×256 into `raster/` and checked in as PNG drawables.
The build copies them under the same `badge_<uuid>` name, so the row does not
care which format answered.

The raster files are not redrawn or approximated: they are a browser rendering
of the full SVG, at a resolution far above the 16 dp the row asks for. They are
committed because the build has no SVG rasterizer dependency; regenerating one
is the same browser screenshot of the original SVG.

The vector path handles what most of the artwork needs: CSS class fills,
scaled/rotated/translated groups, basic shapes, opacity, and `fill:none`
strokes.
