"""Summarizes run_eval.py results: ETA error, route regret, and road-class mix, by hour and band.

- ETA error: our ETA over Stadia's re-timing of the same route, minus 1 (negative: we're
  optimistic). For `ours` (historical traffic) and `base` (no traffic).
- Regret: our route re-timed by Stadia over Stadia's best route's ETA, minus 1 (positive: our
  route is slower under their traffic; slightly negative happens, as their router minimizes cost,
  not time).
- Residential share: the share of route length on residential roads.

Usage:
    python3 -I summarize.py <results dir> [--by band]
"""

import argparse
import json
import pathlib
import statistics


def ratio(a, b):
    return None if a is None or not b else a / b - 1


def residential_share(km):
    total = sum(km.values()) if km else 0
    return km.get("residential", 0) / total if total else None


def pct(values, q):
    values = sorted(v for v in values if v is not None)
    if not values:
        return None
    i = min(len(values) - 1, max(0, round(q * (len(values) - 1))))
    return values[i]


def fmt(v, width=7):
    return f"{v * 100:+{width - 1}.1f}%" if v is not None else " " * (width - 1) + "-"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("results")
    ap.add_argument("--by", choices=["hour", "band"], default="hour")
    args = ap.parse_args()
    rows, errors = [], 0
    for f in sorted(pathlib.Path(args.results).glob("*.jsonl")):
        for line in f.open():
            r = json.loads(line)
            if "error" in r:
                errors += 1
                continue
            r["hour"] = r["depart_local"][11:13]
            rows.append(r)
    groups = {}
    for r in rows:
        groups.setdefault(r[args.by], []).append(r)
    head = (f"{args.by:>6} {'n':>4} | {'ETA err ours':>13} {'(p10..p90)':>17} | {'ETA err base':>12} | "
            f"{'regret ours':>11} {'p90':>7} | {'regret base':>11} {'p90':>7} | {'resid ours':>10} "
            f"{'base':>7} {'stadia':>7}")
    print(head)
    print("-" * len(head))

    def line(key, rs):
        eo = [ratio(r["ours_s"], r["stadia_ours_s"]) for r in rs]
        eb = [ratio(r["base_s"], r["stadia_base_s"]) for r in rs]
        go = [ratio(r["stadia_ours_s"], r["stadia_best_s"]) for r in rs]
        gb = [ratio(r["stadia_base_s"], r["stadia_best_s"]) for r in rs]
        mean = lambda xs: statistics.fmean(x for x in xs if x is not None) if any(x is not None for x in xs) else None  # noqa: E731
        ro = mean([residential_share(r["ours_km_by_class"]) for r in rs])
        rb = mean([residential_share(r["base_km_by_class"]) for r in rs])
        rst = mean([residential_share(r.get("stadia_best_km_by_class")) for r in rs])
        print(f"{key:>6} {len(rs):>4} | {fmt(pct(eo, 0.5), 13)} {fmt(pct(eo, 0.1), 8)}..{fmt(pct(eo, 0.9), 7)} | "
              f"{fmt(pct(eb, 0.5), 12)} | {fmt(pct(go, 0.5), 11)} {fmt(pct(go, 0.9))} | "
              f"{fmt(pct(gb, 0.5), 11)} {fmt(pct(gb, 0.9))} | {fmt(ro, 10)} {fmt(rb)} {fmt(rst)}")

    for key in sorted(groups):
        line(key, groups[key])
    print("-" * len(head))
    line("all", rows)
    print(f"\n{len(rows)} results, {errors} errors; medians unless marked")


if __name__ == "__main__":
    main()
