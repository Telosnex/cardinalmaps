"""Flatten `valinor-traffic passages` output into one compact table for the bus evaluations.

Reads every `passages/<day>.parquet` and `stretches.parquet` and writes, to the output
directory:

- `passages.parquet`: one row per passage, sorted by stretch and entry time, with
  - `stretch_id`, `run` (dense ID of `(start_date, trip_id, vehicle_id)`), `trip` (dense ID of
    `trip_id`, the scheduled trip, for Y3's same-trip reference),
  - `day` (local date of the passage's midpoint, as days since Monday 2026-09-07, so
    `week = day // 7` is the calendar week, Monday to Sunday), `dow` (1 = Monday, from the
    Rust `local_weekday`), `hour` (`local_hour`), `q15` (local quarter hour of the midpoint,
    0 to 95),
  - `crossing_s`, `unflagged_s`, `flagged_s`, `reports`, `max_report_gap_s` as written.
- `stretches.parquet`: a copy of the stretch table with `road_class` also as a small code.

Local time is America/Los_Angeles (duckdb's ICU), checked against the Rust `local_hour` and
`local_weekday`; the script fails if more than 0.01% disagree.

Usage: prep.py <passages-rhd dir> <out dir>
"""
import sys
import time

import duckdb

SRC, OUT = sys.argv[1:3]
t0 = time.time()
c = duckdb.connect()
c.sql("set memory_limit='8GB'; set threads=16; set TimeZone='America/Los_Angeles'; set preserve_insertion_order=false")
c.sql(f"""create view raw as select *, to_timestamp((enter_ts + exit_ts) // 2) mid_t
          from '{SRC}/passages/*.parquet'""")
c.sql("""create table runs as select start_date, trip_id, vehicle_id,
           (row_number() over (order by start_date, trip_id, vehicle_id) - 1)::uinteger run
         from (select distinct start_date, trip_id, vehicle_id from raw)""")
c.sql("""create table trips as select trip_id, (row_number() over (order by trip_id) - 1)::uinteger trip
         from (select distinct trip_id from raw)""")
check = c.sql("""select count(*) n,
    count(*) filter (where hour(mid_t) <> local_hour) bad_hour,
    count(*) filter (where isodow(mid_t) <> local_weekday) bad_dow
  from raw""").fetchall()[0]
print("passages %d, local hour mismatches %d, weekday mismatches %d" % check)
if check[1] + check[2] > 1e-4 * check[0]:
    sys.exit("local time disagrees with the Rust local_hour / local_weekday")
c.sql(f"""copy (
  select p.stretch_id, r.run, t.trip,
    date_diff('day', date '2026-09-07', cast(p.mid_t as date))::utinyint "day",
    p.local_weekday dow, p.local_hour "hour",
    (4 * hour(p.mid_t) + minute(p.mid_t) // 15)::utinyint q15,
    p.crossing_s, p.unflagged_s::float unflagged_s, p.flagged_s::float flagged_s,
    p.reports::usmallint reports, p.max_report_gap_s::smallint max_report_gap_s
  from raw p
  join runs r using (start_date, trip_id, vehicle_id)
  join trips t using (trip_id)
  order by p.stretch_id, p.enter_ts, r.run
) to '{OUT}/passages.parquet' (format parquet, compression zstd, row_group_size 1000000)""")
c.sql(f"""copy (
  select *, case road_class when 'Motorway' then 0 when 'Trunk' then 1 when 'Primary' then 2
      when 'Secondary' then 3 when 'Tertiary' then 4 when 'Unclassified' then 5
      when 'Residential' then 6 else 7 end::utinyint class_code
  from '{SRC}/stretches.parquet' order by stretch_id
) to '{OUT}/stretches.parquet' (format parquet)""")
print(c.sql(f"""select count(*), min("day"), max("day"), count(distinct run), count(distinct trip) from '{OUT}/passages.parquet'""").fetchall()[0])
print("done in %.0f s" % (time.time() - t0))
