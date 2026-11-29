"""Q4: short links and overlapping segments. Does attributing segment time to links lose
anything against the per-shape stretch estimator on the same edges?

Scored on the bus harness' own Y1 rows (`eval-bus/y1_rows.parquet`: leave-one-week-out
(stretch, date, hour) targets, KCM, its `pred_base` = the stretch's day type x hour mean), with
predictions built from road units trained on the same fold's weeks (shape units, so each
shape keeps its own evidence):
- `seg_own`: each edge of the stretch takes the pace of the stretch's own shape's segment
  (shape-unit cell mean / segment length), summed over the stretch's edges: a pure change of
  unit, no pooling;
- `link_pool`: each edge takes its link's pace, every segment containing the link combined
  passage-weighted (all shapes pooled, raw);
- edges no road unit covers whole (a shape's partial end edges) are left out and the sum scaled
  to the stretch's length; a row needs >= 80% of its length covered in that cell's day type and
  hour, else it falls back to `pred_base` (counted).
Also the reverse (stretch paces attributed to a road unit's edges, scored on q1.py's
shape-unit rows), so that both directions of the change of unit are measured.
Breakdowns by how much of the stretch lies on branch links (links < 200 m that are in two or
more segments), on multi-link segments, and by whether the stretch's ends coincide with segment
ends. Then, with all passages and no holdout, each edge's link-attributed pooled bus pace
against today's `ratios-rhd/edge_ratios.parquet` bus pace, by link kind.

Usage: q4.py <shape-unit dir> <passages-road dir> <passages-rhd dir> <eval-bus dir> <edge_ratios.parquet>
"""
import sys

import duckdb
import numpy as np
import pyarrow.parquet as pq

import rp

SHP, ROAD, RHD, EB, ER = sys.argv[1:6]
sys.stdout = rp.Tee(f"{SHP}/q4.txt")
D = rp.Data(SHP)
c = duckdb.connect()
c.sql(f"set memory_limit='8GB'; set threads=10; set temp_directory='{SHP}/tmp'")
c.sql(f"""create table links as select l.link_id, l.length_m, count(distinct sl.segment_id) nseg
          from '{ROAD}/links.parquet' l join '{ROAD}/segment_links.parquet' sl using (link_id) group by all""")
# Every whole edge of every stretch, with its shape's unit and link.
pairs = c.sql(f"""
  with road as (
    select ss.shape_id, ss.first_seq + le.position seq, le.edge_id, ss.link_id, us.unit
    from '{ROAD}/shape_segments.parquet' ss
    join '{ROAD}/link_edges.parquet' le using (link_id)
    join '{SHP}/unit_shapes.parquet' us on us.shape_id = ss.shape_id and us.shape_segment = ss.shape_segment
    where le.position <= ss.last_seq - ss.first_seq),
  st as (select s.stretch_id, s.shape_id, e.seq, e.edge_id, e.length_m from '{RHD}/stretch_edges.parquet' e
         join '{RHD}/stretches.parquet' s using (stretch_id))
  select st.stretch_id, r.unit, r.link_id, sum(st.length_m) len, any_value(lk.nseg) nseg, any_value(lk.length_m) link_len
  from st join road r on r.shape_id = st.shape_id and r.seq = st.seq and r.edge_id = st.edge_id
  join links lk on lk.link_id = r.link_id
  group by all order by st.stretch_id""").fetchnumpy()
