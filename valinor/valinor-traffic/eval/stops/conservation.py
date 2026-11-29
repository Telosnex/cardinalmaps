"""Is route time conserved on covered roads in running-speed mode? (analysis only)

Per covered stretch-bin (`stretch_ratios.parquet`, not Motorway: mainline motorway takes its own
model), against B = the bus's stop-corrected time (the stretch's bus seconds, as the pipeline
has them, less its scheduled stops' seconds, `StopSeconds::MEASURED`):
- running mode, as written: R = sum over the stretch's edges of span x the edge's car running
  pace (`write-separated --running-speed --bus-stop-correction per-stop`: the running inputs'
  stretch time with the table's control delays out and floored at f x default time, pooled per
  edge by passages, less the edge's stop pace, floored again at f x default and 130 km/h) plus
  the table delays costing charges for the stretch's controls (the same groups, by movement and
  slot, that the running inputs took out). f = 0.8 is the tiles; lower f is candidate (a).
- delay-inclusive (the v10-style decomposition): each edge carries the stop-corrected bus time
  less costing's own 2 s light penalty at each signal, floored at 130 km/h, and costing adds the
  2 s back: R = sum max(bus - stops - 2 n_signals spread by length, cap) + 2 n_signals.

Prints sum R / sum B - 1 and quantiles of R / B (passage-weighted over stretch-bins, and over
stretches with each stretch weighted equally), by class, period, and signals per km; for (a), the
share of covered edge-bins faster than 1.5 x default speed; for (c), where the excess
(floor-added seconds) falls by slot and hour.

With `--control-scales <scales.csv>` (`valinor-traffic control-scales`), running mode takes out
and charges back phi x the table's delays, phi by approach, weekday / weekend, and slot (1 where
the file has none), as `running_inputs.py --control-scales` and `valinor-server --control-scales`
do; <running ratios dir> must then be the scaled running inputs. With `--halves <even.csv>
<odd.csv>` (the same scales fitted on even and odd weeks), (b) also scores them out of sample,
with the breakdowns of the in-sample tables.

Usage: conservation.py <ratios dir> <shape_edges.csv> <stops.csv> <bus_edge_speeds.csv>
                       <control_facts.csv> <control_delays.csv> <running ratios dir> <edge_stop_effects.parquet>
                       [--control-scales <scales.csv>] [--halves <even.csv> <odd.csv>] [--dump <stretch_bins.parquet>]
"""
import sys

import duckdb
import numpy as np

RD, SE, ST, SP, CF, CD, RR, SEF = sys.argv[1:9]
SCALES, HALVES, DUMP = None, None, None
rest = sys.argv[9:]
while rest:
    if rest[0] == "--control-scales" and len(rest) > 1:
        SCALES, rest = rest[1], rest[2:]
    elif rest[0] == "--dump" and len(rest) > 1:
        DUMP, rest = rest[1], rest[2:]
    elif rest[0] == "--halves" and len(rest) > 2:
        HALVES, rest = (rest[1], rest[2]), rest[3:]
    else:
        sys.exit(f"unknown arguments {rest}")
STOP = {"mid_block": 2.34, "near_side": 0.0, "far_side": 3.74, "both": 1.95, "other": 4.96}
PEN = 2.0  # valinor_sif::TRAFFIC_LIGHT_PENALTY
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
# Per stretch-bin: the delay to take out (scaled, with --control-scales; as running_inputs.py).
c.sql("""create table sce as
  select s.shape_id, s.stretch, cf.grp, cf.edge_id, count(*) n
  from (select distinct shape_id, stretch, first_seq, last_seq from sr) s
  join cf on cf.shape_id = s.shape_id and cf.seq between s.first_seq and s.last_seq
  group by all""")


def load_scales(name, path):
    c.sql(f"""create table {name} as unpivot (select * exclude (end_node_id, opposing_local_index, passages)
        from read_csv_auto('{path}')) on columns(* exclude (edge_id)) into name skey value phi""")


if SCALES:
    load_scales("cs", SCALES)
else:
    c.sql("create table cs (edge_id ubigint, skey varchar, phi double)")
