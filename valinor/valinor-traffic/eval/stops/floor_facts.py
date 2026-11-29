"""Facts on the running-time floor (0.8 x default time; `running_inputs.py`'s FLOOR), no fix:
which stretch-bins sit on it, why, and how many covered edge-bins the tiles hold on it.

1. Stretch-bins (`running_inputs.py`'s own computation, repeated here): clamped at the floor,
   by road class and by weekday slot, passage-weighted; split by cause: `fast` where the bus's
   own time (control delays still in) is already under the default time (the bus beat the
   tile's default speed: defaults too slow), against `delays` where only taking out the table's
   control delays pushes it under (the stretch-average delay exceeds what the bus lost).
   Also the bus speed over the default speed, the delay share of bus time, and signals per km.
2. Covered edge-bins (classes the regression covers; not Motorway), as `write-separated`
   writes them with `--running-speed`: the running bus pace pooled per edge (`--ratios`),
   then per-km (the fit's bus_stop_s_per_km), per-stop without the floor, and per-stop with
   the floor after the stop seconds (`covered_running_seconds_per_stop`). Counted on the floor
   when within 0.5% of 0.8 x the edge's default pace, and below it.

Usage: floor_facts.py <ratios dir> <shape_edges.csv> <stops.csv> <bus_edge_speeds.csv>
                      <control_facts.csv> <control_delays.csv> <running ratios dir> <fit.csv>
                      <edge_stop_effects.parquet>
"""
import sys

import duckdb
import numpy as np

RD, SE, ST, SP, CF, CD, RR, FIT, SEF = sys.argv[1:10]
SLOT_OF_HOUR = {h: ("night" if h < 6 or h >= 22 else "am_peak" if h < 10 else "midday" if h < 15
                    else "pm_peak" if h < 19 else "evening") for h in range(24)}

c = duckdb.connect()
c.sql("set memory_limit='4GB'")
c.sql(f"create table se as select shape_id, seq, edge_id, shape_start_m, shape_end_m from read_csv_auto('{SE}', types={{'shape_id': 'VARCHAR'}})")
c.sql(f"create table sp as select edge_id, speed_kph from read_csv_auto('{SP}')")
c.sql(f"create table st as select shape_id, shape_m::double shape_m, class from read_csv_auto('{ST}', types={{'shape_id': 'VARCHAR', 'shape_m': 'VARCHAR'}}) where class <> 'class'")
# Costing's table groups (see control_cv.py's F_d form).
c.sql(f"""create table cf as select shape_id, seq,
  case when control = 'signal' then
    'signal_' || case when approach = 'minor' then 'minor' when approach = 'major_across_major' then 'major_xmajor'
      else 'major_xminor' end || '_' ||
      case when movement in ('end', 'unknown') then 'straight' when movement = 'reverse' then 'left' else movement end
  else
    'stop_sign_' || case when approach = 'minor' then 'minor' else 'major' end || '_' ||
      case when movement in ('straight', 'end', 'unknown') then 'straight' else 'turn' end
  end grp
  from read_csv_auto('{CF}', types={{'shape_id': 'VARCHAR'}})""")
c.sql(f"create table cd as select slot, \"group\" grp, delay_s from read_csv_auto('{CD}') where slot <> 'untimed'")
c.sql("create table slots as select * from (values " + ", ".join(f"({h}, '{s}')" for h, s in SLOT_OF_HOUR.items()) + ") t(hour, slot)")
c.sql(f"create table sr as select * from '{RD}/stretch_ratios.parquet'")
# Per stretch: its controls by group.
c.sql("""create table sc as
  select s.shape_id, s.stretch, cf.grp, count(*) n
  from (select distinct shape_id, stretch, first_seq, last_seq from sr) s
  join cf on cf.shape_id = s.shape_id and cf.seq between s.first_seq and s.last_seq
  group by all""")
# Per stretch-bin: the delay to take out.
c.sql("""create table sd as
  select sr.shape_id, sr.stretch, sr.day_type, sr.hour, coalesce(sum(sc.n * cd.delay_s), 0) delay_s
  from sr join slots using (hour)
  left join sc on sc.shape_id = sr.shape_id and sc.stretch = sr.stretch
  left join cd on cd.slot = slots.slot and cd.grp = sc.grp
  group by all""")
c.sql("""create table feat as
  select s.shape_id, s.stretch,
    sum((se.shape_end_m - se.shape_start_m) * 3.6 / sp.speed_kph) base_s,
    count(*) filter (where sp.speed_kph is null) missing,
    min(se.shape_start_m) a, max(se.shape_end_m) b
  from (select distinct shape_id, stretch, first_seq, last_seq from sr) s
  join se on se.shape_id = s.shape_id and se.seq between s.first_seq and s.last_seq
  left join sp on sp.edge_id = se.edge_id
  group by all""")
c.sql("""create table feat2 as select f.*,
    count(st.shape_m) filter (where st.class = 'mid_block') n_mid,
    count(st.shape_m) filter (where st.class = 'near_side') n_near,
    count(st.shape_m) filter (where st.class = 'far_side') n_far,
    count(st.shape_m) filter (where st.class in ('other', 'both')) n_other,
    count(st.shape_m) filter (where st.class = 'both') n_both,
    count(st.shape_m) filter (where st.class = 'other') n_oth
  from feat f left join st on st.shape_id = f.shape_id and st.shape_m >= f.a and st.shape_m < f.b
  where f.missing = 0 group by all""")
