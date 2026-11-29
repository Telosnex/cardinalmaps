"""Planted-effect checks of the Y1 pipeline (profiles.py's targets, tables, and scoring).

1. Scale the training times of a known subset of stretches (stretch_id % 7 == 0) by 1.2, in two
   leave-one-week-out folds (weeks 3 and 7). Each stretch's profile cells come only from its own
   passages, so on that subset the base and dow_shrunk predictions must be exactly 1.2 x the
   unplanted ones and the bias must move from b to 1.2 (1 + b) - 1; elsewhere nothing may change.
2. Plant a real effect a better profile should find: Fridays 15-19 h are made 15% slower
   (train and test alike) on stretch_id % 5 == 0. The day type profile mixes Fridays with the
   other weekdays, so on those cells it should be biased low by about 1 - (1 + 0.15 share) /
   1.15 (share = Fridays' share of weekday passages, about 0.2: -10%); per weekday profiles
   should recover most of it (dow_shrunk at y1.py's tuned K = 100 partly, by n / (n + K)).
   The checks: the bias and xrmse deltas of dow / dow_shrunk against base on those cells,
   planted against unplanted, in folds weeks 4 and 8.

Writes plant.txt. Usage: plant.py
"""
import sys

import numpy as np

from common import EVAL, Passages, Tee, score
from profiles import MIN_TRAIN, Keys, Targets, mean, standard_masks, sums

sys.stdout = Tee(f"{EVAL}/plant.txt")
P = Passages()
K = Keys(P)
U0 = P.u.copy()
KSHR = 100


def predictors(u, train, T):
    sb, nb = sums(K.base, u, train, K.size["base"])
    sd, nd = sums(K.dow, u, train, K.size["dow"])
    mb = mean(sb, nb)
    kb, kd = K.base[T.idx], K.dow[T.idx]
    dow = np.where(nd[kd] > 0, sd[kd] / np.maximum(nd[kd], 1), mb[kb])
    shr = (sd[kd] + KSHR * mb[kb]) / (nd[kd] + KSHR)
    ok = nb[K.base[T.first]] >= MIN_TRAIN
    return {"base": T.of(mb[kb]), "dow": T.of(dow), "dow_shrunk": T.of(shr)}, ok


print("== 1. training times x 1.2 on stretch_id % 7 == 0")
for wk in (3, 7):
    train, test = standard_masks(P, [wk])
    T = Targets(P, test)
    before, ok = predictors(U0, train, T)
    u1 = np.where(train & (P.s % 7 == 0), U0 * 1.2, U0)
    after, ok1 = predictors(u1, train, T)
    assert (ok == ok1).all()
    q = (T.stretch % 7 == 0) & ok
    r = ~(T.stretch % 7 == 0) & ok
    for k in before:
        nz = before[k][q] > 0  # a cell whose training passages all hold no report predicts 0
        ratio = after[k][q][nz] / before[k][q][nz]
        zero_ok = (after[k][q][~nz] == 0).all()
        b0 = score(before[k][q], T.target[q], T.n[q])[2]
        b1 = score(after[k][q], T.target[q], T.n[q])[2]
        same = np.array_equal(after[k][r], before[k][r])
        print(f"week {wk} {k:<11} subset: pred ratio min {ratio.min():.6f} max {ratio.max():.6f}; bias {b0:+.2%} -> {b1:+.2%}"
              f" (expected {1.2 * (1 + b0) - 1:+.2%}); med {score(before[k][q], T.target[q], T.n[q])[0]:.1%} ->"
              f" {score(after[k][q], T.target[q], T.n[q])[0]:.1%}; rest unchanged: {same}; zero cells stay 0: {zero_ok} ({(~nz).sum()})")
        assert abs(ratio - 1.2).max() < 1e-9 and zero_ok and same and abs(b1 - (1.2 * (1 + b0) - 1)) < 1e-9

print("\n== 2. Fridays 15-19 h x 1.15 on stretch_id % 5 == 0, train and test")
plant = (P.s % 5 == 0) & (P.dow == 5) & (P.hour >= 15) & (P.hour < 19)
for wk in (4, 8):
    train, test = standard_masks(P, [wk])
    for label, u in (("unplanted", U0), ("planted", np.where(plant, U0 * 1.15, U0))):
        P.u = u
        T = Targets(P, test)
        pr, ok = predictors(u, train, T)
        q = ok & (T.stretch % 5 == 0) & (T.dow == 5) & (T.hour >= 15) & (T.hour < 19)
        sc = {k: score(p[q], T.target[q], T.n[q], T.v[q]) for k, p in pr.items()}
        print(f"week {wk} {label:<10} {q.sum()} cells: " + "; ".join(
            f"{k} bias {s[2]:+.1%} xrmse {s[4]:.1%} med {s[0]:.1%}" for k, s in sc.items()))
P.u = U0
