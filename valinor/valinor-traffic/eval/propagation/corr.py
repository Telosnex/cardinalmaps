"""How much does a trained stretch's residual tell about a held-out stretch near it, by relation
and network distance? The transfer-relevant version: in each Y2 fold, A = a test stretch
(residual out of sample), B = a training stretch (residual in sample, as any propagation would
use it), with the prior refitted on the fold's training rows.

Residual of a cell: log(y / prior). Level of a stretch: log(sum n y / sum n prior) over its
cells. Shape: the cell residual minus the stretch's level. For each A and (relation, distance
bin), B-bar is the passage-weighted mean over the bin's B (level), or over the bin's B having
that cell (shape). Printed per bin: test stretches A with a B, the correlation of A's value
with B-bar (A weighted equally), the slope of A on B-bar (the weight a propagation would give
it before shrinkage), and 95% intervals from a Poisson bootstrap over A's routes.

Usage: corr.py [prior=S|<prediction file of all cells>] [--out name]
  The prior is S by default; another prior is given as a Parquet of all cells' in-fold
  predictions (fold, stretch_id, day_type, hour, pred_s), as gbm.py writes.
"""
import argparse

import numpy as np
import pyarrow.parquet as pq

from lib import PROP, Data, fit_S
from common import Tee
import sys

ap = argparse.ArgumentParser()
ap.add_argument("prior", nargs="?", default="S")
ap.add_argument("--out", default="corr_S")
ap.add_argument("--B", type=int, default=200)
args = ap.parse_args()
sys.stdout = Tee(f"{PROP}/{args.out}.txt")

RELS = ["opposite", "same_down", "same_up", "same_opp", "parallel", "crossing", "other"]
BINS = [0, 1, 200, 500, 1000, 2000, 2501]
BIN_NAMES = ["0 m", "1-200", "200-500", "500-1k", "1k-2k", "2k-2.5k"]
D = Data()
st = D.st
route = st["route_id"].to_numpy()
pairs = pq.read_table(f"{PROP}/pairs.parquet").to_pandas()
pa_, pb, pd_, pr = pairs["a"].to_numpy(), pairs["b"].to_numpy(), pairs["d_net"].to_numpy(), pairs["rel"].to_numpy()
pbin = np.digitize(pd_, BINS) - 1

if args.prior != "S":
    P = pq.read_table(args.prior).to_pandas()
    key = lambda f, s, dt, h: ((f * 100000 + s) * 3 + dt) * 24 + h
    pk = key(P["fold"].to_numpy(), P["stretch_id"].to_numpy(), P["day_type"].to_numpy(), P["hour"].to_numpy())
    o = np.argsort(pk)
    pk, pv = pk[o], P["pred_s"].to_numpy()[o]

res_level = {}  # (fold) -> per-stretch level (NaN where not usable)
res_cell = {}
for f in range(5):
    tr = D.train_mask(f)
    te = D.test_mask(f)
    if args.prior == "S":
        prior = fit_S(D, tr, tr | te)
    else:
        k = key(f, D.sid, D.dt, D.hr)
        j = np.minimum(np.searchsorted(pk, k), len(pk) - 1)
        prior = np.where(pk[j] == k, pv[j], np.nan)
    use = (tr | te) & np.isfinite(prior) & (prior > 0) & (D.y > 0)
    num = np.bincount(D.sid[use], D.w[use] * D.y[use], D.NS)
    den = np.bincount(D.sid[use], D.w[use] * prior[use], D.NS)
    with np.errstate(divide="ignore", invalid="ignore"):
        lev = np.log(num / den)
    role = np.zeros(D.NS, np.int8)  # 1 test, 2 train
    role[np.unique(D.sid[te & use])] = 1
    role[np.unique(D.sid[tr & use])] = 2
    res_level[f] = (lev, role, np.bincount(D.sid[use], D.w[use], D.NS))
    cr = np.full(D.n, np.nan)
    cr[use] = np.log(D.y[use] / prior[use]) - lev[D.sid[use]]
    res_cell[f] = cr


def wcorr_slope(x, y, w):
    mx, my = np.average(x, weights=w), np.average(y, weights=w)
    cxy = np.average((x - mx) * (y - my), weights=w)
    vx, vy = np.average((x - mx) ** 2, weights=w), np.average((y - my) ** 2, weights=w)
    return cxy / np.sqrt(vx * vy), cxy / vx


def boot(x, y, cl, B):
    _, inv = np.unique(cl, return_inverse=True)
    rng = np.random.default_rng(1)
    dr = rng.poisson(1.0, size=(B, inv.max() + 1)).astype(float)
    out = []
    for d in dr:
        w = d[inv]
        if w.sum() < 3:
            continue
        out.append(wcorr_slope(x, y, w))
    return np.nanpercentile(np.array(out), [2.5, 97.5], axis=0)


