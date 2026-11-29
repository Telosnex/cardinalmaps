"""Turn bus passages into the rows a phone would upload, one set per session.

A session is one bus trip (`trip_id`, `start_date`): its passages of road segments are what a
phone would have seen on one drive. For every session this writes the rows the design's phone
aggregation would produce, keyed by (cell, road class, default-speed bin, hour of week), with
metres, running seconds, and default seconds (the time at the edges' default speeds).

Running seconds are the car-like bus time the pipeline uses: `unflagged_s` (the sampled time
without `STOPPED_AT` dwell) less what each scheduled stop of the shape on the segment costs a
bus beyond dwell (`common.STOP_S`, by stop kind, from `link_shape_stops.parquet`).

Censoring: the design clamps each edge traversal faster than the default speed to the default
speed. A bus passage's `unflagged_s` is a sample (the dwell split comes from 30 s position
reports), so one passage's time is far noisier than a phone's edge time and clamping it would
bias every row slow. The clamp is applied to the whole session row instead (`run_s_clamped`
= max(run_s, default_s) on the phone's key; the printout says how often it binds).

Positions: King County segments take the length-weighted mean position of their edges from
the per-edge CSV (which also has the default speed, `base`); edges missing from it take their
class's median default speed. Metro Transit has no per-edge default speeds or positions: its
segments are placed by interpolating the GTFS shape at the segment's midpoint, and take King
County's length-weighted median default speed of their class (so its levels are relative to a
class constant, and its censoring is only approximate).

Rows are also split by whether the segment has a traffic signal (`signalled`), a key the phone
wouldn't send: the phone takes queueing at controls out of running time, the bus data can't,
so signal-free segments are the closest stand-in for running pace.

Writes `<OUT>/<city>/segments.parquet` (per segment: class, group, bus lane, length, default
seconds and speed bin, tile, cell, position, signals) and `<OUT>/<city>/session_rows.parquet`
(session, day, week, how, tile, cell, class, group, dbin, lane, signalled, metres, run_s,
run_s_clamped, default_s, passages, unflagged_s, stop_s, crossing_s, fast_passages), and
prints sanity checks.

Usage: prep.py <city: kcm | mt>
"""
import os
import sys
import time

import duckdb
import numpy as np

from common import CITIES, DAY0, HOLIDAY, OUT, STOP_S, CLASSES, GROUP_OF, cell_of, tile_of, Tee

city = sys.argv[1]
cfg = CITIES[city]
out = f"{OUT}/{city}"
os.makedirs(out, exist_ok=True)
say = Tee(f"{out}/prep.txt")
t0 = time.time()
P = cfg["passages"]
c = duckdb.connect()
c.sql(f"set memory_limit='16GB'; set threads=16; set TimeZone='{cfg['tz']}'; set preserve_insertion_order=false")

class_case = "case road_class " + " ".join(f"when '{k}' then {i}" for i, k in enumerate(CLASSES)) + " end"

# Class median default speeds (King County's, length-weighted), for edges without their own.
kcm_es = CITIES["kcm"]["edge_speeds"]
med = dict(c.sql(f"""select class, quantile_disc(base, 0.5 order by length_m) from (
    select class, base, length_m from read_csv('{kcm_es}')) group by class""").fetchall())
# The CSV calls the classes as the passages do, except for service and other roads.
med.setdefault("ServiceOther", med.get("Service", med.get("ServiceOther", 25)))
say("class median default kph:", {k: med.get(k) for k in CLASSES})
c.sql("create table cls_med (road_class varchar, med_kph double)")
c.executemany("insert into cls_med values (?, ?)", [(k, float(med.get(k, 30))) for k in CLASSES])

if cfg["edge_speeds"]:
    c.sql(f"""create table seg as
      with e as (
        select sl.segment_id, le.length_m, es.base, es.lon, es.lat
        from '{P}/segment_links.parquet' sl join '{P}/link_edges.parquet' le using (link_id)
        left join read_csv('{cfg['edge_speeds']}') es using (edge_id))
      select s.segment_id, s.road_class, s.bus_lane, s.length_m,
        sum(e.length_m / (coalesce(e.base, m.med_kph) / 3.6)) default_s,
        sum(e.length_m * e.lon) filter (where e.lon is not null)
          / sum(e.length_m) filter (where e.lon is not null) lon,
        sum(e.length_m * e.lat) filter (where e.lat is not null)
          / sum(e.length_m) filter (where e.lat is not null) lat,
        coalesce(sum(e.length_m) filter (where e.base is null), 0) / sum(e.length_m) missing_share
      from '{P}/segments.parquet' s join e using (segment_id) join cls_med m using (road_class)
      group by all""")
    c.sql(f"""create table segsig as select segment_id, sum(l.signals) signals
      from '{P}/segment_links.parquet' join '{P}/links.parquet' l using (link_id) group by 1""")
