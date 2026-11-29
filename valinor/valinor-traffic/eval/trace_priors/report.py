"""Summarise `learn.py`'s draws: learning curves (question 1), the pooling constants
(question 2), and for districts, when their own values beat the tile's (question 3).

Every error is a noise-corrected relative RMS over the scored hours of week (the held-out
truth's own sampling variance subtracted, so 0 is a perfect predictor), averaged first over
the draws of a unit (area and class) and fold, then over units with equal weight. Intervals
are 95% Poisson bootstrap over units (area and class, both folds together), paired, so an
interval on a difference is that of the difference.

The constants are chosen out of fold: fold 0's draws pick the constants scored on fold 1 and
the other way round, by the lowest mean regret over N (the error at N over the best constant's
error at that N, averaged over N), on `all` draws and all hours. The pick on both folds
together is reported as the recommendation.

Units are the same at every N of a table: those with draws at every N up to 1000 sessions
(random) or 500 (PM-only); larger N are left out.

Writes `<OUT>/kcm/report_<tag>.txt`.

Usage: report.py <tag: tile | cell | tile_a0.5 | ...>
"""
import sys

import numpy as np

from common import OUT, Tee

level = sys.argv[1]
say = Tee(f"{OUT}/kcm/report_{level}.txt")
z = dict(np.load(f"{OUT}/kcm/learn_{level}.npz"))
# Keep the units with draws at every N up to the cap of their mode, and those N only.
CAP = {False: 1000, True: 500}
_u = z["area"].astype(np.int64) * 10 + z["cls"]
keep = np.zeros(len(_u), bool)
for _m, cap in CAP.items():
    sel = (z["mode"].astype(bool) == _m) & (z["N"] <= cap)
    ns = np.unique(z["N"][sel])
    common = set(_u[sel])
    for n in ns:
        common &= set(_u[sel & (z["N"] == n)])
    keep |= sel & np.isin(_u, list(common))
for k in list(z):
    if k not in ("KL", "KD", "KH"):
        z[k] = z[k][keep]
KL, KD, KH = z["KL"], z["KD"], z["KH"]
NKL, NKD, NKH = len(KL), len(KD), len(KH)
N, mode, fold = z["N"], z["mode"].astype(bool), z["fold"]
unit = z["area"].astype(np.int64) * 10 + z["cls"]
hn, hd = z["nodata_h"].astype(float), z["data_h"].astype(float)
nn, nd = z["noise_nodata"], z["noise_data"]
km = z["km"]


def xmse(e, which):
    """Per draw noise-corrected mean squared relative error; e [..., 2] sums (nodata, data)."""
    if which == "nodata":
        return (e[..., 0] - nn.reshape((-1,) + (1,) * (e.ndim - 2))) / np.maximum(hn, 1).reshape((-1,) + (1,) * (e.ndim - 2))
    if which == "data":
        return (e[..., 1] - nd.reshape((-1,) + (1,) * (e.ndim - 2))) / np.maximum(hd, 1).reshape((-1,) + (1,) * (e.ndim - 2))
    tot = (e[..., 0] + e[..., 1] - (nn + nd).reshape((-1,) + (1,) * (e.ndim - 2)))
    return tot / np.maximum(hn + hd, 1).reshape((-1,) + (1,) * (e.ndim - 2))


e_model = z["e_model"].reshape(len(N), NKL, NKD, NKH, 2)  # draws, kL, kD, kh, (nodata, data)
e_prior, e_naive = z["e_prior"], z["e_naive"]
units = np.unique(unit)
uix = np.searchsorted(units, unit)


def per_unit(v, sel):
    """Mean over draws per unit of v [draws, ...] on the selected draws -> [units, ...], mask."""
    s = np.zeros((len(units),) + v.shape[1:])
    c = np.zeros(len(units))
    np.add.at(s, uix[sel], v[sel])
    np.add.at(c, uix[sel], 1)
    have = c > 0
    return s[have] / c[have].reshape((-1,) + (1,) * (v.ndim - 1)), have


