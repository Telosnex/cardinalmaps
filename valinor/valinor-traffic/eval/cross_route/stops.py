"""Which stops (by GTFS stop ID) each shape serves on each of its segments, and whether any is a
timepoint.

`link_shape_stops.parquet` counts a shape's stops per link by class but not which stops they
are, and downtown blocks have several bays (3rd Ave & Pike St is three stop IDs), so two routes
with "one far-side stop" each may stop at different bays. Here each shape's stops come from
its trips' `stop_times.txt` (`shape_dist_traveled`, feet for KCM, rescaled so the shape's
`shapes.txt` length equals its last matched `end_m`, as in `turns.py`) and are assigned to the
shape segment whose [start_m, end_m) holds them.

Writes `seg_stops.parquet`: shape_id, shape_segment, stop_ids (sorted list), n_ids, timepoints
(how many of them are timepoints on any of the shape's trips); and prints how often the count
agrees with the Rust classification's (`shape_segs.stops`).

Usage: stops.py <static GTFS dir> <out dir>
"""
import sys

import duckdb

GTFS, OUT = sys.argv[1:3]
c = duckdb.connect()
c.sql(f"set threads=10; set memory_limit='8GB'; set temp_directory='{OUT}/tmp'")
c.sql(f"""create table st as
  select t.shape_id, s.stop_id, min(s.shape_dist_traveled::double) sdt, max(s.timepoint::int) tp
  from read_csv('{GTFS}/stop_times.txt', all_varchar=true) s
  join read_csv('{GTFS}/trips.txt', all_varchar=true) t using (trip_id)
  group by all""")
c.sql(f"""create table shp as select shape_id::varchar shape_id, max(shape_dist_traveled) sdt_max
          from read_csv('{GTFS}/shapes.txt') group by 1""")
c.sql(f"""create table segs as select * from '{OUT}/shape_segs.parquet'""")
c.sql("""create table pos as
  select st.shape_id, st.stop_id, st.tp, st.sdt / shp.sdt_max * m.end_max along_m
  from st join shp using (shape_id)
  join (select shape_id, max(end_m) end_max from segs group by 1) m using (shape_id)""")
c.sql(f"""copy (
  select g.shape_id, g.shape_segment,
    coalesce(list_sort(list(p.stop_id) filter (where p.stop_id is not null)), []) stop_ids,
    count(p.stop_id) n_ids, coalesce(sum(p.tp), 0) timepoints, any_value(g.stops) stops
  from segs g left join pos p on p.shape_id = g.shape_id and p.along_m >= g.start_m and p.along_m < g.end_m
  group by all) to '{OUT}/seg_stops.parquet' (format parquet)""")
print(c.sql(f"""select count(*), avg((n_ids = stops)::int) agree, avg((abs(n_ids - stops) <= 0)::int) ,
    count(*) filter (where n_ids > stops) more, count(*) filter (where n_ids < stops) fewer
    from '{OUT}/seg_stops.parquet'""").fetchall())
