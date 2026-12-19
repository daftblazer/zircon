"""Drawing helpers for the NovaDisc marks: exact SVG arcs and font outlines.

Everything is a filled path (no strokes), so a mark is one colour and recolours by changing
the one <g fill="#000">. Angles are in degrees, 0 = east, 90 = up, counter-clockwise.
"""
import math
import os
import subprocess

from fontTools.pens.boundsPen import BoundsPen
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont

HERE = os.path.dirname(os.path.abspath(__file__))
KINDS = [("game", "G", "GAME"), ("video", "V", "VIDEO"), ("music", "M", "MUSIC")]
_fonts = {}


def font(spec):
    """spec is a fontconfig pattern, e.g. 'Montserrat:style=ExtraBold'."""
    if spec not in _fonts:
        path = subprocess.run(["fc-match", "-f", "%{file}", spec], capture_output=True, text=True, check=True).stdout
        if spec.split(":")[0].replace(" ", "").lower() not in os.path.basename(path).replace(" ", "").lower():
            raise SystemExit(f"{spec} not installed (fc-match gave {path})")
        _fonts[spec] = TTFont(path)
    return _fonts[spec]


def cap_height(spec, size):
    f = font(spec)
    return f["OS/2"].sCapHeight * size / f["head"].unitsPerEm


def size_for_cap(spec, cap):
    f = font(spec)
    return cap * f["head"].unitsPerEm / f["OS/2"].sCapHeight


def _ink(spec, text, size, track):
    """Ink extent (x0, x1) of the text set at x=0, without side bearings."""
    f = font(spec)
    gs, cmap, upm = f.getGlyphSet(), f.getBestCmap(), f["head"].unitsPerEm
    sc, bp, cx = size / upm, BoundsPen(f.getGlyphSet()), 0.0
    for i, ch in enumerate(text):
        g = gs[cmap[ord(ch)]]
        g.draw(TransformPen(bp, (sc, 0, 0, -sc, cx, 0)))
        cx += g.width * sc + (track * size if i < len(text) - 1 else 0)
    return bp.bounds[0], bp.bounds[2]


def text(spec, s, cap, x, baseline, width=None, track=0.0, align="l"):
    """Text as an SVG path d. The ink starts exactly at x (bearings removed). With `width`
    the letters are spaced so the ink spans exactly x..x+width. Returns (d, ink_width)."""
    size = size_for_cap(spec, cap)
    if width is not None and len(s) > 1:
        a, b = _ink(spec, s, size, 0)
        track = (width - (b - a)) / (size * (len(s) - 1))
    a, b = _ink(spec, s, size, track)
    w = b - a
    ox = x - a - (w / 2 if align == "c" else w if align == "r" else 0)
    f = font(spec)
    gs, cmap, upm = f.getGlyphSet(), f.getBestCmap(), f["head"].unitsPerEm
    sc, pen, cx = size / upm, SVGPathPen(f.getGlyphSet(), ntos=lambda v: f"{v:.2f}".rstrip("0").rstrip(".")), ox
    for i, ch in enumerate(s):
        g = gs[cmap[ord(ch)]]
        g.draw(TransformPen(pen, (sc, 0, 0, -sc, cx, baseline)))
        cx += g.width * sc + (track * size if i < len(s) - 1 else 0)
    return pen.getCommands(), w


def n(v):
    return f"{v:.3f}".rstrip("0").rstrip(".")


def pt(cx, cy, r, a):
    return cx + r * math.cos(math.radians(a)), cy - r * math.sin(math.radians(a))


def sector(cx, cy, ro, ri, a0, a1):
    """Ring segment from angle a0 counter-clockwise to a1 (a1 > a0, span < 360)."""
    span = a1 - a0
    big = 1 if span > 180 else 0
    x0, y0 = pt(cx, cy, ro, a0); x1, y1 = pt(cx, cy, ro, a1)
    d = f"M{n(x0)} {n(y0)}A{n(ro)} {n(ro)} 0 {big} 0 {n(x1)} {n(y1)}"
    if ri > 0:
        x2, y2 = pt(cx, cy, ri, a1); x3, y3 = pt(cx, cy, ri, a0)
        d += f"L{n(x2)} {n(y2)}A{n(ri)} {n(ri)} 0 {big} 1 {n(x3)} {n(y3)}Z"
    else:
        d += f"L{n(cx)} {n(cy)}Z"
    return d


def ring(cx, cy, ro, ri):
    """Full ring (the inner circle runs the other way, so it is a hole)."""
    d = f"M{n(cx + ro)} {n(cy)}A{n(ro)} {n(ro)} 0 1 0 {n(cx - ro)} {n(cy)}A{n(ro)} {n(ro)} 0 1 0 {n(cx + ro)} {n(cy)}Z"
    if ri > 0:
        d += f"M{n(cx + ri)} {n(cy)}A{n(ri)} {n(ri)} 0 1 1 {n(cx - ri)} {n(cy)}A{n(ri)} {n(ri)} 0 1 1 {n(cx + ri)} {n(cy)}Z"
    return d


def rect(x, y, w, h, r=0):
    if r <= 0:
        return f"M{n(x)} {n(y)}H{n(x + w)}V{n(y + h)}H{n(x)}Z"
    return (f"M{n(x + r)} {n(y)}H{n(x + w - r)}A{n(r)} {n(r)} 0 0 1 {n(x + w)} {n(y + r)}V{n(y + h - r)}"
            f"A{n(r)} {n(r)} 0 0 1 {n(x + w - r)} {n(y + h)}H{n(x + r)}A{n(r)} {n(r)} 0 0 1 {n(x)} {n(y + h - r)}"
            f"V{n(y + r)}A{n(r)} {n(r)} 0 0 1 {n(x + r)} {n(y)}Z")


def poly(points):
    return "M" + "L".join(f"{n(x)} {n(y)}" for x, y in points) + "Z"


def svg(w, h, solid, cut_from=None, cut=None, title="", pad=0.0):
    """One-colour mark. `solid` is a list of path d's (one <path> each, so overlapping shapes simply add up). `cut_from` (path d's) are drawn with
    `cut` (path d's) knocked out of them through a mask."""
    defs, extra = "", ""
    if cut_from:
        defs = (f'<defs><mask id="k" maskUnits="userSpaceOnUse" x="{n(-pad)}" y="{n(-pad)}" width="{n(w + 2 * pad)}" height="{n(h + 2 * pad)}">'
                f'<rect x="{n(-pad)}" y="{n(-pad)}" width="{n(w + 2 * pad)}" height="{n(h + 2 * pad)}" fill="#fff"/>'
                f'<path fill="#000" d="{"".join(cut)}"/></mask></defs>')
        extra = '<g mask="url(#k)">' + "".join(f'<path d="{d}"/>' for d in cut_from) + "</g>"
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{n(-pad)} {n(-pad)} {n(w + 2 * pad)} {n(h + 2 * pad)}" '
            f'width="{w + 2 * pad:.0f}" height="{h + 2 * pad:.0f}" role="img" aria-label="{title}"><title>{title}</title>'
            f'{defs}<g fill="#000">{extra}' + "".join(f'<path d="{d}"/>' for d in solid) + "</g></svg>\n")