def rms(x):
    return np.sqrt(np.maximum(x, 0))


def boot(v, draws=1000, seed=0):
    """95% interval of the unit mean of v [units]."""
    rng = np.random.default_rng(seed)
    w = rng.poisson(1.0, (draws, len(v)))
    mm = (w * v).sum(1) / np.maximum(w.sum(1), 1)
    return np.percentile(mm, [2.5, 97.5])


NS = np.unique(N)


def pick(sel_fold):
    """Constants with the lowest mean regret over N on the `all` draws of the given folds."""
    regrets = []
    for n in NS:
        sel = (N == n) & ~mode & sel_fold
        if sel.sum() == 0:
            continue
        v, _ = per_unit(xmse(e_model[:, :, :, :, :], "all"), sel)  # [units, kL, kD, kh]
        mse = v.mean(0)
        regrets.append(rms(mse) / max(rms(mse).min(), 1e-4))
    reg = np.mean(regrets, 0)
    i = np.unravel_index(np.nanargmin(reg), reg.shape)
    return i, reg


say(f"{level}: {len(units)} units (area x class), {len(N)} draw-units; N = {NS.tolist()}")
say("Errors are noise-corrected relative RMS over hours of week (0 = perfect).")

# Question 2: constants
best_all, reg_all = pick(np.ones(len(N), bool))
best = {0: pick(fold == 1)[0], 1: pick(fold == 0)[0]}
fmt = lambda i: f"kL {KL[i[0]]:g} km, kD {KD[i[1]]:g} peak-km, kh {KH[i[2]]:g} km"
say(f"\nConstants picked on both folds: {fmt(best_all)} (mean regret {reg_all[best_all]:.3f})")
for f in (0, 1):
    say(f"  picked on fold {1 - f} for scoring fold {f}: {fmt(best[f])}")
say("Regret (mean over N of error / best error at that N) around the pick:")
i0, j0, h0 = best_all
say("  kD ->      " + " ".join(f"{x:>7g}" for x in KD))
for i in range(NKL):
    say(f"  kL {KL[i]:>6g}  " + " ".join(f"{reg_all[i, j, h0]:7.3f}" for j in range(NKD)))
say("  kh -> " + "  ".join(f"{KH[h]:g}: {reg_all[i0, j0, h]:.3f}" for h in range(NKH)))

# Out-of-fold model error per draw
oof = np.zeros((len(N), 2))
for f in (0, 1):
    i, j, h = best[f]
    oof[fold == f] = e_model[fold == f, i, j, h]
e_best_all = e_model[:, best_all[0], best_all[1], best_all[2]]