c.sql("""create table sd as
  select sr.shape_id, sr.stretch, sr.day_type, sr.hour,
    coalesce(sum(sce.n * cd.delay_s * coalesce(cs.phi, 1.0)), 0) delay_s,
    coalesce(sum(sce.n * cd.delay_s), 0) table_delay_s
  from sr join slots using (hour)
  left join sce on sce.shape_id = sr.shape_id and sce.stretch = sr.stretch
  left join cd on cd.slot = slots.slot and cd.grp = sce.grp
  left join cs on cs.edge_id = sce.edge_id
    and cs.skey = case when sr.day_type = 'weekday' then 'weekday_' else 'weekend_' end || slots.slot
  group by all""")
print("delays charged over the table's:", c.sql("select sum(delay_s) / sum(table_delay_s) from sd").fetchall())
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

c.sql("set threads=10; set memory_limit='12GB'")
stop_case = "case " + " ".join(f"when st.class = '{k}' then {v}" for k, v in STOP.items()) + " end"
c.sql("""create table se2 as select se.shape_id, se.seq, se.edge_id, se.shape_end_m - se.shape_start_m span, se.shape_start_m, se.shape_end_m
         from se where se.shape_end_m > se.shape_start_m""")
c.sql(f"create table sig as select shape_id, seq from read_csv_auto('{SE}', types={{'shape_id': 'VARCHAR'}}) where signal_at_end")
c.sql(f"""create table sx as
  select s.shape_id, s.stretch, any_value(s.road_class) road_class, any_value(s.length_m) length_m, any_value(s.bus_lane) bus_lane,
    min(e.shape_start_m) a, max(e.shape_end_m) b
  from (select distinct shape_id, stretch, first_seq, last_seq, road_class, length_m, bus_lane from sr) s
  join se2 e on e.shape_id = s.shape_id and e.seq between s.first_seq and s.last_seq group by all""")
c.sql(f"""create table sx2 as select x.*, coalesce(sum({stop_case}), 0) stop_s,
    (select count(*) from sig g join (select distinct shape_id, stretch, first_seq, last_seq from sr) q
       on g.shape_id = q.shape_id and g.seq between q.first_seq and q.last_seq
       where q.shape_id = x.shape_id and q.stretch = x.stretch) n_sig
  from sx x left join st on st.shape_id = x.shape_id and st.shape_m >= x.a and st.shape_m < x.b group by all""")
c.sql("""create table sb as
  select sr.shape_id, sr.stretch, sr.day_type, sr.hour, sr.passages, sr.length_m L, sr.length_m * 3.6 / sr.bus_kph bus_s,
    sd.delay_s, sd.table_delay_s, case when f.missing = 0 then f.base_s end base_s, coalesce(x.stop_s, 0) stop_s, coalesce(x.n_sig, 0) n_sig,
    sr.road_class, sr.bus_lane
  from sr join sd using (shape_id, stretch, day_type, hour) left join feat f using (shape_id, stretch)
  left join sx2 x using (shape_id, stretch)
  where sr.bus_kph > 0 and isfinite(sr.bus_kph)""")
c.sql(f"create table sp2 as select edge_id, 3.6 / speed_kph dpace from read_csv_auto('{SP}')")
c.sql(f"create table sep as select edge_id, day_type, hour, stop_s_per_m from '{SEF}'")
c.sql(f"""create table erun as select edge_id, day_type, hour, 3.6 / bus_kph run_pace from '{RR}/edge_ratios.parquet'""")
c.sql("""create table m as select sb.shape_id, sb.stretch, sb.day_type, sb.hour, se2.edge_id, se2.span
         from sb join (select distinct shape_id, stretch, first_seq, last_seq from sr) q using (shape_id, stretch)
         join se2 on se2.shape_id = q.shape_id and se2.seq between q.first_seq and q.last_seq""")


