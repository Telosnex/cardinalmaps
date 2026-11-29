"""Y1: temporal holdout. How well does a profile built from some weeks predict days it hasn't seen?

Designs:
- `lowo` (main): leave one calendar week (Monday to Sunday) out, 11 folds; every other week
  trains;
- `first6`: weeks 0-5 (2026-09-07 to 10-18) train, weeks 6-10 (10-19 to 11-22) test.
Holiday 2026-11-11 is in neither training nor targets (days.py looks at it).

Targets (profiles.Targets): the held-out mean `unflagged_s` per passage in a (stretch, local
date, hour) cell with >= 3 held-out passages ("day-hour"), whose base profile cell has >= 10
training passages. Finer profiles are also scored on (stretch, date, half / quarter hour)
targets with >= 2 passages. floor.txt has the noise floor of each.

Predictors, one change at a time from the baseline (profiles.py has the details):
- a `base`: day type x hour mean of `unflagged_s` (today's pipeline);
- b `dow`: weekday (Mon..Sun) x hour mean; `dow_shrunk`: shrunk toward base with weight K
  passages, (sum_dow + K base) / (n_dow + K);
- c `base_smooth`: hourly with a triangular kernel over neighbouring hours; `q30`, `q15`: half
  and quarter hour cells, raw and kernel-smoothed (`_smooth`);
- d estimators in base's cells: `est_cf` mean(crossing - flagged), `est_hyb` per passage
  crossing x unflagged / sampled, `est_ratio` mean crossing x sum unflagged / sum sampled,
  `est_trim10` 10% trimmed mean, `est_wins5` 5% winsorised mean, `est_gap45/60/90` dropping
  training passages whose max report gap exceeds 45 / 60 / 90 s, `est_crossing` plain mean
  crossing (no dwell removed; for scale).
Tuning (K, kernel widths) is nested: inside each design's training weeks, 3 inner folds of
whole weeks (round robin), choosing the value with the least passage-weighted squared error on
inner targets of the variant's own resolution. Test weeks are never seen. Chosen values are
printed per fold.

Writes y1.txt (tables), y1_rows.parquet (lowo day-hour rows: the scoring contract, see README),
and y1_rows_<design>_<res>.parquet for the other designs / resolutions.

Usage: y1.py [--designs lowo,first6] [--B 200]
"""
import argparse
import sys
import time

import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq

from common import CLASSES, EVAL, PERIODS, Passages, Tee, breakdown, compare, period
from profiles import MIN_TRAIN, Keys, Targets, mean, smooth, standard_masks, sums, trimmed

ap = argparse.ArgumentParser()
ap.add_argument("--designs", default="lowo,first6")
ap.add_argument("--B", type=int, default=200)
args = ap.parse_args()
sys.stdout = Tee(f"{EVAL}/y1.txt")
t0 = time.time()
P = Passages()
K = Keys(P)
S = K.S
samp = P.u + P.f
VAL = {
    "u": P.u,
    "cf": P.c - P.f,
    "hyb": np.where(samp > 0, P.c * P.u / np.where(samp > 0, samp, 1), P.c),
    "c": P.c,
}
SHRINK_GRID = [0, 1, 3, 10, 30, 100, 300, 1e9]
H_GRID = {"base": [0, 1, 2, 3], "q30": [0, 1, 2, 3, 4, 6], "q15": [0, 1, 2, 4, 6, 8, 12]}
RES = {24: "hour", 48: "30min", 96: "15min"}


class Profiles:
    """Every predictor's tables, from one training mask."""

    def __init__(self, train):
        self.Sb, self.Nb = sums(K.base, P.u, train, K.size["base"])
        self.mb = mean(self.Sb, self.Nb)
        self.Sd, self.Nd = sums(K.dow, P.u, train, K.size["dow"])
        self.fine = {r: sums(getattr(K, r), P.u, train, K.size[r]) for r in ("q30", "q15")}
        self.train = train

    def base(self, idx):
        return self.mb[K.base[idx]]

    def dow(self, idx, k):
        kd, kb = K.dow[idx], K.base[idx]
        if k >= 1e9:
            return self.mb[kb]
        n = self.Nd[kd]
        with np.errstate(invalid="ignore", divide="ignore"):
            p = (self.Sd[kd] + k * self.mb[kb]) / (n + k)
        return np.where(n + k > 0, p, self.mb[kb])

    def smoothed(self, res, h):
        if res == "base":
            return smooth(self.Sb, self.Nb, S, 24, h)
        s, n = self.fine[res]
        return smooth(s, n, S, K.slots[res], h)

    def at(self, table, res, idx):
        p = table[getattr(K, res)[idx]]
        return np.where(np.isfinite(p), p, self.mb[K.base[idx]])

    def estimators(self, idx):
        tr, kb = self.train, K.base[idx]
        out = {}
        for name in ("cf", "hyb", "c"):
            s, _ = sums(K.base, VAL[name], tr, K.size["base"])
            out["est_" + ("crossing" if name == "c" else name)] = mean(s, self.Nb)[kb]
        sc, _ = sums(K.base, P.c, tr, K.size["base"])
        ss, _ = sums(K.base, samp, tr, K.size["base"])
        with np.errstate(invalid="ignore", divide="ignore"):
            ratio = np.where(ss > 0, sc / self.Nb * self.Sb / ss, sc / self.Nb)
        out["est_ratio"] = ratio[kb]
        out["est_trim10"] = trimmed(K.base, P.u, tr, K.size["base"], 0.10, False)[kb]
        out["est_wins5"] = trimmed(K.base, P.u, tr, K.size["base"], 0.05, True)[kb]
        for g in (45, 60, 90):
            s, n = sums(K.base, P.u, tr & (P.gap <= g), K.size["base"])
            m = mean(s, n)[kb]
            out[f"est_gap{g}"] = np.where(np.isfinite(m), m, self.mb[kb])
        return out


