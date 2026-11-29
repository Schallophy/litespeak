#!/usr/bin/env python3
"""Convert an icon pack's SVGs into Android VectorDrawables.

    tools/svg2vector.py <src.svg> <icon-name> <out.xml>

The output keeps the pack's own icon name as its file name, and the vector
carries no width/height of its own beyond a 26 dp default: the name is the
contract, so a different pack can be dropped in without touching call sites.

What it handles, which is what the TeamSpeak dark pack and the badge artwork
use:

  * `rgb(r,g,b)`, `#rrggbb`, `#rgb`, `white`, `black`
  * `.class { fill: ... }` rules from a `<style>` block (the Illustrator badge
    exports paint through classes, not presentation attributes)
  * vertical `userSpaceOnUse` linear gradients, as `<aapt:attr>` + `<gradient>`
  * `fill-rule:evenOdd`
  * icon-pack `matrix(...)` chains, which are ignored on purpose: the pack's
    chains are page geometry (a large offset and a 1.000004 scale), and the path
    coordinates are already in the viewBox
  * badge `matrix(...)` chains, which become nested `<group>`s: a badge export
    uses real scale/translate/rotate transforms, and dropping them left paths
    outside the viewBox

Basic shapes (`circle`, `ellipse`, `polygon`, `polyline`, `line`, rounded
`rect`) become path data, and element opacity is folded into the paint. Anything
else — a non-uniform radial gradient, an embedded `<image>`, a gradient stroke,
an `objectBoundingBox` gradient, a shear transform — is reported and the file is
refused rather than approximated. A silently wrong icon is worse than a missing
one.
"""
import math
import os
import re
import sys
import xml.etree.ElementTree as ET

SVG = '{http://www.w3.org/2000/svg}'

# Fonts used to turn a <text> run into outlines. A missing file is not fatal:
# the caller is told the glyph could not be resolved rather than getting a
# silently blank icon.
FONT_FILES = {
    'lucidagrande': '/System/Library/Fonts/LucidaGrande.ttc',
}


def mat_mul(a, b):
    """a then b applied to a point: result = b ∘ a."""
    a0, a1, a2, a3, a4, a5 = a
    b0, b1, b2, b3, b4, b5 = b
    return (
        a0 * b0 + a1 * b2,
        a0 * b1 + a1 * b3,
        a2 * b0 + a3 * b2,
        a2 * b1 + a3 * b3,
        a4 * b0 + a5 * b2 + b4,
        a4 * b1 + a5 * b3 + b5,
    )


IDENTITY = (1.0, 0.0, 0.0, 1.0, 0.0, 0.0)


def parse_transform(text):
    if not text:
        return IDENTITY
    ops = []
    for name, args in re.findall(r'(\w+)\s*\(([^)]*)\)', text):
        v = [float(x) for x in re.split(r'[,\s]+', args.strip()) if x]
        if name == 'matrix':
            t = tuple(v)
        elif name == 'translate':
            t = (1, 0, 0, 1, v[0], v[1] if len(v) > 1 else 0)
        elif name == 'scale':
            t = (v[0], 0, 0, v[1] if len(v) > 1 else v[0], 0, 0)
        elif name == 'rotate':
            angle = math.radians(v[0])
            cx = v[1] if len(v) > 1 else 0
            cy = v[2] if len(v) > 2 else 0
            cos, sin = math.cos(angle), math.sin(angle)
            # translate(-c), rotate, translate(c): a rotation about the point.
            t = mat_mul(
                mat_mul((1, 0, 0, 1, -cx, -cy), (cos, sin, -sin, cos, 0, 0)),
                (1, 0, 0, 1, cx, cy),
            )
        else:
            raise SystemExit(f'unsupported transform: {name}')
        ops.append(t)
    # A transform list multiplies left to right, so the rightmost operation
    # reaches a point first. Build the chain from the end.
    m = IDENTITY
    for t in reversed(ops):
        m = mat_mul(m, t)
    return m


def is_identity(m, tol=1e-3, shift_tol=1.0):
    scale_ok = all(abs(m[i] - IDENTITY[i]) < tol for i in (0, 1, 2, 3))
    shift_ok = abs(m[4]) < shift_tol and abs(m[5]) < shift_tol
    return scale_ok and shift_ok


