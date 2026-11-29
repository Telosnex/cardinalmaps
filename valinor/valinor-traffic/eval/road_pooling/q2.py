"""Q2: how much does road pooling matter in aggregate? All non-holiday passages (no holdout).

1. Usable cells: (segment, day type, hour) cells with an estimate at a threshold of passages
   (30, the `ratios` free-flow / prior weight scale, and 10, the harness' training threshold),
   from the best single shape (today's per-shape evidence), the best single pattern unit, and
   every route pooled. By hour (weekday / Saturday / Sunday), and in total as cells and as
   covered km x cells.
2. Per route (unit cell, where another unit shares the segment cell): how far `eb` and `ebo` move a route's own estimate (`own`), as the
   length- and passage-weighted share of unit cells moved by > 3% and > 5%, by class, by own
   passage band.
3. The car-relevant level of a segment cell: L_g (route terms at zero, rp.py) against today's
   rule on road units T_g (every unit's passages less the fixed per-stop seconds,
   passage-weighted) and the raw pooled mean: the share of covered length x cells whose level
   moves by > 3% / > 5% either way, by class and period; cells with >= 30 pooled passages.

Usage: q2.py <pattern-unit dir> <shape-unit dir>   (prints and writes q2.txt in the first)
"""
import sys

import numpy as np

import rp

PAT, SHP = sys.argv[1:3]
sys.stdout = rp.Tee(f"{PAT}/q2.txt")
D = rp.Data(PAT)
Ds = rp.Data(SHP)
assert D.ns == Ds.ns
L = D.S["length_m"].astype(float) / 1000
cls_s = D.S["class_code"].astype(np.int64)
ng = D.ns * 72


