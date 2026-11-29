"""Y3: whole-run running time, the bus analogue of ETA error.

For each leave-one-week-out fold (y1.py's), every held-out run's predicted stretch times are
summed over the stretches it covered and compared with its actual total: sum `unflagged_s`, and
separately sum (`crossing_s - flagged_s`). Runs are scored only when every passage has a base
cell with >= 1 training passage (coverage printed). Each run counts once.

Predictors (per passage, as y1.py; widths and K are y1.py's tuned values, passed in):
- `base`: day type x hour mean `unflagged_s`;
- `base_smooth`: +-h hour triangular kernel; `q15_smooth`: quarter hours, +-h slots kernel;
  `dow_shrunk`: weekday x hour shrunk toward base by K passages;
- references, not profiles: `trip_lowo`, the same scheduled trip's (trip_id's) mean time on each
  stretch in the training weeks (base where it has none), a legal predictor that knows the
  timetable slot; and the floor `trip_loo`, the same trip's mean on each stretch over every
  other run of it in any week (the held-out week included, so not a legal predictor). A profile
  can't know how this day or this bus will go; trip_loo's error is what is left when even the
  exact scheduled trip's long-run mean is known: day-to-day and bus-to-bus variation plus the
  run's own sampling. Scored on the runs where every passage has other runs of its trip.
Metrics per run, e = predicted total / actual total - 1: median |e|, mean |e|, and bias
(sum predicted / sum actual - 1), overall, by run length (km of stretches covered) and period
(of the run's median quarter hour). Intervals: paired bootstrap over weeks and over trip_ids.

Writes y3.txt. Usage: y3.py [--base-h 1] [--q15-h 4] [--K 100] [--B 200]
"""
import argparse
import sys

import numpy as np

from common import EVAL, HOLIDAY, PERIODS, Passages, Tee, compare, period
from profiles import Keys, mean, smooth, sums

ap = argparse.ArgumentParser()
ap.add_argument("--base-h", type=int, default=1)
ap.add_argument("--q15-h", type=int, default=4)
ap.add_argument("--K", type=float, default=100)
ap.add_argument("--B", type=int, default=200)
args = ap.parse_args()
sys.stdout = Tee(f"{EVAL}/y3.txt")
P = Passages()
K = Keys(P)
NS = K.S
ok = P.day != HOLIDAY
cf = P.c - P.f
tkey = P.trip.astype(np.int64) * NS + P.s
# Same trip, every other run (leave one passage out): sums over all non-holiday passages.
tu, tinv = np.unique(tkey[ok], return_inverse=True)
t_s = np.bincount(tinv, P.u[ok], len(tu))
t_n = np.bincount(tinv, None, len(tu))
loo = np.full(P.n, np.nan)
pos = np.searchsorted(tu, tkey)
oki = np.nonzero(ok)[0]
with np.errstate(invalid="ignore", divide="ignore"):
    loo[oki] = np.where(t_n[pos[oki]] > 1, (t_s[pos[oki]] - P.u[oki]) / (t_n[pos[oki]] - 1), np.nan)