def eligible(T, prof):
    return prof.Nb[K.base[T.first]] >= MIN_TRAIN


def tune(train_weeks):
    """Nested tuning inside `train_weeks`: 3 inner folds of whole weeks."""
    weeks = sorted(train_weeks)
    groups = [weeks[i::3] for i in range(3)]
    err = {"shrink": np.zeros(len(SHRINK_GRID))}
    for r in H_GRID:
        err[r] = np.zeros(len(H_GRID[r]))
    for g in groups:
        tr, te = standard_masks(P, g)
        tr &= np.isin(P.week, weeks)
        prof = Profiles(tr)
        for slots, keys in ((24, ["shrink", "base"]), (48, ["q30"]), (96, ["q15"])):
            T = Targets(P, te, slots, 3 if slots == 24 else 2)
            ok = eligible(T, prof)
            w = T.n * ok
            for key in keys:
                if key == "shrink":
                    for i, k in enumerate(SHRINK_GRID):
                        p = T.of(prof.dow(T.idx, k))
                        err[key][i] += np.nansum(w * (p - T.target) ** 2)
                else:
                    for i, h in enumerate(H_GRID[key]):
                        p = T.of(prof.at(prof.smoothed(key, h), key, T.idx))
                        err[key][i] += np.nansum(w * (p - T.target) ** 2)
    best = {"shrink": SHRINK_GRID[int(np.argmin(err["shrink"]))]}
    for r in H_GRID:
        best[r] = H_GRID[r][int(np.argmin(err[r]))]
    return best


def run(train_weeks, test_weeks, label):
    best = tune(train_weeks)
    tr, te = standard_masks(P, test_weeks)
    tr &= np.isin(P.week, train_weeks)
    prof = Profiles(tr)
    rows = {}
    for slots in (24, 48, 96):
        T = Targets(P, te, slots, 3 if slots == 24 else 2)
        ok = eligible(T, prof)
        preds = {"base": prof.base(T.idx)}
        if slots == 24:
            preds["dow"] = prof.dow(T.idx, 0)
            preds["dow_shrunk"] = prof.dow(T.idx, best["shrink"])
        preds["base_smooth"] = prof.at(prof.smoothed("base", best["base"]), "base", T.idx)
        for r in ("q30", "q15"):
            preds[r] = prof.at(prof.smoothed(r, 0), r, T.idx)
            preds[r + "_smooth"] = prof.at(prof.smoothed(r, best[r]), r, T.idx)
        if slots == 24:
            preds.update(prof.estimators(T.idx))
        cell = {k: T.of(v)[ok] for k, v in preds.items()}
        rows[slots] = dict(
            fold=np.full(ok.sum(), test_weeks[0] if len(test_weeks) == 1 else -1),
            stretch_id=T.stretch[ok], day=T.day[ok], slot=T.slot[ok], dow=T.dow[ok], hour=T.hour[ok],
            n=T.n[ok], target_s=T.target[ok], var_s2=T.v[ok], **{"pred_" + k: v for k, v in cell.items()})
    print(f"  {label}: tuned {best}; {len(rows[24]['n'])} day-hour cells ({time.time() - t0:.0f} s)", flush=True)
    return rows, best


def cat(parts):
    return {k: np.concatenate([p[k] for p in parts]) for k in parts[0]}


def report(R, title, clusters, B):
    preds = {k[5:]: R[k] for k in R if k.startswith("pred_")}
    w, t, v = R["n"].astype(float), R["target_s"], R["var_s2"]
    print(f"\n### {title}: {len(w)} cells, {int(w.sum())} passages")
    compare(preds, t, w, clusters, "base", v=v, B=B)
    cls = P.cls[R["stretch_id"]]
    lane = P.lane[R["stretch_id"]]
    per = period(R["dow"], R["hour"])
    print("\nby road class (med / mape / bias / xrmse, %)")
    breakdown(preds, t, w, cls, CLASSES, "class", v=v)
    print("\nby period")
    breakdown(preds, t, w, per, PERIODS, "period", v=v)
    print("\nbus lane")
    breakdown(preds, t, w, lane.astype(int), ["no bus lane", "bus lane"], "lane", v=v)
    nl = ~lane
    print("\nwithout bus-lane stretches")
    compare({k: p[nl] for k, p in preds.items()}, t[nl], w[nl], {k: c[nl] for k, c in clusters.items()}, "base", v=v[nl], B=B)


def save(R, path):
    pq.write_table(pa.table({k: v for k, v in R.items()}), path)


for design in args.designs.split(","):
    print(f"\n######## design {design}")
    if design == "lowo":
        parts, tuned = [], []
        for k in range(11):
            r, b = run([w for w in range(11) if w != k], [k], f"week {k}")
            parts.append(r)
            tuned.append(b)
        res = {s: cat([p[s] for p in parts]) for s in (24, 48, 96)}
    else:
        r, b = run(list(range(6)), list(range(6, 11)), "first6")
        res = r
        for s in res:
            res[s]["fold"] = (res[s]["day"] // 7).astype(np.int64)  # bootstrap over test weeks
    for slots in (24, 48, 96):
        R = res[slots]
        clusters = {"week": R["fold"] if design == "lowo" else R["day"] // 7, "stretch": R["stretch_id"]}
        report(R, f"{design}, {RES[slots]} targets", clusters, args.B)
        name = "y1_rows.parquet" if (design == "lowo" and slots == 24) else f"y1_rows_{design}_{RES[slots]}.parquet"
        save(R, f"{EVAL}/{name}")
print(f"\ndone in {time.time() - t0:.0f} s")
