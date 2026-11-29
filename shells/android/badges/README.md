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

Not every badge is expressible as a VectorDrawable: 88 of the 91 checked-in
badges convert. The three that do not use an elliptical radial gradient, an
embedded raster image, or a gradient stroke; they are refused by
`svg2vector.py` and reported at build time rather than approximated. Those
badges simply have no picture; the row still shows the others. The converter
does understand what most of the artwork needs: CSS class fills, scaled/
rotated/translated groups, basic shapes, opacity, and `fill:none` strokes.
