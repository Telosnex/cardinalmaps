"""Units and compact passages for the road-pooling evaluation.

Reads the cross-route analysis' flattened road-keyed tables (`eval/cross_route/prep.py`,
`turns.py`, `stops.py` outputs: `passages.parquet`, `shape_segs.parquet`, `turns.parquet`,
`seg_stops.parquet`, `shapes.parquet`) and writes, to the output directory:

- `units.parquet`: one row per **pattern unit**, the "route's own" evidence on a segment:
  (segment, route, segment before, segment after, stops by class on the segment). Shapes of one
  route that run the segment the same way and stop the same way are one unit; for King County
  Metro that is nearly always one shape, for Metro Transit it joins the same pattern's shapes
  across weekly feed versions (their shape IDs carry the feed). With `--shape-units` a unit is
  one shape's pass over the segment instead (today's per-shape evidence). Columns: `unit`, `seg` (dense
  segment index), `segment_id`, `route`, stop counts `mid far near both other`, `stops`,
  `turn_out`, `turn_in` (|degrees|, NaN at a shape end), `starts`, `ends` (the shape starts /
  ends on the segment), `timepoints`, `stops_before`, `stops_after`, `rapid`, `trolley` (share of
  passages by trolleybus series 43-45 with `--trolley`, King County Metro's; otherwise 0), `road_class`, `class_code`,
  `bus_lane`, `length_m`, `shapes`, `link_count`.
- `segments.parquet`: per dense segment: `seg`, `segment_id`, `road_class`, `class_code`,
  `bus_lane`, `length_m`, `link_count`.
- `unit_shapes.parquet`: `shape_id`, `shape` (code), `shape_segment`, `segment_id`, `unit`: which
  unit each shape's pass over a segment belongs to.
- `passages.parquet`: `unit` (int32), `seg`, `day`, `dow`, `hour`, `u` (`unflagged_s`), sorted by
  unit; routes without a code (none in either agency) are dropped.

Usage: prep.py <cross-route dir> <passages-road dir> <out dir> [--trolley] [--shape-units]
"""
import sys
import time

import duckdb

CR, ROAD, OUT = sys.argv[1:4]
TROLLEY = "--trolley" in sys.argv[4:]
KEY = ("segment_id, shape, shape_segment" if "--shape-units" in sys.argv[4:]
       else 'segment_id, route, prev_seg, next_seg, mid, far, near, "both", other')
t0 = time.time()
c = duckdb.connect()
c.sql(f"set memory_limit='10GB'; set threads=10; set preserve_insertion_order=false; set temp_directory='{OUT}/tmp'")
CLS = """case road_class when 'Motorway' then 0 when 'Trunk' then 1 when 'Primary' then 2
      when 'Secondary' then 3 when 'Tertiary' then 4 when 'Unclassified' then 5
      when 'Residential' then 6 else 7 end::utinyint"""
c.sql(f"""create table segs as select (row_number() over (order by segment_id) - 1)::int seg, segment_id,
          road_class, {CLS} class_code, bus_lane, length_m, link_count from '{ROAD}/segments.parquet'""")
c.sql(f"""create table tro as select shape, avg((coalesce(series, 0) in (43, 44, 45))::int * {int(TROLLEY)}) trolley
          from '{CR}/passages.parquet' group by shape""")
c.sql(f"""create table ss as
  select x.shape, x.shape_segment, x.segment_id, x.route, x.prev_seg, x.next_seg,
    x.mid, x.far, x.near, x."both", x.other, x.stops, abs(t.turn_out) turn_out, abs(t.turn_in) turn_in,
    (x.prev_seg < 0)::int starts, (x.next_seg < 0)::int ends, coalesce(q.timepoints, 0) timepoints,
    x.stops_before, x.stops_after, sh.rapid::int rapid, coalesce(tro.trolley, 0) trolley
  from '{CR}/shape_segs.parquet' x
  join '{CR}/turns.parquet' t on t.shape_id = x.shape_id and t.shape_segment = x.shape_segment
  left join '{CR}/seg_stops.parquet' q on q.shape_id = x.shape_id and q.shape_segment = x.shape_segment
  join '{CR}/shapes.parquet' sh on sh.shape = x.shape
  left join tro on tro.shape = x.shape
  where x.route is not null""")
c.sql(f"""create table ukey as select {KEY}, (row_number() over (order by {KEY}) - 1)::int unit
         from (select distinct {KEY} from ss)""")
c.sql(f"""create table ssu as select ss.*, k.unit from ss join ukey k using ({KEY})""")
c.sql(f"""create table units as
  select unit, g.seg, segment_id, route, prev_seg, next_seg, mid, far, near, "both", other, stops,
    avg(turn_out) turn_out, avg(turn_in) turn_in, max(starts) starts, max(ends) ends,
    avg(timepoints) timepoints, avg(stops_before) stops_before, avg(stops_after) stops_after,
    max(rapid) rapid, avg(trolley) trolley, g.road_class, g.class_code, g.bus_lane, g.length_m,
    count(*) shapes, g.link_count
  from ssu join segs g using (segment_id)
  group by unit, g.seg, segment_id, route, prev_seg, next_seg, mid, far, near, "both", other, stops,
    g.road_class, g.class_code, g.bus_lane, g.length_m, g.link_count""")
c.sql(f"copy (select * from units order by unit) to '{OUT}/units.parquet' (format parquet)")
c.sql(f"copy (select * from segs order by seg) to '{OUT}/segments.parquet' (format parquet)")
c.sql(f"""copy (select x.shape_id, s.shape, s.shape_segment, s.segment_id, s.unit from ssu s
           join '{CR}/shape_segs.parquet' x on x.shape = s.shape and x.shape_segment = s.shape_segment
           order by x.shape_id, s.shape_segment) to '{OUT}/unit_shapes.parquet' (format parquet)""")
c.sql(f"""copy (
  select s.unit, u.seg, p."day", p.dow, p."hour", p.unflagged_s u
  from '{CR}/passages.parquet' p
  join ssu s on s.shape = p.shape and s.shape_segment = p.shape_segment and s.segment_id = p.segment_id
  join units u on u.unit = s.unit
  order by s.unit, p."day", p."hour"
) to '{OUT}/passages.parquet' (format parquet, compression zstd, row_group_size 1000000)""")
print("shape segments %d, units %d, segments %d" % c.sql("select (select count(*) from ss), (select count(*) from units), (select count(*) from segs)").fetchall()[0])
print("units by shapes merged:", c.sql("select shapes, count(*) from units group by 1 order by 1").fetchall())
n_raw = c.sql(f"select count(*) from '{CR}/passages.parquet' where route is not null").fetchall()[0][0]
n_out = c.sql(f"select count(*) from '{OUT}/passages.parquet'").fetchall()[0][0]
print(f"passages in {n_raw}, out {n_out}")
if n_raw != n_out:
    sys.exit("passages lost or duplicated in the unit join")
print("done in %.0f s" % (time.time() - t0))