def group_attrs(m):
    """A matrix as VectorDrawable <group> attributes, or None for identity.

    Android applies `translate * rotate * scale` (pivot 0), so any matrix without
    shear decomposes exactly. Badge artwork uses scale/translate/rotate chains;
    a shear would need baking path coordinates, which this converter does not
    pretend to do.
    """
    a, b, c, d, e, f = m
    if is_identity((a, b, c, d, e, f), tol=1e-5, shift_tol=1e-5):
        return None
    sx = (a * a + b * b) ** 0.5
    if sx < 1e-9:
        raise SystemExit('degenerate transform')
    theta = math.atan2(b, a)
    cos, sin = math.cos(theta), math.sin(theta)
    # The y axis after undoing the rotation; a non-zero x means shear.
    vx = c * cos + d * sin
    vy = -c * sin + d * cos
    if abs(vx) > 1e-3:
        raise SystemExit('unsupported transform: shear')
    return (e, f, math.degrees(theta), sx, vy)


def declarations(text):
    out = {}
    for part in text.split(';'):
        if ':' in part:
            k, v = part.split(':', 1)
            out[k.strip()] = v.strip()
    return out


def css_styles(root):
    """`.class { fill: ... }` rules from the SVG's <style> block.

    The badge artwork from myTeamSpeak is Illustrator output that paints
    through classes (`class="st0"`), while the icon pack uses presentation
    attributes. Reading only attributes turned the flask badge's green and blue
    layers black; the rules have to be merged before the element's own
    attributes and inline style, which override them as CSS does.
    """
    out = {}
    for style_el in root.iter(SVG + 'style'):
        text = ''.join(style_el.itertext())
        text = re.sub(r'/\*.*?\*/', '', text, flags=re.S)
        for selector, body in re.findall(r'([.#][^{]+){([^}]*)}', text):
            decls = declarations(body)
            for sel in selector.split(','):
                sel = sel.strip()
                if sel.startswith('.'):
                    out.setdefault(sel[1:], {}).update(decls)
    return out


def style_of(el, css=None):
    out = {}
    for attr in ('fill', 'fill-rule', 'fill-opacity', 'stroke', 'stroke-width',
                 'stroke-linecap', 'stroke-linejoin', 'stroke-miterlimit',
                 'stroke-opacity', 'stop-color', 'stop-opacity', 'opacity', 'display'):
        if el.get(attr):
            out[attr] = el.get(attr)
    # CSS rules beat presentation attributes; inline style beats both.
    for cls in (el.get('class') or '').split():
        if css and cls in css:
            out.update(css[cls])
    out.update(declarations(el.get('style') or ''))
    return out


def parse_color(text):
    """rgb(r,g,b) or #rrggbb or a name → '#AARRGGBB'."""
    text = text.strip()
    m = re.match(r'rgb\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*\)', text)
    if m:
        r, g, b = (int(x) for x in m.groups())
        return r, g, b
    m = re.match(r'#([0-9a-fA-F]{6})$', text)
    if m:
        h = m.group(1)
        return int(h[0:2], 16), int(h[2:4], 16), int(h[4:6], 16)
    m = re.match(r'#([0-9a-fA-F]{3})$', text)
    if m:
        h = m.group(1)
        return tuple(int(c * 2, 16) for c in h)
    if text.lower() == 'white':
        return 255, 255, 255
    if text.lower() == 'black':
        return 0, 0, 0
    if text.lower() in ('gray', 'grey'):
        return 128, 128, 128
    raise SystemExit(f'unsupported colour: {text}')


def argb(rgb, opacity=1.0):
    r, g, b = rgb
    a = round(opacity * 255)
    return f'#{a:02X}{r:02X}{g:02X}{b:02X}'


