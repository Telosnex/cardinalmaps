#!/usr/bin/env -S uv run --script
# /// script
# dependencies = ["cairosvg", "pillow"]
# ///
"""Draws the topo map's trailhead icon into the sprite sheet.

    tool/trailhead_sprite.py

`trailhead_15` is Temaki's `sign_and_pedestrian`, a walker passing a sign (in
`tool/icons/temaki/`, see `NOTICE.md`), in the badge the topo map's other POIs have: a
white disk with a grey ring, the glyph in the green of `park_15` and `mountain_15`. The
badge is `park_15`'s with its glyph cleared, and the glyph sits where theirs do: a 15-unit
icon at the sheet's two pixels per logical pixel, 6 pixels in from the badge's corner.

Running this again redraws the icon rather than adding another.
"""
import io
import json
from pathlib import Path

import cairosvg
from PIL import Image

from sprite_sheet import read_png, write_png

TOOL = Path(__file__).parent
SHEET = str(TOOL.parent / "assets/map/sprites@2x")
GLYPH = TOOL / "icons/temaki/sign_and_pedestrian.svg"
NAME = "trailhead_15"
BADGE = "park_15"
SIZE = 42
GLYPH_SIZE, GLYPH_AT = 30, 6
GREEN = (118, 167, 35)
# Inside the ring, which is the badge's outer two pixels and their antialiasing.
INSIDE = 18.0

meta = json.load(open(SHEET + ".json"))
width, rows = read_png(SHEET + ".png")

badge = meta[BADGE]
assert (badge["width"], badge["height"]) == (SIZE, SIZE)
pixels = [
    [bytes(rows[badge["y"] + y][(badge["x"] + x) * 4 : (badge["x"] + x) * 4 + 4]) for x in range(SIZE)]
    for y in range(SIZE)
]
center = (SIZE - 1) / 2
for y in range(SIZE):
    for x in range(SIZE):
        if (x - center) ** 2 + (y - center) ** 2 < INSIDE**2:
            pixels[y][x] = bytes((255, 255, 255, 255))

glyph = Image.open(
    io.BytesIO(cairosvg.svg2png(url=str(GLYPH), output_width=GLYPH_SIZE, output_height=GLYPH_SIZE))
).convert("RGBA")
for y in range(GLYPH_SIZE):
    for x in range(GLYPH_SIZE):
        alpha = glyph.getpixel((x, y))[3] / 255
        if alpha == 0:
            continue
        under = pixels[GLYPH_AT + y][GLYPH_AT + x]
        pixels[GLYPH_AT + y][GLYPH_AT + x] = bytes(
            [round(GREEN[i] * alpha + under[i] * (1 - alpha)) for i in range(3)] + [under[3]]
        )

if NAME in meta:
    top, left = meta[NAME]["y"], meta[NAME]["x"]
else:
    top, left = len(rows), 0
    rows.extend(bytearray(width * 4) for _ in range(SIZE))
for y in range(SIZE):
    for x in range(SIZE):
        rows[top + y][(left + x) * 4 : (left + x) * 4 + 4] = pixels[y][x]
meta[NAME] = {"height": SIZE, "pixelRatio": 2, "width": SIZE, "x": left, "y": top}

write_png(SHEET + ".png", width, rows)
with open(SHEET + ".json", "w") as out:
    json.dump(dict(sorted(meta.items())), out, separators=(",", ":"))