def run_mode(f):
    """Per stretch-bin R of running mode with floor f (f = 0.8 reproduces the tiles)."""
    c.sql(f"""create or replace table runs as select *, greatest(bus_s - delay_s, L * 3.6 / 130, coalesce({f} * base_s, 0)) / L rp from sb""")
    c.sql("""create or replace table epool as select m.edge_id, m.day_type, m.hour, sum(r.passages * r.rp) / sum(r.passages) run_pace
             from m join runs r using (shape_id, stretch, day_type, hour) group by all""")
    c.sql(f"""create or replace table ecar as select e.edge_id, e.day_type, e.hour, e.run_pace, p.dpace,
        greatest(e.run_pace - coalesce(s.stop_s_per_m, 0), 3.6 / 130, {f} * p.dpace) car_pace
      from epool e join sp2 p using (edge_id) left join sep s using (edge_id, day_type, hour)""")
    c.sql("""create or replace table rr as select m.shape_id, m.stretch, m.day_type, m.hour, sum(m.span * e.car_pace) run_s
             from m join ecar e using (edge_id, day_type, hour) group by all""")
    c.sql("""create or replace table last_run as select sb.shape_id, sb.stretch, sb.day_type, sb.hour, sb.passages, sb.bus_s - sb.stop_s B, rr.run_s + sb.delay_s R,
        greatest(sb.bus_s - sb.stop_s - 2.0 * sb.n_sig, sb.L * 3.6 / 130) + 2.0 * sb.n_sig R2,
        sb.road_class, sb.n_sig * 1000 / sb.L sig_km, sb.delay_s, sb.base_s, sb.bus_s, sb.stop_s
      from sb join rr using (shape_id, stretch, day_type, hour)
      where sb.road_class <> 'Motorway' and sb.base_s is not null
      order by sb.shape_id, sb.stretch, sb.day_type, sb.hour""")
    return c.sql("select * from last_run").fetchnumpy()


# Check: with f = 0.8 the pooled running pace is the running inputs' edge_ratios.
run_mode(0.8)
print("check, pooled running pace against ratios-running-rhd:", c.sql("""select count(*), max(abs(e.run_pace / x.run_pace - 1))
      from epool e join erun x using (edge_id, day_type, hour)""").fetchall())

PER = lambda d, h: np.where(d != "weekday", "weekend", np.select([(h < 6) | (h >= 22), h < 10, h < 15, h < 19], ["night", "am", "midday", "pm"], "evening"))


def summarize(t, R, label):
    w = t["passages"].astype(float)
    B = t["B"]
    r = R / B
    key = np.char.add(t["shape_id"].astype(str), np.char.mod("|%d", t["stretch"].astype(int)))
    uk, inv = np.unique(key, return_inverse=True)
    rs = np.bincount(inv, w * R) / np.bincount(inv, w * B)

    def line(lab, m):
        if m.sum() == 0:
            return
        o = np.argsort(r[m]); cw = np.cumsum(w[m][o]) / w[m].sum()
        q = [r[m][o][np.searchsorted(cw, p)] for p in (0.1, 0.5, 0.9)]
        sm = np.zeros(len(uk), bool); sm[np.unique(inv[m])] = True
        rsm = np.bincount(inv[m], (w * R)[m], minlength=len(uk))[sm] / np.bincount(inv[m], (w * B)[m], minlength=len(uk))[sm]
        print(f"  {lab:<18} bins {m.sum():>7}  sumR/sumB-1 {100 * ((w * R)[m].sum() / (w * B)[m].sum() - 1):+6.2f}%"
              f"  R/B p10/p50/p90 {q[0]:.3f}/{q[1]:.3f}/{q[2]:.3f}   stretches equal: mean {rsm.mean():.3f}, median {np.median(rsm):.3f}")
    print(f"\n== {label}")
    line("all", np.ones(len(B), bool))
    for cl in ["Trunk", "Primary", "Secondary", "Tertiary", "Unclassified", "Residential", "ServiceOther"]:
        line(cl, t["road_class"] == cl)
    per = PER(t["day_type"], t["hour"].astype(int))
    for p in ["night", "am", "midday", "pm", "evening", "weekend"]:
        line(p, per == p)
    sk = t["sig_km"]
    for lo, hi in [(0, 0.01), (0.01, 2), (2, 4), (4, 6), (6, 1e9)]:
        line(f"signals/km {lo:g}-{hi:g}" if hi < 1e9 else f"signals/km >={lo:g}", (sk >= lo) & (sk < hi))
    return per


