"""Running-speed inputs for `write-separated --running-speed`: bus times with the fitted control
delays (costing's table) taken out. No Stadia.

A copy of `kcm/priors/scripts/running_inputs.py` (which made `control-delays-rhd/running_fit_rhd.csv`
and `ratios-running-rhd/`), kept here with two additions. `--control-scales <scales.csv>` (from
`valinor-traffic control-scales`) takes out only each approach's share of the table's delay,
phi x delay by weekday / weekend and slot (approaches the file doesn't list: phi = 1), which is what
`valinor-server --control-scales` charges back; the floor is as before. Only the edge ratios
(step 1) change: the running fit (step 2) keeps the table as is, because the priors it gives go
on edges buses don't cover, whose approaches the file doesn't list and costing charges the whole
table at. `--fixed-stop-seconds` fixes the fit's
bus-stop terms at the cross-route measurement (`valinor_traffic::stop_effects::StopSeconds::MEASURED`:
mid-block 2.34, far-side 3.74, near-side 0, both 1.95, other 4.96 s per stop) instead of fitting
them: they come off the response, and the time factor is fitted on the rest (as
`fit-separated --fixed-stop-seconds` does for the full regression). `bus_stop_s_per_km` is then
those seconds per passage-weighted km. Without the flag the output is the original's. The edge
ratios (step 1) don't depend on it.

1. ratios-running/edge_ratios.parquet (running time floored at 0.8 x default time): as `ratios`' edge_ratios.parquet, but each stretch-bin's
   pace has the delays at its controls (by slot, control, approach, and movement, from
   control_facts.csv) taken out before stretches are pooled per edge (passage-weighted, as
   `ratios` pools them). Bus times are stretch averages, so the delay comes out of the whole
   stretch evenly, not out of the last 100 m. `ratio` and `bus_lane` are copied unchanged.
   class_priors.csv is copied.
2. running_fit.csv: `fit-separated`'s table with control terms at 0: per road class and bin
   (day type and hour, day type, overall; >= 200 rows), WLS of (bus seconds - control delays) on
   default time and bus stops by kind, giving time_factor and bus_stop_s_per_km.

Usage: running_inputs.py <ratios dir> <shape_edges.csv> <stops.csv> <bus_edge_speeds.csv>
                         <control_facts.csv> <control_delays.csv> <out ratios dir> <out fit.csv>
                         [--fixed-stop-seconds] [--control-scales <scales.csv>]
"""
import csv, os, shutil, sys

import duckdb
import numpy as np

RD, SE, ST, SP, CF, CD, OUT_R, OUT_FIT = sys.argv[1:9]
FIXED, SCALES = False, None
rest = sys.argv[9:]
while rest:
    if rest[0] == "--fixed-stop-seconds":
        FIXED, rest = True, rest[1:]
    elif rest[0] == "--control-scales" and len(rest) > 1:
        SCALES, rest = rest[1], rest[2:]
    else:
        sys.exit(f"unknown arguments {rest}")
# Seconds per stop, by the columns of feat2: n_mid, n_near, n_far, n_both, n_oth.
STOP_S = np.array([2.34, 0.0, 3.74, 1.95, 4.96])
SLOT_OF_HOUR = {h: ("night" if h < 6 or h >= 22 else "am_peak" if h < 10 else "midday" if h < 15
                    else "pm_peak" if h < 19 else "evening") for h in range(24)}

