"""Checks the Rust bus-stop corrections (`write-separated`'s covered seconds) against the direct
measurement: does what Rust takes off covered edges move car times on the cross-route segments
toward the non-stopping observers N, and take nothing off where nobody stops?

Per road segment and (day type, hour) cell, as `correction.py` builds them, the segment's edges
(`passages-road`'s `segment_links` and `link_edges`, each with the part of it on the link) get
what `write-separated` gives them on its own inputs:
- `bus`: the running bus seconds (`--ratios`' `edge_ratios.parquet`, control delays out);
- `per-km`: `separated::covered_seconds`, the fit's `bus_stop_s_per_km` (bin, else day type,
  else class row, as `SeparatedFit::get` looks up) on the whole edge, floored at 130 km/h;
- `per-stop`: `separated::covered_seconds_per_stop`, `stop-effects`' pace on the whole edge,
  floored the same way;
- `per-stop, running floor`: `separated::covered_running_seconds_per_stop` (what
  `write-separated --running-speed` uses), also never below 0.8 x the edge's default time
  (`--speeds`, the tiles' default speeds).
The seconds taken off an edge are shared to the segment by the part of the edge on it.

A. Transfer: the segment's pooled mean `unflagged_s` (all shapes) less the seconds Rust takes
   off its edges in that bin, floored at 130 km/h, against N on mixed segments (as
   correction.py's point 4), and against the pooled time where nobody stops.
B. End to end: Rust's own bus seconds on the segment (`--raw-ratios`, the stretch times before
   control delays come out, comparable with unflagged times) less the same seconds, against N.
   The uncorrected row shows where stretch times start from on these segments.

Rust spreads a stop's seconds over its stretch (>= 200 m), because the bus time on every edge of
the stretch holds a share of them; a segment no shape stops on but inside a stretch with a stop
gets a share too. Section C counts those.

Usage: rust_check.py [--ratios dir] [--raw-ratios dir] [--stop-effects file] [--fit csv] [--name tag]
"""
import argparse

import duckdb
import numpy as np

from common import CLASSES, D, Tee, draws

K = "/mnt/maps/cardinal/gtfsrt-traffic/kcm"
ap = argparse.ArgumentParser()
ap.add_argument("--ratios", default=f"{K}/control-delays-rhd/ratios-running-rhd")
ap.add_argument("--raw-ratios", default=f"{K}/ratios-rhd")
ap.add_argument("--stop-effects", default=f"{K}/stops-v2/edge_stop_effects.parquet")
ap.add_argument("--fit", default=f"{K}/control-delays-rhd/running_fit_rhd.csv")
ap.add_argument("--road", default=f"{K}/passages-road")
ap.add_argument("--speeds", default=f"{K}/control-delays-rhd/bus_edge_speeds_rhd.csv")
ap.add_argument("--running-floor", type=float, default=0.8)
ap.add_argument("--name", default="")
a = ap.parse_args()
out = Tee(f"rust_check{a.name}")
MIN_N = 10

c = duckdb.connect()
c.sql(f"set memory_limit='10GB'; set threads=10; set temp_directory='{D}/tmp'")
c.sql(f"""create table fit as select road_class, day_type, hour, bus_stop_s_per_km::double k
          from read_csv('{a.fit}', all_varchar=true, header=true)""")
# Cells, as correction.py makes them (passage sums of all shapes and of non-stopping shapes).
c.sql(f"""create table cells as
  select p.segment_id, case when dow = 6 then 'saturday' when dow = 7 then 'sunday' else 'weekday' end dt, p.hour,
    count(*) n, sum(unflagged_s) su,
    count(*) filter (where q.n_ids = 0 and ss.stops = 0) nn,
    coalesce(sum(unflagged_s) filter (where q.n_ids = 0 and ss.stops = 0), 0) sun
  from '{D}/passages.parquet' p
  join '{D}/shape_segs.parquet' ss using (segment_id, shape, shape_segment)
  join '{D}/seg_stops.parquet' q on q.shape_id = ss.shape_id and q.shape_segment = ss.shape_segment
  where p.day <> 65 and p.route is not null
  group by all""")
c.sql(f"""create table segs as select distinct segment_id, road_class, length_m from '{D}/shape_segs.parquet'""")
c.sql(f"""create table seg_edges as
  select sl.segment_id, le.edge_id, le.length_m span_m, le.edge_length_m
  from '{a.road}/segment_links.parquet' sl join '{a.road}/link_edges.parquet' le using (link_id)""")
