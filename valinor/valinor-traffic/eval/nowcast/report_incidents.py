"""Print the Q4 tables from q4_incidents.py outputs.

Usage:
    uv run --with duckdb --with numpy --with pyarrow --with scipy report_incidents.py
"""

import json
import os

import duckdb
import numpy as np

from common import DATA

con = duckdb.connect()
con.sql(f"create view ep as select * from '{DATA}/incidents.parquet'")
summ = json.load(open(f"{DATA}/incidents.json"))
ndays = con.sql("select count(distinct \"day\") from ep").fetchall()[0][0]
print(f"# Episodes over {ndays} days: {summ['stretch_episodes']} stretch episodes, {summ['incidents']} merged incidents")
for k, (n, inside) in summ["alarms"].items():
    print(f"- detector {k}: {n} alarm onsets 05:00-01:00, {100 * inside / max(n, 1):.1f}% inside an episode window "
          f"({n / ndays:.0f} per day network-wide)")

if os.path.exists(f"{DATA}/incidents_null.json"):
    nl = json.load(open(f"{DATA}/incidents_null.json"))
    print(f"- shuffled-ratio null (noise only): {nl['stretch_episodes']} stretch episodes, {nl['incidents']} incidents "
          f"= {100 * nl['incidents'] / max(summ['incidents'], 1):.0f}% of the real count; null alarms {nl['alarms']}")
    print(con.sql(f"""
    select r.grp, r.n real_incidents, coalesce(z.n, 0) null_incidents, round(100 * coalesce(z.n, 0) / r.n, 0) null_pct
    from (select grp, count(distinct incident) n from ep group by grp) r
    left join (select grp, count(distinct incident) n from '{DATA}/incidents_null.parquet' group by grp) z using (grp)
    order by r.n desc""").to_df().to_markdown(index=False))

# one row per incident: earliest onset, longest duration, its stretches
con.sql("""
create view inc as
select incident, any_value(date) date, min(onset_s) onset_s, arg_min(local, onset_s) local,
       count(*) stretches, max(dur_lo_min) dur_lo_min, max(dur_hi_min) dur_hi_min,
       max(peak_ratio) peak_ratio, arg_min(grp, onset_s) grp, arg_min(road_class, onset_s) road_class,
       arg_min(sid, onset_s) sid, arg_min(period, onset_s) period, min(lat1_min) lat1_min, min(lat2_min) lat2_min,
       bool_or(fired_before) fired_before, max(slow_vehicles) slow_vehicles,
       min(least(from_start_m, to_end_m)) end_dist_m, arg_min(lat, onset_s) lat, arg_min(lon, onset_s) lon
from ep group by incident
""")
print("\n## Incidents per day and duration by group (merged incidents)\n")
print(con.sql(f"""
select grp, count(*) incidents, round(count(*) / {ndays}, 1) per_day,
       quantile_cont(dur_lo_min, 0.5) dur_p50, quantile_cont(dur_lo_min, 0.9) dur_p90,
       quantile_cont(coalesce(dur_hi_min, dur_lo_min), 0.5) dur_hi_p50,
       round(avg((dur_lo_min >= 30)::int) * 100, 1) pct_ge_30min,
       round(avg((end_dist_m < 300)::int) * 100, 1) pct_at_route_end
from inc group by grp order by incidents desc
""").to_df().to_markdown(index=False))
print("\n## By period\n")
print(con.sql(f"""
select period, count(*) incidents, round(count(*) / {ndays}, 1) per_day, quantile_cont(dur_lo_min, 0.5) dur_p50,
       quantile_cont(lat1_min, 0.5) lat1_p50, quantile_cont(lat2_min, 0.5) lat2_p50
from inc group by period order by incidents desc
""").to_df().to_markdown(index=False))
print("\n## Duration distribution (lower bound, minutes), merged incidents\n")
print(con.sql("""
select case when dur_lo_min <= 10 then 'a 10' when dur_lo_min <= 15 then 'b 15' when dur_lo_min <= 30 then 'c 20-30'
            when dur_lo_min <= 60 then 'd 35-60' when dur_lo_min <= 120 then 'e 65-120' else 'f >120' end bucket,
       count(*) n, round(100 * count(*) / sum(count(*)) over (), 1) pct
from inc group by bucket order by bucket
""").to_df().to_markdown(index=False))
print("\n## Detection latency after onset (minutes), merged incidents, excluding ones already alarmed before onset\n")
print(con.sql("""
select grp, count(*) n,
       quantile_cont(lat1_min, 0.25) d1_p25, quantile_cont(lat1_min, 0.5) d1_p50, quantile_cont(lat1_min, 0.9) d1_p90,
       round(100 * avg((lat1_min is null)::int), 1) d1_missed_pct,
       quantile_cont(lat2_min, 0.5) d2_p50, quantile_cont(lat2_min, 0.9) d2_p90,
       round(100 * avg((lat2_min is null)::int), 1) d2_missed_pct,
       round(100 * avg((lat1_min <= dur_lo_min / 2)::int), 1) d1_in_first_half_pct
from inc where not fired_before group by grp order by n desc
""").to_df().to_markdown(index=False))
print("\n## Examples: longest multi-stretch incidents away from route ends\n")
print(con.sql("""
select date, local, grp, road_class, sid, stretches, dur_lo_min, dur_hi_min, round(peak_ratio, 1) peak_ratio,
       slow_vehicles, round(lat1_min, 1) lat1_min, round(lat2_min, 1) lat2_min, round(lat, 4) lat, round(lon, 4) lon
from inc where end_dist_m >= 300 and stretches >= 2
order by dur_lo_min * stretches desc limit 12
""").to_df().to_markdown(index=False))

if os.path.exists(f"{DATA}/incidents_planted.json"):
    pl = json.load(open(f"{DATA}/incidents_planted.json"))["planted"]
    found = np.array([p["found"] for p in pl])
    l1 = np.array([p["lat1_min"] for p in pl if p["lat1_min"] is not None])
    l2 = np.array([p["lat2_min"] for p in pl if p["lat2_min"] is not None])
    hit = np.array([p["n_hit"] for p in pl])
    print(f"\n## Planted incidents (x3, 30 min, 1 km): {len(pl)} planted, {100 * found.mean():.0f}% found as episodes; "
          f"among planted with >= 2 affected passages: {100 * found[hit >= 2].mean():.0f}%")
    print(f"- D1 latency from planted start: p25 {np.percentile(l1, 25):.1f}, p50 {np.median(l1):.1f}, p90 {np.percentile(l1, 90):.1f} min (n={len(l1)})")
    print(f"- D2 latency from planted start: p25 {np.percentile(l2, 25):.1f}, p50 {np.median(l2):.1f}, p90 {np.percentile(l2, 90):.1f} min (n={len(l2)})")
