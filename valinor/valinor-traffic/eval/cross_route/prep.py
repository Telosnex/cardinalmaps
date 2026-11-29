"""Flatten the road-keyed passages and their static facts for the cross-route analysis.

Reads `passages-road/` and the static GTFS and writes, to the output directory:

- `shapes.parquet`: per shape, its route (the route most of its trips use), route name,
  agency, trips, length along the shape (m), scheduled stops, stops per km, and `rapid`
  (a RapidRide letter line).
- `shape_segs.parquet`: per (shape, shape_segment): the segment, its class, lane, length,
  signals, the shape's stops on it by class (`mid`, `far`, `near`, `both`, `other`, `stops`),
  the segments before and after it along the shape (`prev_seg`, `next_seg`, -1 when the shape
  starts or ends there or its path breaks), and the shape's stops on the link just before and
  just after (`stops_before`, `stops_after`).
- `passages.parquet`: one row per passage, with a dense `shape` code, `route` code,
  `day` (local date of the midpoint, days since Monday 2026-09-07), `dow` (1 = Monday),
  `hour`, `q15`, vehicle `series` (first two digits of the vehicle ID), `half` (a hash bit of
  the run, for split halves), and the three times. The holiday (day 65) is kept; the
  analysis scripts drop it.

Usage: prep.py <passages-road dir> <static GTFS dir> <out dir> [time zone, default America/Los_Angeles]
"""
import sys
import time

import duckdb

SRC, GTFS, OUT = sys.argv[1:4]
TZ = sys.argv[4] if len(sys.argv) > 4 else "America/Los_Angeles"
t0 = time.time()
c = duckdb.connect()
c.sql(f"set memory_limit='10GB'; set threads=10; set TimeZone='{TZ}'; "
      f"set preserve_insertion_order=false; set temp_directory='{OUT}/tmp'")

c.sql(f"""create table trips as select * from read_csv('{GTFS}/trips.txt', all_varchar=true)""")
c.sql(f"""create table routes as select * from read_csv('{GTFS}/routes.txt', all_varchar=true)""")
c.sql(f"""create table ss as select * from '{SRC}/shape_segments.parquet'""")
c.sql(f"""create table lss as select * from '{SRC}/link_shape_stops.parquet'""")
c.sql(f"""create table links as select * from '{SRC}/links.parquet'""")
c.sql(f"""create table segs as select * from '{SRC}/segments.parquet'""")

# Shapes: route by majority of trips.
c.sql("""create table shape_route as
  select shape_id, arg_max(route_id, n) route_id, sum(n) trips from
    (select shape_id, route_id, count(*) n from trips group by all) group by shape_id""")
c.sql("""create table shapes as
  select s.shape_id, (row_number() over (order by s.shape_id) - 1)::usmallint shape,
    r.route_id, ro.route_short_name, ro.agency_id, r.trips, s.length_m, st.stops,
    1000.0 * st.stops / s.length_m stops_per_km,
    regexp_matches(ro.route_short_name, '^[A-H] Line$') rapid
  from (select shape_id, max(end_m) - min(start_m) length_m from ss group by 1) s
  join (select shape_id, sum(stops_mid_block + stops_far_side + stops_near_side + stops_both
                             + stops_other) stops from lss group by 1) st using (shape_id)
  left join shape_route r using (shape_id)
  left join routes ro using (route_id)""")
c.sql("""create table route_codes as select route_id, (row_number() over (order by route_id) - 1)::usmallint route
         from (select distinct route_id from shapes where route_id is not null)""")

# Per shape segment: stops by class, signals, neighbours.
c.sql("""create table ssl as
  select ss.*, l.signals, lss.stops_mid_block mid, lss.stops_far_side far,
    lss.stops_near_side near, lss.stops_both both_, lss.stops_other other
  from ss join links l using (link_id)
  join lss on lss.shape_id = ss.shape_id and lss.link_index = ss.link_index""")