t = run_mode(0.8)
per = summarize(t, t["R"], "running mode as written (floor 0.8)" + (f", control scales {SCALES}" if SCALES else ""))
if DUMP:
    # Per stretch-bin B and R (running mode, floor 0.8), for comparing with routers over the same stretches.
    c.sql(f"copy (select shape_id, stretch, day_type, hour, passages, B, R, delay_s, sig_km, road_class from last_run) to '{DUMP}' (format parquet)")
# Delay-inclusive: the stop-corrected bus time with 2 s per signal off and back on, floored at the cap.
summarize(t, t["R2"], "delay-inclusive (stop-corrected bus time, 2 s light penalty off and on)")

w = t["passages"].astype(float)
excess = t["R"] - t["B"]
print("\n== (c) where the excess falls (R - B seconds, passage-weighted), running mode as written")
tot = (w * excess).sum()
hr = t["hour"].astype(int)
for p in ["night", "am", "midday", "pm", "evening", "weekend"]:
    m = per == p
    print(f"  {p:<8} share of excess {100 * (w * excess)[m].sum() / tot:5.1f}%   share of B {100 * (w * t['B'])[m].sum() / (w * t['B']).sum():5.1f}%"
          f"   excess / B {100 * (w * excess)[m].sum() / (w * t['B'])[m].sum():+5.2f}%")
wd = t["day_type"] == "weekday"
for lab, m in [("weekday 00-05", wd & (hr < 5)), ("weekday 05-06 + 22-24", wd & ((hr == 5) | (hr >= 22))), ("weekend 00-05", ~wd & (hr < 5)),
               ("weekend 05-22", ~wd & (hr >= 5) & (hr < 22)), ("weekend 22-24", ~wd & (hr >= 22))]:
    print(f"  {lab:<22} share of excess {100 * (w * excess)[m].sum() / tot:5.1f}%   excess / B {100 * (w * excess)[m].sum() / (w * t['B'])[m].sum():+5.2f}%")

print("\n== (a) lower floor: conservation and edge-bins faster than 1.5 x default")
for f in [0.8, 0.7, 0.6, 0.5, 0.4, 0.0]:
    tf = run_mode(f)
    wf = tf["passages"].astype(float)
    fast = c.sql("select count(*) filter (where car_pace < dpace / 1.5), count(*) filter (where car_pace <= 3.6 / 130 * 1.0001), count(*) from ecar").fetchall()[0]
    print(f"  floor {f:.1f}: sumR/sumB-1 {100 * ((wf * tf['R']).sum() / (wf * tf['B']).sum() - 1):+6.2f}%"
          f"   edge-bins faster than 1.5 x default {fast[0]} ({100 * fast[0] / fast[2]:.1f}%), at the 130 km/h cap {fast[1]}")

# --- (b) and (c): is the delay a stretch actually bears a stable property of the stretch?
# Per stretch, day kind (weekday / weekend) and table slot, from the passages themselves (mean
# unflagged time, holiday out), in two halves by week parity: B = mean unflagged - stop seconds,
# D = the table delay the running inputs take out, floor = 0.8 x default time. The delay borne is
# min(D, max(B - floor, 0)); its share phi = borne / D. A scheme that subtracts only phi D and has
# costing charge phi D conserves time where phi is right: R = max(B - phi D, floor) + phi D.
EVAL = "/mnt/maps/cardinal/gtfsrt-traffic/kcm/eval-bus"
c.sql(f"""create table pc as
  select s.shape_id, s.stretch, case when p.dow >= 6 then 'weekend' else 'weekday' end dk,
    case when p.hour < 6 or p.hour >= 22 then 'night' when p.hour < 10 then 'am_peak' when p.hour < 15 then 'midday'
         when p.hour < 19 then 'pm_peak' else 'evening' end slot, (p.day // 7) % 2 half,
    count(*) n, avg(p.unflagged_s) u
  from '{EVAL}/passages.parquet' p join '{EVAL}/stretches.parquet' s using (stretch_id)
  where p.day <> 65 group by all""")
