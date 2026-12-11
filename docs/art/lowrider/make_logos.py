#!/usr/bin/env python3
"""Build the Lowrider logo SVGs as outlined paths (no font file is shipped).

usage: make_logos.py <Pricedown.otf> <out_dir>
Pricedown is under the Typodermic Desktop EULA: fine for rendered logos, not for shipping the font.
"""
import sys, os
from fontTools.ttLib import TTFont
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen

font_path, out = sys.argv[1], sys.argv[2]
os.makedirs(out, exist_ok=True)
f = TTFont(font_path)
gs, cmap, hmtx = f.getGlyphSet(), f.getBestCmap(), f["hmtx"]
upm = f["head"].unitsPerEm
cap = f["OS/2"].sCapHeight or int(upm * 0.7)

SUN = ('<linearGradient id="sun" x1="0" y1="0" x2="0" y2="1">'
       '<stop offset="0" stop-color="#ff3f7a"/><stop offset=".55" stop-color="#ff7a4f"/>'
       '<stop offset="1" stop-color="#ffb347"/></linearGradient>')
INK, CREAM, GOLD = "#0b0b0f", "#fff6ea", "#ffe14d"


def text_path(s, size, x, y, track=0.0):
    """Outline string s at font size `size`, baseline at (x, y). Returns (d, width)."""
    k = size / upm
    pen = SVGPathPen(gs)
    cx = 0.0
    for ch in s:
        g = cmap.get(ord(ch))
        if g is None:
            continue
        tp = TransformPen(pen, (k, 0, 0, -k, x + cx, y))
        gs[g].draw(tp)
        cx += hmtx[g][0] * k + track * size
    return pen.getCommands(), cx - track * size


def width(s, size, track=0.0):
    return text_path(s, size, 0, 0, track)[1]


def gta(d, sw, fill=CREAM, outline=INK):
    """GTA-style title: thick outline behind a solid fill."""
    return (f'<path d="{d}" fill="{outline}" stroke="{outline}" stroke-width="{sw}" stroke-linejoin="round"/>'
            f'<path d="{d}" fill="{fill}"/>')


def svg(w, h, body, defs=""):
    return (f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">'
            f'<defs>{defs}</defs>{body}</svg>\n')


def save(name, data):
    open(os.path.join(out, name), "w").write(data)
    print(name)


# 1. wordmark, transparent
S, pad = 200, 30
w = width("LOWRIDER", S)
H = int(cap * S / upm + 2 * pad)
d, _ = text_path("LOWRIDER", S, pad, pad + cap * S / upm)
save("wordmark.svg", svg(int(w + 2 * pad), H, gta(d, 22)))
save("wordmark-mono.svg", svg(int(w + 2 * pad), H, f'<path d="{d}" fill="{INK}"/>'))
save("wordmark-white.svg", svg(int(w + 2 * pad), H, f'<path d="{d}" fill="#ffffff"/>'))

# 2. wordmark on sunset with subtitle
W2, H2 = 1600, 600
S2 = 260
w2 = width("LOWRIDER", S2)
d2, _ = text_path("LOWRIDER", S2, (W2 - w2) / 2, 330)
S3 = 92
w3 = width("RX 580 BUILD", S3, 0.02)
d3, _ = text_path("RX 580 BUILD", S3, (W2 - w3) / 2, 470, 0.02)
save("wordmark-sunset.svg", svg(W2, H2, f'<rect width="{W2}" height="{H2}" fill="url(#sun)"/>'
                                + gta(d2, 30) + gta(d3, 16, GOLD), SUN))

# 3. stacked lockup LOW / RIDER
W4, H4 = 1000, 900
S4 = 330
dl, wl = text_path("LOW", S4, 0, 0)
dl, _ = text_path("LOW", S4, (W4 - wl) / 2, 330)
wr = width("RIDER", S4)
dr, _ = text_path("RIDER", S4, (W4 - wr) / 2, 620)
S5 = 96
w5 = width("RX 580 BUILD", S5, 0.02)
d5, _ = text_path("RX 580 BUILD", S5, (W4 - w5) / 2, 790, 0.02)
save("stacked-sunset.svg", svg(W4, H4, f'<rect width="{W4}" height="{H4}" fill="url(#sun)"/>'
                               + gta(dl, 34) + gta(dr, 34) + gta(d5, 16, GOLD), SUN))
save("stacked.svg", svg(W4, H4, gta(dl, 34) + gta(dr, 34) + gta(d5, 16, GOLD)))

# 4. app icon: LR monogram on sunset, rounded square
I = 1024
S6 = 640
w6 = width("LR", S6)
d6, _ = text_path("LR", S6, (I - w6) / 2, I / 2 + cap * S6 / upm / 2)
save("icon.svg", svg(I, I, f'<rect width="{I}" height="{I}" rx="200" fill="url(#sun)"/>' + gta(d6, 44), SUN))
# square, no rounding (Windows .ico, HUD)
save("icon-square.svg", svg(I, I, f'<rect width="{I}" height="{I}" fill="url(#sun)"/>' + gta(d6, 44), SUN))

# 5. small HUD badge (baked into the game as an image; Pricedown must not ship as a font)
BW, BH = 360, 72
S7 = 58
w7 = width("LOWRIDER", S7)
d7, _ = text_path("LOWRIDER", S7, (BW - w7) / 2, BH / 2 + cap * S7 / upm / 2)
save("hud-badge.svg", svg(BW, BH, f'<rect width="{BW}" height="{BH}" fill="url(#sun)"/>' + gta(d7, 8), SUN))
