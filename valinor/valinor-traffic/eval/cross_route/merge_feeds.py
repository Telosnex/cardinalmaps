"""Merge several static GTFS feeds into one, with shape and trip IDs suffixed `@<feed dir name>`,
as the multi-feed `passages` run names them (Metro Transit's `650002001@static-2026-10-18`).

Writes `routes.txt`, `trips.txt`, `stop_times.txt`, and `shapes.txt` (only the columns the
cross-route scripts read) to the output directory.

Usage: merge_feeds.py <out dir> <name>=<feed dir> [<name>=<feed dir> ...]
"""
import os
import sys

import duckdb

OUT = sys.argv[1]
feeds = [a.split("=", 1) for a in sys.argv[2:]]
os.makedirs(OUT, exist_ok=True)
c = duckdb.connect()
u = lambda q: " union all ".join(q.format(n=n, d=d) for n, d in feeds)
c.sql(f"""copy (select route_id, any_value(agency_id) agency_id, any_value(route_short_name) route_short_name,
            any_value(route_desc) route_desc from ({u("select * from read_csv('{d}/routes.txt', all_varchar=true)")})
          group by route_id) to '{OUT}/routes.txt' (header)""")
c.sql(f"""copy ({u("select route_id, trip_id || '@{n}' trip_id, shape_id || '@{n}' shape_id from read_csv('{d}/trips.txt', all_varchar=true)")})
          to '{OUT}/trips.txt' (header)""")
c.sql(f"""copy ({u("select trip_id || '@{n}' trip_id, arrival_time, departure_time, stop_id, stop_sequence, shape_dist_traveled, timepoint from read_csv('{d}/stop_times.txt', all_varchar=true)")})
          to '{OUT}/stop_times.txt' (header)""")
c.sql(f"""copy ({u("select shape_id || '@{n}' shape_id, shape_pt_lat, shape_pt_lon, shape_pt_sequence, shape_dist_traveled from read_csv('{d}/shapes.txt', all_varchar=true)")})
          to '{OUT}/shapes.txt' (header)""")
print(c.sql(f"select count(*), count(distinct shape_id) from read_csv('{OUT}/trips.txt')").fetchall())