def collect_gradients(root, css=None):
    """Gradient id → a linear or radial paint in user space, or None.

    Illustrator exports often keep the stops (and the units) on one gradient
    and let siblings reference it with `xlink:href`. Resolving that chain is
    part of reading the file, not an optional nicety: without it a referenced
    gradient looks like a missing paint.
    """
    elements = {}
    for el in root.iter():
        tag = el.tag.replace(SVG, '')
        if tag in ('linearGradient', 'radialGradient') and el.get('id'):
            elements[el.get('id')] = el

    def resolve(gid, seen=()):
        el = elements.get(gid)
        if el is None or gid in seen:
            return None
        tag = el.tag.replace(SVG, '')
        href = el.get('{http://www.w3.org/1999/xlink}href') or el.get('href')
        base = resolve(href[1:], seen + (gid,)) if href and href.startswith('#') else None
        attrs = dict(base[1]) if base else {}
        attrs.update({k: v for k, v in el.attrib.items() if k != 'id'})
        stops = base[2] if base else []
        own = []
        for stop in el.iter(SVG + 'stop'):
            style = style_of(stop, css)
            offset_text = stop.get('offset', '0')
            offset = (
                float(offset_text[:-1]) / 100
                if offset_text.endswith('%')
                else float(offset_text)
            )
            own.append((offset, parse_color(style.get('stop-color', 'black')),
                        float(style.get('stop-opacity', 1))))
        if own:
            stops = own
        return (tag, attrs, stops)

    out = {}
    for gid in elements:
        resolved = resolve(gid)
        if not resolved:
            out[gid] = None
            continue
        tag, attrs, stops = resolved
        if not stops:
            out[gid] = None
            continue
        if attrs.get('gradientUnits') != 'userSpaceOnUse':
            out[gid] = None
            continue
        m = parse_transform(attrs.get('gradientTransform'))
        if tag == 'linearGradient':
            x1, y1 = float(attrs.get('x1', 0)), float(attrs.get('y1', 0))
            x2, y2 = float(attrs.get('x2', 1)), float(attrs.get('y2', 0))
            start = (m[0] * x1 + m[2] * y1 + m[4], m[1] * x1 + m[3] * y1 + m[5])
            end = (m[0] * x2 + m[2] * y2 + m[4], m[1] * x2 + m[3] * y2 + m[5])
            out[gid] = ('linear', start, end, stops)
        else:
            cx, cy, r = float(attrs.get('cx', 0)), float(attrs.get('cy', 0)), float(attrs.get('r', 0))
            fx, fy = float(attrs.get('fx', cx)), float(attrs.get('fy', cy))
            if abs(fx - cx) > 1e-3 or abs(fy - cy) > 1e-3:
                out[gid] = None
                continue
            center = (m[0] * cx + m[2] * cy + m[4], m[1] * cx + m[3] * cy + m[5])
            scale_x = (m[0] * m[0] + m[1] * m[1]) ** 0.5
            scale_y = (m[2] * m[2] + m[3] * m[3]) ** 0.5
            if abs(scale_x - scale_y) > 1e-3:
                out[gid] = None
                continue
            out[gid] = ('radial', center, r * scale_x, stops)
    return out


def clip_rect(root, clip_id):
    """The (x, y, w, h) of a clipPath that contains exactly one rect."""
    for clip in root.iter(SVG + 'clipPath'):
        if clip.get('id') != clip_id:
            continue
        rects = list(clip.iter(SVG + 'rect'))
        if len(rects) != 1:
            return None
        r = rects[0]
        return (float(r.get('x', 0)), float(r.get('y', 0)),
                float(r.get('width', 0)), float(r.get('height', 0)))
    return None

def glyph_paths(text, font_family, font_size, x, y):
    """Outline a text run as path data, in the SVG's user space.

    VectorDrawable has no text, so a <text> element can only survive as
    outlines. The pack uses one run (`moderated.svg`'s `M` in Lucida Grande), so
    this resolves a single family/size rather than pretending to be a layout
    engine. Returns (path_strings, advance_width).
    """
    try:
        from fontTools.ttLib import TTFont
        from fontTools.pens.svgPathPen import SVGPathPen
        from fontTools.pens.transformPen import TransformPen
    except ImportError:
        raise SystemExit('fontTools is required to outline <text>; pip3 install fonttools')

    family = font_family.split(',')[0].strip().strip("'\"").lower().replace(' ', '')
    path = FONT_FILES.get(family)
    if not path:
        raise SystemExit(f'no font file known for family {font_family!r}')
    font = TTFont(path, fontNumber=0)
    glyph_set = font.getGlyphSet()
    cmap = font.getBestCmap()
    units_per_em = font['head'].unitsPerEm
    scale = font_size / units_per_em

    # SVG's y axis points down and the baseline sits at `y`; font units point up.
    pen_paths = []
    advance = 0.0
    for ch in text:
        glyph_name = cmap.get(ord(ch))
        if glyph_name is None:
            raise SystemExit(f'font has no glyph for {ch!r}')
        pen = SVGPathPen(glyph_set)
        # Flip y, scale from font units to user units, then move to (x, y).
        transform = (scale, 0, 0, -scale, x + advance, y)
        tpen = TransformPen(pen, transform)
        glyph_set[glyph_name].draw(tpen)
        d = pen.getCommands()
        if d:
            pen_paths.append(d)
        advance += glyph_set[glyph_name].width * scale
    return pen_paths, advance

