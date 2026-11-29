"""Server cost of control scales: the same route requests, warm, against servers on 127.0.0.1,
alternating servers round by round. Prints latency quantiles and throughput per server.

Requests: every pair, by_movement control delays, departing Tuesday 08:00, arriving by 17:30, and
untimed (bidirectional), 4 at a time (the servers' worker count).

Usage: scales_perf.py <pairs.csv> <rounds> NAME=PORT ...
"""
import csv
import json
import statistics
import sys
import time
import urllib.request
from concurrent.futures import ThreadPoolExecutor

PAIRS, ROUNDS = sys.argv[1], int(sys.argv[2])
SERVERS = [(a.split("=")[0], int(a.split("=")[1])) for a in sys.argv[3:]]
pairs = list(csv.DictReader(open(PAIRS)))
bodies = []
for p in pairs:
    locs = [{"lat": float(p["from_lat"]), "lon": float(p["from_lon"])}, {"lat": float(p["to_lat"]), "lon": float(p["to_lon"])}]
    for dt in ({"type": 1, "value": "2026-12-01T08:00"}, {"type": 2, "value": "2026-12-01T17:30"}, None):
        b = {"locations": locs, "costing": "auto", "costing_options": {"auto": {"valinor_control_delays": "by_movement"}}}
        if dt:
            b["date_time"] = dt
        bodies.append(json.dumps(b).encode())


def one(port, body):
    t = time.perf_counter()
    req = urllib.request.Request(f"http://127.0.0.1:{port}/route", body, {"content-type": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=120) as f:
            f.read()
    except urllib.error.HTTPError as e:
        e.read()
    return time.perf_counter() - t


def run(port):
    t = time.perf_counter()
    with ThreadPoolExecutor(4) as ex:
        lat = list(ex.map(lambda b: one(port, b), bodies))
    return lat, time.perf_counter() - t


for _, port in SERVERS:  # warm up
    run(port)
res = {n: ([], []) for n, _ in SERVERS}
for r in range(ROUNDS):
    for n, port in (SERVERS if r % 2 == 0 else SERVERS[::-1]):
        lat, wall = run(port)
        res[n][0].extend(lat)
        res[n][1].append(len(bodies) / wall)
for n, (lat, thr) in res.items():
    lat = sorted(lat)
    q = lambda p: 1000 * lat[int(p * (len(lat) - 1))]
    print(f"{n:<12} requests {len(lat):>5}  latency ms p50 {q(0.5):7.1f}  p90 {q(0.9):7.1f}  p99 {q(0.99):7.1f}  mean {1000 * statistics.mean(lat):7.1f}"
          f"   throughput req/s per round: median {statistics.median(thr):6.1f} (min {min(thr):6.1f}, max {max(thr):6.1f})")
