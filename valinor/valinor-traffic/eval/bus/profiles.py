"""Profile predictors and held-out target cells for the temporal evaluations (y1.py, history.py,
days.py, y3.py, plant.py). Imported, not run.

A profile is built from training passages only (a boolean mask over `Passages`) and predicts
each held-out passage's time from the cell it falls in; a target cell's prediction is the mean of
its passages' predictions, so profiles of any time resolution are scored on the same targets.

Profile cells (keys are stretch-major; `S` = number of stretches):
- `base`: (stretch, day type, hour), today's pipeline; `dow`: (stretch, weekday 1-7, hour);
- `q30`, `q15`: (stretch, day type, half or quarter hour).
Every profile falls back to `base` where its own cell has no training passage, and `base`
itself must have `MIN_TRAIN` training passages for a target cell to be scored at all (the same
rows for every predictor).

Per-passage values ("estimators" of the car-relevant time):
- `u`: `unflagged_s` (baseline); `cf`: `crossing_s - flagged_s`;
- `hyb`: `crossing_s x unflagged / (unflagged + flagged)` per passage (`crossing_s` when the
  passage holds no report);
- `ratio` (cell level, not per passage): mean `crossing_s` x sum(unflagged) / sum(sampled).
"""
import numpy as np

from common import HOLIDAY

MIN_TRAIN = 10  # training passages a target's base cell needs
MIN_TARGET = 3  # held-out passages a day-hour target cell needs (see floor.txt)


class Keys:
    def __init__(self, P):
        S = P.n_stretches
        self.S = S
        self.base = P.s * 72 + P.dt * 24 + P.hour
        self.dow = P.s * 168 + (P.dow - 1) * 24 + P.hour
        self.q30 = P.s * 144 + P.dt * 48 + P.q15 // 2
        self.q15 = P.s * 288 + P.dt * 96 + P.q15
        self.size = {"base": S * 72, "dow": S * 168, "q30": S * 144, "q15": S * 288}
        self.slots = {"base": 24, "q30": 48, "q15": 96}


def sums(key, val, mask, size, w=None):
    """(sum of val, count) per key over `mask`, optionally weighted by `w`."""
    k = key[mask]
    ww = None if w is None else w[mask]
    n = np.bincount(k, ww, size)
    s = np.bincount(k, val[mask] if ww is None else val[mask] * ww, size)
    return s, n


def mean(s, n):
    with np.errstate(invalid="ignore", divide="ignore"):
        return np.where(n > 0, s / np.where(n > 0, n, 1), np.nan)


def smooth(s, n, S, slots, h):
    """Kernel-smoothed means across neighbouring slots of the same (stretch, day type): a
    triangular kernel of half-width h slots, passage-weighted, not wrapping past midnight."""
    if h == 0:
        return mean(s, n)
    s3, n3 = s.reshape(S, 3, slots), n.reshape(S, 3, slots)
    ss, nn = np.zeros_like(s3), np.zeros_like(n3)
    for j in range(-h, h + 1):
        k = h + 1 - abs(j)
        if j >= 0:
            ss[:, :, : slots - j] += k * s3[:, :, j:]
            nn[:, :, : slots - j] += k * n3[:, :, j:]
        else:
            ss[:, :, -j:] += k * s3[:, :, :j]
            nn[:, :, -j:] += k * n3[:, :, :j]
    return mean(ss.ravel(), nn.ravel())


def trimmed(key, val, mask, size, frac, winsor):
    """Per key over `mask`: the mean with the lowest and highest floor(frac n) values dropped,
    or (winsor) replaced by the nearest kept value."""
    k, v = key[mask], val[mask]
    o = np.lexsort((v, k))
    ks, vs = k[o], v[o]
    n = np.bincount(ks, None, size)
    start = np.concatenate([[0], np.cumsum(n)])[:-1]
    rank = np.arange(len(ks)) - start[ks]
    t = np.floor(frac * n).astype(np.int64)[ks]
    nk = n[ks]
    mid = (rank >= t) & (rank < nk - t)
    s = np.bincount(ks, vs * mid, size)
    c = np.bincount(ks, mid.astype(float), size)
    if winsor:
        lo = np.zeros(size)
        hi = np.zeros(size)
        lo[ks[rank == t]] = vs[rank == t]
        top = (rank == nk - 1 - t) & mid
        hi[ks[top]] = vs[top]
        tt = np.floor(frac * n)
        s = s + tt * (lo + hi)
        c = c + 2 * tt
    return mean(s, c)


class Targets:
    """Held-out target cells: (stretch, date, slot) of `slots` per day (24 = hourly), over the
    passages in `mask`, with each cell's count, mean `unflagged_s`, and an unbiased estimate of
    the variance of that mean from its split halves (random halves of the cell's passages)."""

    def __init__(self, P, mask, slots=24, min_n=MIN_TARGET):
        slot = P.hour if slots == 24 else (P.q15 // 2 if slots == 48 else P.q15)
        idx = np.nonzero(mask)[0]
        key = (P.s[idx] * 80 + P.day[idx]) * slots + slot[idx]
        # Halves are drawn at random within the cell (seeded). Alternating in time order gives
        # the same noise (floor.txt): no sign that consecutive buses are correlated.
        rnd = np.random.default_rng(11).random(len(idx))
        o = np.lexsort((rnd, key))
        uniq, start, cnt = np.unique(key[o], return_index=True, return_counts=True)
        rank = np.arange(len(o)) - np.repeat(start, cnt)
        cell_sorted = np.repeat(np.arange(len(uniq)), cnt)
        keepc = cnt >= min_n
        newid = np.full(len(uniq), -1)
        newid[keepc] = np.arange(keepc.sum())
        cell = np.empty(len(o), np.int64)
        cell[o] = newid[cell_sorted]
        inside = cell >= 0
        self.idx = idx[inside]  # passage indices of the scored cells
        self.cell = cell[inside]  # their cell
        u = P.u[self.idx]
        m = keepc.sum()
        self.n = np.bincount(self.cell, None, m)
        self.target = np.bincount(self.cell, u, m) / self.n
        a = np.empty(len(o), bool)
        a[o] = rank % 2 == 0
        a = a[inside]
        nA = np.bincount(self.cell, a.astype(float), m)
        sA = np.bincount(self.cell, u * a, m)
        nB = self.n - nA
        A, B = sA / nA, (self.target * self.n - sA) / nB
        self.v = (A - B) ** 2 * nA * nB / self.n ** 2
        k = uniq[keepc]
        self.stretch = k // (80 * slots)
        self.day = (k // slots) % 80
        self.slot = k % slots
        first = np.zeros(m, np.int64)
        first[self.cell[::-1]] = self.idx[::-1]  # any passage of the cell, for its fixed facts
        self.first = first
        self.dow = P.dow[first]
        self.hour = P.hour[first]

    def of(self, per_passage):
        """A cell's prediction: the mean over its passages of a per-passage prediction (indexed
        like `self.idx`)."""
        return np.bincount(self.cell, per_passage, len(self.n)) / self.n


def standard_masks(P, test_weeks):
    """(train, test): every non-holiday passage outside / inside `test_weeks`."""
    ok = P.day != HOLIDAY
    t = np.isin(P.week, test_weeks)
    return ok & ~t, ok & t
