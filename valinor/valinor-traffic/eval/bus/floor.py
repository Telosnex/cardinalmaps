"""Y1 noise floor: how well can held-out bus time be predicted at all, given how few passages a
cell holds?

Target cells, as y1.py scores them (the target is the mean `unflagged_s` per passage):
- `day-hour`: (stretch, local date, hour), the main target; also `day-30min`, `day-15min`;
- `week-hour`: (stretch, calendar week, day type, hour), every passage of one held-out week
  pooled, a lower-noise check.
Holiday 2026-11-11 is left out, as in y1.py.

1. Split half. Each cell's passages are split at random into halves A and B (also, once,
   alternately in time order, to check that consecutive buses aren't correlated, by bunching
   say, which would make random halves misstate the noise of a cell mean).
   Printed: the passage-weighted median and mean of |A / B - 1| (one half predicting the
   other), and the implied floor: (A - B) / full mean x sqrt(nA nB) / n per cell, the error the
   full cell mean itself carries as an estimate of that day's true mean (for independent
   passages, var(A - B) = s2 (1/nA + 1/nB) and var(full - truth) = s2 / n). No predictor can
   score below this on these targets: it is pure sampling noise.
2. Model check. Within-cell variance pooled per (stretch, day type, hour) over all dates, so
   each cell's sampling error is drawn from N(0, s2 / n): should reproduce 1's implied floor.
3. Profile floor. The same, plus the day-to-day variation of the cell mean (one-way ANOVA over
   dates per (stretch, day type, hour)): what even a perfect long-run (day type x hour) profile
   would score on `day-hour` targets, since it can't know that day's deviation.
4. Variance of a single passage, for weekday PM peak on Primary and Secondary stretches (no bus
   lane): (i) sampling noise, estimated per passage as the variance of
   (unflagged + flagged - crossing) (sampled minus interpolated time; an upper bound, as it
   includes the interpolation's own error), (ii) day-to-day variance of the cell mean, (iii)
   within-day variance (bus to bus, same hour) = within-date variance - (i).

Usage: floor.py   (reads $EVAL_BUS, default /mnt/maps/cardinal/gtfsrt-traffic/kcm/eval-bus;
                   writes floor.txt there)
"""
import sys

import numpy as np

from common import CLASSES, EVAL, HOLIDAY, PERIODS, Passages, Tee, period, wmedian

out = Tee(f"{EVAL}/floor.txt")
sys.stdout = out
P = Passages()
keep = P.day != HOLIDAY
rng = np.random.default_rng(7)


def cells(key, alternate=False):
    """Per-cell n, sum, and the split-half sums, for the kept passages grouped by `key`. Halves
    are random within the cell, or (alternate) alternate passages in time order: passages are
    in (stretch, entry time) order and keys are stretch-major, so a stable sort keeps it."""
    k = key[keep]
    u = P.u[keep]
    o = np.argsort(k, kind="stable") if alternate else np.lexsort((rng.random(len(k)), k))
    ks, us = k[o], u[o]
    uniq, start, n = np.unique(ks, return_index=True, return_counts=True)
    rank = np.arange(len(ks)) - np.repeat(start, n)
    a = rank % 2 == 0
    cell = np.repeat(np.arange(len(uniq)), n)
    nA = np.bincount(cell, a, len(uniq))
    sA = np.bincount(cell, us * a, len(uniq))
    sT = np.bincount(cell, us, len(uniq))
    return uniq, n.astype(float), sT, nA, sA, o


def report(name, key, thresholds, alternate=False):
    uniq, n, sT, nA, sA, _ = cells(key, alternate)
    nB, sB = n - nA, sT - sA
    print(f"\n== {name}: {len(uniq)} cells, {int(n.sum())} passages")
    print(f"{'n >=':>5}{'cells':>10}{'passages':>11}{'share':>7}{'target0':>8}"
          f"{'med|A/B-1|':>11}{'mean':>7}{'B=0':>6}{'floor med':>10}{'mean':>7}")
    for t in thresholds:
        m = n >= t
        full = sT[m] / n[m]
        A, B = sA[m] / nA[m], sB[m] / nB[m]
        w = n[m]
        z = full > 0
        okB = (B > 0) & z
        e_split = np.abs(A[okB] / B[okB] - 1)
        e_floor = np.abs((A[z] - B[z]) / full[z] * np.sqrt(nA[m][z] * nB[m][z]) / n[m][z])
        print(f"{t:>5}{m.sum():>10}{int(w.sum()):>11}{w.sum() / n.sum():>7.1%}{1 - z.mean():>8.2%}"
              f"{wmedian(e_split, w[okB]):>11.1%}{(w[okB] * e_split).sum() / w[okB].sum():>7.1%}{1 - okB.mean() / z.mean():>6.1%}"
              f"{wmedian(e_floor, w[z]):>10.1%}{(w[z] * e_floor).sum() / w[z].sum():>7.1%}")
    return uniq, n, sT, nA, sA