# --- Level.
rows = []  # (rel, bin, A level, B-bar level, A route)
for f in range(5):
    lev, role, npas = res_level[f]
    m = (role[pa_] == 1) & (role[pb] == 2) & (D.st["fold"].to_numpy()[pa_] == f)
    a, b, r, bn = pa_[m], pb[m], pr[m], pbin[m]
    g = (a.astype(np.int64) * 7 + r) * 6 + bn
    u, inv = np.unique(g, return_inverse=True)
    sw = np.bincount(inv, npas[b])
    sx = np.bincount(inv, npas[b] * lev[b])
    ua = u // 42
    rows.append(np.column_stack([(u // 6) % 7, u % 6, lev[ua], sx / sw, ua, np.full(len(u), f)]))
R = np.concatenate(rows)
print("== Level: corr / slope of the held-out stretch's level residual on the mean level residual of trained stretches in the bin")
print(f"prior {args.prior}; {len(np.unique(R[:, 4]))} test stretches with any trained stretch within 2.5 km of network distance")
lev_all = np.concatenate([res_level[f][0][(res_level[f][1] == 1)] for f in range(5)])
lev_tr = np.concatenate([res_level[f][0][(res_level[f][1] == 2)] for f in range(5)])
print(f"mean level residual: test stretches {np.nanmean(lev_all):+.3f} (sd {np.nanstd(lev_all):.3f}), training stretches in sample {np.nanmean(lev_tr):+.3f} (sd {np.nanstd(lev_tr):.3f})")
print(f"{'relation':<10}{'distance':>9}{'A':>7}  {'corr':>6} {'[95%]':>14}  {'slope':>6} {'[95%]':>14}")
table = {}
for ri, rn in enumerate(RELS):
    for bi, bn in enumerate(BIN_NAMES):
        m = (R[:, 0] == ri) & (R[:, 1] == bi)
        if m.sum() < 30:
            continue
        x, y = R[m, 3], R[m, 2]
        ok = np.isfinite(x) & np.isfinite(y)
        x, y = x[ok], y[ok]
        cl = route[R[m, 4][ok].astype(int)]
        cs = wcorr_slope(x, y, np.ones(len(x)))
        ci = boot(x, y, cl, args.B)
        table[(rn, bn)] = (len(x), cs[0], cs[1])
        print(f"{rn:<10}{bn:>9}{len(x):>7}  {cs[0]:+6.2f} [{ci[0, 0]:+5.2f},{ci[1, 0]:+5.2f}]  {cs[1]:+6.2f} [{ci[0, 1]:+5.2f},{ci[1, 1]:+5.2f}]")

# --- Shape.
print("\n== Shape: corr / slope of the held-out stretch's cell residual minus its level, on the trained stretches' (same cell)")
print(f"{'relation':<10}{'distance':>9}{'cells':>8}  {'corr':>6} {'[95%]':>14}  {'slope':>6} {'[95%]':>14}")
cell_of = {}
for f in range(5):
    cr = res_cell[f]
    ok = np.isfinite(cr)
    cell_of[f] = (D.sid[ok], D.cell[ok], cr[ok], D.w[ok])
SH = []
for f in range(5):
    s_, c_, r_, w_ = cell_of[f]
    lut_key = s_.astype(np.int64) * 72 + c_
    o = np.argsort(lut_key)
    lk, lr, lw = lut_key[o], r_[o], w_[o]
    lev, role, _ = res_level[f]
    m = (role[pa_] == 1) & (role[pb] == 2) & (D.st["fold"].to_numpy()[pa_] == f)
    a, b, r, bn = pa_[m], pb[m], pr[m], pbin[m]
    # Expand each pair over the 72 cells, keep cells both have.
    for c0 in range(72):
        ka = a.astype(np.int64) * 72 + c0
        kb = b.astype(np.int64) * 72 + c0
        ja = np.minimum(np.searchsorted(lk, ka), len(lk) - 1)
        jb = np.minimum(np.searchsorted(lk, kb), len(lk) - 1)
        hit = (lk[ja] == ka) & (lk[jb] == kb)
        if not hit.any():
            continue
        g = ((a[hit].astype(np.int64) * 7 + r[hit]) * 6 + bn[hit])
        u, inv = np.unique(g, return_inverse=True)
        sw = np.bincount(inv, lw[jb[hit]])
        sx = np.bincount(inv, lw[jb[hit]] * lr[jb[hit]])
        ua = u // 42
        jaa = np.searchsorted(lk, ua * 72 + c0)
        SH.append(np.column_stack([(u // 6) % 7, u % 6, lr[jaa], sx / sw, ua]))
SH = np.concatenate(SH)
for ri, rn in enumerate(RELS):
    for bi, bn in enumerate(BIN_NAMES):
        m = (SH[:, 0] == ri) & (SH[:, 1] == bi)
        if m.sum() < 100:
            continue
        x, y = SH[m, 3], SH[m, 2]
        cl = route[SH[m, 4].astype(int)]
        cs = wcorr_slope(x, y, np.ones(len(x)))
        ci = boot(x, y, cl, min(args.B, 100))
        print(f"{rn:<10}{bn:>9}{m.sum():>8}  {cs[0]:+6.2f} [{ci[0, 0]:+5.2f},{ci[1, 0]:+5.2f}]  {cs[1]:+6.2f} [{ci[0, 1]:+5.2f},{ci[1, 1]:+5.2f}]")
