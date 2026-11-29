"""Question 3 with all the data: does the district level earn its place?

Two folds by calendar week parity: fit on one half of the weeks, score every district (cell)
and arterial class against the other half's hour-of-week pace ratios. Predictors:

- `tile`: the tile and class's model (regional shape from the other tiles, the tile's own
  level and depths with no shrinkage, the district's own data included, as deployed);
- `own`: the district and class's own level and depths, no shrinkage;
- `shrunk[k]`: the district's level and depths shrunk toward the tile's with k km (level) and k
  peak-km (depth), for k in KS.

Errors are relative RMS over the scored hours (>= 10 km in the held-out half), with the
held-out ratios' sampling variance (from random halves of its sessions) subtracted; per
district and class averaged over folds, then over units with equal weight; 95% bootstrap over
units. Districts are binned by their training kilometres to see where `own` starts to beat
`tile`.

With `unsignalled`, only rows on segments without a traffic signal are used: the bus times
include signal delay, which the phone takes out of running time, so this checks whether the
district differences are just signal density.

Writes `<OUT>/kcm/district.txt` (or `district_unsignalled.txt`).

Usage: district.py [all | unsignalled]
"""
import sys

import numpy as np

import model
from common import ARTERIALS, HOW, OUT, Tee, arterial_rows, cube, load_rows, period_of

ROWS = sys.argv[1] if len(sys.argv) > 1 else "all"
say = Tee(f"{OUT}/kcm/district{'' if ROWS == 'all' else '_' + ROWS}.txt")
rng = np.random.default_rng(3)
KS = np.array([1, 3, 10, 30, 100, 300, 1000, 3000, 10000, 30000], float)
MIN_KM = 10.0
per = period_of(np.arange(HOW), split=13)
P, C = 3, len(ARTERIALS)

R = load_rows("kcm")
m = arterial_rows(R)
if ROWS == "unsignalled":
    m &= ~R["signalled"].astype(bool)
tile, cell = R["tile"][m], R["cell"][m]
cls = np.searchsorted(ARTERIALS, R["class_code"][m])
how = R["how"][m].astype(np.int64)
s, d, km = R["run_s_clamped"][m], R["default_s"][m], R["metres"][m] / 1000
sess, week = R["session"][m], R["week"][m]
del R
tiles = np.unique(tile)
cells = np.unique(cell)
ti = np.searchsorted(tiles, tile)
ci = np.searchsorted(cells, cell)
cell_tile = np.zeros(len(cells), np.int64)
cell_tile[ci] = ti
cells_per_tile = np.bincount(cell_tile, minlength=len(tiles))

