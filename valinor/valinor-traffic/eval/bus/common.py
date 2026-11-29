"""Shared pieces of the bus evaluations: loading `prep.py`'s tables, time cells, metrics, and the
cluster bootstrap. Imported by the other scripts; not run on its own.

Metrics, on target cells (a held-out mean `unflagged_s` per passage, `target`) with a
prediction (`pred`), each cell weighted by its held-out passage count `n`:
- `med`: passage-weighted median of |pred / target - 1| (cells with target > 0);
- `mape`: passage-weighted mean of |pred / target - 1| (cells with target > 0);
- `bias`: sum(n pred) / sum(n target) - 1, the total time predicted against the total observed;
- `rmse`: sqrt(sum(n (pred - target)^2) / sum(n target^2)), a relative RMS error;
- `xrmse`: the same with the target's own sampling variance taken out,
  sqrt(sum(n ((pred - target)^2 - v)) / sum(n target^2)), where v is an unbiased estimate of
  var(target) from the cell's split halves. Its square is unbiased for the squared error
  against the cell's true mean, so it does not reward shrinking toward zero the way the
  percentage errors do when targets are noisy (a noisy target in the denominator makes a low
  prediction score better than the true mean).
"""
import os
import sys

import numpy as np
import pyarrow.parquet as pq

EVAL = os.environ.get("EVAL_BUS", "/mnt/maps/cardinal/gtfsrt-traffic/kcm/eval-bus")
DAY0 = np.datetime64("2026-09-07")  # a Monday: week = day // 7
HOLIDAY = 65  # 2026-11-11, Veterans Day
N_WEEKS = 11
CLASSES = ["Motorway", "Trunk", "Primary", "Secondary", "Tertiary", "Unclassified", "Residential", "ServiceOther"]
PERIODS = ["night", "am_peak", "midday", "pm_peak", "evening", "weekend"]
DAY_TYPES = ["weekday", "saturday", "sunday"]
METRICS = ["med", "mape", "bias", "rmse", "xrmse"]


def date_of(day):
    return str(DAY0 + np.timedelta64(int(day), "D"))


def hour_slot(hour):
    """priors_cv.py's slots: night 22-6, AM peak 6-10, midday 10-15, PM peak 15-19, evening 19-22."""
    hour = np.asarray(hour)
    return np.select([(hour < 6) | (hour >= 22), hour < 10, hour < 15, hour < 19], [0, 1, 2, 3], 4)


def period(dow, hour):
    """0..5 as PERIODS: the weekday slot, or 5 for Saturday and Sunday at any hour."""
    return np.where(np.asarray(dow) >= 6, 5, hour_slot(hour)).astype(np.int8)


def day_type(dow):
    dow = np.asarray(dow)
    return np.where(dow == 6, 1, np.where(dow == 7, 2, 0)).astype(np.int16)


class Passages:
    """`passages.parquet` as numpy columns, plus the stretch facts by `stretch_id`."""

    def __init__(self, path=None):
        t = pq.read_table(path or f"{EVAL}/passages.parquet")
        col = lambda n, dt: t.column(n).to_numpy().astype(dt, copy=False)
        self.n = t.num_rows
        self.s = col("stretch_id", np.int64)
        self.run = col("run", np.int32)
        self.trip = col("trip", np.int32)
        self.day = col("day", np.int16)
        self.dow = col("dow", np.int16)
        self.hour = col("hour", np.int16)
        self.q15 = col("q15", np.int16)
        self.c = col("crossing_s", np.float64)
        self.u = col("unflagged_s", np.float64)
        self.f = col("flagged_s", np.float64)
        self.reports = col("reports", np.int16)
        self.gap = col("max_report_gap_s", np.int16)
        del t
        self.week = self.day // 7
        self.dt = day_type(self.dow)
        st = pq.read_table(f"{EVAL}/stretches.parquet")
        sid = st.column("stretch_id").to_numpy()
        self.n_stretches = int(sid.max()) + 1
        assert (sid == np.arange(self.n_stretches)).all()
        self.cls = st.column("class_code").to_numpy().astype(np.int64)
        self.lane = st.column("bus_lane").to_numpy(zero_copy_only=False).astype(bool)
        self.length = st.column("length_m").to_numpy()
        self.shape = np.array(st.column("shape_id").to_pylist())


def wmedian(x, w):
    o = np.argsort(x, kind="stable")
    cw = np.cumsum(w[o])
    return x[o][min(np.searchsorted(cw, cw[-1] / 2), len(x) - 1)]


def score(pred, target, w, v=None):
    """(med, mape, bias, rmse, xrmse) as in the module docs; xrmse is NaN without `v`."""
    pos = target > 0
    e = np.abs(pred[pos] / target[pos] - 1)
    wp = w[pos]
    d2 = (w * (pred - target) ** 2).sum()
    t2 = (w * target ** 2).sum()
    x = np.nan if v is None else np.sqrt(max(d2 - (w * v).sum(), 0) / t2)
    return (wmedian(e, wp), (wp * e).sum() / wp.sum(), (w * pred).sum() / (w * target).sum() - 1,
            np.sqrt(d2 / t2), x)