s, day, hour, q15, dt, week = P.s, P.day, P.hour, P.q15, P.dt, P.week
print("Target-cell sampling noise (split half). 'target0': cells whose mean unflagged_s is 0 "
      "(excluded from the error columns). 'floor': the full cell mean's own error.")
uh, nh, sh, nAh, sAh = report("day-hour (stretch, date, hour)", (s * 80 + day) * 24 + hour, [2, 3, 4, 5, 6, 8])
report("day-hour, halves alternating in time order (correlation check)", (s * 80 + day) * 24 + hour, [3, 4], True)
report("day-30min (stretch, date, half hour)", (s * 80 + day) * 48 + q15 // 2, [2, 3, 4])
report("day-15min (stretch, date, quarter hour)", (s * 80 + day) * 96 + q15, [2, 3])
report("week-hour (stretch, week, day type, hour)", ((s * 11 + week) * 3 + dt) * 24 + hour, [5, 10, 20, 40])

# 2 and 3: variance components per profile cell g = (stretch, day type, hour), over dates.
print("\n== Variance components per profile cell (stretch, day type, hour), over dates")
g_of = lambda st, d, hh: (st * 3 + d) * 24 + hh
ch_s, ch_d, ch_h = uh // (80 * 24), (uh // 24) % 80, uh % 24
dow_of_day = np.zeros(80, int)
dow_of_day[P.day] = P.dow
ch_dt = np.where(dow_of_day[ch_d] == 6, 1, np.where(dow_of_day[ch_d] == 7, 2, 0))
g = g_of(ch_s, ch_dt, ch_h)
G = P.n_stretches * 72
# Within-date sum of squares per date-cell, from passages.
k = ((s * 80 + day) * 24 + hour)[keep]
u = P.u[keep]
ci = np.searchsorted(uh, k)
ss_w = np.bincount(ci, u * u, len(uh)) - sh * sh / nh  # sum of squared deviations within date
mean_d = sh / nh
NG = np.bincount(g, nh, G)
SG = np.bincount(g, sh, G)
D = np.bincount(g, None, G)
MSW = np.bincount(g, ss_w, G) / np.maximum(NG - D, 1)
grand = SG / np.maximum(NG, 1)
MSB = np.bincount(g, nh * (mean_d - grand[g]) ** 2, G) / np.maximum(D - 1, 1)
n0 = (NG - np.bincount(g, nh * nh, G) / np.maximum(NG, 1)) / np.maximum(D - 1, 1)
tau2 = np.where((D >= 5) & (n0 > 0), np.maximum((MSB - MSW) / np.where(n0 > 0, n0, 1), 0), np.nan)
sig2 = np.where(NG - D >= 5, MSW, np.nan)
# Relative components, pooled per (class, period) by passages: a cell's sampling error is
# drawn N(0, sig2 / n) and its day effect N(0, tau2), both relative to the cell's grand mean.
gs, gdt, gh = np.arange(G) // 72, (np.arange(G) // 24) % 3, np.arange(G) % 24
gper = np.where(gdt > 0, 5, period(np.zeros(G, int), gh))
gcls = P.cls[gs]
ok = np.isfinite(tau2) & np.isfinite(sig2) & (grand > 0)
rel_s = np.where(ok, sig2 / np.where(grand > 0, grand, 1) ** 2, np.nan)
rel_t = np.where(ok, tau2 / np.where(grand > 0, grand, 1) ** 2, np.nan)
pool_s = np.full((8, 6), np.nan)
pool_t = np.full((8, 6), np.nan)
for c in range(8):
    for p in range(6):
        m = ok & (gcls == c) & (gper == p)
        if m.sum() >= 20:
            pool_s[c, p] = np.average(rel_s[m], weights=NG[m])
            pool_t[c, p] = np.average(rel_t[m], weights=NG[m])
print("relative sd per passage (within date) / of the day effect, pooled per class and period")
print(f"{'class':<14}" + "".join(f"{p:>16}" for p in PERIODS))
for c in range(8):
    print(f"{CLASSES[c]:<14}" + "".join(
        f"{np.sqrt(pool_s[c, p]):>8.2f}/{np.sqrt(pool_t[c, p]):<7.2f}" if np.isfinite(pool_s[c, p]) else f"{'-':>16}"
        for p in range(6)))

cell_per = gper[g]
cell_cls = gcls[g]
# Empirical versions in the metric's own form (|pred / target - 1|, target in the denominator),
# which keep the skew and the zeros of quantised passages that a normal model loses:
# - resampled sampling floor: each cell's target redrawn as n passages from its profile cell's
#   pool (all dates), predicted by the pool mean. Pure sampling noise, plus a little day-to-day
#   variation from pooling dates.
# - leave-one-date-out oracle: each cell predicted by the mean of its (stretch, day type, hour)
#   over every other date, the same week included. Not a legal predictor (it sees the held-out
#   week); it is what a profile with all the history there is scores: sampling plus day effect.
gk = g_of(P.s, P.dt, P.hour)[keep]
go = np.argsort(gk, kind="stable")
u_by_g = P.u[keep][go]
g_start = np.concatenate([[0], np.cumsum(np.bincount(gk, None, G))])[:-1].astype(np.int64)
print(f"{'':<28}{'sampling floor (resampled)':>30}{'leave-one-date-out oracle':>42}{'model sampling / +day':>26}")
for t in [2, 3, 4, 5]:
    m = (nh >= t) & (mean_d > 0) & (NG[g] > nh)
    idx = np.nonzero(m)[0]
    reps = nh[idx].astype(np.int64)
    gg = np.repeat(g[idx], reps)
    pick = g_start[gg] + (rng.random(len(gg)) * NG[gg]).astype(np.int64)
    xs = np.bincount(np.repeat(np.arange(len(idx)), reps), u_by_g[pick], len(idx)) / reps
    mu = grand[g[idx]]
    z = xs > 0
    es = np.abs(mu[z] / xs[z] - 1)
    w = nh[idx]
    loo = (SG[g[idx]] - sh[idx]) / (NG[g[idx]] - nh[idx])
    eo = np.abs(loo / mean_d[idx] - 1)
    nA_, nB_ = nAh[idx], nh[idx] - nAh[idx]
    v_ = (sAh[idx] / nA_ - (sh[idx] - sAh[idx]) / nB_) ** 2 * nA_ * nB_ / nh[idx] ** 2
    xo = np.sqrt(max((w * (loo - mean_d[idx]) ** 2).sum() - (w * v_).sum(), 0) / (w * mean_d[idx] ** 2).sum())
    mm = m & np.isfinite(pool_s[cell_cls, cell_per])
    vs = pool_s[cell_cls[mm], cell_per[mm]] / nh[mm]
    vt = pool_t[cell_cls[mm], cell_per[mm]]
    ems = np.abs(rng.normal(0, np.sqrt(vs)))
    emp = np.abs(rng.normal(0, np.sqrt(vs + vt)))
    print(f"day-hour n >= {t} ({len(idx)} cells)".ljust(28)
          + f"med {wmedian(es, w[z]):5.1%} mean {np.average(es, weights=w[z]):5.1%} (x0 {1 - z.mean():4.1%})".rjust(30)
          + f"med {wmedian(eo, w):5.1%} mean {np.average(eo, weights=w):5.1%} bias {(w * loo).sum() / (w * mean_d[idx]).sum() - 1:+5.1%} xrmse {xo:5.1%}".rjust(42)
          + f"{wmedian(ems, nh[mm]):5.1%} / {wmedian(emp, nh[mm]):5.1%} med".rjust(26))

# 4: one passage's variance, weekday PM peak, Primary / Secondary, no bus lane.
print("\n== Variance of a single passage's unflagged_s, weekday 15-19 h, Primary and Secondary, no bus lane")
sel_g = ok & (gdt == 0) & (gh >= 15) & (gh < 19) & np.isin(gcls, [2, 3]) & ~P.lane[gs] & (NG >= 60)
# Sampling noise per passage: var of (u + f - c) within each g.
gp = g_of(P.s, P.dt, P.hour)
r = (P.u + P.f - P.c)[keep]
gk = gp[keep]
nr = np.bincount(gk, None, G)
vr = np.bincount(gk, r * r, G) / np.maximum(nr, 1) - (np.bincount(gk, r, G) / np.maximum(nr, 1)) ** 2
within = MSW
samp = np.minimum(vr, within)
genuine = within - samp
total = within + tau2
for name, v in [("sampling noise (i)", samp), ("day-to-day (ii)", tau2), ("within-day bus to bus (iii)", genuine)]:
    sh_ = v[sel_g] / total[sel_g]
    print(f"{name:<30} pooled share {v[sel_g] @ NG[sel_g] / (total[sel_g] @ NG[sel_g]):6.1%}"
          f"   median over stretch-hours {wmedian(sh_, NG[sel_g]):6.1%}   median sd {wmedian(np.sqrt(v[sel_g]), NG[sel_g]):5.1f} s")
print(f"({sel_g.sum()} stretch-hours with >= 60 passages; median mean unflagged_s {wmedian(grand[sel_g], NG[sel_g]):.1f} s,"
      f" median total sd {wmedian(np.sqrt(total[sel_g]), NG[sel_g]):.1f} s)")
