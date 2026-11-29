"""End-to-end conservation: re-time bus shapes' own paths on local routers and compare with the buses.

The stretch arithmetic in conservation.py says what route time running mode should give over
covered stretches. This checks it at the router: for a sample of bus shapes (stratified by signals
per km), a run of consecutive covered stretches along one matched piece is walked edge by edge
(`trace_attributes`, `shape_match: edge_walk`, on the matched edges' own geometry, with one edge
before and one after so every edge of the run is whole and the transition out of its last edge,
whose control belongs to the run, is included), with auto costing and
`valinor_control_delays: by_movement`, departing at each slot's representative hour on a
Tuesday and a Saturday. Router seconds over the run are compared with the bus's stop-corrected
seconds over the same stretches (conservation.py's B for those stretch-bins, from
`--dump`), and with conservation.py's own R for them (the arithmetic), so a gap between router
and arithmetic shows up by itself.

Router seconds over edges a..b: elapsed at the end of b, less elapsed at the end of the lead
edge, less the lead edge's end transition (the control before the run), plus b's end transition.

Only 127.0.0.1 is contacted.

Usage: shape_retime.py <shape_edges.csv> <stretch_ratios.parquet> <control_facts.csv> <edge geometry tsv>
                       <out.jsonl> <seed> NAME=PORT:bins.parquet ...
"""
import json
import sys
import urllib.request
from concurrent.futures import ThreadPoolExecutor

import duckdb
import numpy as np

SE, SR, CF, GEOM, OUT, SEED = sys.argv[1:7]
SERVERS = []
for spec in sys.argv[7:]:
    name, rest = spec.split("=", 1)
    port, bins = rest.split(":", 1)
    SERVERS.append((name, int(port), bins))
HOURS = {"night": 23, "am_peak": 8, "midday": 12, "pm_peak": 17, "evening": 20}
DAYS = {"weekday": "2026-12-01", "saturday": "2026-12-05"}
MAX_STRETCHES = 12
PER_BIN = 90

c = duckdb.connect()
c.sql("set threads=8")
c.sql(f"""create table se as select shape_id, seq, edge_id, piece, discontinuity_after, source, target,
  shape_end_m - shape_start_m span from read_csv_auto('{SE}', types={{'shape_id': 'VARCHAR'}})""")
c.sql(f"create table st as select distinct shape_id, stretch, first_seq, last_seq, road_class, length_m from '{SR}'")
c.sql(f"""create table cf as select shape_id, seq, movement from read_csv_auto('{CF}', types={{'shape_id': 'VARCHAR'}})""")
for name, _, bins in SERVERS:
    c.sql(f"create table b_{name} as select * from '{bins}'")
geom = {}
for line in open(GEOM):
    k, v = line.rstrip("\n").split("\t")
    geom[int(k)] = [tuple(map(float, p.split(","))) for p in v.split(";")]

# Runs: chains of consecutive non-motorway stretches (adjacent seq ranges, one matched piece, no
# break, whole edges), cut into windows of up to MAX_STRETCHES, each with a lead and a trailing edge
# on the same piece.
st = c.sql("select shape_id, stretch, first_seq, last_seq, road_class, length_m from st order by shape_id, stretch").fetchall()
se = {}
for sid, seq, eid, piece, disc, src, tgt, span in c.sql("select * from se").fetchall():
    se[(sid, seq)] = (eid, piece, disc, src, tgt, span)
by_shape = {}
for r in st:
    by_shape.setdefault(r[0], []).append(r)
have = {(r[0], r[1]) for r in c.sql(f"select distinct shape_id, stretch from b_{SERVERS[0][0]}").fetchall()}
moves = {}
for sid, seq, m in c.sql("select shape_id, seq, movement from cf").fetchall():
    moves.setdefault(sid, []).append((seq, m))
runs = []
whole = lambda sid, q: (sid, q) in se and se[(sid, q)][3] < 0.01 and se[(sid, q)][4] > 0.99
for sid, rows in by_shape.items():
    chains, cur = [], []
    for r in rows:
        ok = r[4] != "Motorway" and (sid, r[1]) in have and all(whole(sid, q) for q in range(r[2], r[3] + 1))
        if ok and cur and r[2] == cur[-1][3] + 1 and se[(sid, r[2])][1] == se[(sid, cur[-1][3])][1] \
                and not se[(sid, cur[-1][3])][2]:
            cur.append(r)
        else:
            if len(cur) >= 2:
                chains.append(cur)
            cur = [r] if ok else []
    if len(cur) >= 2:
        chains.append(cur)
    # Windows of up to MAX_STRETCHES consecutive stretches.
    for chain in chains:
        for w0 in range(0, len(chain), MAX_STRETCHES):
            best = chain[w0:w0 + MAX_STRETCHES]
            if len(best) < 2:
                continue
            a, b = best[0][2], best[-1][3]
            lead, trail = se.get((sid, a - 1)), se.get((sid, b + 1))
            if not lead or not trail or lead[1] != se[(sid, a)][1] or trail[1] != se[(sid, b)][1] or lead[2] or se[(sid, b)][2]:
                continue
            edges = [se[(sid, q)][0] for q in range(a - 1, b + 2)]
            if any(e not in geom for e in edges):
                continue
            length = sum(r[5] for r in best)
            mv = [m for q, m in moves.get(sid, []) if a <= q <= b]
            runs.append(dict(shape_id=sid, stretches=[r[1] for r in best], a=a, b=b, edges=edges, length_m=length,
                             controls=len(mv), turns=sum(m in ("left", "right", "reverse") for m in mv)))