# A stretch-bin's running time is at least FLOOR times its default (tile speed) time: where the
# table's delays exceed what buses take (coordinated lights, signal priority), the running time
# would otherwise fall to the 130 km/h cap and draw routes. 130 km/h where speeds are missing.
FLOOR = 0.8
c.sql(f"""create table fl as select shape_id, stretch,
  case when missing = 0 then {FLOOR} * base_s end floor_s from feat""")
c.sql("""create table srr as
  select sr.*, sd.delay_s, sr.length_m * 3.6 / sr.bus_kph bus_s,
    greatest(sr.length_m * 3.6 / sr.bus_kph - sd.delay_s, sr.length_m * 3.6 / 130, coalesce(fl.floor_s, 0)) run_s,
    sr.length_m * 3.6 / sr.bus_kph - sd.delay_s < greatest(sr.length_m * 3.6 / 130, coalesce(fl.floor_s, 0)) clamped
  from sr join sd using (shape_id, stretch, day_type, hour) left join fl using (shape_id, stretch)
  where sr.bus_kph > 0 and isfinite(sr.bus_kph)""")

c.sql("""create table s2 as select srr.*, f.base_s, fl.floor_s, sp_sig.sig_per_km,
    case when not clamped then 'not' when bus_s < base_s then 'fast' else 'delays' end cause
  from srr join feat f using (shape_id, stretch) join fl using (shape_id, stretch)
  left join (select s.shape_id, s.stretch, count(*) filter (where cf.grp like 'signal%') * 1000.0 / any_value(s.length_m) sig_per_km
             from (select distinct shape_id, stretch, first_seq, last_seq, length_m from sr) s
             left join cf on cf.shape_id = s.shape_id and cf.seq between s.first_seq and s.last_seq group by all) sp_sig
    using (shape_id, stretch)""")
print("== 1. stretch-bins on the running floor (passage-weighted shares; bins in parentheses)")
q = lambda by: f"""select {by}, count(*) bins,
    round(100.0 * sum(passages) filter (where cause <> 'not') / sum(passages), 1) on_floor_pct,
    round(100.0 * count(*) filter (where cause <> 'not') / count(*), 1) on_floor_bins_pct,
    round(100.0 * sum(passages) filter (where cause = 'fast') / sum(passages), 1) fast_pct,
    round(100.0 * sum(passages) filter (where cause = 'delays') / sum(passages), 1) delays_pct,
    round(median(base_s / bus_s) filter (where cause <> 'not'), 2) bus_over_default_speed_floored,
    round(median(base_s / bus_s) filter (where cause = 'not'), 2) bus_over_default_speed_other,
    round(median(delay_s / bus_s) filter (where cause = 'delays'), 2) delay_share_floored,
    round(median(delay_s / bus_s) filter (where cause = 'not'), 2) delay_share_other,
    round(median(sig_per_km) filter (where cause <> 'not'), 1) sig_km_floored,
    round(median(sig_per_km) filter (where cause = 'not'), 1) sig_km_other,
    round(100.0 * avg(bus_lane::int) filter (where cause <> 'not'), 1) bus_lane_pct_floored
  from s2 join slots using (hour) group by all order by 1"""
print(c.sql(q("road_class")).show(max_width=300, max_rows=50) or "")
print(c.sql(q("case when day_type <> 'weekday' then 'weekend' else slot end period")).show(max_width=300) or "")
print(c.sql(q("case when hour < 10 then '0' || hour else hour::varchar end hr")).show(max_width=300, max_rows=30) or "")

print("== 2. covered edge-bins on (and under) the 0.8 x default floor, as written with --running-speed")
c.sql(f"""create table fit as select road_class, day_type, hour, bus_stop_s_per_km::double k
          from read_csv('{FIT}', all_varchar=true, header=true)""")
c.sql(f"""create table eb as
  select er.edge_id, er.road_class, er.day_type, er.hour, er.passages, 3.6 / er.bus_kph bp, se.stop_s_per_m p,
    0.8 * 3.6 / sp.speed_kph fp, 3.6 / 130 cp, greatest(coalesce(fb.k, fd.k, fa.k, 0), 0) / 1000 kp
  from '{RR}/edge_ratios.parquet' er
  join '{SEF}' se using (edge_id, day_type, hour)
  join sp on sp.edge_id = er.edge_id
  left join fit fb on fb.road_class = er.road_class and fb.day_type = er.day_type and fb.hour = er.hour::varchar
  left join fit fd on fd.road_class = er.road_class and fd.day_type = er.day_type and fd.hour = 'all'
  left join fit fa on fa.road_class = er.road_class and fa.day_type = 'all' and fa.hour = 'all'
  where er.road_class <> 'Motorway'""")
c.sql("""create table eb2 as select *, bp input, greatest(bp - kp, cp) per_km, greatest(bp - p, cp) per_stop,
    greatest(bp - p, cp, fp) per_stop_floor from eb""")
cols = ", ".join(f"""count(*) filter (where abs({v} / fp - 1) < 0.005) {v}_on,
    count(*) filter (where {v} < fp * 0.995) {v}_under""" for v in ["input", "per_km", "per_stop", "per_stop_floor"])
print(c.sql(f"select count(*) edge_bins, {cols} from eb2").show(max_width=300) or "")
print(c.sql(f"select road_class, count(*) edge_bins, {cols} from eb2 group by 1 order by 1").show(max_width=300) or "")
