"""Pair the shapes of different routes on each segment, matched in time, into pair sums.

For every segment, every two of its shape segments (a shape's pass over it) whose shapes belong
to different routes, and every time cell both have passages in, the cell's difference of means
is accumulated with the weight w = nA nB / (nA + nB) (the inverse variance of a difference of
two means with equal per-passage variance), per pair and period. Passages on the holiday
(day 65) are left out.

Cell keys (`--cell`):
- `dh`  (default): local date and hour;
- `dq`: local date and quarter hour (tighter in time, fewer matches);
- `dhs`: local date, hour, and vehicle series (first two digits of the vehicle ID), so both
  sides of every difference are the same kind of bus;
- `th`: day type and hour over all dates (the profile the pipeline uses).

Writes `pairs_<cell>.parquet`, one row per (segment, shape segment A, shape segment B, period)
with A's shape code < B's, holding
- `w`: sum of w; `du`, `dx`, `dc`: sum w (mean A - mean B) of `unflagged_s`,
  `crossing_s - flagged_s`, and `crossing_s`; `ua`, `ub`: sum w mean A / mean B (unflagged);
- `vu`: sum w^2 (sA^2 / nA + sB^2 / nB), the sampling variance of `du` (s^2 are each shape
  segment's pooled within-cell variances of `unflagged_s`);
- `du2`: sum w (mean A - mean B)^2 and `vcell`: sum w (sA^2 / nA + sB^2 / nB), for noise-
  corrected per-cell disagreement;
- for each side's passages with a flagged report (`f`) and without (`g`): `wfa`, `dfa`
  (A's flagged passages against all of B's), `wga`, `dga`, and the mirror `wfb`, `dfb`,
  `wgb`, `dgb` (B's flagged / unflagged passages against all of A's, sign B - A);
- `na`, `nb`: passages.
and `shape_seg_var.parquet`: the pooled within-cell variance per shape segment for this key.

Usage: pairs.py <cross-route dir> [--cell dh|dq|dhs|th] [--plant SEED]
  --plant SEED adds 10 s to `unflagged_s`, `crossing_s` of every passage of a shape segment with
  a scheduled stop on a random half of segments (chosen by SEED), and writes
  `pairs_<cell>_plant.parquet` and `plant_segments.parquet`.
"""
import argparse
import time

import duckdb

ap = argparse.ArgumentParser()
ap.add_argument("dir")
ap.add_argument("--cell", default="dh", choices=["dh", "dq", "dhs", "th"])
ap.add_argument("--plant", type=int, default=None)
a = ap.parse_args()
D = a.dir
t0 = time.time()
c = duckdb.connect()
c.sql(f"set memory_limit='12GB'; set threads=10; set preserve_insertion_order=false; set temp_directory='{D}/tmp'")

key = {"dh": "day, hour", "dq": "day, q15", "dhs": "day, hour, series", "th": "dt, hour"}[a.cell]
# Period: weekday slots as eval/bus common.py, 5 = weekend.
period = """case when dow >= 6 then 5 when hour < 6 or hour >= 22 then 0 when hour < 10 then 1
                 when hour < 15 then 2 when hour < 19 then 3 else 4 end"""
c.sql(f"""create view p0 as select *, case when dow = 6 then 1 when dow = 7 then 2 else 0 end dt,
            {period} period from '{D}/passages.parquet' where "day" <> 65 and route is not null""")
suffix = ""
if a.plant is not None:
    suffix = "_plant"
    c.sql(f"""create table plant as select segment_id from (select distinct segment_id from '{D}/shape_segs.parquet')
              where hash(segment_id + {a.plant}) % 2 = 0""")
    c.sql(f"copy plant to '{D}/plant_segments.parquet' (format parquet)")
    c.sql(f"""create view p as select p0.* replace (
                unflagged_s + case when pl.segment_id is not null and ss.stops > 0 then 10 else 0 end as unflagged_s,
                crossing_s + case when pl.segment_id is not null and ss.stops > 0 then 10 else 0 end as crossing_s)
              from p0 join '{D}/shape_segs.parquet' ss using (segment_id, shape, shape_segment)
              left join plant pl using (segment_id)""")
