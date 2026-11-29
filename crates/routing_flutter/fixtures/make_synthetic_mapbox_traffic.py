#!/usr/bin/env python3
"""Writes `synthetic_mapbox_driving_traffic.json`: a made-up answer in the shape of
Mapbox Directions' `driving-traffic` profile, asked for with steps, banner and voice
instructions, `geometries=polyline6`, `overview=full` and
`annotations=congestion,speed,duration,distance,maxspeed`.

Everything in it is invented: the place (a grid of streets near 1°N 1°E, at sea), the
street names, the times and the traffic. No provider's answer is in it, and none may be
committed: providers' terms forbid storing their results.

Two routes to the same place, as a traffic-aware answer with an alternate has, each
with 6 or 5 steps. Their congestion is low, with stretches of moderate inside steps and
some unknown at the start; neither has heavy or severe.

    python3 make_synthetic_mapbox_traffic.py > synthetic_mapbox_driving_traffic.json

`--origin LNG,LAT` moves the grid, e.g. onto tiles you have, for local screenshots
only.
"""

import argparse
import json
import math

METERS_PER_DEGREE = 111_320.0
# Segments per block, so annotations are about as dense as a real answer's.
SEGMENTS_PER_BLOCK = 6
BLOCK_METERS = 160.0

SPEED = {"low": 11.0, "moderate": 4.5, "unknown": 9.0}


def encode_polyline(points, precision=6):
    """Google's polyline encoding of (lng, lat) points, lat first, at `precision`."""
    factor = 10**precision
    out = []
    prev_lat = prev_lng = 0
    for lng, lat in points:
        lat_i, lng_i = round(lat * factor), round(lng * factor)
        for delta in (lat_i - prev_lat, lng_i - prev_lng):
            value = ~(delta << 1) if delta < 0 else delta << 1
            while value >= 0x20:
                out.append(chr((0x20 | (value & 0x1F)) + 63))
                value >>= 5
            out.append(chr(value + 63))
        prev_lat, prev_lng = lat_i, lng_i
    return "".join(out)


def bearing(a, b):
    """Degrees clockwise from north, from a to b, on a small flat patch."""
    dx = (b[0] - a[0]) * math.cos(math.radians(a[1]))
    dy = b[1] - a[1]
    return round(math.degrees(math.atan2(dx, dy))) % 360


def distance(a, b):
    dx = (b[0] - a[0]) * math.cos(math.radians(a[1])) * METERS_PER_DEGREE
    dy = (b[1] - a[1]) * METERS_PER_DEGREE
    return math.hypot(dx, dy)


def modifier(before, after):
    turn = (after - before + 540) % 360 - 180
    if abs(turn) < 20:
        return "straight"
    return "right" if turn > 0 else "left"


