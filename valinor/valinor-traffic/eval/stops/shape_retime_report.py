"""Summarizes shape_retime.py's rows: router and stretch-arithmetic seconds against the buses'
over the same stretches, per server, overall and by signals per km, turns, day, and slot; and
where router and arithmetic part, edges (running time) or transitions (delays and turn time).

Usage: shape_retime_report.py <shape_retime.jsonl>
"""
import json
import sys

import numpy as np

rows = [json.loads(line) for line in open(sys.argv[1])]
ok = [r for r in rows if "router_s" in r and r["B"] and r["bins"] == r["stretches"]]
errors = {}
for r in rows:
    if "error" in r:
        errors[(r["server"], r["error"][:40])] = errors.get((r["server"], r["error"][:40]), 0) + 1
print(f"{len(rows)} rows; {len(ok)} with a router time and bus times on every stretch; not timed: {errors}")
print(f"runs: {len({(r['shape_id'], r['length_m']) for r in ok})} (stretch runs on {len({r['shape_id'] for r in ok})} shapes)")


def line(rs, lab):
    if not rs:
        return
    B = np.array([r["B"] for r in rs])
    Rr = np.array([r["router_s"] for r in rs])
    Ra = np.array([r["R_arith"] for r in rs])
    T = np.array([r["transition_s"] for r in rs])
    Dl = np.array([r["delay_s"] for r in rs])
    print(f"  {lab:<30} n {len(rs):>5}  router {100 * (Rr.sum() / B.sum() - 1):+6.2f}%  arith {100 * (Ra.sum() / B.sum() - 1):+6.2f}%"
          f"  router/arith {100 * (Rr.sum() / Ra.sum() - 1):+6.2f}%  (edges {100 * ((Rr - T).sum() / (Ra - Dl).sum() - 1):+6.2f}%,"
          f" transitions {T.sum() / len(rs):5.1f} s vs delays {Dl.sum() / len(rs):5.1f} s per run)"
          f"  median R/B {np.median(Rr / B):.3f}  mean |R/B-1| {100 * np.mean(np.abs(Rr / B - 1)):4.1f}%")


for srv in dict.fromkeys(r["server"] for r in ok):
    rs = [r for r in ok if r["server"] == srv]
    print(f"\n== {srv}")
    line(rs, "all")
    for lo, hi in [(0, 2), (2, 4), (4, 6), (6, 99)]:
        line([r for r in rs if lo <= r["sig_km"] < hi], f"signals/km {lo}-{hi if hi < 99 else ''}")
    line([r for r in rs if r["turns"] == 0], "no turns at controls")
    line([r for r in rs if r["turns"] > 0], "turns at controls")
    for d in ["weekday", "saturday"]:
        line([r for r in rs if r["day"] == d], d)
    for s in ["night", "am_peak", "midday", "pm_peak", "evening"]:
        line([r for r in rs if r["slot"] == s], s)