c.sql("""create table sdel as select distinct sb.shape_id, sb.stretch, slots.slot, sb.table_delay_s delay_s, sb.base_s, sb.stop_s,
           sb.road_class, sb.L, sb.n_sig * 1000 / sb.L sig_km
         from sb join slots using (hour) where sb.day_type = 'weekday' and sb.base_s is not null and sb.road_class <> 'Motorway'""")
# With --halves: each cell's delay charged by the scales fitted on even weeks (Da) and odd (Db).
if HALVES:
    load_scales("csa", HALVES[0])
    load_scales("csb", HALVES[1])
else:
    c.sql("create table csa (edge_id ubigint, skey varchar, phi double)")
    c.sql("create table csb (edge_id ubigint, skey varchar, phi double)")
c.sql("""create table shalf as
  select sce.shape_id, sce.stretch, dk.dk, cd.slot,
    sum(sce.n * cd.delay_s * coalesce(a.phi, 1.0)) Da, sum(sce.n * cd.delay_s * coalesce(b.phi, 1.0)) Db
  from sce cross join (values ('weekday'), ('weekend')) dk(dk) join cd on cd.grp = sce.grp
  left join csa a on a.edge_id = sce.edge_id and a.skey = dk.dk || '_' || cd.slot
  left join csb b on b.edge_id = sce.edge_id and b.skey = dk.dk || '_' || cd.slot
  group by all""")
h = c.sql("""select a.shape_id, a.stretch, a.dk, a.slot, a.n na, b.n nb, a.u - d.stop_s Ba, b.u - d.stop_s Bb, d.delay_s D,
    0.8 * d.base_s fl, d.road_class, d.sig_km, coalesce(x.Da, 0) Da, coalesce(x.Db, 0) Db
  from pc a join pc b on a.shape_id = b.shape_id and a.stretch = b.stretch and a.dk = b.dk and a.slot = b.slot and a.half = 0 and b.half = 1
  join sdel d on d.shape_id = a.shape_id and d.stretch = a.stretch and d.slot = a.slot
  left join shalf x on x.shape_id = a.shape_id and x.stretch = a.stretch and x.dk = a.dk and x.slot = a.slot
  where a.n >= 10 and b.n >= 10""").fetchnumpy()
h = {k: np.asarray(v) for k, v in h.items()}
D, fl = h["D"], h["fl"]
phi = lambda B: np.where(D > 0, np.minimum(D, np.maximum(B - fl, 0)) / np.where(D > 0, D, 1), 1.0)
pa, pb = phi(h["Ba"]), phi(h["Bb"])
w = np.minimum(h["na"], h["nb"]).astype(float)
has = D > 0
print(f"\n== (b) delay borne per stretch, week halves (even / odd weeks): {has.sum()} stretch-slot cells with table delays and >= 10 passages in each half")
print(f"  share of cells where the table delay is not fully borne (phi < 1): half A {np.mean(pa[has] < 1):.1%}, half B {np.mean(pb[has] < 1):.1%};"
      f" both {np.mean((pa < 1) & (pb < 1) & has):.1%}")
m = has
cw = np.cov(pa[m], pb[m], aweights=w[m])
print(f"  phi across halves: weighted correlation {cw[0, 1] / np.sqrt(cw[0, 0] * cw[1, 1]):.3f}; mean phi {np.average(pa[m], weights=w[m]):.3f} / {np.average(pb[m], weights=w[m]):.3f}")
var_tot = np.average((pb[m] - np.average(pb[m], weights=w[m])) ** 2, weights=w[m])
var_noise = np.average((pb[m] - pa[m]) ** 2, weights=w[m]) / 2
print(f"  variance of phi {var_tot:.4f}; of which noise (half the squared half-to-half difference) {var_noise:.4f}: stable share {1 - var_noise / var_tot:.2f}")


def bias(B, phi_):
    R = np.maximum(B - phi_ * D, fl) + phi_ * D
    ok = B > 0
    return 100 * ((w * R).sum() / (w * B).sum() - 1), 100 * np.average(np.abs(R[ok] / B[ok] - 1), weights=w[ok])