else:
    c.sql(f"""create table seg as select s.segment_id, s.road_class, s.bus_lane, s.length_m,
        s.length_m / (m.med_kph / 3.6) default_s, null::double lon, null::double lat, 1.0 missing_share
        from '{P}/segments.parquet' s join cls_med m using (road_class)""")
    c.sql(f"""create table segsig as select segment_id, sum(l.signals) signals
      from '{P}/segment_links.parquet' join '{P}/links.parquet' l using (link_id) group by 1""")

# Segments without edge positions: the GTFS shape point nearest the segment's midpoint along
# its first shape occurrence, by cumulative great-circle distance (shape_dist_traveled's units
# differ between feeds, so it is not used).
shp = c.sql(f"""select shape_id, shape_pt_lat lat, shape_pt_lon lon from read_csv('{cfg['shapes']}',
    types={{'shape_id': 'varchar'}}) order by shape_id, shape_pt_sequence""").fetchnumpy()
sid = np.asarray(shp["shape_id"]).astype(str)
la, lo = np.radians(shp["lat"].astype(float)), np.radians(shp["lon"].astype(float))
step = 2 * 6371000 * np.arcsin(np.sqrt(np.sin(np.diff(la) / 2) ** 2
                                       + np.cos(la[1:]) * np.cos(la[:-1]) * np.sin(np.diff(lo) / 2) ** 2))
new_shape = np.r_[True, sid[1:] != sid[:-1]]
step = np.where(new_shape[1:], 0.0, step)
cum = np.r_[0.0, np.cumsum(step)]
first = np.maximum.accumulate(np.where(new_shape, np.arange(len(sid)), 0))
dist = cum - cum[first]
mid = c.sql(f"""select segment_id, shape_id, (start_m + end_m) / 2 m from (
    select *, row_number() over (partition by segment_id order by shape_id, shape_segment) r
    from '{P}/shape_segments.parquet') where r = 1""").fetchnumpy()
starts = {k: i for i, k in enumerate(sid) if new_shape[i]}
ends = np.r_[np.flatnonzero(new_shape)[1:], len(sid)]
end_of = dict(zip(sid[new_shape], ends))
shape_pos = {}
for g, sh, m in zip(mid["segment_id"], np.asarray(mid["shape_id"]).astype(str), mid["m"]):
    key = sh.split("@")[0]
    if key not in starts:
        continue
    a, b = starts[key], end_of[key]
    j = a + int(np.argmin(np.abs(dist[a:b] - m)))
    shape_pos[int(g)] = (float(np.degrees(lo[j])), float(np.degrees(la[j])))

seg = c.sql("""select * replace (coalesce(lon, 'nan'::double) as lon, coalesce(lat, 'nan'::double) as lat),
    coalesce(signals, 0) signals from seg left join segsig using (segment_id) order by segment_id""").fetchnumpy()
seg = {k: (np.ma.filled(v, np.nan) if np.ma.isMaskedArray(v) and v.dtype.kind == "f" else np.asarray(v)) for k, v in seg.items()}
seg["lon"], seg["lat"] = seg["lon"].astype(float), seg["lat"].astype(float)
from_shape = 0
for i, g in enumerate(seg["segment_id"]):
    if np.isnan(seg["lon"][i]) and int(g) in shape_pos:
        seg["lon"][i], seg["lat"][i] = shape_pos[int(g)]
        from_shape += 1
ok = ~np.isnan(seg["lon"])
say(f"segments {len(ok)}, placed by their shape {from_shape}, without a position {int((~ok).sum())}")
lon, lat = np.where(ok, seg["lon"], 0.0), np.where(ok, seg["lat"], 0.0)
tile = np.where(ok, tile_of(lon, lat), -1)
cell = np.where(ok, cell_of(lon, lat), -1)
kph = seg["length_m"] / seg["default_s"] * 3.6
cls = np.array([CLASSES.index(k) for k in seg["road_class"]])
import pyarrow as pa
import pyarrow.parquet as pq

segt = pa.table(dict(
    segment_id=seg["segment_id"], class_code=cls.astype(np.int8),
    group=np.array([GROUP_OF[CLASSES[k]] for k in cls], np.int8),
    bus_lane=seg["bus_lane"].astype(bool), length_m=seg["length_m"], default_s=seg["default_s"],
    default_kph=kph, dbin=np.floor(kph / 10).astype(np.int8), tile=tile, cell=cell,
    lon=seg["lon"], lat=seg["lat"], missing_share=seg["missing_share"],
    signals=seg["signals"].astype(np.int32)))
pq.write_table(segt, f"{out}/segments.parquet")
say(f"default speed missing (class median used) on {np.nansum(seg['missing_share'] * seg['length_m']) / seg['length_m'].sum():.1%} of segment length")
say("tiles with segments:", len(np.unique(tile[tile >= 0])), " cells:", len(np.unique(cell[cell >= 0])))