runs = {k: [] for k in ["fold", "trip", "km", "per", "act_u", "act_cf", "full", "trip_full"]}
preds = {k: [] for k in ["base", "base_smooth", "q15_smooth", "dow_shrunk", "trip_lowo", "trip_loo"]}
for wk in range(11):
    tr = ok & (P.week != wk)
    te = np.nonzero(ok & (P.week == wk))[0]
    sb, nb = sums(K.base, P.u, tr, K.size["base"])
    mb = mean(sb, nb)
    kb = K.base[te]
    p = {"base": mb[kb]}
    sm = smooth(sb, nb, NS, 24, args.base_h)[kb]
    p["base_smooth"] = np.where(np.isfinite(sm), sm, p["base"])
    s15, n15 = sums(K.q15, P.u, tr, K.size["q15"])
    q = smooth(s15, n15, NS, 96, args.q15_h)[K.q15[te]]
    p["q15_smooth"] = np.where(np.isfinite(q), q, p["base"])
    sd, nd = sums(K.dow, P.u, tr, K.size["dow"])
    kd = K.dow[te]
    p["dow_shrunk"] = np.where(nd[kd] + args.K > 0, (sd[kd] + args.K * p["base"]) / (nd[kd] + args.K), p["base"])
    # Same trip, training weeks.
    ku, kinv = np.unique(tkey[tr], return_inverse=True)
    ks = np.bincount(kinv, P.u[tr], len(ku))
    kn = np.bincount(kinv, None, len(ku))
    j = np.minimum(np.searchsorted(ku, tkey[te]), len(ku) - 1)
    hit = ku[j] == tkey[te]
    trip_lowo_raw = np.where(hit, ks[j] / np.maximum(kn[j], 1), np.nan)
    p["trip_lowo"] = np.where(hit, trip_lowo_raw, p["base"])
    p["trip_loo"] = loo[te]
    # Runs.
    r_u, r_inv = np.unique(P.run[te], return_inverse=True)
    nr = len(r_u)
    full = np.bincount(r_inv, (nb[kb] < 1).astype(float), nr) == 0
    trip_full = np.bincount(r_inv, np.isnan(p["trip_loo"]).astype(float), nr) == 0
    tot = {k: np.bincount(r_inv, np.nan_to_num(v), nr) for k, v in p.items()}
    act_u = np.bincount(r_inv, P.u[te], nr)
    act_cf = np.bincount(r_inv, cf[te], nr)
    km = np.bincount(r_inv, P.length[P.s[te]], nr) / 1000
    # Period from the run's median quarter hour and its day.
    o = np.lexsort((P.q15[te], r_inv))
    starts = np.searchsorted(r_inv[o], np.arange(nr))
    cnt = np.bincount(r_inv, None, nr).astype(np.int64)
    mid = o[starts + cnt // 2]
    per = period(P.dow[te][mid], P.q15[te][mid] // 4)
    trip = P.trip[te][mid]
    for k in preds:
        preds[k].append(tot[k])
    for k, v in dict(fold=np.full(nr, wk), trip=trip, km=km, per=per, act_u=act_u, act_cf=act_cf,
                     full=full, trip_full=trip_full).items():
        runs[k].append(v)
    print(f"week {wk}: {nr} runs, {full.mean():.1%} fully predicted, {(full & trip_full).mean():.1%} with same-trip floor", flush=True)

R = {k: np.concatenate(v) for k, v in runs.items()}
Pr = {k: np.concatenate(v) for k, v in preds.items()}
use = R["full"] & (R["act_u"] > 0) & (R["act_cf"] > 0)
print(f"\n{use.sum()} runs scored of {len(use)}; median {np.median(R['km'][use]):.1f} km of stretches, "
      f"median actual {np.median(R['act_u'][use]) / 60:.1f} min unflagged")
bands = np.digitize(R["km"], [2, 5, 10, 20])
BANDS = ["<2 km", "2-5 km", "5-10 km", "10-20 km", ">=20 km"]


def table(names, mask, actual, title):
    w = np.ones(mask.sum())
    pr = {k: Pr[k][mask] for k in names}
    t = R[actual][mask]
    print(f"\n### {title}: {mask.sum()} runs (target: sum {actual[4:]})")
    compare(pr, t, w, {"week": R["fold"][mask], "trip": R["trip"][mask]}, "base", B=args.B, which=(0, 1, 2))
    for label, groups, gnames in (("length", bands[mask], BANDS), ("period", R["per"][mask], PERIODS)):
        print(f"  by {label} (med / mape / bias, %)")
        for g, gname in enumerate(gnames):
            m = groups == g
            if m.sum() < 50:
                continue
            cells = []
            for k in names:
                e = pr[k][m] / t[m] - 1
                cells.append(f"{100 * np.median(np.abs(e)):5.1f}/{100 * np.mean(np.abs(e)):5.1f}/{100 * (pr[k][m].sum() / t[m].sum() - 1):+5.1f}")
            print(f"  {gname:<10}{m.sum():>8}  " + "  ".join(f"{k[:14]}={c}" for k, c in zip(names, cells)))


profiles = ["base", "base_smooth", "q15_smooth", "dow_shrunk", "trip_lowo"]
table(profiles, use, "act_u", "all scored runs")
table(profiles, use, "act_cf", "all scored runs")
fl = use & R["trip_full"]
table(profiles + ["trip_loo"], fl, "act_u", "runs with a same-trip floor")
table(profiles + ["trip_loo"], fl, "act_cf", "runs with a same-trip floor")