c.sql("""create table shape_segs0 as
  select shape_id, shape_segment, any_value(segment_id) segment_id,
    min(link_index) first_link, max(link_index) last_link, min(start_m) start_m, max(end_m) end_m,
    sum(signals)::int signals, sum(mid)::int mid, sum(far)::int far, sum(near)::int near,
    sum(both_)::int both_, sum(other)::int other
  from ssl group by shape_id, shape_segment""")
c.sql("""create table shape_segs as
  select a.shape_id, sh.shape, sh.route_id, rc.route, a.shape_segment, a.segment_id,
    g.road_class, g.bus_lane, g.length_m, g.shapes seg_shapes, a.signals,
    a.mid, a.far, a.near, a.both_ "both", a.other,
    (a.mid + a.far + a.near + a.both_ + a.other) stops,
    coalesce(case when abs(p.end_m - a.start_m) < 1 then p.segment_id::bigint end, -1) prev_seg,
    coalesce(case when abs(n.start_m - a.end_m) < 1 then n.segment_id::bigint end, -1) next_seg,
    coalesce(lb.mid + lb.far + lb.near + lb.both_ + lb.other, 0)::int stops_before,
    coalesce(la.mid + la.far + la.near + la.both_ + la.other, 0)::int stops_after,
    a.start_m, a.end_m
  from shape_segs0 a
  join segs g using (segment_id)
  join shapes sh using (shape_id)
  left join route_codes rc on rc.route_id = sh.route_id
  left join shape_segs0 p on p.shape_id = a.shape_id and p.shape_segment + 1 = a.shape_segment
  left join shape_segs0 n on n.shape_id = a.shape_id and n.shape_segment = a.shape_segment + 1
  left join ssl lb on lb.shape_id = a.shape_id and lb.link_index + 1 = a.first_link
  left join ssl la on la.shape_id = a.shape_id and la.link_index = a.last_link + 1""")
c.sql(f"copy (select * from shapes) to '{OUT}/shapes.parquet' (format parquet)")
c.sql(f"copy (select * from shape_segs order by segment_id, shape_id, shape_segment) to '{OUT}/shape_segs.parquet' (format parquet)")

c.sql(f"""create view raw as select *, to_timestamp((enter_ts + exit_ts) // 2) mid_t
          from '{SRC}/passages/*.parquet'""")
check = c.sql("""select count(*) n,
    count(*) filter (where hour(mid_t) <> local_hour) bad_hour,
    count(*) filter (where isodow(mid_t) <> local_weekday) bad_dow
  from raw""").fetchall()[0]
print("passages %d, local hour mismatches %d, weekday mismatches %d" % check)
if check[1] + check[2] > 1e-4 * check[0]:
    sys.exit("local time disagrees with the Rust local_hour / local_weekday")
c.sql(f"""copy (
  select p.segment_id, sh.shape, rc.route, p.shape_segment::usmallint shape_segment,
    date_diff('day', date '2026-09-07', cast(p.mid_t as date))::utinyint "day",
    p.local_weekday dow, p.local_hour "hour",
    (4 * hour(p.mid_t) + minute(p.mid_t) // 15)::utinyint q15,
    try_cast(left(p.vehicle_id, 2) as utinyint) series,
    (hash(p.start_date || p.trip_id || p.vehicle_id) % 2)::utinyint half,
    p.crossing_s::float crossing_s, p.unflagged_s::float unflagged_s, p.flagged_s::float flagged_s,
    p.reports::usmallint reports
  from raw p join shapes sh using (shape_id)
  left join route_codes rc on rc.route_id = sh.route_id
  order by p.segment_id, sh.shape, p.enter_ts
) to '{OUT}/passages.parquet' (format parquet, compression zstd, row_group_size 1000000)""")
print(c.sql(f"""select count(*), count(distinct segment_id), count(distinct shape), count(*) filter (where route is null)
               from '{OUT}/passages.parquet'""").fetchall()[0])
print(c.sql(f"""select count(*), count(*) filter (where prev_seg < 0), count(*) filter (where next_seg < 0)
               from '{OUT}/shape_segs.parquet'""").fetchall()[0])
print("done in %.0f s" % (time.time() - t0))