def curve(sel_mode, title, by="N"):
    say(f"\n{title}")
    say(f"  {'N' if by == 'N' else 'km':>6} {'units':>5} {'km med':>8} | {'prior':>6} {'naive':>6} {'model':>6} | "
        f"no-data hours: {'prior':>6} {'naive':>6} {'model':>6} | data hours: {'naive':>6} {'model':>6} | "
        f"model - prior [95%]       | model - naive [95%]")
    if by == "N":
        groups = [(n, (N == n)) for n in NS]
    else:
        edges = np.array([0, 1, 3, 10, 30, 100, 300, 1000, 3000, 10000, 1e9])
        b = np.digitize(km, edges) - 1
        groups = [(f"<{edges[k + 1]:g}", b == k) for k in range(len(edges) - 1)]
    for g, selg in groups:
        sel = selg & (mode == sel_mode)
        if sel.sum() < 10:
            continue
        r = {}
        for name, e in (("prior", e_prior), ("naive", e_naive), ("model", oof)):
            for w in ("all", "nodata", "data"):
                v, have = per_unit(xmse(e, w), sel)
                r[name, w] = v
        kmed = np.median(km[sel])
        dmp = r["model", "all"] - r["prior", "all"]
        dmn = r["model", "all"] - r["naive", "all"]
        # differences of RMS: bootstrap the unit means of mse and convert
        def ci_rms_diff(a, b):
            rng = np.random.default_rng(1)
            w = rng.poisson(1.0, (1000, len(a)))
            ma = (w * a).sum(1) / np.maximum(w.sum(1), 1)
            mb = (w * b).sum(1) / np.maximum(w.sum(1), 1)
            dd = rms(ma) - rms(mb)
            return np.percentile(dd, [2.5, 97.5])
        c1 = ci_rms_diff(r["model", "all"], r["prior", "all"])
        c2 = ci_rms_diff(r["model", "all"], r["naive", "all"])
        m = lambda k: rms(r[k].mean())
        say(f"  {g:>6} {len(r['model', 'all']):>5} {kmed:>8.1f} | {m(('prior', 'all')):6.4f} {m(('naive', 'all')):6.4f} "
            f"{m(('model', 'all')):6.4f} | {'':>15}{m(('prior', 'nodata')):6.4f} {m(('naive', 'nodata')):6.4f} "
            f"{m(('model', 'nodata')):6.4f} | {'':>12}{m(('naive', 'data')):6.4f} {m(('model', 'data')):6.4f} | "
            f"{m(('model', 'all')) - m(('prior', 'all')):+.4f} [{c1[0]:+.4f}, {c1[1]:+.4f}] | "
            f"{m(('model', 'all')) - m(('naive', 'all')):+.4f} [{c2[0]:+.4f}, {c2[1]:+.4f}]")


curve(False, "Question 1, random sessions, by sessions drawn (model at out-of-fold constants):")
curve(False, "Question 1, random sessions, by kilometres of the class drawn:", by="km")
curve(True, "Question 1, PM-only sessions (every row on weekday 16:00-17:59), by sessions drawn:")

# Separate hour bins: which hours does the PM-only case hurt or help? Not stored per hour; the
# no-data column above is every hour outside the drawn PM hours.

# Parameters against the area's own full-data values
say("\nParameters at the picked constants: RMS of log level error and of depth error against the")
say("area's own values on all its training-week data (not noise-corrected; the own values are exact")
say("only for large areas):")
for sm in (False, True):
    say(f"  {'PM-only' if sm else 'random'}:")
    for n in NS:
        sel = (N == n) & (mode == sm)
        if sel.sum() < 10:
            continue
        pl, _ = per_unit(z["par_L"].reshape(len(N), NKL, NKD)[:, best_all[0], best_all[1]][:, None], sel)
        pd_, _ = per_unit(z["par_D"].reshape(len(N), NKL, NKD)[:, best_all[0], best_all[1]][:, None], sel)
        say(f"    N {n:>5}: level {rms(np.nanmean(pl)):.4f}  depth {rms(np.nanmean(pd_)):.4f}")

# Best constants per N, for the record
say("\nBest constants at each N (random draws, both folds), and the picked constants' excess error:")
for n in NS:
    sel = (N == n) & ~mode
    if sel.sum() < 10:
        continue
    v, _ = per_unit(xmse(e_model, "all"), sel)
    mse = v.mean(0)
    i = np.unravel_index(np.argmin(mse), mse.shape)
    say(f"  N {n:>5}: best {fmt(i)}: {rms(mse[i]):.4f}; picked {rms(mse[best_all]):.4f}; "
        f"kL x3 {rms(mse[min(best_all[0] + 1, NKL - 1), best_all[1], best_all[2]]):.4f} "
        f"kL /3 {rms(mse[max(best_all[0] - 1, 0), best_all[1], best_all[2]]):.4f} "
        f"kD x3 {rms(mse[best_all[0], min(best_all[1] + 1, NKD - 1), best_all[2]]):.4f} "
        f"kD /3 {rms(mse[best_all[0], max(best_all[1] - 1, 0), best_all[2]]):.4f}")