stl = c.sql(f"select stretch_id, length_m, shape_id, start_m, end_m from '{RHD}/stretches.parquet' order by stretch_id").fetchnumpy()
NS = len(stl["stretch_id"])
assert (stl["stretch_id"] == np.arange(NS)).all()
ps = pairs["stretch_id"].astype(np.int64)
punit = pairs["unit"].astype(np.int64)
plink = pairs["link_id"].astype(np.int64)
plen = pairs["len"].astype(float)
branch = (pairs["link_len"] < 200) & (pairs["nseg"] >= 2)
slen = stl["length_m"].astype(float)
branch_share = np.bincount(ps, plen * branch, NS) / slen
multi = D.U["link_count"].astype(int)[punit] > 1
multi_share = np.bincount(ps, plen * multi, NS) / slen
# Stretch ends on segment ends: the stretch's units each lie wholly inside it.
ulen = D.U["length_m"].astype(float)
aligned_pair = np.abs(plen - ulen[punit]) < np.maximum(5.0, 0.02 * ulen[punit])
aligned = np.bincount(ps, (~aligned_pair).astype(float), NS) == 0
print(f"stretches {NS}; stretch-unit pairs {len(ps)}; covered length share "
      f"{np.bincount(ps, plen, NS).sum() / slen.sum():.3f}; stretches aligned with segment ends {aligned.mean():.1%}; "
      f"with any branch-link length {(branch_share > 0).mean():.1%}")

# Segment cells of links: link pace = sum over its segments of S_g / L_g over sum of N_g.
sl = c.sql(f"select segment_id, link_id from '{ROAD}/segment_links.parquet'").fetchnumpy()
sid = D.S["segment_id"].astype(np.int64)
sl_seg = np.searchsorted(sid, sl["segment_id"].astype(np.int64))
sl_link = sl["link_id"].astype(np.int64)
NL = int(max(sl_link.max(), plink.max())) + 1
seglen = D.S["length_m"].astype(float)