c.sql(f"""create table er as select edge_id, road_class, day_type, cast("hour" as int) hr_, bus_kph from '{a.ratios}/edge_ratios.parquet'""")
c.sql(f"""create table raw as select edge_id, day_type, cast("hour" as int) hr_, bus_kph raw_kph from '{a.raw_ratios}/edge_ratios.parquet'""")
c.sql(f"create table sp as select edge_id, speed_kph from read_csv_auto('{a.speeds}')")
c.sql(f"""create table se as select edge_id, day_type, cast("hour" as int) hr_, stop_s_per_m from '{a.stop_effects}'""")
# Per segment-cell and edge: Rust's covered seconds both ways, on the whole edge, then shared
# to the segment by span. The fit row: bin, else day type, else the class's overall row.
c.sql("""create table edge_cells as
  select x.segment_id, x.dt, x.hour, e.edge_id, e.span_m, e.edge_length_m L, er.bus_kph, raw.raw_kph,
    coalesce(se.stop_s_per_m, 0) pace, se.stop_s_per_m is not null has_pace, sp.speed_kph base_kph,
    greatest(coalesce(fb.k, fd.k, fa.k, 0), 0) k
  from (select distinct segment_id, dt, hour from cells) x
  join seg_edges e using (segment_id)
  join er on er.edge_id = e.edge_id and er.day_type = x.dt and er.hr_ = x.hour
  left join raw on raw.edge_id = e.edge_id and raw.day_type = x.dt and raw.hr_ = x.hour
  left join sp on sp.edge_id = e.edge_id
  left join se on se.edge_id = e.edge_id and se.day_type = x.dt and se.hr_ = x.hour
  left join fit fb on fb.road_class = er.road_class and fb.day_type = x.dt and fb.hour = x.hour::varchar
  left join fit fd on fd.road_class = er.road_class and fd.day_type = x.dt and fd.hour = 'all'
  left join fit fa on fa.road_class = er.road_class and fa.day_type = 'all' and fa.hour = 'all'""")
miss = c.sql("select count(*), count(*) filter (where not has_pace) from edge_cells").fetchall()[0]
out(f"edge-cells {miss[0]}, without a stop pace {miss[1]} (must be 0: the table covers every bus edge-bin)")
c.sql(f"""create table seg_cells as
  select segment_id, dt, hour, sum(span_m) covered_m,
    sum(span_m / L * (L * 3.6 / bus_kph - greatest(L * 3.6 / bus_kph - k * L / 1000, L * 3.6 / 130))) off_km,
    sum(span_m / L * (L * 3.6 / bus_kph - greatest(L * 3.6 / bus_kph - pace * L, L * 3.6 / 130))) off_stop,
    sum(span_m / L * (L * 3.6 / bus_kph - greatest(L * 3.6 / bus_kph - pace * L, L * 3.6 / 130,
                                                 coalesce({a.running_floor} * L * 3.6 / base_kph, 0)))) off_floor,
    sum(span_m * 3.6 / raw_kph) raw_s, count(*) filter (where raw_kph is null) raw_missing,
    max(pace) max_pace
  from edge_cells group by all""")
t = c.sql("""select x.*, s.road_class, s.length_m, y.covered_m, y.off_km, y.off_stop, y.off_floor, y.raw_s, y.raw_missing, y.max_pace
             from cells x join segs s using (segment_id)
             left join seg_cells y using (segment_id, dt, hour)""").fetchnumpy()
t = {k: np.asarray(v.astype(float).filled(np.nan) if hasattr(v, "filled") and v.dtype.kind in "iuf" else v) for k, v in t.items()}
_, seg = np.unique(t["segment_id"], return_inverse=True)
nseg = seg.max() + 1
n, nn = t["n"].astype(float), t["nn"].astype(float)
L = t["length_m"]
floor = L * 3.6 / 130
pooled = t["su"] / n
with np.errstate(invalid="ignore", divide="ignore"):
    N = t["sun"] / nn
cov = np.nan_to_num(t["covered_m"] / L)
full = cov >= 0.95
off_km, off_stop, off_floor = np.nan_to_num(t["off_km"]), np.nan_to_num(t["off_stop"]), np.nan_to_num(t["off_floor"])
A = {"pooled, no correction": pooled,
     "per-km (Rust covered_seconds)": np.maximum(pooled - off_km, floor),
     "per-stop (Rust covered_seconds_per_stop)": np.maximum(pooled - off_stop, floor),
     "per-stop, running floor (covered_running_seconds_per_stop)": pooled - off_floor}