def shape_path(tag, el, name):
    """A basic SVG shape as path data, or None when it is not artwork."""
    def number(key, default=0.0):
        return float(el.get(key, default))

    if tag == 'circle':
        cx, cy, r = number('cx'), number('cy'), number('r')
        if r <= 0:
            return None
        return (
            f'M{cx - r:.4f},{cy:.4f} '
            f'A{r:.4f},{r:.4f} 0 1,0 {cx + r:.4f},{cy:.4f} '
            f'A{r:.4f},{r:.4f} 0 1,0 {cx - r:.4f},{cy:.4f} Z'
        )
    if tag == 'ellipse':
        cx, cy, rx, ry = number('cx'), number('cy'), number('rx'), number('ry')
        if rx <= 0 or ry <= 0:
            return None
        return (
            f'M{cx - rx:.4f},{cy:.4f} '
            f'A{rx:.4f},{ry:.4f} 0 1,0 {cx + rx:.4f},{cy:.4f} '
            f'A{rx:.4f},{ry:.4f} 0 1,0 {cx - rx:.4f},{cy:.4f} Z'
        )
    if tag in ('polygon', 'polyline'):
        values = [float(v) for v in re.findall(r'-?\d*\.?\d+(?:e[-+]?\d+)?', el.get('points', ''))]
        if len(values) < 4 or len(values) % 2:
            raise SystemExit(f'{name}: malformed <{tag}> points')
        points = list(zip(values[0::2], values[1::2]))
        d = 'M' + 'L'.join(f'{x:.4f},{y:.4f}' for x, y in points)
        return d + ('Z' if tag == 'polygon' else '')
    if tag == 'line':
        return (
            f'M{number("x1"):.4f},{number("y1"):.4f} '
            f'L{number("x2"):.4f},{number("y2"):.4f}'
        )
    if tag == 'rect':
        x, y, w, h = number('x'), number('y'), number('width'), number('height')
        rx = float(el.get('rx') or el.get('ry') or 0)
        ry = float(el.get('ry') or el.get('rx') or 0)
        if rx or ry:
            rx = min(rx, w / 2)
            ry = min(ry, h / 2)
            return (
                f'M{x + rx:.4f},{y:.4f} '
                f'L{x + w - rx:.4f},{y:.4f} '
                f'A{rx:.4f},{ry:.4f} 0 0,1 {x + w:.4f},{y + ry:.4f} '
                f'L{x + w:.4f},{y + h - ry:.4f} '
                f'A{rx:.4f},{ry:.4f} 0 0,1 {x + w - rx:.4f},{y + h:.4f} '
                f'L{x + rx:.4f},{y + h:.4f} '
                f'A{rx:.4f},{ry:.4f} 0 0,1 {x:.4f},{y + h - ry:.4f} '
                f'L{x:.4f},{y + ry:.4f} '
                f'A{rx:.4f},{ry:.4f} 0 0,1 {x + rx:.4f},{y:.4f} Z'
            )
        return (
            f'M{x:.4f},{y:.4f} L{x + w:.4f},{y:.4f} '
            f'L{x + w:.4f},{y + h:.4f} L{x:.4f},{y + h:.4f} Z'
        )
    return None


