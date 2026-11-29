"""Points 2 (comparison with the regression) and 4: the current per-km bus-stop correction against
the direct per-stop one, and against non-stopping observers.

Per segment and (day type, hour) cell, over all dates but the holiday:
- `pooled`: the passage-weighted mean `unflagged_s` of every shape on it (what the pipeline's
  edge times average, up to edge-level detail);
- `current`: pooled less `bus_stop_s_per_km` (class, day type, hour; falling back to the day
  type's and then the class's overall row, as `SeparatedFit` does) times the length, floored
  at the length's time at 130 km/h, as `separated::covered_seconds` does;
- `per_stop`: pooled less, per passage, the per-stop effect of that shape's stops on the
  segment by class (`CORR`, from `stop_effect_dh.txt`);
- `N`: the mean over shapes that serve no stop on the segment (no stop ID there and no stop in
  the Rust classification); `N_clean`: also none on the links just before and after.

Compares `current` and `per_stop` with `N` on mixed segments (both kinds present, cells with
>= 10 passages of each kind), and reports the coverage of non-stopping observers by class.
Intervals: segment bootstrap.

Usage: correction.py [--fit running_fit_rhd.csv path] [--fit2 separate_fit_v6.csv path]
"""
import argparse

import duckdb
import numpy as np

from common import CLASSES, D, Tee, draws

ap = argparse.ArgumentParser()
ap.add_argument("--fit", default="/mnt/maps/cardinal/gtfsrt-traffic/kcm/control-delays-rhd/running_fit_rhd.csv")
ap.add_argument("--fit2", default="/mnt/maps/cardinal/gtfsrt-traffic/kcm/priors/separate_fit_v6.csv")
a = ap.parse_args()
out = Tee("correction")
CORR = {"mid": 2.34, "far": 3.74, "near": -1.76, "both": 1.95, "other": 4.96}
MIN_N = 10

c = duckdb.connect()
c.sql(f"set memory_limit='10GB'; set threads=10; set temp_directory='{D}/tmp'")
for name, path in [("fit", a.fit), ("fit2", a.fit2)]:
    c.sql(f"""create table {name} as select road_class, day_type, hour, bus_stop_s_per_km::double k
              from read_csv('{path}', all_varchar=true, header=true)""")
corr_sql = " + ".join(f"{v} * ss.{'\"both\"' if k == 'both' else k}" for k, v in CORR.items())
c.sql(f"""create table cells as
  select p.segment_id, case when dow = 6 then 'saturday' when dow = 7 then 'sunday' else 'weekday' end dt, p.hour,
    count(*) n, sum(unflagged_s) su,
    count(*) filter (where q.n_ids = 0 and ss.stops = 0) nn, coalesce(sum(unflagged_s) filter (where q.n_ids = 0 and ss.stops = 0), 0) sun,
    count(*) filter (where q.n_ids = 0 and ss.stops = 0 and ss.stops_before = 0 and ss.stops_after = 0) nc,
    coalesce(sum(unflagged_s) filter (where q.n_ids = 0 and ss.stops = 0 and ss.stops_before = 0 and ss.stops_after = 0), 0) suc,
    sum({corr_sql}) corr_s, sum(ss.stops) stop_visits
  from '{D}/passages.parquet' p
  join '{D}/shape_segs.parquet' ss using (segment_id, shape, shape_segment)
  join '{D}/seg_stops.parquet' q on q.shape_id = ss.shape_id and q.shape_segment = ss.shape_segment
  where p.day <> 65 and p.route is not null
  group by all""")
c.sql(f"""create table segs as select segment_id, road_class, length_m, bus_lane::int bus_lane from '{D}/passages.parquet'
          join (select distinct segment_id, road_class, length_m, bus_lane from '{D}/shape_segs.parquet') using (segment_id)
          group by all""")


def coef(name):
    """The bin's row, else the day type's, else the class's (as `SeparatedFit` looks up)."""
    return (f"coalesce({name}_b.k, {name}_d.k, {name}_a.k, 0)",
            f"""left join {name} {name}_b on {name}_b.road_class = s.road_class and {name}_b.day_type = x.dt
                  and {name}_b.hour = x.hour::varchar
                left join {name} {name}_d on {name}_d.road_class = s.road_class and {name}_d.day_type = x.dt and {name}_d.hour = 'all'
                left join {name} {name}_a on {name}_a.road_class = s.road_class and {name}_a.day_type = 'all' and {name}_a.hour = 'all'""")


(k1, j1), (k2, j2) = coef("fit"), coef("fit2")
t = c.sql(f"""select x.*, s.road_class, s.length_m, s.bus_lane, {k1} k1, {k2} k2
              from cells x join segs s using (segment_id) {j1} {j2}""").fetchnumpy()
t = {k: np.asarray(v) for k, v in t.items()}
_, seg = np.unique(t["segment_id"], return_inverse=True)
nseg = seg.max() + 1
n, su = t["n"].astype(float), t["su"]
L = t["length_m"]
floor = L * 3.6 / 130
pooled = su / n
cur1 = np.maximum(pooled - np.maximum(t["k1"], 0) * L / 1000, floor)
cur2 = np.maximum(pooled - np.maximum(t["k2"], 0) * L / 1000, floor)
pstop = np.maximum(pooled - t["corr_s"] / n, floor)
nn, nc = t["nn"].astype(float), t["nc"].astype(float)
with np.errstate(invalid="ignore", divide="ignore"):
    N = t["sun"] / nn
    Nc = t["suc"] / nc
