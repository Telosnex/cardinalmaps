"""Q1: does pooling by road predict held-out data better than a route's own history?

Leave one calendar week out (every fold with >= 3 non-holiday days; the holiday 2026-11-11 is
in neither side). Target: a pattern unit's (route on a segment, see prep.py) mean `unflagged_s`
over the held-out week's passages in one (day type, hour) cell, with >= 3 held-out passages;
scored with the bus harness' metrics (passage-weighted; `xrmse` with the target's split-half
variance taken out) and its paired Poisson bootstrap over weeks and over segments.
Predictors are in rp.py's module docs; every parameter (route terms, variance components,
inner-CV k) is fit on the fold's training weeks only.

Prints: per fold, the fitted terms and variance components; coverage by the unit's own
training passages (band); metric tables with deltas against `own` on the harness' rows
(own >= 10 training passages) and on all rows with any own history; per band; for cells with no
own history in that hour; and with the whole route held out on the segment (all units and
car-like units: no stop, straight through at both ends, not a shape end, not a trolleybus),
by class and period.

Writes q1.txt and q1_rows.parquet (one row per target with every prediction).

Usage: q1.py [--B 200] [--no-cv]   (ROAD_POOLING selects the agency's directory)
"""
import argparse
import sys
import time

import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq

import rp

ap = argparse.ArgumentParser()
ap.add_argument("--B", type=int, default=200)
ap.add_argument("--no-cv", action="store_true")
args = ap.parse_args()
OUT = rp.out_dir()
sys.stdout = rp.Tee(f"{OUT}/q1.txt")
t0 = time.time()
D = rp.Data()
print(f"{OUT}: passages {len(D.u)}, units {D.nu}, segments {D.ns}, folds {D.folds}")
rows = []
for w in D.folds:
    train_weeks = [x for x in np.unique(D.week[D.ok]) if x != w]
    tr = D.ok & (D.week != w)
    te = D.ok & (D.week == w)
    kcv = None if args.no_cv else rp.inner_k(D, train_weeks)
    M = rp.Model(D, tr)
    T = rp.Targets(D, te)
    P = M.predict(T.cells, kcv)
    nb = len(D.xnames["corr"])
    print(f"week {w}: targets {len(T.n)}; s2 {M.s2:.4f} tau2 {M.tau2:.4f} (sd {np.sqrt(M.tau2):.3f}) k {M.k:.2f}; "
          f"tau2_f {M.tau2_f:.4f} k_f {M.k_f:.1f}; tau2_g {M.tau2_g:.4f} k_g {M.k_g:.2f}; cv k {kcv} ({time.time() - t0:.0f} s)")
    print("   corr terms: " + " ".join(f"{n} {b:+.2f}" for n, b in zip(D.xnames["corr"], M.beta["corr"][:nb]))
          + (f" trolley {100 * M.beta['corr'][nb]:+.1f}%" if D.has_trolley else ""), flush=True)
    r = dict(fold=np.full(len(T.n), w), cell=T.cells, unit=T.cells // 72, tod=T.cells % 72, n=T.n,
             target_s=T.target, var_s2=T.v, own_n=M.N[T.cells])
    r.update({"pred_" + k: v for k, v in P.items()})
    rows.append(r)
R = {k: np.concatenate([r[k] for r in rows]) for k in rows[0]}
pq.write_table(pa.table(R), f"{OUT}/q1_rows.parquet")
unit = R["unit"]
seg = D.useg[unit]
cls = D.cls_u[unit]
dt, hour = R["tod"] // 24, R["tod"] % 24
per = np.where(dt > 0, 5, rp.bus.hour_slot(hour))
band = rp.band_of(R["own_n"])
w, t, v = R["n"], R["target_s"], R["var_s2"]
v = np.nan_to_num(v)


def table(names, m, title, ref, by=True, clusters=("week", "segment")):
    preds = {k: R["pred_" + k][m] for k in names}
    ok = np.ones(m.sum(), bool)
    for p in preds.values():
        ok &= np.isfinite(p)
    preds = {k: p[ok] for k, p in preds.items()}
    if ok.sum() == 0:
        print(f"\n### {title}: no cells")
        return
    cl = {"week": R["fold"][m][ok], "segment": seg[m][ok]}
    cl = {k: cl[k] for k in clusters}
    print(f"\n### {title}: {ok.sum()} cells ({m.sum() - ok.sum()} dropped: a predictor undefined), "
          f"{int(w[m][ok].sum())} passages, {len(np.unique(seg[m][ok]))} segments")
    rp.compare(preds, t[m][ok], w[m][ok], cl, ref, v=v[m][ok], B=args.B)
    if by:
        print("by road class (med / mape / bias / xrmse, %)")
        rp.breakdown(preds, t[m][ok], w[m][ok], cls[m][ok], rp.CLASSES, "class", v=v[m][ok])
        print("by period")
        rp.breakdown(preds, t[m][ok], w[m][ok], per[m][ok], rp.PERIODS, "period", v=v[m][ok])


print("\n## coverage of target cells by the unit's own training passages in the cell")
print(f"{'band':>8}{'cells':>10}{'passages':>12}{'share':>8}  pool_xself  corr_xself  pool_xroute")
for i, b in enumerate(rp.BAND_NAMES):
    m = band == i
    print(f"{b:>8}{m.sum():>10}{int(w[m].sum()):>12}{w[m].sum() / w.sum():>8.1%}"
          f"{np.isfinite(R['pred_pool_xself'][m]).mean():>12.1%}{np.isfinite(R['pred_corr_xself'][m]).mean():>12.1%}"
          f"{np.isfinite(R['pred_pool_xroute'][m]).mean():>13.1%}")

MAIN = ["own", "pool", "corr", "corrp", "eb", "off", "ebo"] + ([] if args.no_cv else ["eb_cv", "ebo_cv"])
table(MAIN, R["own_n"] >= rp.MIN_TRAIN, "harness rows: own >= 10 training passages", "own")
table(MAIN, R["own_n"] >= 1, "all rows with any own history (own >= 1)", "own")
shared = np.isfinite(R["pred_pool_xself"])
table(MAIN, (R["own_n"] >= rp.MIN_TRAIN) & shared, "harness rows on shared cells (another unit has training passages in the segment cell)", "own")
table(MAIN, (R["own_n"] >= 1) & shared, "own >= 1 on shared cells", "own")
print("\n## by own training passages (band), deltas against own")
for i, b in enumerate(rp.BAND_NAMES[1:], 1):
    table(MAIN, (band == i) & shared, f"band {b}, shared cells", "own", by=False)
table(["pool", "corr", "corrp", "off"], R["own_n"] == 0, "no own history in the cell (own = 0): pooled alone", "pool")
print("\n## the route held out on the segment (case e): other routes only")
XR = ["today_xroute", "today10_xroute", "pool_xroute", "corr_xroute", "corrp_xroute"]
table(XR, np.ones(len(w), bool), "all target cells, route held out", "today_xroute")
table(XR + ["own", "ebo"], R["own_n"] >= rp.MIN_TRAIN, "route held out, on harness rows, against own history", "own", by=False)
car = D.carlike[unit]
table(XR, car, "car-like units (no stop, straight, not a shape end, not trolley), route held out", "today_xroute")
table(XR + ["own"], car & (R["own_n"] >= rp.MIN_TRAIN), "car-like units, harness rows, route held out vs own", "own", by=False)
print(f"\ndone in {time.time() - t0:.0f} s")