def header(name, override=False, badge=False):
    if badge:
        return [
            '<!--',
            f'    myTeamSpeak badge artwork `{name}`, fetched from',
            '    https://badges-content.teamspeak.com/ (see badges/README.md).',
            '    Paths, fills and transforms are unchanged; only the envelope is',
            '    Android vector XML. The artwork belongs to TeamSpeak.',
            '-->',
        ]
    if override:
        return [
            '<!--',
            f"    TeamSpeak's own `{name}` icon from the `dark` icon pack",
            '    (github.com/randomhost/teamspeak-dark, BSD-3-Clause).',
            '    The pack draws this one as <text>, which VectorDrawable cannot',
            '    express and which cannot be outlined portably: the font it names',
            '    is macOS-only. The outlined paths are checked in as',
            '    tools/iconpack-overrides/.',
            '-->',
        ]
    return [
        '<!--',
        f"    TeamSpeak's own `{name}` icon, copied verbatim from the `dark` icon pack",
        '    (github.com/randomhost/teamspeak-dark, BSD-3-Clause). Path data and',
        '    gradient stops are unchanged; only the envelope is Android vector XML.',
        '    See assets/licenses/LICENSE-TEAMSPEAK-ICONS.',
        '-->',
    ]


def convert(source, name, override=False, badge=False):
    tree = ET.parse(source)
    root = tree.getroot()
    viewbox = root.get('viewBox', '0 0 128 128').split()
    vw, vh = float(viewbox[2]), float(viewbox[3])
    css = css_styles(root)
    grads = collect_gradients(root, css)

    # Each entry is (path data, style, transform matrix). Icon-pack transforms
    # are page geometry and stay ignored; badge artwork carries real
    # scale/translate/rotate chains, which become VectorDrawable <group>s.
    paths = []
    warnings = []

    def walk(el, matrix, inside_clip=False, opacity=1.0):
        if el.tag.startswith('{') and not el.tag.startswith(SVG):
            # Illustrator/Sodipodi metadata lives in its own namespace.
            return
        # Content is transformed by the innermost group first, then its parents.
        m = mat_mul(parse_transform(el.get('transform')), matrix)
        tag = el.tag.replace(SVG, '')
        style = style_of(el, css)
        if style.get('display') == 'none':
            return
        containers = ('svg', 'g', 'clipPath', 'defs', 'metadata', 'sodipodi:namedview',
                      'title', 'style', 'linearGradient', 'radialGradient', 'stop',
                      'switch', 'foreignObject')
        shapes = ('path', 'rect', 'circle', 'ellipse', 'polygon', 'polyline',
                  'line', 'text')
        if tag in containers:
            # These either hold no artwork or are handled by their parent.
            if tag in ('clipPath', 'defs', 'metadata', 'sodipodi:namedview', 'title',
                       'style', 'linearGradient', 'radialGradient', 'stop', 'switch',
                       'foreignObject'):
                return
        elif tag == 'image':
            raise SystemExit(f'{name}: embedded <image> is not converted')
        elif tag not in shapes:
            raise SystemExit(f'{name}: unsupported <{tag}>')
        element_opacity = opacity * float(style.get('opacity', 1))

        def add(d):
            fill = style.get('fill', 'black')
            stroke = style.get('stroke', 'none')
            if fill == 'none' and stroke == 'none':
                return
            if not badge:
                m2 = IDENTITY
            else:
                m2 = m
            flat = dict(style)
            flat['_opacity'] = element_opacity
            paths.append((d, flat, m2))

        if tag == 'path':
            d = el.get('d', '').strip()
            if d:
                add(d)
        elif tag == 'rect':
            if inside_clip:
                return
            if not badge:
                # Icon-pack rects are mapped here, the pack uses exactly one
                # rotated rect (the slash through `ban_list`).
                x = float(el.get('x', 0))
                y = float(el.get('y', 0))
                w = float(el.get('width', 0))
                h = float(el.get('height', 0))
                corners = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)]
                pts = [(m[0] * cx + m[2] * cy + m[4], m[1] * cx + m[3] * cy + m[5])
                       for cx, cy in corners]
                d = 'M' + 'L'.join(f'{px:.4f},{py:.4f}' for px, py in pts) + 'Z'
            else:
                d = shape_path('rect', el, name)
            if d:
                add(d)
        elif tag in ('circle', 'ellipse', 'polygon', 'polyline', 'line'):
            d = shape_path(tag, el, name)
            if d:
                add(d)
        elif tag == 'text':
            body = (el.text or '').strip()
            if body:
                size = float(re.sub(r'[^0-9.]', '', style.get('font-size', '16')))
                tx = float(re.sub(r'[^0-9.\-]', '', el.get('x', '0')) or 0)
                ty = float(re.sub(r'[^0-9.\-]', '', el.get('y', '0')) or 0)
                outline, _advance = glyph_paths(body, style.get('font-family', ''), size, tx, ty)
                for d in outline:
                    flat = {'fill': style.get('fill', 'black'),
                            'fill-rule': style.get('fill-rule', 'nonzero'),
                            '_opacity': element_opacity}
                    paths.append((d, flat, m if badge else IDENTITY))
        elif el.get('clip-path'):
            clip = el.get('clip-path')
            gid = re.search(r'url\(#([^)]+)\)', clip)
            if not gid:
                raise SystemExit(f'{name}: unrecognised clip-path {clip}')
            rect = clip_rect(root, gid.group(1))
            if rect is None:
                raise SystemExit(f'{name}: clip-path {gid.group(1)} is not a rect')
            # A clip that is exactly the viewBox removes nothing. Anything
            # smaller would hide part of the drawing, and VectorDrawable has
            # <clip-path> but expressing the transform stack correctly is more
            # than this converter claims to do.
            if rect != (0.0, 0.0, vw, vh):
                raise SystemExit(
                    f'{name}: clip-path {gid.group(1)} is {rect}, not the full '
                    f'viewBox ({0.0}, {0.0}, {vw}, {vh}); refusing to drop it'
                )

        for child in el:
            walk(child, m, inside_clip, element_opacity)

    walk(root, IDENTITY)

    lines = [
        '<?xml version="1.0" encoding="utf-8"?>',
        *header(name, override, badge),
        '<vector xmlns:android="http://schemas.android.com/apk/res/android"',
        '    xmlns:aapt="http://schemas.android.com/aapt"',
        f'    android:width="26dp"',
        f'    android:height="26dp"',
        f'    android:viewportWidth="{vw:g}"',
        f'    android:viewportHeight="{vh:g}">',
    ]

    def draw(d, style, indent):
        out = []
        fill = style.get('fill', 'black')
        opacity = float(style.get('_opacity', 1))
        fill_opacity = float(style.get('fill-opacity', 1)) * opacity
        attrs = [f'{indent}    android:pathData="{d}"']
        if fill.startswith('url(#'):
            gid = fill[5:-1]
            grad = grads.get(gid)
            if grad is None:
                raise SystemExit(f'{name}: {gid} is not a supported gradient')
            kind, start, end, stops = grad
            out.append(f'{indent}<path android:pathData="{d}">')
            out.append(f'{indent}    <aapt:attr name="android:fillColor">')
            out.append(f'{indent}        <gradient android:type="{kind}"')
            if kind == 'linear':
                out.append(
                    f'{indent}            android:startX="{start[0]:.4g}" '
                    f'android:startY="{start[1]:.4g}"'
                )
                out.append(
                    f'{indent}            android:endX="{end[0]:.4g}" '
                    f'android:endY="{end[1]:.4g}">'
                )
            else:
                out.append(
                    f'{indent}            android:centerX="{start[0]:.4g}" '
                    f'android:centerY="{start[1]:.4g}"'
                )
                out.append(
                    f'{indent}            android:gradientRadius="{end:.4g}">'
                )
            for offset, colour, opacity in stops:
                out.append(
                    f'{indent}            <item android:offset="{offset:g}" '
                    f'android:color="{argb(colour, opacity * fill_opacity)}"/>'
                )
            out.append(f'{indent}        </gradient>')
            out.append(f'{indent}    </aapt:attr>')
            out.append(f'{indent}</path>')
            return out
        if fill != 'none':
            attrs.append(f'{indent}    android:fillColor="{argb(parse_color(fill), fill_opacity)}"')
        if style.get('fill-rule', '').lower() == 'evenodd':
            attrs.append(f'{indent}    android:fillType="evenOdd"')
        stroke = style.get('stroke')
        if stroke and stroke != 'none':
            if stroke.startswith('url(#'):
                raise SystemExit(f'{name}: gradient strokes are not supported')
            stroke_opacity = float(style.get('stroke-opacity', 1)) * opacity
            attrs.append(
                f'{indent}    android:strokeColor="{argb(parse_color(stroke), stroke_opacity)}"'
            )
            attrs.append(
                f'{indent}    android:strokeWidth="{float(style.get("stroke-width", 1)):g}"'
            )
            for key, attr in (
                ('stroke-linecap', 'strokeLineCap'),
                ('stroke-linejoin', 'strokeLineJoin'),
            ):
                value = style.get(key)
                if value and value != 'butt':
                    attrs.append(f'{indent}    android:{attr}="{value}"')
            if style.get('stroke-miterlimit'):
                attrs.append(
                    f'{indent}    android:strokeMiterLimit="{style["stroke-miterlimit"]}"'
                )
        out.append(f'{indent}<path')
        out.extend(attrs)
        out.append(f'{indent}    />')
        return out

    for d, style, matrix in paths:
        group = group_attrs(matrix)
        if group is not None:
            tx, ty, rotation, sx, sy = group
            lines.append(
                '    <group '
                f'android:translateX="{tx:.6g}" android:translateY="{ty:.6g}" '
                f'android:rotation="{rotation:.6g}" '
                f'android:scaleX="{sx:.6g}" android:scaleY="{sy:.6g}">'
            )
            lines.extend(draw(d, style, '        '))
            lines.append('    </group>')
        else:
            lines.extend(draw(d, style, '    '))

    lines.append('</vector>')
    text = '\n'.join(lines).replace('        />', '        />')
    # collapse the awkward multi-line attribute layout
    text = re.sub(r'<path\n((?:        [^\n]+\n)+)        />',
                  lambda m: '<path\n' + m.group(1).rstrip('\n') + ' />', text)
    return text, warnings


