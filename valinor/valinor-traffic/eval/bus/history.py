"""Y1 (e): history length and recency. How many weeks of buses does a profile need?

Forward chaining, so a profile only ever sees the past: each of the test weeks 8, 9, and 10
(2026-11-02 to 11-22, holiday left out) is predicted from the k weeks just before it, for
k = 1, 2, 4, 6, 8, and from all earlier weeks ("all", 8 to 10 weeks).
- `base`: day type x hour mean `unflagged_s`;
- `base_smooth`: the same with a +-1 hour triangular kernel (y1.py's tuned width, fixed here);
- `recency`: all earlier weeks, weighted 0.5 ** (age / h) (age 0 = the week just before),
  h in {1, 2, 4, 8} chosen per test week by predicting its preceding week from the weeks
  before that (training data only); each fixed h is printed too, for information.
Targets as y1.py (day-hour, >= 3 held-out passages). Rows: cells whose base cell has >= 3
passages in the single preceding week, so every k scores the same rows (the coverage line shows
how many target cells each k could score with y1.py's >= 10 rule). Intervals: bootstrap over
stretches (three test weeks are too few to resample).

Writes history.txt. Usage: history.py [--B 200]
"""
import argparse
import sys

import numpy as np

from common import EVAL, HOLIDAY, Passages, Tee, compare, score
from profiles import Keys, Targets, mean, smooth, sums

ap = argparse.ArgumentParser()
ap.add_argument("--B", type=int, default=200)
args = ap.parse_args()
sys.stdout = Tee(f"{EVAL}/history.txt")
P = Passages()
K = Keys(P)
ok = P.day != HOLIDAY
KS = [1, 2, 4, 6, 8]
HS = [1, 2, 4, 8]


def profile(weeks, weights=None):
    m = ok & np.isin(P.week, weeks)
    w = None if weights is None else weights[P.week]
    s, n = sums(K.base, P.u, m, K.size["base"], w)
    c = np.bincount(K.base[m], None, K.size["base"])  # unweighted passage counts
    return s, n, c


def predict(s, n, idx, smooth_h=0):
    return (smooth(s, n, K.S, 24, smooth_h) if smooth_h else mean(s, n))[K.base[idx]]


def rec_weights(T, h):
    age = T - 1 - np.arange(11)
    return np.where(age >= 0, 0.5 ** (np.maximum(age, 0) / h), 0.0)


rows = {k: [] for k in ["target", "n", "v", "stretch"]}
preds = {}
cover = {}
for T in (8, 9, 10):
    te = ok & (P.week == T)
    tg = Targets(P, te)
    kb = K.base[tg.first]
    s1, n1, c1 = profile([T - 1])
    elig = c1[kb] >= 3
    # Recency width, tuned on training weeks only: predict week T-1 from weeks < T-1.
    inner = Targets(P, ok & (P.week == T - 1))
    best, best_err = None, np.inf
    for h in HS:
        s, n, c = profile(list(range(T - 1)), rec_weights(T - 1, h))
        _, _, c1i = profile([T - 2])
        m = c1i[K.base[inner.first]] >= 3
        p = inner.of(predict(s, n, inner.idx))
        e = np.nansum((inner.n * (p - inner.target) ** 2)[m])
        if e < best_err:
            best, best_err = h, e
    print(f"test week {T}: recency half-life tuned to {best} weeks; {elig.sum()} of {len(kb)} target cells scored")
    cand = {}
    for k in KS + ["all"]:
        weeks = list(range(T)) if k == "all" else list(range(max(0, T - k), T))
        s, n, c = profile(weeks)
        cover.setdefault(k, []).append(((c[kb] >= 10).sum(), len(kb)))
        cand[f"base_{k}w"] = tg.of(predict(s, n, tg.idx))
        cand[f"base_smooth_{k}w"] = tg.of(predict(s, n, tg.idx, 1))
    for h in HS:
        s, n, c = profile(list(range(T)), rec_weights(T, h))
        cand[f"recency_h{h}"] = tg.of(predict(s, n, tg.idx))
        if h == best:
            cand["recency_tuned"] = cand[f"recency_h{h}"]
    for name, p in cand.items():
        preds.setdefault(name, []).append(p[elig])
    rows["target"].append(tg.target[elig]); rows["n"].append(tg.n[elig].astype(float))
    rows["v"].append(tg.v[elig]); rows["stretch"].append(tg.stretch[elig])

R = {k: np.concatenate(v) for k, v in rows.items()}
Pr = {k: np.concatenate(v) for k, v in preds.items()}
bad = {k: np.isnan(p).sum() for k, p in Pr.items()}
assert not any(bad.values()), bad
print("\ncoverage: share of test target cells whose base cell has >= 10 training passages")
for k, v in cover.items():
    a = np.array(v)
    print(f"  {str(k) + ' weeks':<10} {a[:, 0].sum() / a[:, 1].sum():.1%}")
order = [f"base_{k}w" for k in KS + ["all"]] + [f"base_smooth_{k}w" for k in KS + ["all"]] + \
        [f"recency_h{h}" for h in HS] + ["recency_tuned"]
print(f"\n{len(R['n'])} cells, {int(R['n'].sum())} passages; deltas against base_all (stretch bootstrap)")
compare({k: Pr[k] for k in order}, R["target"], R["n"], {"stretch": R["stretch"]}, "base_allw", v=R["v"], B=args.B)
