"""Q3: the car estimate on a road under road pooling against today's.

The road-pooled car level L_g of a segment cell (rp.py: every route's passages less its fitted
route terms, stops and turns at zero, non-trolley), fit on all non-holiday passages, against:
- `official`: today's per-edge car time, the bus pace of `ratios-rhd/edge_ratios.parquet`
  (per-stretch paces pooled per edge) less tonight's per-stop pace
  (`stops-v2/edge_stop_effects.parquet`), floored at 130 km/h (separated.rs
  covered_seconds_per_stop), summed over the segment's edges (by their shape-geometry
  lengths); segment cells whose edges cover < 80% of the length in that bin are left out, others
  scaled to the full length;
- `T_g`: today's rule on road units (every unit's passages less the fixed per-stop seconds,
  passage-weighted), which separates the unit / measurement change (official vs T_g) from the
  term change (T_g vs L_g).
Cells with >= 30 pooled passages. Prints the passage-weighted mean and the length x cells
distribution (percentiles) of L_g / official - 1 by class and period, and breaks it down by
segment-cell facts: thin routes (share of passages from units with < 10 in the cell), turn-outs
and turn-ins (passage share of units turning > 45 deg at an end), mixed stop patterns (some
units stop, some don't), near-side stops, trolleybus share; and the 15 segments that move the
most time (|difference| x passages).

Usage: q3.py <pattern-unit dir> <edge_ratios.parquet> <edge_stop_effects.parquet> <passages-road dir>
"""
import sys

import duckdb
import numpy as np

import rp