res = []  # (cell, class, fold, train km, hours, mse_tile, mse_own, mse_shrunk[k]..., noise)
for fold in (0, 1):
    tr, te = (week % 2) != fold, (week % 2) == fold
    St, Dt, Kt = cube(ti[tr] * C + cls[tr], how[tr], s[tr], d[tr], km[tr], len(tiles) * C)
    Sc, Dc, Kc = cube(ci[tr] * C + cls[tr], how[tr], s[tr], d[tr], km[tr], len(cells) * C)
    Sy, Dy, Ky = cube(ci[te] * C + cls[te], how[te], s[te], d[te], km[te], len(cells) * C)
    te_s = np.unique(sess[te])
    half = np.isin(sess, te_s[rng.permutation(len(te_s))[: len(te_s) // 2]])
    a, b = te & half, te & ~half
    SA, DA, _ = cube(ci[a] * C + cls[a], how[a], s[a], d[a], km[a], len(cells) * C)
    SB, DB, _ = cube(ci[b] * C + cls[b], how[b], s[b], d[b], km[b], len(cells) * C)
    with np.errstate(invalid="ignore", divide="ignore"):
        y = Sy / Dy
        noise = np.where((DA > 0) & (DB > 0), ((SA / DA - SB / DB) / 2) ** 2 / y**2, 0.0)
    for t in range(len(tiles)):
        if cells_per_tile[t] < 2:
            continue
        keep = np.repeat(np.arange(len(tiles)) != t, C)
        shape = model.shape_fit(St[keep], Dt[keep], per, P)[0]
        u = slice(t * C, (t + 1) * C)
        Lt, Dpt, _, _ = model.fit(St[u], Dt[u], Kt[u], shape, per, P, np.ones(C), np.zeros((C, P)), 0.0, 0.0)
        for c in np.flatnonzero(cell_tile == t):
            v = slice(c * C, (c + 1) * C)
            Lo, Do, _, _ = model.fit(Sc[v], Dc[v], Kc[v], shape, per, P, Lt, Dpt, 0.0, 0.0)
            Ls, Ds, _, _ = model.fit(Sc[v], Dc[v], Kc[v], shape, per, P, Lt, Dpt, KS[:, None], KS[:, None])
            pt, po = model.predict(Lt, Dpt, shape, per, P), model.predict(Lo, Do, shape, per, P)
            ps = model.predict(Ls, Ds, shape, per, P)  # [K, C, 168]
            for k in range(C):
                h = (Ky[v][k] >= MIN_KM)
                if h.sum() < 24 or Kc[v][k].sum() < 50:
                    continue
                yy, nz = y[v][k][h], noise[v][k][h].mean()
                e = lambda p: np.mean((p[h] / yy - 1) ** 2)
                res.append([cells[c], ARTERIALS[k], fold, Kc[v][k].sum(), h.sum(), e(pt[k]), e(po[k]),
                            *[e(ps[j, k]) for j in range(len(KS))], nz])

res = np.array(res, float)
keys = res[:, 0] * 10 + res[:, 1]
uk, inv = np.unique(keys, return_inverse=True)
cnt = np.bincount(inv)
avg = lambda col: np.bincount(inv, weights=res[:, col]) / cnt
trkm = avg(3)
noise = avg(5 + 2 + len(KS))
mse = {name: avg(col) - noise for name, col in (("tile", 5), ("own", 6))}
for j, k in enumerate(KS):
    mse[f"k{k:g}"] = avg(7 + j) - noise
rmsm = lambda x: np.sqrt(max(np.mean(x), 0))


def boot_diff(x, yv, draws=1000):
    w = np.random.default_rng(1).poisson(1.0, (draws, len(x)))
    mx = (w * x).sum(1) / w.sum(1)
    my = (w * yv).sum(1) / w.sum(1)
    return np.percentile(np.sqrt(np.maximum(mx, 0)) - np.sqrt(np.maximum(my, 0)), [2.5, 97.5])


say(f"{len(uk)} district x class units (arterial, no bus lane) in tiles with >= 2 districts; "
    f"training km per unit: median {np.median(trkm):.0f}, range {trkm.min():.0f} to {trkm.max():.0f}")
say("Noise-corrected relative RMS over held-out hours (held out by week), equal weight per unit:")
say(f"  tile model      {rmsm(mse['tile']):.4f}")
say(f"  district own    {rmsm(mse['own']):.4f}   own - tile {rmsm(mse['own']) - rmsm(mse['tile']):+.4f} "
    f"[{boot_diff(mse['own'], mse['tile'])[0]:+.4f}, {boot_diff(mse['own'], mse['tile'])[1]:+.4f}]")
for k in KS:
    x = mse[f"k{k:g}"]
    lo, hi = boot_diff(x, mse["tile"])
    say(f"  shrunk k {k:>6g}  {rmsm(x):.4f}   - tile {rmsm(x) - rmsm(mse['tile']):+.4f} [{lo:+.4f}, {hi:+.4f}]")
say(f"  (held-out noise RMS removed: {np.sqrt(np.mean(noise)):.4f})")

say("\nBy the district's training kilometres (per class and half):")
edges = [0, 300, 1000, 3000, 10000, 30000, 1e9]
b = np.digitize(trkm, edges) - 1
best_k = min(KS, key=lambda k: np.mean(mse[f"k{k:g}"]))
say(f"  {'km':>12} {'units':>5} {'tile':>7} {'own':>7} {'own-tile [95%]':>26} {f'shrunk k={best_k:g}':>12} {'-tile [95%]':>26}")
for i in range(len(edges) - 1):
    sel = b == i
    if sel.sum() < 3:
        continue
    lo, hi = boot_diff(mse["own"][sel], mse["tile"][sel])
    x = mse[f"k{best_k:g}"][sel]
    lo2, hi2 = boot_diff(x, mse["tile"][sel])
    say(f"  {edges[i]:>5g}-{edges[i + 1]:<6g} {sel.sum():>5} {rmsm(mse['tile'][sel]):7.4f} {rmsm(mse['own'][sel]):7.4f} "
        f"{rmsm(mse['own'][sel]) - rmsm(mse['tile'][sel]):+8.4f} [{lo:+.4f}, {hi:+.4f}] {rmsm(x):12.4f} "
        f"{rmsm(x) - rmsm(mse['tile'][sel]):+8.4f} [{lo2:+.4f}, {hi2:+.4f}]")