def unit_cell_counts(DD):
    m = DD.ok
    N = np.bincount(DD.c[m], None, DD.nu * 72)
    g = (DD.useg[np.arange(DD.nu * 72) // 72] * 72 + np.arange(DD.nu * 72) % 72)
    mx = np.zeros(ng)
    np.maximum.at(mx, g, N)
    return N, mx, np.bincount(g, N, ng)


_, mx_shape, Ng = unit_cell_counts(Ds)
_, mx_pat, Ng2 = unit_cell_counts(D)
assert np.allclose(Ng, Ng2)
print(f"{PAT}: {D.ns} segments, {L.sum():.0f} km covered")
for thr in (30, 10):
    print(f"\n## 1. usable (segment, day type, hour) cells at >= {thr} passages: best single shape / best single pattern unit / pooled")
    print(f"{'hour':>5}{'weekday':>30}{'saturday':>30}{'sunday':>30}")
    tod = np.arange(ng) % 72
    for h in range(24):
        line = f"{h:>5}"
        for dt in range(3):
            m = tod == dt * 24 + h
            line += f"{int((mx_shape[m] >= thr).sum()):>10}{int((mx_pat[m] >= thr).sum()):>10}{int((Ng[m] >= thr).sum()):>10}"
        print(line)
    segL = L[np.arange(ng) // 72]
    for name, x in (("shape", mx_shape), ("pattern", mx_pat), ("pooled", Ng)):
        u = x >= thr
        print(f"  {name:<8} cells {int(u.sum()):>8}  ({u.mean():.1%} of all segment cells)  km x cells {segL[u].sum():>10.0f}"
              f"  segments with any usable cell {len(np.unique((np.arange(ng) // 72)[u]))}")
    print("  by class: km x cells usable (shape / pattern / pooled) and the pooled gain")
    cg = cls_s[np.arange(ng) // 72]
    for c, cn in enumerate(rp.CLASSES):
        m = cg == c
        if not m.any():
            continue
        a, b, p = (segL[m & (x >= thr)].sum() for x in (mx_shape, mx_pat, Ng))
        print(f"    {cn:<13}{a:>10.0f}{b:>10.0f}{p:>10.0f}   x{p / max(a, 1e-9):.2f} vs shape")

M = rp.Model(D, D.ok)
cells = np.nonzero(M.N > 0)[0]
P = M.predict(cells)
own = P["own"]
unit = cells // 72
Lu = D.U["length_m"].astype(float)[unit] / 1000
wN = M.N[cells]
print(f"\nall-data fit: k {M.k:.2f} (tau {np.sqrt(M.tau2):.3f}), k_f {M.k_f:.1f}, k_g {M.k_g:.2f}; corr terms "
      + " ".join(f"{n} {b:+.2f}" for n, b in zip(D.xnames["corr"], M.beta["corr"]))
      + (f" (trolley x{1 + M.beta['corr'][-1]:.3f})" if D.has_trolley else ""))
print("\n## 2. how far pooling moves a route's own estimate (unit cells with own >= 1 whose segment cell another unit shares)")
band = rp.band_of(wN)
shared = M.Ng[M.gk[cells]] > wN
print(f"  shared: {shared.sum()} of {len(shared)} unit cells, {wN[shared].sum() / wN.sum():.1%} of passages, "
      f"{(Lu * shared).sum() / Lu.sum():.1%} of unit length x cells")
for pname in ("eb", "ebo", "corr"):
    r = P[pname] / own - 1
    print(f"  {pname}: share moved > 3% / > 5% (length-weighted | passage-weighted); median |move|")
    for i, b in enumerate(rp.BAND_NAMES[1:], 1):
        m = (band == i) & shared
        if not m.any():
            continue
        a3 = (Lu[m] * (np.abs(r[m]) > 0.03)).sum() / Lu[m].sum()
        a5 = (Lu[m] * (np.abs(r[m]) > 0.05)).sum() / Lu[m].sum()
        p3 = (wN[m] * (np.abs(r[m]) > 0.03)).sum() / wN[m].sum()
        p5 = (wN[m] * (np.abs(r[m]) > 0.05)).sum() / wN[m].sum()
        print(f"    own {b:>8}: cells {m.sum():>8}  {a3:6.1%} / {a5:6.1%} | {p3:6.1%} / {p5:6.1%}   median |move| {np.nanmedian(np.abs(r[m])):.2%}")
    m = np.isfinite(r) & shared
    print(f"    {'all':>12}: cells {m.sum():>8}  {(Lu[m] * (np.abs(r[m]) > 0.03)).sum() / Lu[m].sum():6.1%} / "
          f"{(Lu[m] * (np.abs(r[m]) > 0.05)).sum() / Lu[m].sum():6.1%} | {(wN[m] * (np.abs(r[m]) > 0.03)).sum() / wN[m].sum():6.1%} / "
          f"{(wN[m] * (np.abs(r[m]) > 0.05)).sum() / wN[m].sum():6.1%}")

print("\n## 3. the car-relevant segment level: L_g (route terms zero) against today's rule T_g and the raw pool")
st = M.Sm - M.N * D.stop_fixed[np.arange(D.nu * 72) // 72]
T = rp.div(np.bincount(M.gk, st, ng), M.Ng)
raw = rp.div(M.Sg, M.Ng)
segL = L[np.arange(ng) // 72]
cg = cls_s[np.arange(ng) // 72]
tod = np.arange(ng) % 72
per = np.where(tod // 24 > 0, 5, rp.bus.hour_slot(tod % 24))
use = M.Ng >= 30
for lname in ("corr", "corrp"):
    Lg = np.maximum(M.car_level(lname), D.S["length_m"].astype(float)[np.arange(ng) // 72] * 3.6 / rp.MAX_KPH)
    for ref_name, ref in (("today T_g", T), ("raw pool", raw)):
        d = Lg / ref - 1
        print(f"\n  L_g[{lname}] / {ref_name} - 1, cells with >= 30 pooled passages "
              f"(length x cells share: < -5%, -5..-3%, |d| <= 3%, 3..5%, > 5%; passage-weighted mean d)")

        def row(m, label):
            m = m & use & np.isfinite(d)
            if not m.any():
                return
            w = segL[m]
            sh = [(w * c).sum() / w.sum() for c in (d[m] < -0.05, (d[m] >= -0.05) & (d[m] < -0.03),
                                                     np.abs(d[m]) <= 0.03, (d[m] > 0.03) & (d[m] <= 0.05), d[m] > 0.05)]
            mean = (M.Ng[m] * d[m]).sum() / M.Ng[m].sum()
            print(f"    {label:<14}cells {m.sum():>7}  " + "  ".join(f"{x:6.1%}" for x in sh) + f"   mean {mean:+.2%}")

        row(np.ones(ng, bool), "all")
        for c, cn in enumerate(rp.CLASSES):
            row(cg == c, cn)
        for p, pn in enumerate(rp.PERIODS):
            row(per == p, pn)
