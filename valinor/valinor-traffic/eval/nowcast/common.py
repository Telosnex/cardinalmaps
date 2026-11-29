"""Shared loading and binning for the nowcast backtest (see README.md).

Everything works one operating day at a time on dense (stretch x minute) arrays, built from the
`prep.py` outputs with `np.bincount`; a day is 1500 minutes (03:00 to 03:00, with room for the
25-hour DST day).
"""

import os

import numpy as np
import pyarrow.parquet as pq
import scipy.sparse as sp

DATA = os.environ.get("NOWCAST_DATA", "/mnt/maps/cardinal/gtfsrt-traffic/kcm/nowcast")
T = 1500  # minutes per operating day
GROUPS = ["motorway/trunk", "primary", "secondary", "tertiary", "local", "bus lane"]
PERIODS = ["am peak", "midday", "pm peak", "evening", "night", "weekend"]
TRAIN_WEEKS = range(0, 5)  # 2026-09-09 .. 2026-10-11: all tuning happens here
EVAL_WEEKS = range(5, 11)  # 2026-10-12 .. 2026-11-22: held out


def period_of(minute, dt):
    """Period of a minute since 03:00 local on a day of day type `dt` (0 weekday)."""
    h = (3 + np.asarray(minute) // 60) % 24
    p = np.full(np.shape(h), 4)  # night 22-06
    p = np.where((h >= 6) & (h < 9), 0, p)
    p = np.where((h >= 9) & (h < 15), 1, p)
    p = np.where((h >= 15) & (h < 19), 2, p)
    p = np.where((h >= 19) & (h < 22), 3, p)
    if dt != 0:
        p = np.full(np.shape(h), 5)
    return p


class Data:
    """The prepared archive, in memory (about 1.5 GB)."""

    def __init__(self):
        t = pq.read_table(
            f"{DATA}/passages.parquet",
            columns=["sid", "dy", "t_in", "t_out", "u", "e", "c", "ec", "reports", "half", "veh"],
        )
        self.sid = t["sid"].to_numpy().astype(np.int32)
        self.dy = t["dy"].to_numpy()
        self.t_in = t["t_in"].to_numpy()
        self.t_out = t["t_out"].to_numpy()
        self.u = t["u"].to_numpy().astype(np.float32)
        self.e = t["e"].to_numpy().astype(np.float32)
        self.c = t["c"].to_numpy().astype(np.float32)
        self.ec = t["ec"].to_numpy().astype(np.float32)
        self.reports = t["reports"].to_numpy()
        self.half = t["half"].to_numpy()
        self.veh = t["veh"].to_numpy()
        del t
        # passages.parquet is sorted by day
        self.day_bounds = np.searchsorted(self.dy, np.arange(self.dy.max() + 2))
        days = pq.read_table(f"{DATA}/days.parquet")
        self.days = {
            int(d): (str(o), int(w), int(t_))
            for d, o, w, t_ in zip(
                days["dy"].to_pylist(), days["ops_date"].to_pylist(), days["wk"].to_pylist(), days["dt"].to_pylist()
            )
        }
        m = pq.read_table(f"{DATA}/stretch_meta.parquet")
        self.S = int(np.max(m["sid"].to_numpy())) + 1
        assert np.array_equal(m["sid"].to_numpy(), np.arange(self.S))
        self.length = m["length_m"].to_numpy()
        self.shape = np.unique(m["shape_id"].to_numpy(zero_copy_only=False), return_inverse=True)[1]
        self.start_m = m["start_m"].to_numpy()
        self.end_m = m["end_m"].to_numpy()
        self.mid_m = (self.start_m + self.end_m) / 2
        self.lat = m["lat"].to_numpy()
        self.lon = m["lon"].to_numpy()
        grp = m["grp"].to_pylist()
        self.grp = np.array([GROUPS.index(g) for g in grp])
        self.road_class = np.array(m["road_class"].to_pylist())
        o = pq.read_table(f"{DATA}/overlap.parquet")
        a = o["a"].to_numpy().astype(np.int64)
        b = o["b"].to_numpy().astype(np.int64)
        sh = o["shared_m"].to_numpy().astype(np.float64)
        frac_b = np.minimum(sh / self.length[b], 1.0)
        # OV[a, b]: the fraction of a passage of b that lies on a; pooling a corridor's evidence
        # is OV @ X for per-stretch sums X.
        self.OV = sp.csr_matrix((frac_b, (a, b)), shape=(self.S, self.S))
        self.ov_a, self.ov_b, self.ov_shared = a, b, sh

    def day_slice(self, d):
        return slice(self.day_bounds[d], self.day_bounds[d + 1])

    def week(self, d):
        return self.days[d][1]

    def dtype(self, d):
        return self.days[d][2]


def dense(S, sid, minute, w, T=T):
    """Sum of weights w per (stretch, minute) as a float32 (S, T) array."""
    m = np.clip(minute, 0, T - 1)
    return np.bincount(sid * T + m, weights=w, minlength=S * T).reshape(S, T).astype(np.float32)


def window_sums(C, start, end):
    """Sums over minutes [start, end) from a cumulative array C (S, T+1), per column pair."""
    start = np.clip(start, 0, C.shape[1] - 1)
    end = np.clip(end, 0, C.shape[1] - 1)
    return C[:, end] - C[:, start]


def cumulative(X):
    C = np.zeros((X.shape[0], X.shape[1] + 1), dtype=np.float64)
    np.cumsum(X, axis=1, out=C[:, 1:])
    return C


def weighted_quantile(values, weights, q):
    o = np.argsort(values)
    v, w = values[o], weights[o]
    c = np.cumsum(w)
    return v[np.searchsorted(c, q * c[-1])]