c = duckdb.connect()
c.sql("set memory_limit='4GB'")
c.sql(f"create table se as select shape_id, seq, edge_id, shape_start_m, shape_end_m from read_csv_auto('{SE}', types={{'shape_id': 'VARCHAR'}})")
c.sql(f"create table sp as select edge_id, speed_kph from read_csv_auto('{SP}')")
c.sql(f"create table st as select shape_id, shape_m::double shape_m, class from read_csv_auto('{ST}', types={{'shape_id': 'VARCHAR', 'shape_m': 'VARCHAR'}}) where class <> 'class'")
# Costing's table groups (see control_cv.py's F_d form).
c.sql(f"""create table cf as select shape_id, seq, edge_id,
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
if SCALES:
    # The scaled delay: each control's table delay times its approach's phi for the bin's day
    # kind and slot (costing's `valinor_sif::control_scales::scale_slot`).
    c.sql(f"""create table cs as unpivot (select * exclude (end_node_id, opposing_local_index, passages)
        from read_csv_auto('{SCALES}')) on columns(* exclude (edge_id)) into name skey value phi""")
    c.sql("""create table sce as
      select s.shape_id, s.stretch, cf.grp, cf.edge_id, count(*) n
      from (select distinct shape_id, stretch, first_seq, last_seq from sr) s
      join cf on cf.shape_id = s.shape_id and cf.seq between s.first_seq and s.last_seq
      group by all""")
    c.sql("""create table sds as
      select sr.shape_id, sr.stretch, sr.day_type, sr.hour,
        coalesce(sum(sce.n * cd.delay_s * coalesce(cs.phi, 1.0)), 0) delay_s
      from sr join slots using (hour)
      left join sce on sce.shape_id = sr.shape_id and sce.stretch = sr.stretch
      left join cd on cd.slot = slots.slot and cd.grp = sce.grp
      left join cs on cs.edge_id = sce.edge_id
        and cs.skey = case when sr.day_type = 'weekday' then 'weekday_' else 'weekend_' end || slots.slot
      group by all""")
    print("control scales:", c.sql("""select count(*) bins, round(sum(a.delay_s) / sum(t.delay_s), 4) scaled_over_table,
        count(*) filter (where a.delay_s > t.delay_s + 1e-9) above_table
      from sds a join sd t using (shape_id, stretch, day_type, hour)""").fetchall())
else:
    c.sql("create table sds as select * from sd")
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
# delay_s is the table's (for the running fit); run_s takes out the scaled delay (the same
# without --control-scales).
c.sql("""create table srr as
  select sr.*, sd.delay_s, sds.delay_s run_delay_s, sr.length_m * 3.6 / sr.bus_kph bus_s,
    greatest(sr.length_m * 3.6 / sr.bus_kph - sds.delay_s, sr.length_m * 3.6 / 130, coalesce(fl.floor_s, 0)) run_s,
    sr.length_m * 3.6 / sr.bus_kph - sds.delay_s < greatest(sr.length_m * 3.6 / 130, coalesce(fl.floor_s, 0)) clamped
  from sr join sd using (shape_id, stretch, day_type, hour) join sds using (shape_id, stretch, day_type, hour)
  left join fl using (shape_id, stretch)
  where sr.bus_kph > 0 and isfinite(sr.bus_kph)""")
print(c.sql("""select count(*) bins, sum(clamped::int) clamped, round(sum(passages * delay_s) / sum(passages * bus_s), 3) delay_share,
  round(sum(passages * (bus_s - run_s)) / sum(passages * bus_s), 3) taken_out_share
  from srr"""))
print(c.sql("""select slot, round(sum(passages * delay_s) / sum(passages * bus_s), 3) delay_share
  from srr join slots using (hour) where day_type = 'weekday' group by all order by 1"""))

# Edge paces, pooled as `ratios` pools them: passage-weighted pace (s/m) over the stretches
# containing the edge. Checked against edge_ratios' bus_kph first, without delays taken out.
c.sql("""create table se2 as select se.shape_id, se.seq, se.edge_id from se where se.shape_end_m > se.shape_start_m""")
c.sql("""create table ep as
  select se2.edge_id, srr.day_type, srr.hour, sum(srr.passages) passages,
    sum(srr.passages * srr.bus_s / srr.length_m) / sum(srr.passages) bus_pace,
    sum(srr.passages * srr.run_s / srr.length_m) / sum(srr.passages) run_pace
  from srr join se2 on se2.shape_id = srr.shape_id and se2.seq between srr.first_seq and srr.last_seq
  group by all""")
c.sql(f"create table er as select * from '{RD}/edge_ratios.parquet'")
print(c.sql("""select count(*) edge_bins, count(ep.edge_id) matched,
    round(median(abs(3.6 / ep.bus_pace / er.bus_kph - 1)), 5) med_rel_diff,
    round(quantile_cont(abs(3.6 / ep.bus_pace / er.bus_kph - 1), 0.99), 5) p99_rel_diff,
    sum((ep.passages = er.passages)::int) same_passages
  from er left join ep using (edge_id, day_type, hour)"""))
os.makedirs(OUT_R, exist_ok=True)
c.sql(f"""copy (select er.edge_id, er.way_id, er.road_class, er.bus_lane, er.shapes, er.day_type, er.hour,
    er.passages, er.ratio,
    case when ep.run_pace is null then er.bus_kph else er.bus_kph * ep.bus_pace / ep.run_pace end bus_kph
  from er left join ep using (edge_id, day_type, hour)) to '{OUT_R}/edge_ratios.parquet' (format parquet, compression zstd)""")
shutil.copy(f"{RD}/class_priors.csv", f"{OUT_R}/class_priors.csv")
print(c.sql(f"""select road_class, round(sum(passages / bus_kph) / sum(passages / b), 3) running_over_bus_time
  from (select n.road_class, n.passages, n.bus_kph, o.bus_kph b from '{OUT_R}/edge_ratios.parquet' n
        join er o using (edge_id, day_type, hour)) group by all order by 1"""))

# The running fit: (bus seconds - control delays) on default time and bus stops, as
# fit-separated's rows (>= 10 passages, no bus lane).
rows = c.sql("""select srr.road_class, srr.day_type, srr.hour, srr.passages, srr.bus_s - srr.delay_s y, srr.length_m,
    f.base_s, f.n_mid, f.n_near, f.n_far, f.n_other, f.n_mid, f.n_near, f.n_far, f.n_both, f.n_oth
  from srr join feat2 f using (shape_id, stretch) where srr.passages >= 10 and not srr.bus_lane""").fetchall()
cls = np.array([r[0] for r in rows]); day = np.array([r[1] for r in rows]); hour = np.array([r[2] for r in rows])
w = np.array([r[3] for r in rows], float); y = np.array([r[4] for r in rows], float)
km = np.array([r[5] for r in rows], float) / 1000
X = np.array([r[6:11] for r in rows], float)
fixed_s = np.array([r[11:16] for r in rows], float) @ STOP_S if FIXED else np.zeros(len(rows))
if FIXED:
    # The stops are no longer regressors: only default time is fitted, on the rest.
    y = y - fixed_s
    X = X[:, :1]
out = []
for k in sorted(set(cls)):
    for d in ("weekday", "saturday", "sunday", "all"):
        for h in list(range(24)) + ["all"]:
            if d == "all" and h != "all":
                continue
            m = cls == k
            if d != "all":
                m = m & (day == d)
            if h != "all":
                m = m & (hour == h)
            if m.sum() < 200:
                continue
            sw = np.sqrt(w[m])
            F = X[m]
            keep = F.any(0)
            coef = np.zeros(F.shape[1])
            coef[keep], *_ = np.linalg.lstsq(F[:, keep] * sw[:, None], y[m] * sw, rcond=None)
            stops = (w[m] * (F[:, 1:] @ coef[1:] + fixed_s[m])).sum() / (w[m] * km[m]).sum()
            out.append([k, d, h, int(m.sum()), round(coef[0], 3), 0.0, 0.0, 0.0, round(stops, 2)])
with open(OUT_FIT, "w") as f:
    f.write("road_class,day_type,hour,n,time_factor,sig_minor_s,sig_major_s,stopsign_s,bus_stop_s_per_km\n")
    for r in out:
        f.write(",".join(map(str, r)) + "\n")
for r in out:
    if (r[1], r[2]) in (("weekday", 3), ("weekday", 8), ("weekday", 17), ("all", "all")):
        print(r)