# Out of sample: scale from one half, scored on the other (both ways), against no scale (as now)
# and a per-(day kind, slot) scale, and a per-(class, day kind, slot) scale.
grp = np.char.add(h["dk"].astype(str), h["slot"].astype(str))
grp2 = np.char.add(grp, h["road_class"].astype(str))


def group_phi(p, g):
    out = np.ones(len(p))
    for k in np.unique(g):
        mm = (g == k) & has
        if mm.any():
            out[g == k] = (w[mm] * p[mm] * D[mm]).sum() / (w[mm] * D[mm]).sum()
    return out


print("  out of sample (fit on one half, score the other; sum R / sum B - 1, mean |R/B - 1|), stretch level:")
for lab, fa, fb in [("table as is (phi = 1)", np.ones(len(D)), np.ones(len(D))),
                    ("per day kind x slot", group_phi(pa, grp), group_phi(pb, grp)),
                    ("per class x day kind x slot", group_phi(pa, grp2), group_phi(pb, grp2)),
                    ("per stretch x day kind x slot", pa, pb),
                    ("same half (floor-only remainder)", pb, pa)]:
    b1, e1 = bias(h["Bb"], fa)
    b2, e2 = bias(h["Ba"], fb)
    print(f"    {lab:<32} A->B {b1:+6.2f}% (|e| {e1:5.2f}%)   B->A {b2:+6.2f}% (|e| {e2:5.2f}%)")
print("  share of the excess by slot (table as is, both halves):")
R0 = lambda B: np.maximum(B - D, fl) + D - B
ex = w * (R0(h["Ba"]) + R0(h["Bb"]))
for dk in ["weekday", "weekend"]:
    for sl in ["night", "am_peak", "midday", "pm_peak", "evening"]:
        mm = (h["dk"] == dk) & (h["slot"] == sl)
        print(f"    {dk:<8} {sl:<8} excess share {100 * ex[mm].sum() / ex.sum():5.1f}%   phi (half A) {np.average(pa[mm & has], weights=w[mm & has]):.3f}")

if HALVES:
    # Out of sample by week parity with the approach scales: fit on even weeks (Da), score odd
    # weeks (Bb), and the other way round, with the breakdowns of the in-sample tables.
    def oos(m):
        out = []
        for Bo, Dh in ((h["Bb"], h["Da"]), (h["Ba"], h["Db"])):
            R = np.maximum(Bo - Dh, fl) + Dh
            ok = m & (Bo > 0)
            out.append((100 * ((w * R)[ok].sum() / (w * Bo)[ok].sum() - 1), 100 * np.average(np.abs(R[ok] / Bo[ok] - 1), weights=w[ok])))
        return out

    def oline(lab, m):
        if m.sum() == 0:
            return
        (b1, e1), (b2, e2) = oos(m)
        print(f"    {lab:<20} cells {m.sum():>6}  even->odd {b1:+6.2f}% (|e| {e1:5.2f}%)   odd->even {b2:+6.2f}% (|e| {e2:5.2f}%)")
    print(f"\n== (d) approach control scales out of sample (fit on one half of the weeks, scored on the other), stretch level, all {len(D)} cells")
    oline("all", np.ones(len(D), bool))
    rc = h["road_class"].astype(str)
    for cl in ["Trunk", "Primary", "Secondary", "Tertiary", "Unclassified", "Residential", "ServiceOther"]:
        oline(cl, rc == cl)
    dk = h["dk"].astype(str); sl = h["slot"].astype(str)
    for d_ in ["weekday", "weekend"]:
        for s_ in ["night", "am_peak", "midday", "pm_peak", "evening"]:
            oline(f"{d_} {s_}", (dk == d_) & (sl == s_))
    sk = h["sig_km"].astype(float)
    for lo, hi in [(0, 0.01), (0.01, 2), (2, 4), (4, 6), (6, 1e9)]:
        oline(f"signals/km {lo:g}-{hi:g}" if hi < 1e9 else f"signals/km >={lo:g}", (sk >= lo) & (sk < hi))
    kept = lambda Dh: (w * Dh)[has].sum() / (w * D)[has].sum()
    print(f"    table delay charged: {100 * kept(h['Da']):.1f}% (even-week scales) / {100 * kept(h['Db']):.1f}% (odd)")
