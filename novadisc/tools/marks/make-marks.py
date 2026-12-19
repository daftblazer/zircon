"""Draws the NovaDisc marks: lowercase "open" over "disc" in round letters (the p's tail is the
d's stem), with the kind (GAME, VIDEO, MUSIC) cut out of a bar underneath. Every shape is a filled
path, text included, so the files need no font. Needs fontTools and Montserrat (Bold), found
through fc-match.

    python3 tools/marks/make-marks.py website/img

Writes open-<kind>-disc.svg (follows a web page's light or dark setting), -black.svg (the
official mark) and -white.svg (for dark backgrounds).
"""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from marks_lib import *  # noqa: E402,F403

BD = "Montserrat:style=Bold"


def ligature(kind, ch, word):
    t, g, lead = 22, 13, 40                                  # stroke, letter gap, space between the lines
    ts, tb = 20, 17                                          # lighter strokes where three stack up: s, bar of e
    ri, y2 = 50 - t, 100 + lead + 50
    sx = 100 + g                                             # the shared stem: p's tail and d's stem
    s = [ring(50, 50, 50, ri), rect(sx, 0, t, 200 + lead), ring(sx + 50, 50, 50, ri)]
    # e: ring cut level under the bar, open below it
    ex, h, end = sx + 100 + g + 50, tb / 2, 314
    xo, xi = math.sqrt(50 ** 2 - h ** 2), math.sqrt(ri ** 2 - h ** 2)
    p_o, p_i = pt(ex, 50, 50, end), pt(ex, 50, ri, end)
    s += [f"M{n(ex + xo)} {n(50 + h)}A50 50 0 1 0 {n(p_o[0])} {n(p_o[1])}L{n(p_i[0])} {n(p_i[1])}"
          f"A{n(ri)} {n(ri)} 0 1 1 {n(ex + xi)} {n(50 + h)}Z", rect(ex - 40, 50 - h, 80, tb)]
    nx = ex + 50 + g
    s += [rect(nx, 0, t, 100), sector(nx + 50, 50, 50, ri, 0, 180), rect(nx + 100 - t, 49, t, 51)]
    W = nx + 100
    s += [ring(sx + t - 50, y2, 50, ri)]
    ix = sx + t + g + 3
    s += [rect(ix, y2 - 50, t, 100), ring(ix + t / 2, y2 - 50 - 8 - t * 0.56, t * 0.56, 0)]
    # s: two bowls with short straights between, the ends curling back
    x0, ws, ro = ix + t + g + 3, 76, (100 + ts) / 4
    top, bot, xl, xr = y2 - 50, y2 + 50, x0 + ro, x0 + ws - ro
    s += [sector(xr, top + ro, ro, ro - ts, 32, 90), rect(xl - 1, top, xr - xl + 2, ts), sector(xl, top + ro, ro, ro - ts, 90, 270),
          rect(xl - 1, y2 - ts / 2, xr - xl + 2, ts), sector(xr, bot - ro, ro, ro - ts, -90, 90),
          rect(xl - 1, bot - ts, xr - xl + 2, ts), sector(xl, bot - ro, ro, ro - ts, 212, 270)]
    cx = x0 + ws + g + 50
    s += [sector(cx, y2, 50, ri, 44, 316)]
    by, bh, c = 200 + lead + 26, 66, 33
    bar = [rect(0, by, W, bh, 5)]
    cut = [text(BD, word, c, W / 2, by + (bh + c) / 2, track=0.5 if len(word) == 4 else 0.3, align="c")[0]]
    return svg(W, by + bh, s, bar, cut, f"Open {word.title()} Disc")


ADAPTIVE = '<style>.ink{fill:#000}@media (prefers-color-scheme: dark){.ink{fill:#fff}}</style><g class="ink">'

if __name__ == "__main__":
    out = sys.argv[1]
    for kind, ch, word in KINDS:
        mark = ligature(kind, ch, word)
        assert mark.count('<g fill="#000">') == 1
        for suffix, svg_text in (("-black", mark), ("-white", mark.replace('<g fill="#000">', '<g fill="#fff">')),
                             ("", mark.replace('<g fill="#000">', ADAPTIVE))):
            with open(os.path.join(out, f"open-{kind}-disc{suffix}.svg"), "w") as f:
                f.write(svg_text)