ns = n - nn
W = draws(nseg)


def rel(est, ref, m, wts):
    """Weighted mean of est / ref - 1 as sum(w est) / sum(w ref) - 1, with interval, and
    quantiles of the per-cell relative difference."""
    sn = np.bincount(seg[m], (wts * est)[m], minlength=nseg)
    sd = np.bincount(seg[m], (wts * ref)[m], minlength=nseg)
    bt = (W @ sn) / (W @ sd) - 1
    q = np.percentile((est / ref - 1)[m], [10, 25, 50, 75, 90])
    return sn.sum() / sd.sum() - 1, np.percentile(bt, 2.5), np.percentile(bt, 97.5), q, int((sd > 0).sum())


def show(label, est, ref, m, wts):
    if not m.any():
        out(f"  {label:<44} --")
        return
    e, lo, hi, q, k = rel(est, ref, m, wts)
    out(f"  {label:<44} segs {k:>5}  {100 * e:+6.2f}% [{100 * lo:+.2f}, {100 * hi:+.2f}]   cell quantiles 10/25/50/75/90: "
        + " ".join(f"{100 * v:+.1f}" for v in q))


mixed = (nn >= MIN_N) & (ns >= MIN_N)
out("== 2. what the corrections take off, per km of bus-covered road (passage-weighted, all cells)")
for cl in CLASSES:
    m = t["road_class"] == cl
    if not m.any():
        continue
    km = (n * L / 1000)[m].sum()
    out(f"  {cl:<13} current(running_fit_rhd) {(n * np.maximum(t['k1'], 0) * L / 1000)[m].sum() / km:5.2f} s/km"
        f"   current(separate_fit_v6) {(n * np.maximum(t['k2'], 0) * L / 1000)[m].sum() / km:5.2f} s/km"
        f"   per-stop {t['corr_s'][m].sum() / km:5.2f} s/km"
        f"   scheduled stop visits {t['stop_visits'][m].sum() / km:4.2f} /km")

out(f"\n== 4. against non-stopping observers N on mixed segments (cells with >= {MIN_N} passages of each kind);"
    " relative to N, weighted by N's passages")
for lab, est in [("pooled, no correction", pooled), ("current (running_fit_rhd)", cur1), ("current (separate_fit_v6)", cur2),
                 ("per-stop correction", pstop)]:
    show(lab, est, N, mixed, nn)
out("  -- vs N_clean (no stop on the segment or the links either side)")
mc = (nc >= MIN_N) & (ns >= MIN_N)
for lab, est in [("pooled, no correction", pooled), ("current (running_fit_rhd)", cur1), ("per-stop correction", pstop)]:
    show(lab, est, Nc, mc, nc)
out("  -- by class, current (running_fit_rhd) and per-stop vs N")
for cl in CLASSES:
    m = mixed & (t["road_class"] == cl)
    if m.sum() > 20:
        show(f"{cl} current", cur1, N, m, nn)
        show(f"{cl} per-stop", pstop, N, m, nn)
out("  -- by hour band, current (running_fit_rhd) and per-stop vs N")
hr = t["hour"]
for lab, hm in [("night 22-6", (hr < 6) | (hr >= 22)), ("am 6-10", (hr >= 6) & (hr < 10)), ("midday 10-15", (hr >= 10) & (hr < 15)),
                ("pm 15-19", (hr >= 15) & (hr < 19)), ("evening 19-22", (hr >= 19) & (hr < 22))]:
    show(f"{lab} current", cur1, N, mixed & hm, nn)
    show(f"{lab} per-stop", pstop, N, mixed & hm, nn)

out("\n== 4. segments where no shape stops (all observers non-stopping): what the current correction takes off")
alln = (nn == n) & (n >= MIN_N)
show("current (running_fit_rhd) vs pooled", cur1, pooled, alln, n)
show("current (separate_fit_v6) vs pooled", cur2, pooled, alln, n)
for cl in ["Primary", "Secondary", "Tertiary"]:
    show(f"{cl} current vs pooled", cur1, pooled, alln & (t["road_class"] == cl), n)

out("\n== 4. coverage: share of bus-covered segment length (km) by class")
segkey = t["segment_id"]
for cl in CLASSES:
    m = t["road_class"] == cl
    if not m.any():
        continue
    ids, inv = np.unique(segkey[m], return_inverse=True)
    Ls = np.bincount(inv, L[m]) / np.bincount(inv) / 1000
    tot_n = np.bincount(inv, n[m]); tot_nn = np.bincount(inv, nn[m]); tot_nc = np.bincount(inv, nc[m])
    covered = Ls.sum()
    hasN = Ls[tot_nn >= 100].sum(); hasNc = Ls[tot_nc >= 100].sum()
    allN = Ls[(tot_nn == tot_n)].sum(); mix = Ls[(tot_nn >= 100) & (tot_n - tot_nn >= 100)].sum()
    anystop = Ls[tot_n > tot_nn].sum()
    out(f"  {cl:<13} covered {covered:7.1f} km   N observer (>=100 passages) {100 * hasN / covered:5.1f}%"
        f"   N_clean {100 * hasNc / covered:5.1f}%   nobody stops {100 * allN / covered:5.1f}%"
        f"   mixed (>=100 each) {100 * mix / covered:5.1f}%   some shape stops {100 * anystop / covered:5.1f}%")