# Signals per km from the first server's bins (sig_km is per stretch).
sig = {(r[0], r[1]): r[2] for r in c.sql(f"select distinct shape_id, stretch, sig_km from b_{SERVERS[0][0]}").fetchall()}
st_len = {(r[0], r[1]): r[5] for r in st}
for r in runs:
    L = sum(st_len[(r["shape_id"], s)] for s in r["stretches"])
    r["sig_km"] = sum(sig[(r["shape_id"], s)] * st_len[(r["shape_id"], s)] for s in r["stretches"]) / L
rng = np.random.default_rng(int(SEED))
sample = []
for lo, hi in [(0, 2), (2, 4), (4, 6), (6, 1e9)]:
    pool = [r for r in runs if lo <= r["sig_km"] < hi]
    order = rng.permutation(len(pool))
    # One window per shape first, then more where a bin has too few shapes.
    seen, first, more = set(), [], []
    for i in order:
        (more if pool[i]["shape_id"] in seen else first).append(pool[i])
        seen.add(pool[i]["shape_id"])
    sample += (first + more)[:PER_BIN]
print(f"{len(runs)} candidate runs; sampled {len(sample)}", file=sys.stderr)


def encode(points, precision=6):
    out, prev = [], [0, 0]
    for lon, lat in points:
        for i, v in enumerate((lat, lon)):
            iv = int(round(v * 10 ** precision))
            d = iv - prev[i]
            prev[i] = iv
            d = ~(d << 1) if d < 0 else d << 1
            while d >= 0x20:
                out.append(chr((0x20 | (d & 0x1f)) + 63))
                d >>= 5
            out.append(chr(d + 63))
    return "".join(out)


def post(port, path, body):
    req = urllib.request.Request(f"http://127.0.0.1:{port}/{path}", json.dumps(body).encode(), {"content-type": "application/json"})
    with urllib.request.urlopen(req, timeout=120) as f:
        return json.load(f)


def one(job):
    r, day, slot, (name, port, _) = job
    pts = []
    for e in r["edges"]:
        g = geom[e]
        pts += g if not pts else g[1:]
    body = {"encoded_polyline": encode(pts), "costing": "auto", "shape_match": "edge_walk",
            "costing_options": {"auto": {"valinor_control_delays": "by_movement"}},
            "date_time": {"type": 1, "value": f"{DAYS[day]}T{HOURS[slot]:02d}:30"},
            "filters": {"attributes": ["edge.id", "edge.length", "edge.speed", "node.elapsed_time", "node.transition_time"],
                        "action": "include"}}
    try:
        t = post(port, "trace_attributes", body)
    except Exception as ex:  # noqa: BLE001 - recorded, not raised
        return dict(error=str(ex)[:200])
    got = [e.get("id") for e in t.get("edges", [])]
    if got != r["edges"]:
        return dict(error="edges differ", n=len(got))
    E = t["edges"]
    tt = lambda i: E[i]["end_node"].get("transition_time", 0.0)
    router = E[-2]["end_node"]["elapsed_time"] - E[0]["end_node"]["elapsed_time"] - tt(0) + tt(len(E) - 2)
    # The run's transition seconds (into its 2nd to last edges, and out of its last), at the
    # controls the run's stretches hold and elsewhere (costing's turn time at uncontrolled nodes,
    # which the stretch arithmetic doesn't have).
    trans = [tt(i) for i in range(1, len(E) - 1)]
    return dict(router_s=router, transition_s=sum(trans))


jobs = [(r, day, slot, srv) for r in sample for day in DAYS for slot in HOURS for srv in SERVERS]
with ThreadPoolExecutor(8) as ex:
    res = list(ex.map(one, jobs))
with open(OUT, "w") as f:
    for (r, day, slot, (name, port, _)), out in zip(jobs, res):
        hour = HOURS[slot]
        q = f"""select sum(B), sum(R), count(*), sum(delay_s) from b_{name} where shape_id = '{r['shape_id']}' and day_type = '{day}' and hour = {hour}
                and stretch in ({','.join(map(str, r['stretches']))})"""
        B, R, n, dly = c.sql(q).fetchall()[0]
        row = dict(server=name, shape_id=r["shape_id"], day=day, slot=slot, hour=hour, sig_km=r["sig_km"], length_m=r["length_m"],
                   controls=r["controls"], turns=r["turns"], stretches=len(r["stretches"]), bins=n, B=B, R_arith=R, delay_s=dly, **out)
        f.write(json.dumps(row) + "\n")
print("done", file=sys.stderr)