else:
    c.sql("create view p as select * from p0")

# Only segments with at least two routes matter.
c.sql(f"""create table multi as select segment_id from '{D}/shape_segs.parquet' where route is not null
          group by 1 having count(distinct route) >= 2""")
c.sql(f"""create table cells as
  select segment_id, shape, shape_segment, period, {key},
    count(*) n, sum(unflagged_s) su, sum(unflagged_s * unflagged_s) su2,
    sum(crossing_s - flagged_s) sx, sum(crossing_s) sc,
    count(*) filter (where flagged_s > 0) nf, coalesce(sum(unflagged_s) filter (where flagged_s > 0), 0) suf
  from p semi join multi using (segment_id)
  group by all""")
c.sql("""create table var as select segment_id, shape, shape_segment,
    greatest(sum(su2 - su * su / n) / nullif(sum(n - 1), 0), 1.0) s2
  from cells group by all""")
c.sql(f"copy var to '{D}/shape_seg_var{'_' + a.cell if a.cell != 'dh' else ''}{suffix}.parquet' (format parquet)")
c.sql(f"""create table cm as select c.*, su / n mu, sx / n mx, sc / n mc, v.s2,
    case when nf > 0 then suf / nf end muf, case when n > nf then (su - suf) / (n - nf) end mug, n - nf ng,
    r.route
  from cells c join var v using (segment_id, shape, shape_segment)
  join (select distinct shape, route from '{D}/shape_segs.parquet') r using (shape)""")
jk = " and ".join(f"a.{k.strip()} = b.{k.strip()}" for k in key.split(","))
c.sql(f"""copy (
  with j as (
    select a.segment_id, a.shape sa, a.shape_segment ssa, b.shape sb, b.shape_segment ssb, a.period,
      a.n * b.n / (a.n + b.n) w, a.mu - b.mu d, a.mx - b.mx dx, a.mc - b.mc dc, a.mu ua, b.mu ub,
      a.s2 / a.n + b.s2 / b.n v, a.n na, b.n nb,
      a.muf, a.mug, a.nf nfa, a.ng nga, b.muf mufb, b.mug mugb, b.nf nfb, b.ng ngb, a.mu mua, b.mu mub
    from cm a join cm b on a.segment_id = b.segment_id and {jk} and a.period = b.period
      and a.route <> b.route and a.shape < b.shape)
  select segment_id, sa, ssa, sb, ssb, period,
    sum(w) w, sum(w * d) du, sum(w * dx) dx, sum(w * dc) dc, sum(w * ua) ua, sum(w * ub) ub,
    sum(w * w * v) vu, sum(w * d * d) du2, sum(w * v) vcell, sum(na) na, sum(nb) nb,
    sum(case when nfa > 0 then nfa * nb / (nfa + nb) else 0 end) wfa,
    sum(case when nfa > 0 then nfa * nb / (nfa + nb) * (muf - mub) else 0 end) dfa,
    sum(case when nga > 0 then nga * nb / (nga + nb) else 0 end) wga,
    sum(case when nga > 0 then nga * nb / (nga + nb) * (mug - mub) else 0 end) dga,
    sum(case when nfb > 0 then nfb * na / (nfb + na) else 0 end) wfb,
    sum(case when nfb > 0 then nfb * na / (nfb + na) * (mufb - mua) else 0 end) dfb,
    sum(case when ngb > 0 then ngb * na / (ngb + na) else 0 end) wgb,
    sum(case when ngb > 0 then ngb * na / (ngb + na) * (mugb - mua) else 0 end) dgb
  from j group by all
) to '{D}/pairs_{a.cell}{suffix}.parquet' (format parquet)""")
print(c.sql(f"select count(*), count(distinct segment_id), sum(w), sum(na + nb) from '{D}/pairs_{a.cell}{suffix}.parquet'").fetchall()[0])
print("done in %.0f s" % (time.time() - t0))