Y = pq.read_table(f"{EB}/y1_rows.parquet", columns=["fold", "stretch_id", "dow", "hour", "n", "target_s", "var_s2", "pred_base"]).to_pydict()
Y = {k: np.asarray(v) for k, v in Y.items()}
ytod = rp.day_type(Y["dow"]).astype(np.int64) * 24 + Y["hour"].astype(np.int64)
ys = Y["stretch_id"].astype(np.int64)
assert (np.diff(ps) >= 0).all()
start = np.searchsorted(ps, np.arange(NS))
cnt = np.bincount(ps, None, NS).astype(np.int64)
# Explode Y rows into their stretch's pairs.
rep = cnt[ys]
row = np.repeat(np.arange(len(ys)), rep)
off = np.arange(rep.sum()) - np.repeat(np.cumsum(rep) - rep, rep)
pi = start[ys][row] + off
print(f"Y1 rows {len(ys)}; exploded {len(pi)}")
pred = {"seg_own": np.full(len(ys), np.nan), "link_pool": np.full(len(ys), np.nan)}
fallback = {k: 0 for k in pred}
for w in np.unique(Y["fold"]):
    tr = D.ok & (D.week != w)
    N = np.bincount(D.c[tr], None, D.nu * 72)
    S = np.bincount(D.c[tr], D.u[tr], D.nu * 72)
    pace_u = rp.div(S, N) / np.repeat(ulen, 72)
    g = D.useg[np.arange(D.nu * 72) // 72] * 72 + np.arange(D.nu * 72) % 72
    Ng = np.bincount(g, N, D.ns * 72)
    Sg = np.bincount(g, S, D.ns * 72)
    # Link cells: sum over the link's segments.
    k_sl = (np.repeat(sl_link * 72, 72) + np.tile(np.arange(72), len(sl_link)))
    k_g = (np.repeat(sl_seg * 72, 72) + np.tile(np.arange(72), len(sl_seg)))
    num = np.bincount(k_sl, (Sg / np.repeat(seglen, 72))[k_g], NL * 72)
    den = np.bincount(k_sl, Ng[k_g], NL * 72)
    pace_l = rp.div(num, den)
    m = Y["fold"][row] == w
    r, p = row[m], pi[m]
    t = ytod[r]
    for name, pace in (("seg_own", pace_u[punit[p] * 72 + t]), ("link_pool", pace_l[plink[p] * 72 + t])):
        ok = np.isfinite(pace)
        s_ = np.bincount(r[ok], plen[p][ok] * pace[ok], len(ys))
        L_ = np.bincount(r[ok], plen[p][ok], len(ys))
        rows_w = np.nonzero(Y["fold"] == w)[0]
        good = L_[rows_w] >= 0.8 * slen[ys[rows_w]]
        pr = np.where(good, s_[rows_w] / np.maximum(L_[rows_w], 1e-9) * slen[ys[rows_w]], Y["pred_base"][rows_w])
        fallback[name] += int((~good).sum())
        pred[name][rows_w] = pr
print("rows falling back to pred_base (< 80% covered): " + ", ".join(f"{k} {v}" for k, v in fallback.items()))
preds = {"base": Y["pred_base"], **pred}
t, wgt, v = Y["target_s"], Y["n"].astype(float), Y["var_s2"]
rp.compare(preds, t, wgt, {"week": Y["fold"], "stretch": ys}, "base", v=v, B=200,
           title="\n### all Y1 rows (harness contract)")
bs = branch_share[ys]
groups = np.select([bs == 0, bs <= 0.25], [0, 1], 2)
print("\nby branch-link share of the stretch (med / mape / bias / xrmse, %)")
rp.breakdown(preds, t, wgt, groups, ["none", "(0, 25%]", "> 25%"], "branch share", v=v)
ms = multi_share[ys]
print("\nby share on multi-link segments")
rp.breakdown(preds, t, wgt, np.select([ms == 0, ms <= 0.5], [0, 1], 2), ["none", "(0, 50%]", "> 50%"], "multi-link", v=v)
print("\nstretch ends on segment ends")
rp.breakdown(preds, t, wgt, aligned[ys].astype(int), ["not aligned", "aligned"], "alignment", v=v)
for name, m in (("branch share > 25%", groups == 2), ("not aligned", ~aligned[ys])):
    rp.compare({k: p[m] for k, p in preds.items()}, t[m], wgt[m], {"week": Y["fold"][m], "stretch": ys[m]}, "base",
               v=v[m], B=200, title=f"\n### {name}")

# The reverse: road-unit targets (q1.py's shape-unit rows) predicted from the stretch estimator,
# stretch paces attributed to the unit's edges, against the unit's own mean.
Q = pq.read_table(f"{SHP}/q1_rows.parquet", columns=["fold", "unit", "tod", "n", "target_s", "var_s2", "own_n", "pred_own"]).to_pydict()
Q = {k: np.asarray(v) for k, v in Q.items()}
Q = {k: v[Q["own_n"] >= rp.MIN_TRAIN] for k, v in Q.items()}
P2 = pq.read_table(f"{EB}/passages.parquet", columns=["stretch_id", "day", "dow", "hour", "unflagged_s"]).to_pydict()
p_s = np.asarray(P2["stretch_id"], np.int64)
p_day = np.asarray(P2["day"], np.int64)
p_tod = rp.day_type(np.asarray(P2["dow"])).astype(np.int64) * 24 + np.asarray(P2["hour"], np.int64)
p_u = np.asarray(P2["unflagged_s"], float)
del P2
p_ok = p_day != rp.HOLIDAY
ou = np.argsort(punit, kind="stable")
su, ss_, sl_ = punit[ou], ps[ou], plen[ou]
ustart = np.searchsorted(su, np.arange(D.nu))
ucnt = np.bincount(su, None, D.nu).astype(np.int64)
qu = Q["unit"].astype(np.int64)
rep = ucnt[qu]
row = np.repeat(np.arange(len(qu)), rep)
off = np.arange(rep.sum()) - np.repeat(np.cumsum(rep) - rep, rep)
pj = ustart[qu][row] + off
rev = np.full(len(qu), np.nan)
for w in np.unique(Q["fold"]):
    tr = p_ok & (p_day // 7 != w)
    k = p_s[tr] * 72 + p_tod[tr]
    pace_s = rp.div(np.bincount(k, p_u[tr], NS * 72), np.bincount(k, None, NS * 72)) / np.repeat(slen, 72)
    m = Q["fold"][row] == w
    r, j = row[m], pj[m]
    pace = pace_s[ss_[j] * 72 + Q["tod"][r]]
    ok = np.isfinite(pace)
    s_ = np.bincount(r[ok], sl_[j][ok] * pace[ok], len(qu))
    L_ = np.bincount(r[ok], sl_[j][ok], len(qu))
    rows_w = np.nonzero(Q["fold"] == w)[0]
    good = L_[rows_w] >= 0.8 * ulen[qu[rows_w]]
    rev[rows_w] = np.where(good, s_[rows_w] / np.maximum(L_[rows_w], 1e-9) * ulen[qu[rows_w]], np.nan)
okr = np.isfinite(rev)
u_aligned = np.bincount(punit, (~aligned_pair).astype(float), D.nu) == 0  # every stretch overlap is the whole unit
print(f"\n## reverse: shape-unit targets (own >= 10) predicted from stretch paces; {okr.sum()} of {len(okr)} rows covered")
for name, m in (("all", okr), ("unit inside one stretch", okr & u_aligned[qu]), ("unit across stretch ends", okr & ~u_aligned[qu])):
    rp.compare({"own": Q["pred_own"][m], "from_stretch": rev[m]}, Q["target_s"][m], Q["n"][m], {"week": Q["fold"][m]}, "own",
               v=np.nan_to_num(Q["var_s2"][m]), B=200, title=f"\n### {name}: {m.sum()} rows")

# Per edge, no holdout: link-attributed pooled bus pace vs today's per-edge bus pace.
tr = D.ok
N = np.bincount(D.c[tr], None, D.nu * 72)
S = np.bincount(D.c[tr], D.u[tr], D.nu * 72)
g = D.useg[np.arange(D.nu * 72) // 72] * 72 + np.arange(D.nu * 72) % 72
Ng = np.bincount(g, N, D.ns * 72)
Sg = np.bincount(g, S, D.ns * 72)
k_sl = (np.repeat(sl_link * 72, 72) + np.tile(np.arange(72), len(sl_link)))
k_g = (np.repeat(sl_seg * 72, 72) + np.tile(np.arange(72), len(sl_seg)))
num = np.bincount(k_sl, (Sg / np.repeat(seglen, 72))[k_g], NL * 72)
den = np.bincount(k_sl, Ng[k_g], NL * 72)
pace_l = rp.div(num, den)
e = c.sql(f"""select le.link_id, le.length_m, r.passages,
    case r.day_type when 'weekday' then 0 when 'saturday' then 1 else 2 end * 24 + r."hour" tod, 3.6 / r.bus_kph pace
  from '{ROAD}/link_edges.parquet' le join '{ER}' r using (edge_id)""").fetchnumpy()
el = e["link_id"].astype(np.int64)
pl = pace_l[el * 72 + e["tod"].astype(np.int64)]
lk = c.sql("select link_id, length_m, nseg from links order by link_id").fetchnumpy()
lkind = np.zeros(NL, np.int64)
lid = lk["link_id"].astype(np.int64)
lkind[lid] = np.select([(lk["length_m"] < 200) & (lk["nseg"] >= 2), lk["nseg"] >= 2, lk["length_m"] < 200], [1, 2, 3], 0)
kinds = ["long, one segment", "short, 2+ segments (branch)", "long, 2+ segments", "short, one segment"]
okp = np.isfinite(pl) & np.isfinite(e["pace"]) & (e["passages"] >= 30)
with np.errstate(divide="ignore", invalid="ignore"):
    lr = np.log(pl / e["pace"])
okp &= np.isfinite(lr)
print("\n## per edge-bin (>= 30 passages): log(link-attributed pooled pace / edge_ratios bus pace), length x passages weighted")
for k, kn in enumerate(kinds):
    m = okp & (lkind[el] == k)
    if not m.any():
        continue
    ww = e["length_m"][m] * e["passages"][m]
    o = np.argsort(lr[m])
    cw = np.cumsum(ww[o]) / ww.sum()
    pc = [lr[m][o][min(np.searchsorted(cw, q), m.sum() - 1)] for q in (0.05, 0.25, 0.5, 0.75, 0.95)]
    print(f"  {kn:<30} edge-bins {m.sum():>8}  links {len(np.unique(el[m])):>6}  mean {np.exp((ww * lr[m]).sum() / ww.sum()) - 1:+6.2%}"
          f"  pct 5/25/50/75/95 " + " ".join(f"{np.exp(x) - 1:+6.1%}" for x in pc))
