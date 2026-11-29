"""Does scaling each stop's seconds by how often buses visibly stop there (`stop-effects
--flag-share-slope`) close the stopper / non-stopper gap better than the class values alone, out
of sample?

Rows: mixed pairs with turns controlled (`ctx`) whose stopper has one stop on the segment (as
`stop_effect.py`'s per-class rows). The stopper's stop gets the class value Rust uses
(`StopSeconds::MEASURED`) and its `stopped_share` from `travel-times`' `stops.csv` (what Rust
has; the share of passages with a `STOPPED_AT` report), matched by shape and position along it.
Per segment (each segment weighted equally, as the class values were measured): the gap
D = sum(w (S - N)) / sum(w), the class value V, and X = V (share - ref), each w-weighted over
the segment's pairs. The scaled model is D ~ V (1 + slope (share - ref)), so D - V ~ slope X.

Fit `slope` (and `ref`, the fit half's mean share) on half of the segments and score the other
half: mean squared gap left, D - V against D - V - slope X, with a segment bootstrap of the
difference; both halves of a hash split, then 50 random halvings.

Usage: flag_scale.py [--stops stops.csv]
"""
import argparse

import duckdb
import numpy as np

from common import D, Tee, load_pairs

ap = argparse.ArgumentParser()
ap.add_argument("--stops", default="/mnt/maps/cardinal/gtfsrt-traffic/kcm/travel-times-rhd/stops.csv")
a = ap.parse_args()
out = Tee("flag_scale")
VALUES = {"mid": 2.34, "far": 3.74, "near": 0.0, "both": 1.95, "other": 4.96}

r = load_pairs("dh")
c = duckdb.connect()
c.sql("set threads=10")
share = c.sql(f"""select ss.shape, ss.shape_segment, avg(st.stopped_share) share, count(st.stopped_share) n_share, count(*) n_stops
  from '{D}/shape_segs.parquet' ss
  join (select shape_id, try_cast(shape_m as double) m, try_cast(stopped_share as double) stopped_share
        from read_csv('{a.stops}', all_varchar=true, header=true) where class <> 'class') st
    on st.shape_id = ss.shape_id and st.m >= ss.start_m and st.m < ss.end_m
  group by all""").fetchnumpy()
key = lambda s, g: np.asarray(s).astype(np.int64) * 100000 + np.asarray(g).astype(np.int64)
sk = key(share["shape"], share["shape_segment"])
order = np.argsort(sk)
sk, sv = sk[order], np.asarray(share["share"], float)[order]

mixed = (r["a_stops"] == 0) != (r["b_stops"] == 0)
sa = r["a_stops"] > 0
k = np.where(sa, r["a_stops"], r["b_stops"])
base = mixed & r["same_ctx"] & (k == 1)
dU = np.where(sa, 1.0, -1.0) * r["du"]
w = r["w"]
pick = lambda col: np.where(sa, r["a_" + col], r["b_" + col])
V = sum(VALUES[cl] * pick(cl) for cl in VALUES).astype(float)
skey = key(np.where(sa, r["sa"], r["sb"]), np.where(sa, r["ssa"], r["ssb"]))
j = np.minimum(np.searchsorted(sk, skey), len(sk) - 1)
s = np.where(sk[j] == skey, sv[j], np.nan)
have = base & np.isfinite(s)
out(f"single-stop mixed pairs (ctx): {base.sum()} rows on {len(np.unique(r['seg'][base]))} segments; "
    f"with a stopped_share {have.sum()} rows on {len(np.unique(r['seg'][have]))} segments")

seg_ids = r["segment_id"][have]
seg, inv = np.unique(seg_ids, return_inverse=True)
ws = w[have]
sw = np.bincount(inv, ws)
Dg = np.bincount(inv, dU[have]) / sw  # du is already a w-weighted sum per pair
Vg = np.bincount(inv, ws * V[have]) / sw
Sg = np.bincount(inv, ws * s[have]) / sw
VSg = np.bincount(inv, ws * V[have] * s[have]) / sw
nseg = len(seg)
out(f"{nseg} segments; mean gap D - V {np.mean(Dg - Vg):+.2f} s; mean share {np.mean(Sg):.3f}")
# Binned, as stop_effect.py shows by the cross-route's own flag share.
for lo, hi in [(0, 0.2), (0.2, 0.4), (0.4, 0.6), (0.6, 1.01)]:
    m = (Sg >= lo) & (Sg < hi)
    out(f"  stopped_share {lo:.1f}-{min(hi, 1):.1f}: {m.sum():>4} segments, mean D {Dg[m].mean():+.2f} s, mean V {Vg[m].mean():.2f} s")


def fit(m):
    ref = Sg[m].mean()
    X = VSg - Vg * ref
    slope = ((Dg - Vg) * X)[m].sum() / (X * X)[m].sum()
    return ref, slope


def score(train, test, rng, B=1000):
    ref, slope = fit(train)
    X = VSg - Vg * ref
    e0 = (Dg - Vg)[test]
    e1 = (Dg - Vg - slope * X)[test]
    d = e1 ** 2 - e0 ** 2
    bt = np.array([np.mean(d[idx]) for idx in rng.integers(0, len(d), size=(B, len(d)))])
    return ref, slope, np.mean(e0 ** 2), np.mean(e1 ** 2), np.mean(d), np.percentile(bt, [2.5, 97.5]), e0.mean(), e1.mean()


rng = np.random.default_rng(7)
half = (np.asarray(seg).astype(np.int64) * 2654435761 % 2**32) % 2 == 0
out("\n== hash split (fit on one half, score the other)")
for lab, tr in [("fit A, score B", half), ("fit B, score A", ~half)]:
    ref, slope, m0, m1, dm, (lo, hi), b0, b1 = score(tr, ~tr, rng)
    out(f"  {lab}: ref {ref:.3f}, slope {slope:+.2f}; mean squared gap {m0:.2f} -> {m1:.2f} s^2, "
        f"change {dm:+.2f} [{lo:+.2f}, {hi:+.2f}]; mean gap {b0:+.2f} -> {b1:+.2f} s")
out("\n== 50 random halvings")
res = []
for i in range(50):
    tr = rng.random(nseg) < 0.5
    res.append(score(tr, ~tr, rng, B=200))
dm = np.array([x[4] for x in res])
sl = np.array([x[1] for x in res])
out(f"  slope median {np.median(sl):+.2f} (p10 {np.percentile(sl, 10):+.2f}, p90 {np.percentile(sl, 90):+.2f}); "
    f"change in mean squared gap: median {np.median(dm):+.2f} s^2, better in {np.mean(dm < 0):.0%} of splits, "
    f"interval excluding 0 (better) in {np.mean([x[5][1] < 0 for x in res]):.0%}")
ref, slope = fit(np.ones(nseg, bool))
out(f"\nfitted on all segments: ref {ref:.3f}, slope {slope:+.2f}")