class Bootstrap:
    """Poisson bootstrap over clusters (weeks, stretches, ...): each replicate multiplies every
    row's weight by its cluster's Poisson(1) draw. Paired: every predictor scored with the same
    object shares the draws, so a delta's interval is the interval of the delta."""

    def __init__(self, cluster, B=200, seed=1):
        _, inv = np.unique(cluster, return_inverse=True)
        rng = np.random.default_rng(seed)
        self.draws = rng.poisson(1.0, size=(B, inv.max() + 1)).astype(np.float64)
        self.inv = inv

    def metrics(self, pred, target, w, v=None):
        """(B, 5) array of score() per replicate."""
        pos = target > 0
        e = np.where(pos, np.abs(pred / np.where(pos, target, 1) - 1), 0)
        o = np.argsort(np.where(pos, e, np.inf), kind="stable")
        eo, invo = e[o], self.inv[o]
        wpo = (w * pos)[o]
        npos = pos.sum()
        cl = self.inv
        # Per-cluster sums for the additive metrics.
        k = len(self.draws[0])
        sp = np.bincount(cl, w * pred, k)
        stt = np.bincount(cl, w * target, k)
        sd2 = np.bincount(cl, w * (pred - target) ** 2, k)
        st2 = np.bincount(cl, w * target ** 2, k)
        sv = np.bincount(cl, w * (v if v is not None else 0 * w), k)
        swe = np.bincount(cl, w * pos * e, k)
        swp = np.bincount(cl, w * pos, k)
        out = np.empty((len(self.draws), 5))
        for b, d in enumerate(self.draws):
            cw = np.cumsum(wpo[:npos] * d[invo[:npos]])
            out[b, 0] = eo[min(np.searchsorted(cw, cw[-1] / 2), npos - 1)]
        D = self.draws
        out[:, 1] = (D @ swe) / (D @ swp)
        out[:, 2] = (D @ sp) / (D @ stt) - 1
        out[:, 3] = np.sqrt((D @ sd2) / (D @ st2))
        out[:, 4] = np.sqrt(np.maximum((D @ sd2) - (D @ sv), 0) / (D @ st2)) if v is not None else np.nan
        return out


def fmt_pct(x, signed=False):
    return ("%+.1f%%" if signed else "%.1f%%") % (100 * x)


def compare(preds, target, w, clusters, ref, v=None, B=200, title=None, out=None, which=(0, 1, 2, 4)):
    """Prints each predictor's metrics, and its paired delta against `ref` with a 95% interval
    under each cluster bootstrap in `clusters` ({name: cluster array}), in percentage points.
    Returns {predictor: point metrics} and {cluster: {predictor: (B, 5) replicates}}."""
    out = out or sys.stdout
    names = list(preds)
    point = {k: score(preds[k], target, w, v) for k in names}
    boots = {}
    for cname, cl in clusters.items():
        bs = Bootstrap(cl, B=B)
        boots[cname] = {k: bs.metrics(preds[k], target, w, v) for k in names}
    if title:
        print(title, file=out)
    head = f"{'predictor':<26}" + "".join(f"{METRICS[j]:>8}" for j in which)
    for cname in clusters:
        head += "  |" + "".join(f"{'d_' + METRICS[j] + ' [' + cname + ']':>22}" for j in which)
    print(head, file=out)
    for k in names:
        m = point[k]
        line = f"{k:<26}" + "".join(f"{fmt_pct(m[j], j == 2):>8}" for j in which)
        for cname in clusters:
            d = boots[cname][k] - boots[cname][ref]
            lo, hi = np.nanpercentile(d, [2.5, 97.5], axis=0)
            line += "  |"
            for j in which:
                pd = m[j] - point[ref][j]
                line += f"{100 * pd:+6.2f} [{100 * lo[j]:+5.2f},{100 * hi[j]:+5.2f}]".rjust(22)
        print(line, file=out)
    return point, boots


def breakdown(preds, target, w, groups, names, label, v=None, out=None, which=(0, 1, 2, 4)):
    """Prints the metrics in `which` for each predictor within each group value."""
    out = out or sys.stdout
    keys = list(preds)
    print(f"{label:<14}{'cells':>9}{'passages':>11}  " + "  ".join(f"{k[:26]:>26}" for k in keys), file=out)
    print(f"{'':<34}  " + "  ".join(f"{'/'.join(METRICS[j] for j in which):>26}" for _ in keys), file=out)
    for g, gname in enumerate(names):
        m = groups == g
        if m.sum() == 0:
            continue
        cells = []
        for k in keys:
            sc = score(preds[k][m], target[m], w[m], None if v is None else v[m])
            cells.append("/".join(f"{100 * sc[j]:+.1f}" if j == 2 else f"{100 * sc[j]:.1f}" for j in which))
        print(f"{gname:<14}{m.sum():>9}{int(w[m].sum()):>11}  " + "  ".join(f"{x:>26}" for x in cells), file=out)


class Tee:
    """Writes to stdout and to a file."""

    def __init__(self, path):
        self.f = open(path, "w")
        self.term = sys.__stdout__

    def write(self, s):
        self.term.write(s)
        self.f.write(s)

    def flush(self):
        self.term.flush()
        self.f.flush()