def build_route(origin, legs, moderate, unknown_head):
    """A route along `legs`: (name, east blocks, north blocks) each, one step apiece,
    then an arrive step. `moderate` is (step, first segment, last segment) stretches,
    inside steps; the first `unknown_head` segments are unknown."""
    lng0, lat0 = origin
    deg_lat = BLOCK_METERS / METERS_PER_DEGREE
    deg_lng = deg_lat / math.cos(math.radians(lat0))

    # The line: each leg's points, the corners shared.
    corners = [(lng0, lat0)]
    for _, east, north in legs:
        last = corners[-1]
        corners.append((last[0] + east * deg_lng, last[1] + north * deg_lat))
    points = [corners[0]]
    step_starts = []
    for i, (_, east, north) in enumerate(legs):
        step_starts.append(len(points) - 1)
        blocks = abs(east) + abs(north)
        n = blocks * SEGMENTS_PER_BLOCK
        a, b = corners[i], corners[i + 1]
        for k in range(1, n + 1):
            t = k / n
            points.append((a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t))
    points = [(round(x, 6), round(y, 6)) for x, y in points]
    segments = len(points) - 1

    congestion = ["low"] * segments
    for k in range(min(unknown_head, segments)):
        congestion[k] = "unknown"
    for step, first, last in moderate:
        for k in range(step_starts[step] + first, step_starts[step] + last + 1):
            congestion[k] = "moderate"
    seg_distance = [round(distance(points[k], points[k + 1]), 1) for k in range(segments)]
    seg_speed = [SPEED[c] for c in congestion]
    seg_duration = [round(d / s, 3) for d, s in zip(seg_distance, seg_speed)]

    steps = []
    bounds = step_starts + [segments]
    for i, (name, _, _) in enumerate(legs):
        first, end = bounds[i], bounds[i + 1]
        geometry = points[first : end + 1]
        dist = round(sum(seg_distance[first:end]), 1)
        dur = round(sum(seg_duration[first:end]), 3)
        before = bearing(points[first - 1], points[first]) if first > 0 else 0
        after = bearing(points[first], points[first + 1])
        if i == 0:
            maneuver = {"type": "depart", "instruction": f"Drive north on {name}."}
        else:
            mod = modifier(before, after)
            maneuver = {
                "type": "turn",
                "modifier": mod,
                "instruction": f"Turn {mod} onto {name}.",
            }
        maneuver = {
            "location": list(points[first]),
            "bearing_before": before,
            "bearing_after": after,
            **maneuver,
        }
        # The next step's road, which this one's banner announces.
        if i + 1 < len(legs):
            next_name = legs[i + 1][0]
            nb = bearing(points[end - 1], points[end])
            na = bearing(points[end], points[end + 1])
            next_mod = modifier(nb, na)
            banner = {
                "text": next_name,
                "type": "turn",
                "modifier": next_mod,
                "components": [{"text": next_name, "type": "text"}],
            }
            spoken = f"Turn {next_mod} onto {next_name}."
        else:
            banner = {
                "text": "Your destination is ahead",
                "type": "arrive",
                "modifier": "straight",
                "components": [{"text": "Your destination is ahead", "type": "text"}],
            }
            spoken = "Your destination is ahead."
        intersections = []
        for j in (first, first + (end - first) // 3, first + 2 * (end - first) // 3):
            out_bearing = bearing(points[j], points[j + 1])
            intersections.append(
                {
                    "location": list(points[j]),
                    "geometry_index": j,
                    "admin_index": 0,
                    "is_urban": True,
                    "duration": round(sum(seg_duration[j : j + 2]), 3),
                    "weight": round(sum(seg_duration[j : j + 2]), 3),
                    "out": 0,
                    "entry": [True],
                    "bearings": [out_bearing],
                    "mapbox_streets_v8": {"class": "street"},
                }
            )
        steps.append(
            {
                "geometry": encode_polyline(geometry),
                "mode": "driving",
                "driving_side": "right",
                "distance": dist,
                "duration": dur,
                "weight": dur,
                "duration_typical": round(dur * 0.85, 3),
                "weight_typical": round(dur * 0.85, 3),
                "name": name,
                "speedLimitSign": "mutcd",
                "speedLimitUnit": "mph",
                "maneuver": maneuver,
                "intersections": intersections,
                "bannerInstructions": [
                    {"distanceAlongGeometry": dist, "primary": banner}
                ],
                "voiceInstructions": [
                    {
                        "distanceAlongGeometry": dist,
                        "announcement": spoken,
                        "ssmlAnnouncement": f"<speak>{spoken}</speak>",
                    }
                ],
            }
        )
    end = points[-1]
    last_name = legs[-1][0]
    steps.append(
        {
            "geometry": encode_polyline([end, end]),
            "mode": "driving",
            "driving_side": "right",
            "distance": 0.0,
            "duration": 0.0,
            "weight": 0.0,
            "duration_typical": 0.0,
            "weight_typical": 0.0,
            "name": last_name,
            "speedLimitSign": "mutcd",
            "speedLimitUnit": "mph",
            "maneuver": {
                "location": list(end),
                "bearing_before": bearing(points[-2], end),
                "bearing_after": 0,
                "type": "arrive",
                "instruction": "You have arrived at your destination.",
            },
            "intersections": [
                {
                    "location": list(end),
                    "geometry_index": segments,
                    "admin_index": 0,
                    "is_urban": True,
                    "duration": 0.0,
                    "weight": 0.0,
                    "out": 0,
                    "entry": [True],
                    "bearings": [bearing(points[-2], end)],
                    "mapbox_streets_v8": {"class": "street"},
                }
            ],
            "bannerInstructions": [],
            "voiceInstructions": [],
        }
    )

    total_d = round(sum(seg_distance), 1)
    total_t = round(sum(seg_duration), 3)
    return points, {
        "geometry": encode_polyline(points),
        "distance": total_d,
        "duration": total_t,
        "weight": total_t,
        "weight_name": "auto",
        "duration_typical": round(total_t * 0.85, 3),
        "weight_typical": round(total_t * 0.85, 3),
        "legs": [
            {
                "steps": steps,
                "summary": ", ".join(name for name, _, _ in legs[:2]),
                "distance": total_d,
                "duration": total_t,
                "weight": total_t,
                "duration_typical": round(total_t * 0.85, 3),
                "weight_typical": round(total_t * 0.85, 3),
                "admins": [{"iso_3166_1": "US", "iso_3166_1_alpha3": "USA"}],
                "annotation": {
                    "duration": seg_duration,
                    "distance": seg_distance,
                    "speed": seg_speed,
                    "congestion": congestion,
                    "maxspeed": [{"speed": 25, "unit": "mph"}] * segments,
                },
                "via_waypoints": [],
            }
        ],
        "voiceLocale": "en-US",
    }


def answer(origin):
    # Both start at the origin and end 2 blocks east and 6 north of it.
    # Moderate stretches sit between a step's intersections (at a third and two thirds
    # of it), never at a turn.
    first_points, first = build_route(
        origin,
        [
            ("Alder Street", 0, 1),
            ("Birch Avenue", -1, 0),
            ("Cedar Street", 0, 4),
            ("Dogwood Lane", 3, 0),
            ("Elm Way", 0, 1),
        ],
        moderate=[(2, 10, 14), (3, 2, 5)],
        unknown_head=3,
    )
    second_points, second = build_route(
        origin,
        [
            ("Alder Street", 0, 3),
            ("Fir Street", 1, 0),
            ("Grove Avenue", 0, 3),
            ("Hazel Street", 1, 0),
        ],
        moderate=[(2, 7, 11)],
        unknown_head=3,
    )
    assert first_points[-1] == second_points[-1], "the routes end in the same place"
    zone = {"offset": "+00:00", "identifier": "Etc/UTC", "abbreviation": "UTC"}
    return {
        "code": "Ok",
        "waypoints": [
            {"location": list(first_points[0]), "name": "Alder Street", "distance": 0.4, "time_zone": zone},
            {"location": list(first_points[-1]), "name": "Elm Way", "distance": 0.6, "time_zone": zone},
        ],
        "routes": [first, second],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--origin", default="1.0,1.0", help="LNG,LAT of the start")
    args = parser.parse_args()
    lng, lat = (float(v) for v in args.origin.split(","))
    print(json.dumps(answer((lng, lat)), indent=1))


if __name__ == "__main__":
    main()
