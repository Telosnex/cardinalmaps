"""Synthetic origin-destination pairs for comparing ETAs and routes against a traffic provider.

Points are an agency's stops, each moved a random distance (up to --jitter-m) in a random
direction, so they land on side streets as well as the arterials stops sit on. Pairs are drawn
until the straight-line distance bands share --pairs between them (as evenly as they divide,
the remainder going to the shorter bands), and each is checked by routing on a
valinor server: pairs with no route, a ferry, or a route much longer than the straight line
(a point that snapped somewhere odd) are dropped and redrawn. The same seed, stops, and server
give the same pairs.

Usage:
    python3 -I make_pairs.py --stops <gtfs>/stops.txt --server http://127.0.0.1:8011 \\
        --out pairs.csv [--pairs 100] [--seed 1] [--exclude-bbox minlon,minlat,maxlon,maxlat]
"""

import argparse
import csv
import json
import math
import random
import sys
import urllib.request

# Straight-line distance bands, in km.
BANDS = [("short", 2.0, 5.0), ("medium", 5.0, 15.0), ("long", 15.0, 40.0)]
EARTH_M = 6_371_008.8
# A route longer than this many times the straight line is a bad snap.
MAX_DETOUR = 2.5


def distance_m(a, b):
    """Haversine distance in meters between (lat, lon) points."""
    la1, lo1, la2, lo2 = map(math.radians, (a[0], a[1], b[0], b[1]))
    h = math.sin((la2 - la1) / 2) ** 2 + math.cos(la1) * math.cos(la2) * math.sin((lo2 - lo1) / 2) ** 2
    return 2 * EARTH_M * math.asin(math.sqrt(h))


def jitter(rng, p, max_m):
    """Moves (lat, lon) a uniform random distance up to max_m in a uniform random direction."""
    d = rng.uniform(0, max_m)
    theta = rng.uniform(0, 2 * math.pi)
    dlat = d * math.cos(theta) / EARTH_M
    dlon = d * math.sin(theta) / (EARTH_M * math.cos(math.radians(p[0])))
    return (round(p[0] + math.degrees(dlat), 6), round(p[1] + math.degrees(dlon), 6))


def route_ok(server, a, b, straight_m):
    """Whether a pair routes without a ferry and without a long detour."""
    body = {"locations": [{"lat": a[0], "lon": a[1]}, {"lat": b[0], "lon": b[1]}], "costing": "auto"}
    req = urllib.request.Request(f"{server}/route", json.dumps(body).encode(), {"content-type": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=60) as r:
            trip = json.load(r)["trip"]
    except Exception:  # noqa: BLE001 - any failure to route rejects the pair
        return False
    summary = trip["summary"]
    if summary.get("has_ferry"):
        return False
    return summary["length"] * 1000 <= MAX_DETOUR * straight_m


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--stops", required=True)
    ap.add_argument("--server", required=True, help="a valinor (or Valhalla) server, for checking pairs")
    ap.add_argument("--out", required=True)
    ap.add_argument("--pairs", type=int, default=100)
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--jitter-m", type=float, default=400.0)
    ap.add_argument("--exclude-bbox", action="append", default=[],
                    help="minlon,minlat,maxlon,maxlat of stops to leave out (repeatable), e.g. islands")
    args = ap.parse_args()

    excluded = [tuple(map(float, b.split(","))) for b in args.exclude_bbox]
    stops = []
    with open(args.stops, newline="") as f:
        for row in csv.DictReader(f):
            try:
                p = (float(row["stop_lat"]), float(row["stop_lon"]))
            except (KeyError, ValueError):
                continue
            if any(b[0] <= p[1] <= b[2] and b[1] <= p[0] <= b[3] for b in excluded):
                continue
            stops.append(p)
    # Sorted, so the draw doesn't depend on the file's row order.
    stops.sort()
    rng = random.Random(args.seed)
    pairs = []
    counts = {name: 0 for name, _, _ in BANDS}
    quota = {name: args.pairs // len(BANDS) + (1 if i < args.pairs % len(BANDS) else 0)
             for i, (name, _, _) in enumerate(BANDS)}
    attempts = rejected = 0
    while any(counts[n] < quota[n] for n in counts):
        attempts += 1
        if attempts > 200 * args.pairs:
            sys.exit(f"gave up after {attempts} draws: {counts}")
        a = jitter(rng, rng.choice(stops), args.jitter_m)
        b = jitter(rng, rng.choice(stops), args.jitter_m)
        d = distance_m(a, b)
        band = next((name for name, lo, hi in BANDS if lo * 1000 <= d < hi * 1000), None)
        if band is None or counts[band] >= quota[band]:
            continue
        if not route_ok(args.server, a, b, d):
            rejected += 1
            continue
        counts[band] += 1
        pairs.append({"pair": f"{band}-{counts[band]:03d}", "band": band, "straight_km": round(d / 1000, 3),
                      "from_lat": a[0], "from_lon": a[1], "to_lat": b[0], "to_lon": b[1]})
    with open(args.out, "w", newline="") as f:
        w = csv.DictWriter(f, fieldnames=list(pairs[0].keys()))
        w.writeheader()
        w.writerows(pairs)
    print(f"{len(pairs)} pairs written to {args.out} ({rejected} rejected by routing)")


if __name__ == "__main__":
    main()
