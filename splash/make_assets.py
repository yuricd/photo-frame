#!/usr/bin/env python3
"""Draws the splash images. Needs Pillow. Run again only to change the look."""

from math import exp
from pathlib import Path

from PIL import Image, ImageDraw

OUT = Path(__file__).parent / "photo-frame"
COLORS = [(255, 179, 71), (255, 126, 95), (240, 98, 146), (171, 113, 230), (100, 149, 255)]
DOT = 64
BAR = (360, 6)


def dot(color):
    """A solid disc with a soft glow around it."""
    image = Image.new("RGBA", (DOT, DOT))
    center = (DOT - 1) / 2
    for y in range(DOT):
        for x in range(DOT):
            r = ((x - center) ** 2 + (y - center) ** 2) ** 0.5
            disc = min(max(9.5 - r, 0), 1)
            glow = 0.45 * exp(-((r / 13) ** 2)) * min(max((DOT / 2 - r) / 8, 0), 1)
            image.putpixel((x, y), (*color, round(255 * max(disc, glow))))
    return image


def bar(color_at):
    w, h = BAR
    mask = Image.new("L", (w * 4, h * 4))
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, w * 4 - 1, h * 4 - 1), h * 2, fill=255)
    image = Image.new("RGBA", BAR)
    for x in range(w):
        for y in range(h):
            image.putpixel((x, y), (*color_at(x / (w - 1)), 255))
    image.putalpha(mask.resize(BAR, Image.LANCZOS))
    return image


def gradient(t):
    pos = t * (len(COLORS) - 1)
    i = min(int(pos), len(COLORS) - 2)
    return tuple(round(a + (b - a) * (pos - i)) for a, b in zip(COLORS[i], COLORS[i + 1]))


for i, color in enumerate(COLORS):
    dot(color).save(OUT / f"dot{i}.png", optimize=True)
bar(lambda _: (45, 45, 50)).save(OUT / "track.png", optimize=True)
bar(gradient).save(OUT / "fill.png", optimize=True)
