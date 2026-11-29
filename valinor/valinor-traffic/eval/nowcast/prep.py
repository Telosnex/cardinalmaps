"""Prepare the nowcast backtest inputs from the passages archive.

Reads `passages-rhd/` and writes, under OUT:

- `passages.parquet`: every passage with its operating day, seconds since that day's 03:00 local,
  the leave-one-week-out (LOWO) historical expectation `e` of its sampled car-relevant time
  (`unflagged_s`), and a vehicle half (0/1, from a hash of `vehicle_id`).
- `days.parquet`: the operating days, their week and day type.
- `stretch_meta.parquet`: per stretch, the road class group, bus lane flag, length, shape, and
  along-shape position, plus a midpoint lon/lat from the static GTFS shape.
- `overlap.parquet`: pairs of stretches (including each with itself) sharing graph edges, with
  the shared length in metres.

The historical profile is the one the model uses: mean `unflagged_s` per passage for
(stretch, day type, local hour), where day type is weekday / Saturday / Sunday. For a passage in
week w the profile is fitted on all other weeks only. Sparse cells are shrunk toward the stretch's
LOWO hour mean over all day types, and that toward the stretch's LOWO overall mean, each with a
prior strength of K passages.

An operating day runs from 03:00 local to 03:00 local the next day, so night service stays with
the day it belongs to; times are real elapsed seconds since that 03:00 (the DST day is 25 h).

Usage:
    uv run --with duckdb --with numpy --with pyarrow prep.py [PASSAGES_DIR] [OUT]
"""

import sys

import duckdb

SRC = sys.argv[1] if len(sys.argv) > 1 else "/mnt/maps/cardinal/gtfsrt-traffic/kcm/passages-rhd"
OUT = sys.argv[2] if len(sys.argv) > 2 else "/mnt/maps/cardinal/gtfsrt-traffic/kcm/nowcast"
SHAPES = "/mnt/maps/cardinal/gtfsrt-traffic/kcm/static/current/shapes.txt"
K = 10.0  # prior strength, in passages, for profile shrinkage
TZ = "America/Los_Angeles"

con = duckdb.connect()
con.sql("set threads=10; set memory_limit='12GB'; set preserve_insertion_order=false")

con.sql(f"""
create table raw as
select stretch_id sid, vehicle_id, enter_ts, exit_ts, unflagged_s u, crossing_s c, reports, local_hour lh,
       cast(timezone('{TZ}', to_timestamp(enter_ts)) - interval 3 hour as date) ops_date
from read_parquet('{SRC}/passages/*.parquet')
""")

con.sql(f"""
create table days as
with d as (select distinct ops_date from raw)
select ops_date,
       (row_number() over (order by ops_date) - 1)::utinyint dy,
       epoch(timezone('{TZ}', ops_date + interval 3 hour))::bigint day_start,
       isodow(ops_date)::utinyint dow,
       (case when isodow(ops_date) <= 5 then 0 when isodow(ops_date) = 6 then 1 else 2 end)::utinyint dt,
       -- weeks run Monday to Sunday
       (date_diff('week', date_trunc('week', date '2026-09-09'), date_trunc('week', ops_date)))::utinyint wk,
       (select count(*) from raw r where r.ops_date = d.ops_date) n
from d
""")
con.sql(f"copy days to '{OUT}/days.parquet'")
print(con.sql("select wk, count(*) as n_days, min(ops_date), max(ops_date), sum(n) from days group by wk order by wk"))

con.sql("""
create table p as
select r.sid, d.dy, d.wk, d.dt, r.lh,
       (r.enter_ts - d.day_start)::integer t_in, (r.exit_ts - d.day_start)::integer t_out,
       r.u::float u, r.c::float c, r.reports::usmallint reports,
       (hash(r.vehicle_id) % 2)::utinyint half,
       dense_rank() over (order by r.vehicle_id)::usmallint veh
from raw r join days d using (ops_date)
""")
con.sql("drop table raw")

