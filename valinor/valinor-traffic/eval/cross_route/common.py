"""Shared pieces of the cross-route analysis: loading pair sums with each side's facts, and the
segment bootstrap. Imported by the other scripts; not run on its own.

Every interval is a 95% Poisson bootstrap over segments (all pairs and periods of a segment
share a draw), and every estimate is a ratio of sums, so a subset's interval is the interval of
that subset's estimate.
"""
import os
import sys

import duckdb
import numpy as np

D = os.environ.get("CROSS_ROUTE", "/mnt/maps/cardinal/gtfsrt-traffic/kcm/cross-route")
B = 1000
PERIODS = ["night", "am_peak", "midday", "pm_peak", "evening", "weekend"]
CLASSES = ["Motorway", "Trunk", "Primary", "Secondary", "Tertiary", "Unclassified", "Residential", "ServiceOther"]
STOP_COLS = ["mid", "far", "near", "both", "other"]


class Tee:
    """Prints to stdout and to `<D>/<name>.txt`."""

    def __init__(self, name):
        self.f = open(f"{D}/{name}.txt", "w")

    def __call__(self, *a):
        s = " ".join(str(x) for x in a)
        print(s)
        self.f.write(s + "\n")
        self.f.flush()


def load_pairs(cell="dh", suffix=""):
    """Pair sums joined with both sides' shape-segment facts, as a dict of numpy columns.

    Side columns are prefixed `a_` and `b_` (`a_tp`: timepoints among A's stops on the segment);
    `same_ids`: both serve the same set of stop IDs there (from `stops.py`); also `same_ctx` (both come from the same segment
    and go on to the same one), `seg` (dense segment index for the bootstrap), `nseg`.
    """
    c = duckdb.connect()
    side = lambda s, ab: f"""{s}.stops {ab}_stops, {s}.mid {ab}_mid, {s}.far {ab}_far, {s}.near {ab}_near,
        {s}."both" {ab}_both, {s}.other {ab}_other, {s}.prev_seg {ab}_prev, {s}.next_seg {ab}_next,
        {s}.stops_before {ab}_sbefore, {s}.stops_after {ab}_safter, {s}.route {ab}_route,
        t{ab}.turn_in {ab}_tin, t{ab}.turn_out {ab}_tout, sh{ab}.stops_per_km {ab}_spk, sh{ab}.rapid::int {ab}_rapid"""
    q = f"""
      select p.*, {side('x', 'a')}, {side('y', 'b')}, x.road_class, x.bus_lane::int bus_lane, x.length_m, x.signals,
        x.seg_shapes, (qa.stop_ids = qb.stop_ids)::int same_ids, qa.timepoints a_tp, qb.timepoints b_tp,
        qa.n_ids a_nids, qb.n_ids b_nids
      from '{D}/pairs_{cell}{suffix}.parquet' p
      join '{D}/shape_segs.parquet' x on x.segment_id = p.segment_id and x.shape = p.sa and x.shape_segment = p.ssa
      join '{D}/shape_segs.parquet' y on y.segment_id = p.segment_id and y.shape = p.sb and y.shape_segment = p.ssb
      join '{D}/turns.parquet' ta on ta.shape_id = x.shape_id and ta.shape_segment = x.shape_segment
      join '{D}/turns.parquet' tb on tb.shape_id = y.shape_id and tb.shape_segment = y.shape_segment
      join '{D}/seg_stops.parquet' qa on qa.shape_id = x.shape_id and qa.shape_segment = x.shape_segment
      join '{D}/seg_stops.parquet' qb on qb.shape_id = y.shape_id and qb.shape_segment = y.shape_segment
      join '{D}/shapes.parquet' sha on sha.shape = p.sa
      join '{D}/shapes.parquet' shb on shb.shape = p.sb
      where p.w > 0
      order by p.segment_id, p.sa, p.ssa, p.sb, p.ssb, p.period"""
    r = c.sql(q).fetchnumpy()
    r = {k: (v.filled(np.nan) if hasattr(v, "filled") and v.dtype.kind == "f" else np.asarray(v)) for k, v in r.items()}
    r["same_ctx"] = ((r["a_prev"] == r["b_prev"]) & (r["a_next"] == r["b_next"])
                     & (r["a_prev"] >= 0) & (r["a_next"] >= 0))
    _, r["seg"] = np.unique(r["segment_id"], return_inverse=True)
    r["nseg"] = r["seg"].max() + 1
    return r


_DRAWS = {}


def draws(nseg, seed=12345):
    if nseg not in _DRAWS:
        _DRAWS[nseg] = np.random.default_rng(seed).poisson(1.0, size=(B, nseg)).astype(np.float32)
    return _DRAWS[nseg]


def ratio(seg, nseg, num, den, mask=None):
    """sum(num) / sum(den) over `mask`, with its segment-bootstrap 95% interval and the
    number of segments contributing."""
    if mask is not None:
        seg, num, den = seg[mask], num[mask], den[mask]
    if len(seg) == 0 or den.sum() == 0:
        return np.nan, np.nan, np.nan, 0
    sn = np.bincount(seg, num, minlength=nseg)
    sd = np.bincount(seg, den, minlength=nseg)
    W = draws(nseg)
    with np.errstate(invalid="ignore", divide="ignore"):
        bt = (W @ sn) / (W @ sd)
    lo, hi = np.nanpercentile(bt, [2.5, 97.5])
    return sn.sum() / sd.sum(), lo, hi, int((sd != 0).sum())


def seg_mean(seg, nseg, num, den, mask=None):
    """Each segment's sum(num) / sum(den), averaged with equal weight over the segments that have
    any `den`, with its segment-bootstrap interval: a check that a few heavy corridors don't
    carry the passage-weighted estimate."""
    if mask is not None:
        seg, num, den = seg[mask], num[mask], den[mask]
    sn = np.bincount(seg, num, minlength=nseg)
    sd = np.bincount(seg, den, minlength=nseg)
    has = sd > 0
    if not has.any():
        return np.nan, np.nan, np.nan, 0
    rs = np.where(has, sn / np.where(has, sd, 1), 0.0)
    W = draws(nseg)
    with np.errstate(invalid="ignore", divide="ignore"):
        bt = (W @ rs) / (W @ has.astype(float))
    lo, hi = np.nanpercentile(bt, [2.5, 97.5])
    return rs[has].mean(), lo, hi, int(has.sum())


def fmt(est, lo, hi, nd=2):
    if not np.isfinite(est):
        return "        --        "
    return f"{est:+.{nd}f} [{lo:+.{nd}f}, {hi:+.{nd}f}]"


def fmtr(est, lo, hi):
    if not np.isfinite(est):
        return "        --        "
    return f"{est:.3f} [{lo:.3f}, {hi:.3f}]"


def die(msg):
    sys.exit(msg)
