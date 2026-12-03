#!/usr/bin/env python3
"""Draws the place pins into the sprite sheet.

    tool/pin_sprite.py

`selection_pin`, and `selection_pin_dark` for dark mode, which is lighter with a dark
outline, are bitmaps: a route's destination pin.

The selected place's pin is two signed distance fields, so the app colors it by the place's
kind (`lib/place/kinds.dart`) with `icon-color`: `selection_pin_trim`, the pin with its
outline, drawn in the outline's color, and over it `selection_pin_body`, the pin without
its outline and with the dot cut out, in the kind's color. Their distances are as sparkle
reads an icon's (`symbol_vertex.glsl`): alpha 0.75 at the edge, 1/8 less per pixel out.

The sheet is at two pixels per logical pixel. Running this again redraws the pins rather
than adding others.
"""
import json
import math

from sprite_sheet import read_png, write_png

SHEET = "assets/map/sprites@2x"
WIDTH, HEIGHT = 60, 76
# Name, then the colors of its body, and of its outline and dot.
PINS = [
    ("selection_pin", (0xD9, 0x30, 0x25), (0xFF, 0xFF, 0xFF)),
    ("selection_pin_dark", (0xF2, 0x8B, 0x82), (0x20, 0x21, 0x24)),
]
# The head of the pin and where its point is, in pixels.
CENTER_X, CENTER_Y, RADIUS = 30.0, 26.0, 20.0
TIP_Y = 69.0
OUTLINE = 4.0
DOT = 8.0
SAMPLES = 4


def in_pin(x, y, center_y, radius, tip_y):
    """Whether a point is in a circle with lines from it down to a point below."""
    dx, dy = x - CENTER_X, y - center_y
    if dx * dx + dy * dy <= radius * radius:
        return True
    # The tangents from the tip touch the circle where the triangle below begins.
    distance = tip_y - center_y
    if y > tip_y or y < center_y + radius * radius / distance:
        return False
    half_width = (tip_y - y) * radius / math.sqrt(distance * distance - radius * radius)
    return abs(dx) <= half_width


def pixel(px, py, body, trim):
    """The pin's color at a pixel, averaged over samples, with alpha."""
    r = g = b = a = 0
    for sy in range(SAMPLES):
        for sx in range(SAMPLES):
            x, y = px + (sx + 0.5) / SAMPLES, py + (sy + 0.5) / SAMPLES
            if (x - CENTER_X) ** 2 + (y - CENTER_Y) ** 2 <= DOT * DOT:
                color = trim
            elif in_pin(x, y, CENTER_Y, RADIUS, TIP_Y):
                color = body
            elif in_pin(x, y, CENTER_Y, RADIUS + OUTLINE, TIP_Y + OUTLINE * 1.6):
                color = trim
            else:
                continue
            r, g, b, a = r + color[0], g + color[1], b + color[2], a + 1
    if a == 0:
        return (0, 0, 0, 0)
    return (r // a, g // a, b // a, a * 255 // (SAMPLES * SAMPLES))


meta = json.load(open(SHEET + ".json"))
sheet_width, rows = read_png(SHEET + ".png")
assert WIDTH * len(PINS) <= sheet_width
first = PINS[0][0]
if first in meta:
    top = meta[first]["y"]
else:
    top = len(rows)
    rows.extend(bytearray(sheet_width * 4) for _ in range(HEIGHT))
for index, (name, body, trim) in enumerate(PINS):
    left = index * (WIDTH + 2)
    for y in range(HEIGHT):
        for x in range(WIDTH):
            rows[top + y][(left + x) * 4 : (left + x) * 4 + 4] = bytes(pixel(x, y, body, trim))
    meta[name] = {"height": HEIGHT, "pixelRatio": 2, "width": WIDTH, "x": left, "y": top}


# Signed distance fields: distances in pixels, positive inside.
SDF_PINS = ["selection_pin_trim", "selection_pin_body"]
EDGE, PER_PIXEL = 0.75, 1 / 8


def circle_distance(x, y, center_y, radius):
    return radius - math.hypot(x - CENTER_X, y - center_y)


def triangle_distance(x, y, center_y, radius, tip_y):
    """To the triangle under the circle, from its tangent points down to the tip."""
    distance = tip_y - center_y
    half = math.sqrt(distance * distance - radius * radius)
    # Where the tangents touch the circle.
    touch_y = center_y + radius * radius / distance
    touch_dx = radius * half / distance
    corners = [(CENTER_X - touch_dx, touch_y), (CENTER_X + touch_dx, touch_y), (CENTER_X, tip_y)]
    nearest = min(segment_distance(x, y, corners[i], corners[(i + 1) % 3]) for i in range(3))
    inside = all(
        (bx - ax) * (y - ay) - (by - ay) * (x - ax) >= 0
        for (ax, ay), (bx, by) in zip(corners, corners[1:] + corners[:1])
    )
    return nearest if inside else -nearest


def segment_distance(x, y, a, b):
    (ax, ay), (bx, by) = a, b
    dx, dy = bx - ax, by - ay
    t = max(0.0, min(1.0, ((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)))
    return math.hypot(x - ax - t * dx, y - ay - t * dy)


def pin_distance(x, y, radius, tip_y):
    return max(circle_distance(x, y, CENTER_Y, radius), triangle_distance(x, y, CENTER_Y, radius, tip_y))


def sdf_pixel(name, px, py):
    x, y = px + 0.5, py + 0.5
    if name == "selection_pin_trim":
        d = pin_distance(x, y, RADIUS + OUTLINE, TIP_Y + OUTLINE * 1.6)
    else:
        d = min(pin_distance(x, y, RADIUS, TIP_Y), -circle_distance(x, y, CENTER_Y, DOT))
    alpha = max(0.0, min(1.0, EDGE + d * PER_PIXEL))
    return (255, 255, 255, round(alpha * 255))


if SDF_PINS[0] in meta:
    top = meta[SDF_PINS[0]]["y"]
else:
    top = len(rows)
    rows.extend(bytearray(sheet_width * 4) for _ in range(HEIGHT))
for index, name in enumerate(SDF_PINS):
    left = index * (WIDTH + 2)
    for y in range(HEIGHT):
        for x in range(WIDTH):
            rows[top + y][(left + x) * 4 : (left + x) * 4 + 4] = bytes(sdf_pixel(name, x, y))
    meta[name] = {"height": HEIGHT, "pixelRatio": 2, "sdf": True, "width": WIDTH, "x": left, "y": top}
write_png(SHEET + ".png", sheet_width, rows)
with open(SHEET + ".json", "w") as out:
    json.dump(dict(sorted(meta.items())), out, separators=(",", ":"))