# Leave-one-week-out profiles, totals minus the passage's own week: of the sampled car-relevant
# time u (the historical model's measure) and, for use as alternative live evidence only, of the
# interpolated crossing time c.
for col in ("u", "c"):
    con.sql(f"""
    create table cell_{col} as select sid, dt, lh, wk, sum({col}) s, count(*) n from p group by all;
    create table cell_t_{col} as select sid, dt, lh, sum(s) s, sum(n) n from cell_{col} group by all;
    create table hr_{col} as select sid, lh, wk, sum(s) s, sum(n) n from cell_{col} group by all;
    create table hr_t_{col} as select sid, lh, sum(s) s, sum(n) n from hr_{col} group by all;
    create table st_{col} as select sid, wk, sum(s) s, sum(n) n from cell_{col} group by all;
    create table st_t_{col} as select sid, sum(s) s, sum(n) n from st_{col} group by all;
    """)
    # Expected time per (sid, dt, lh, held-out week).
    con.sql(f"""
    create table prof_{col} as
    with weeks as (select distinct wk from days),
    g as (
      select t.sid, w.wk, (t.s - coalesce(x.s, 0)) s, (t.n - coalesce(x.n, 0)) n
      from st_t_{col} t cross join weeks w left join st_{col} x on x.sid = t.sid and x.wk = w.wk),
    gm as (select sid, wk, case when n > 0 then s / n end m from g),
    h as (
      select t.sid, t.lh, w.wk, (t.s - coalesce(x.s, 0)) s, (t.n - coalesce(x.n, 0)) n
      from hr_t_{col} t cross join weeks w
      left join hr_{col} x on x.sid = t.sid and x.lh = t.lh and x.wk = w.wk),
    hm as (select h.sid, h.lh, h.wk, (h.s + {K} * gm.m) / (h.n + {K}) m
           from h join gm using (sid, wk)),
    c as (
      select t.sid, t.dt, t.lh, w.wk, (t.s - coalesce(x.s, 0)) s, (t.n - coalesce(x.n, 0)) n
      from cell_t_{col} t cross join weeks w
      left join cell_{col} x on x.sid = t.sid and x.dt = t.dt and x.lh = t.lh and x.wk = w.wk)
    select c.sid, c.dt, c.lh, c.wk, ((c.s + {K} * hm.m) / (c.n + {K}))::float e, c.n n_train
    from c join hm using (sid, lh, wk)
    """)

con.sql(f"""
copy (
  select p.sid, p.dy, p.dt, p.t_in, p.t_out, p.u, pu.e, pu.n_train::integer n_train,
         p.c, pc.e::float ec, p.reports, p.half, p.veh, p.lh
  from p join prof_u pu using (sid, dt, lh, wk) join prof_c pc using (sid, dt, lh, wk)
  where pu.e is not null and pc.e is not null
  order by p.dy, p.t_out
) to '{OUT}/passages.parquet' (compression zstd)
""")
print(con.sql(f"""
select count(*), avg(u), avg(e), sum(u)/sum(e), avg(n_train), avg((n_train < 10)::int)
from '{OUT}/passages.parquet'"""))

# Stretch overlap through shared graph edges, and metadata.
con.sql(f"""
copy (
  select a.stretch_id a, b.stretch_id b, sum(least(a.length_m, b.length_m))::float shared_m
  from '{SRC}/stretch_edges.parquet' a join '{SRC}/stretch_edges.parquet' b using (edge_id)
  group by all
) to '{OUT}/overlap.parquet'
""")
con.sql(f"""
create table sh as
select shape_id::varchar shape_id, shape_pt_sequence seq, shape_pt_lat lat, shape_pt_lon lon
from read_csv('{SHAPES}')
""")
con.sql("""
create table shd as
with x as (
  select *, lag(lat) over w plat, lag(lon) over w plon from sh window w as (partition by shape_id order by seq))
select shape_id, seq, lat, lon,
  sum(coalesce(6371000 * 2 * asin(sqrt(pow(sin(radians(lat - plat) / 2), 2)
      + cos(radians(lat)) * cos(radians(plat)) * pow(sin(radians(lon - plon) / 2), 2))), 0))
    over (partition by shape_id order by seq) d
from x
""")
con.sql(f"""
copy (
  with s as (select *, (start_m + end_m) / 2 mid_m from '{SRC}/stretches.parquet'),
  m as (
    select s.stretch_id, arg_min(shd.lat, abs(shd.d - s.mid_m)) lat, arg_min(shd.lon, abs(shd.d - s.mid_m)) lon
    from s join shd using (shape_id) group by s.stretch_id)
  select s.stretch_id sid, s.shape_id, s.stretch, s.start_m, s.end_m, s.length_m, s.road_class, s.bus_lane,
         case when s.road_class in ('Motorway', 'Trunk') then 'motorway/trunk'
              when s.road_class = 'Primary' then 'primary'
              when s.road_class = 'Secondary' then 'secondary'
              when s.road_class = 'Tertiary' then 'tertiary'
              else 'local' end cls,
         case when s.bus_lane then 'bus lane' else
         case when s.road_class in ('Motorway', 'Trunk') then 'motorway/trunk'
              when s.road_class = 'Primary' then 'primary'
              when s.road_class = 'Secondary' then 'secondary'
              when s.road_class = 'Tertiary' then 'tertiary'
              else 'local' end end grp,
         m.lat, m.lon
  from s join m using (stretch_id) order by sid
) to '{OUT}/stretch_meta.parquet'
""")
print(con.sql(f"select grp, count(*), avg(length_m) from '{OUT}/stretch_meta.parquet' group by grp order by grp"))
print(con.sql(f"select count(*), sum((a=b)::int) from '{OUT}/overlap.parquet'"))