PAT, ER, ES, ROAD = sys.argv[1:5]
sys.stdout = rp.Tee(f"{PAT}/q3.txt")
D = rp.Data(PAT)
ng = D.ns * 72
M = rp.Model(D, D.ok)
seglen = D.S["length_m"].astype(float)
floor_g = seglen[np.arange(ng) // 72] * 3.6 / rp.MAX_KPH
Lg = {n: np.maximum(M.car_level(n), floor_g) for n in ("corr", "corrp")}
st = M.Sm - M.N * D.stop_fixed[np.arange(D.nu * 72) // 72]
T = np.maximum(rp.div(np.bincount(M.gk, st, ng), M.Ng), floor_g)
raw = rp.div(M.Sg, M.Ng)

c = duckdb.connect()
c.sql(f"set memory_limit='8GB'; set threads=10; set temp_directory='{PAT}/tmp'")
q = c.sql(f"""
  with se as (
    select sl.segment_id, le.edge_id, le.length_m from '{ROAD}/segment_links.parquet' sl
    join '{ROAD}/link_edges.parquet' le using (link_id)),
  tot as (select segment_id, sum(length_m) len from se group by 1),
  eb as (
    select r.edge_id, case r.day_type when 'weekday' then 0 when 'saturday' then 1 else 2 end dt, r."hour",
      greatest(3.6 / r.bus_kph - greatest(coalesce(s.stop_s_per_m, 0), 0), 3.6 / {rp.MAX_KPH}) pace,
      3.6 / r.bus_kph bus_pace
    from '{ER}' r left join '{ES}' s on s.edge_id = r.edge_id and s.day_type = r.day_type and s."hour" = r."hour")
  select se.segment_id, eb.dt, eb."hour", sum(se.length_m * eb.pace) car_s, sum(se.length_m * eb.bus_pace) bus_s,
    sum(se.length_m) covered, any_value(tot.len) len
  from se join eb using (edge_id) join tot using (segment_id)
  group by all""").fetchnumpy()
sid = D.S["segment_id"].astype(np.int64)
pos = np.searchsorted(sid, q["segment_id"].astype(np.int64))
assert (sid[pos] == q["segment_id"]).all()
gi = pos * 72 + q["dt"].astype(np.int64) * 24 + q["hour"].astype(np.int64)
offi = np.full(ng, np.nan)
offi_bus = np.full(ng, np.nan)
cov = q["covered"] / q["len"]
okc = cov >= 0.8
offi[gi[okc]] = (q["car_s"] / cov)[okc]
offi_bus[gi[okc]] = (q["bus_s"] / cov)[okc]
print(f"segment cells with an official estimate (>= 80% length): {np.isfinite(offi).sum()}, "
      f"with >= 30 pooled passages {np.isfinite(offi[M.Ng >= 30]).sum()} of {(M.Ng >= 30).sum()}")

segL = seglen[np.arange(ng) // 72] / 1000
cg = D.S["class_code"].astype(np.int64)[np.arange(ng) // 72]
tod = np.arange(ng) % 72
per = np.where(tod // 24 > 0, 5, rp.bus.hour_slot(tod % 24))
use = (M.Ng >= 30) & np.isfinite(offi)


def dist(d, label, m):
    m = m & use & np.isfinite(d)
    if m.sum() < 20:
        return
    w = segL[m]
    o = np.argsort(d[m])
    cw = np.cumsum(w[o]) / w.sum()
    pct = [d[m][o][min(np.searchsorted(cw, p), m.sum() - 1)] for p in (0.05, 0.25, 0.5, 0.75, 0.95)]
    mean = (M.Ng[m] * d[m]).sum() / M.Ng[m].sum()
    print(f"    {label:<22}cells {m.sum():>7}  mean {mean:+6.2%}  length pct 5/25/50/75/95 "
          + " ".join(f"{x:+6.1%}" for x in pct)
          + f"   |d| > 5%: {(w * (np.abs(d[m]) > 0.05)).sum() / w.sum():5.1%}")


comparisons = [
    ("official bus pace / T_g raw", offi_bus / raw - 1),
    ("T_g / official", T / offi - 1),
    ("L_g[corr] / T_g", Lg["corr"] / T - 1),
    ("L_g[corr] / official", Lg["corr"] / offi - 1),
    ("L_g[corrp] / official", Lg["corrp"] / offi - 1),
]
for name, d in comparisons:
    print(f"\n## {name} - 1 (passage-weighted mean; length x cells percentiles)")
    dist(d, "all", np.ones(ng, bool))
    for k, cn in enumerate(rp.CLASSES):
        dist(d, cn, cg == k)
    for p, pn in enumerate(rp.PERIODS):
        dist(d, pn, per == p)

# Segment-cell facts.
cells = np.arange(D.nu * 72)
uc = cells // 72
N = M.N
share = lambda flag: rp.div(np.bincount(M.gk, N * flag, ng), M.Ng)
thin = share((N > 0) & (N < 10))
tout = share(((np.nan_to_num(D.U["turn_out"].astype(float)) > 45) | (np.nan_to_num(D.U["turn_in"].astype(float)) > 45))[uc])
stopper = share((D.U["stops"] > 0)[uc])
near = share((D.U["near"] > 0)[uc])
tro = share(D.trolley[uc])
nunits = np.bincount(M.gk, (N > 0).astype(float), ng)
d = Lg["corr"] / offi - 1
print("\n## where L_g[corr] / official - 1 is largest: by segment-cell facts (passage shares within the cell)")
facts = [
    ("one unit only", nunits == 1), ("2+ units", nunits >= 2),
    ("thin units >= 20% of passages", thin >= 0.2), ("thin units < 20%", thin < 0.2),
    ("turners >= 20%", tout >= 0.2), ("turners < 20%", tout < 0.2),
    ("mixed stop pattern", (stopper > 0.05) & (stopper < 0.95)), ("all stop", stopper >= 0.95),
    ("none stop", stopper <= 0.05),
    ("near-side stoppers >= 20%", near >= 0.2), ("trolley >= 20%", tro >= 0.2),
    ("bus lane", D.S["bus_lane"].astype(bool)[np.arange(ng) // 72]),
    ("multi-link segment", D.S["link_count"].astype(int)[np.arange(ng) // 72] > 1),
]
for label, m in facts:
    dist(d, label, m)
diff_s = np.where(use, (Lg["corr"] - offi) * M.Ng, 0)
segdiff = np.bincount(np.arange(ng) // 72, np.nan_to_num(diff_s), D.ns)
segpass = np.bincount(np.arange(ng) // 72, np.where(use, M.Ng, 0), D.ns)
top = np.argsort(-np.abs(segdiff))[:15]
print("\n## the 15 segments moving the most bus-seconds (sum over cells of (L_g - official) x passages)")
print(f"{'segment_id':>11}{'class':>14}{'len m':>7}{'links':>6}{'units':>6}{'passages':>10}{'mean d':>9}{'L_g s':>8}{'off s':>8}"
      f"{'thin':>6}{'turn':>6}{'stop':>6}{'near':>6}")
for s in top:
    m = (np.arange(ng) // 72 == s) & use
    if not m.any():
        continue
    w = M.Ng[m]
    mean = lambda x: (w * x[m]).sum() / w.sum()
    print(f"{sid[s]:>11}{rp.CLASSES[D.S['class_code'][s]]:>14}{seglen[s]:>7.0f}{D.S['link_count'][s]:>6}"
          f"{int(np.median(nunits[m])):>6}{int(w.sum()):>10}{mean(d):>+9.1%}{mean(Lg['corr']):>8.1f}{mean(offi):>8.1f}"
          f"{mean(thin):>6.2f}{mean(tout):>6.2f}{mean(stopper):>6.2f}{mean(near):>6.2f}")