def convert_pack(pack, out_dir):
    """Convert one `.iconpack` archive into Android VectorDrawable XML.

    The archive is the upstream TeamSpeak addon layout (`gfx/dark/*.svg` plus
    `package.ini`), so the pack's own icon name becomes the file name and the
    output is `icon_<name>.xml`. Any name listed under `iconpack-overrides/`
    is converted from there instead — see the `moderated` note in the README.
    """
    import zipfile

    overrides = os.path.join(os.path.dirname(os.path.abspath(__file__)), 'iconpack-overrides')
    os.makedirs(out_dir, exist_ok=True)

    with zipfile.ZipFile(pack) as zf:
        # Top-level icons only: the pack also ships `gfx/dark/emoticons/*.svg`,
        # which are chat emoticons, not UI icons, and are not converted here.
        prefix = 'gfx/dark/'
        entries = [
            n for n in zf.namelist()
            if n.startswith(prefix) and n.endswith('.svg')
            and '/' not in n[len(prefix):]
        ]
        if not entries:
            raise SystemExit(f'{pack}: no gfx/**/*.svg entries')

        names = []
        for entry in sorted(entries):
            icon = os.path.basename(entry)[:-len('.svg')]
            override = os.path.join(overrides, icon + '.svg')
            if os.path.isfile(override):
                text, warns = convert(override, icon, override=True)
            else:
                with zf.open(entry) as handle:
                    text, warns = convert(handle, icon)
            # Android resource names cannot contain `-`; the pack has nine.
            dest = os.path.join(out_dir, f"icon_{icon.replace('-', '_')}.xml")
            with open(dest, 'w') as out:
                out.write(text + '\n')
            for w in warns:
                print(f'  warn: {icon}: {w}')
            names.append(icon)
        return names


if __name__ == '__main__':
    if sys.argv[1:2] == ['--pack']:
        icons = convert_pack(sys.argv[2], sys.argv[3])
        print(f'{sys.argv[3]}: {len(icons)} icons')
        raise SystemExit(0)
    src, name, dest = sys.argv[1], sys.argv[2], sys.argv[3]
    text, warns = convert(src, name)
    open(dest, 'w').write(text + '\n')
    for w in warns:
        print(f'  warn: {w}')
    print(f'{dest}: {len(text.splitlines())} lines')