raw_ok = full & (t["raw_missing"] == 0) & np.isfinite(t["raw_s"])
raw = np.where(raw_ok, t["raw_s"], np.nan)
Bm = {"Rust stretch times, no correction": raw,
      "Rust stretch times, per-km": np.maximum(raw - off_km, floor),
      "Rust stretch times, per-stop": np.maximum(raw - off_stop, floor),
      "Rust stretch times, per-stop, running floor": raw - off_floor}
W = draws(nseg)


def show(label, est, ref, m, wts):
    m = m & np.isfinite(est) & np.isfinite(ref)
    if m.sum() < 5:
        out(f"  {label:<48} --")
        return
    sn = np.bincount(seg[m], (wts * est)[m], minlength=nseg)
    sd = np.bincount(seg[m], (wts * ref)[m], minlength=nseg)
    bt = (W @ sn) / (W @ sd) - 1
    lo, hi = np.nanpercentile(bt, [2.5, 97.5])
    out(f"  {label:<48} segs {int((sd > 0).sum()):>5}  {100 * (sn.sum() / sd.sum() - 1):+6.2f}% [{100 * lo:+.2f}, {100 * hi:+.2f}]")


mixed = (nn >= MIN_N) & (n - nn >= MIN_N)
out(f"\ncells {len(n)}; Rust covers >= 95% of the segment's length in {full.mean():.1%} of them "
    f"({full[mixed].mean():.1%} of mixed cells); the rest are left out below")
out(f"\n== A. transfer: pooled unflagged time less what Rust takes off the segment's edges, against N on mixed segments"
    f" (cells with >= {MIN_N} passages of each kind; weighted by N's passages)")
for lab, est in A.items():
    show(lab, est, N, mixed & full, nn)
out("  -- by class")
for cl in CLASSES:
    m = mixed & full & (t["road_class"] == cl)
    if m.sum() > 20:
        for lab, est in list(A.items())[1:]:
            show(f"{cl} {lab.split(' (')[0]}", est, N, m, nn)
out("  -- by hour band")
hr = t["hour"]
for lab, hm in [("night 22-6", (hr < 6) | (hr >= 22)), ("am 6-10", (hr >= 6) & (hr < 10)), ("midday 10-15", (hr >= 10) & (hr < 15)),
                ("pm 15-19", (hr >= 15) & (hr < 19)), ("evening 19-22", (hr >= 19) & (hr < 22))]:
    for l2, est in list(A.items())[1:]:
        show(f"{lab} {l2.split(' (')[0]}", est, N, mixed & full & hm, nn)

out("\n== A. segments where no shape stops (every observer non-stopping): what Rust takes off, against the pooled time")
alln = (nn == n) & (n >= MIN_N) & full
for lab, est in list(A.items())[1:]:
    show(lab, est, pooled, alln, n)
for cl in CLASSES:
    m = alln & (t["road_class"] == cl)
    if m.sum() > 20:
        for lab, est in list(A.items())[1:]:
            show(f"{cl} {lab.split(' (')[0]}", est, pooled, m, n)

out("\n== B. end to end: Rust's stretch bus times on the segment less its correction, against N on mixed segments")
for lab, est in Bm.items():
    show(lab, est, N, mixed & raw_ok, nn)
for cl in CLASSES:
    m = mixed & raw_ok & (t["road_class"] == cl)
    if m.sum() > 20:
        for lab, est in Bm.items():
            show(f"{cl} {lab.replace('Rust stretch times, ', '')}", est, N, m, nn)
out("  -- and where nobody stops, against N (= pooled)")
for lab, est in Bm.items():
    show(lab, est, pooled, alln & raw_ok, n)

out("\n== C. where nobody stops: how much of that comes from stretches with a stop elsewhere")
zero = alln & (t["max_pace"] == 0)
out(f"  nobody-stops cells: {alln.sum()}, of which Rust takes nothing off {zero.sum()} ({zero.sum() / max(alln.sum(), 1):.1%});"
    f" passage-weighted share of the pooled time taken off: per-stop {100 * (n * off_stop)[alln].sum() / (n * pooled)[alln].sum():.2f}%,"
    f" per-km {100 * (n * off_km)[alln].sum() / (n * pooled)[alln].sum():.2f}%,"
    f" per-stop with the running floor {100 * (n * off_floor)[alln].sum() / (n * pooled)[alln].sum():.2f}%")
out(f"  same on mixed cells (all shapes' pooled time): per-stop {100 * (nn * off_stop)[mixed & full].sum() / (nn * pooled)[mixed & full].sum():.2f}%,"
    f" per-km {100 * (nn * off_km)[mixed & full].sum() / (nn * pooled)[mixed & full].sum():.2f}%")