# Stop seconds per shape and shape segment.
c.sql(f"""create table stops as select ss.shape_id, ss.shape_segment,
    sum(st.stops_mid_block * {STOP_S['mid_block']} + st.stops_far_side * {STOP_S['far_side']}
      + st.stops_near_side * {STOP_S['near_side']} + st.stops_both * {STOP_S['both']}
      + st.stops_other * {STOP_S['other']}) stop_s,
    sum(st.stops_mid_block + st.stops_far_side + st.stops_near_side + st.stops_both + st.stops_other) n_stops
  from '{P}/shape_segments.parquet' ss join '{P}/link_shape_stops.parquet' st using (shape_id, link_index)
  group by all""")
c.sql(f"create table segf as select * from '{out}/segments.parquet'")

c.sql(f"""create table pas as select p.segment_id, p.shape_id, p.trip_id, p.start_date,
    to_timestamp((p.enter_ts + p.exit_ts) // 2) mid_t, p.local_weekday, p.local_hour,
    p.unflagged_s, p.flagged_s, p.crossing_s, coalesce(st.stop_s, 0) stop_s
  from '{P}/passages/*.parquet' p left join stops st using (shape_id, shape_segment)""")
chk = c.sql("""select count(*), count(*) filter (where hour(mid_t) <> local_hour),
    count(*) filter (where isodow(mid_t) <> local_weekday) from pas""").fetchall()[0]
say("passages %d, local hour mismatches %d, weekday mismatches %d" % chk)
if chk[1] + chk[2] > 1e-3 * chk[0]:
    sys.exit("local time disagrees with the Rust local_hour / local_weekday")

c.sql(f"""create table sess as select trip_id, start_date,
    (row_number() over (order by start_date, trip_id) - 1)::uinteger session
  from (select distinct trip_id, start_date from pas)""")
c.sql(f"""copy (
  with x as (
  select s.session, date_diff('day', date '{DAY0}', cast(p.mid_t as date))::smallint "day",
    (date_diff('day', date '{DAY0}', cast(p.mid_t as date)) // 7)::smallint "week",
    ((p.local_weekday - 1) * 24 + p.local_hour)::smallint how,
    g.tile, g.cell, g.class_code, g."group", g.dbin, g.bus_lane lane, g.signals > 0 signalled,
    sum(g.length_m) metres, sum(p.unflagged_s - p.stop_s) run_s,
    sum(g.default_s) default_s, count(*)::uinteger passages,
    sum(p.unflagged_s) unflagged_s, sum(p.stop_s) stop_s, sum(p.crossing_s) crossing_s,
    sum((p.unflagged_s - p.stop_s < g.default_s)::int)::uinteger fast_passages
  from pas p join sess s using (trip_id, start_date) join segf g using (segment_id)
  where cast(p.mid_t as date) <> date '{HOLIDAY}' and g.tile >= 0
  group by all),
  -- The clamp is on the phone's row (without the signal flag): its running seconds are raised
  -- to its default seconds, shared out over its signal-flag parts by their running seconds
  -- (by default seconds where those are not positive).
  y as (select *, sum(run_s) over w row_run, sum(default_s) over w row_def from x
        window w as (partition by session, "day", how, tile, cell, class_code, dbin, lane))
  select * exclude (row_run, row_def),
    case when row_run >= row_def then run_s
         when row_run > 0 and run_s > 0 then run_s * row_def / row_run
         else default_s end run_s_clamped
  from y
  order by session, how
) to '{out}/session_rows.parquet' (format parquet, compression zstd)""")

r = f"'{out}/session_rows.parquet'"
say(c.sql(f"""select count(*) rows, count(distinct session) sessions, sum(metres) / 1000 km,
    min("day") d0, max("day") d1, sum(run_s) / sum(default_s) pace_ratio,
    sum(stop_s) / sum(unflagged_s) stop_share from {r}""").df().to_string())
say("by class and bus lane (km, ratio of running time to default time, share of rows clamped):")
say(c.sql(f"""select class_code, lane, count(*) rows, round(sum(metres) / 1000) km,
    round(sum(run_s) / sum(default_s), 3) ratio, round(avg((run_s < default_s)::int), 3) rows_clamped,
    round(sum(fast_passages) / sum(passages), 3) passages_fast,
    round(sum(metres) / count(distinct session) / 1000, 2) km_per_session
  from {r} group by all order by 1, 2""").df().to_string())
say("clamp effect, sum(run_s_clamped) / sum(run_s) - 1, arterial no bus lane:",
    c.sql(f"""select round(sum(run_s_clamped) / sum(run_s) - 1, 4) from {r}
              where class_code in (2, 3, 4) and not lane""").fetchall()[0][0])
say("km per session in a tile (car-like arterial: Primary/Secondary/Tertiary, no bus lane):")
say(c.sql(f"""select quantile_cont(km, [0.1, 0.5, 0.9]) q, avg(km) from (
    select session, tile, sum(metres) / 1000 km from {r}
    where class_code in (2, 3, 4) and not lane group by all)""").df().to_string())
say("done in %.0f s" % (time.time() - t0))
