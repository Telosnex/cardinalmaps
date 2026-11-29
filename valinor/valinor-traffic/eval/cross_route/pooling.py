"""Point 3: does one route's mean time on a segment predict another's, beyond the noise?

Unit: a pair of shape segments of different routes on one segment, in one period, with its
long-run difference D = sum(w d) / sum(w) over matched date-hours (`pairs.py`, cell `dh`) and
its sampling variance V = sum(w^2 v) / sum(w)^2. Over a group of such units, weighted by w:

- `raw`: sqrt(sum(w D^2) / sum(w T^2)), the relative RMS difference (T = the two sides' mean);
- `noise`: sqrt(sum(w V) / sum(w T^2)), what sampling alone would give;
- `between`: sqrt(max(sum(w (D^2 - V)), 0) / sum(w T^2)), the persistent between-route
  disagreement as a share of the segment's time, with a segment-bootstrap interval;
- the same per date-hour cell (`cell between`): sum(w (d^2 - v)) over cells, which also holds
  route x date-hour interactions (passing at different minutes of the hour, a late bus).

The noise floor is the same computation on split halves of one shape segment's runs (`half`, a
hash bit of the run) in the same date-hour cells: its `between` must be ~0, and its `raw` is
what a perfectly poolable route would show at the same passage counts.

The stop correction (`--corr`): D less sum over classes c_k (stops_A,k - stops_B,k), with c_k
the per-stop effects measured in `stop_effect.py` (segments-equal, filter ctx). The current
per-km correction subtracts the same seconds from every route on a road, so it can't change
D at all: its row is the raw row.

Usage: pooling.py
"""
import duckdb
import numpy as np

from common import D as DIR, PERIODS, Tee, draws, load_pairs

out = Tee("pooling")
MIN_W = 20.0
# Per-stop effects by class, s (stop_effect_dh.txt, filter ctx, segments equal, k=1).
CORR = {"mid": 2.34, "far": 3.74, "near": -1.76, "both": 1.95, "other": 4.96}

r = load_pairs("dh")
seg, nseg = r["seg"], r["nseg"]
w = r["w"]
Dp = r["du"] / w
Vp = r["vu"] / w ** 2
T = 0.5 * (r["ua"] + r["ub"]) / w
corr = sum(CORR[k] * (r["a_" + k] - r["b_" + k]) for k in CORR)
Dc = Dp - corr
same_count = np.ones(len(w), bool)
for k in ["mid", "far", "near", "both", "other"]:
    same_count &= r["a_" + k] == r["b_" + k]
# Same stop IDs (not just the same count by class): downtown blocks have several bays.
same_stop = r["same_ids"] == 1
notp = (r["a_tp"] == 0) & (r["b_tp"] == 0)


def between(Dv, m, cellwise=False):
    m = m & (w >= MIN_W)
    if not m.any():
        return [np.nan] * 6
    if cellwise:
        num = r["du2"] - r["vcell"]
        raw_ = r["du2"]
        nz = r["vcell"]
    else:
        num = w * (Dv ** 2 - Vp)
        raw_ = w * Dv ** 2
        nz = w * Vp
    den = w * T ** 2
    sn = np.bincount(seg[m], num[m], minlength=nseg)
    sd = np.bincount(seg[m], den[m], minlength=nseg)
    Wd = draws(nseg)
    bt = np.sqrt(np.clip((Wd @ sn) / (Wd @ sd), 0, None))
    lo, hi = np.percentile(bt, [2.5, 97.5])
    return (np.sqrt(raw_[m].sum() / den[m].sum()), np.sqrt(nz[m].sum() / den[m].sum()),
            np.sqrt(max(sn.sum(), 0) / sd.sum()), lo, hi, int((sd > 0).sum()))


def top_units(Dv, m, share=0.01):
    """The `share` of units in `m` (w >= MIN_W) with the largest w (D^2 - V)."""
    ex = np.where(m & (w >= MIN_W), w * (Dv ** 2 - Vp), -np.inf)
    k = max(int(share * (m & (w >= MIN_W)).sum()), 1)
    t = np.zeros(len(w), bool)
    t[np.argsort(-ex)[:k]] = True
    return t


def line(label, Dv, m, cellwise=False):
    b = between(Dv, m, cellwise)
    mt = (w[m & (w >= MIN_W)] * T[m & (w >= MIN_W)]).sum() / max(w[m & (w >= MIN_W)].sum(), 1e-9)
    out(f"  {label:<40} segs {b[5]:>4}  mean T {mt:5.1f} s  raw {b[0]:.3f}  noise {b[1]:.3f}  "
        f"between {b[2]:.3f} [{b[3]:.3f}, {b[4]:.3f}]")


# Split halves within a shape segment.
c = duckdb.connect()
c.sql(f"set memory_limit='10GB'; set threads=10; set temp_directory='{DIR}/tmp'")
period = """case when dow >= 6 then 5 when hour < 6 or hour >= 22 then 0 when hour < 10 then 1
                 when hour < 15 then 2 when hour < 19 then 3 else 4 end"""
h = c.sql(f"""
  with cells as (
    select segment_id, shape, shape_segment, {period} period, day, hour, half,
      count(*) n, sum(unflagged_s) su from '{DIR}/passages.parquet' where day <> 65 and route is not null
    group by all),
  j as (select a.segment_id, a.shape, a.shape_segment, a.period, a.n * b.n / (a.n + b.n) w,
          a.su / a.n - b.su / b.n d, (a.su / a.n + b.su / b.n) / 2 t, v.s2 * (1.0 / a.n + 1.0 / b.n) v
        from cells a join cells b on a.segment_id = b.segment_id and a.shape = b.shape
          and a.shape_segment = b.shape_segment and a.day = b.day and a.hour = b.hour and a.period = b.period
          and a.half = 0 and b.half = 1
        join '{DIR}/shape_seg_var.parquet' v on v.segment_id = a.segment_id and v.shape = a.shape
          and v.shape_segment = a.shape_segment)
  select segment_id, period, sum(w) w, sum(w * d) du, sum(w * w * v) vu, sum(w * t) ut,
    sum(w * d * d) du2, sum(w * v) vcell
  from j group by segment_id, shape, shape_segment, period""").fetchnumpy()
hw = h["w"]
hD, hV, hT = h["du"] / hw, h["vu"] / hw ** 2, h["ut"] / hw
_, hseg = np.unique(h["segment_id"], return_inverse=True)
hn = hseg.max() + 1


def hline(label, m, cellwise=False):
    m = m & (hw >= MIN_W)
    num = (h["du2"] - h["vcell"]) if cellwise else hw * (hD ** 2 - hV)
    den = hw * hT ** 2
    raw_ = h["du2"] if cellwise else hw * hD ** 2
    nz = h["vcell"] if cellwise else hw * hV
    sn = np.bincount(hseg[m], num[m], minlength=hn)
    sd = np.bincount(hseg[m], den[m], minlength=hn)
    Wd = draws(hn)
    est = (Wd @ sn) / (Wd @ sd)
    lo, hi = np.percentile(est, [2.5, 97.5])
    out(f"  {label:<40} segs {int((sd > 0).sum()):>4}  raw {np.sqrt(raw_[m].sum() / den[m].sum()):.3f}  "
        f"noise {np.sqrt(nz[m].sum() / den[m].sum()):.3f}  excess var / T^2 {sn.sum() / sd.sum():+.5f} [{lo:+.5f}, {hi:+.5f}]"
        f"  -> between {np.sqrt(max(sn.sum(), 0) / sd.sum()):.3f}")


out(f"units: pair-periods with w >= {MIN_W:g}; relative to the pair's mean time T")
out("\n== noise floor: split halves of one shape segment's runs, same date-hour cells (should be ~0 between)")
hline("halves, long-run per period", np.ones(len(hw), bool))
hline("halves, per date-hour cell", np.ones(len(hw), bool), cellwise=True)
for i, p in enumerate(PERIODS):
    hline(f"halves {p}", h["period"] == i)

out("\n== between routes, long-run per period (raw = also the current per-km correction, which is the same for both)")
allm = np.ones(len(w), bool)
line("all pairs, raw", Dp, allm)
line("all pairs, per-stop corrected", Dc, allm)
line("same stop counts by class on segment", Dp, same_count)
line("  of which different stop IDs (bays)", Dp, same_count & ~same_stop)
line("same stop IDs on segment", Dp, same_stop)
line("different stops, raw", Dp, ~same_stop)
line("different stops, per-stop corrected", Dc, ~same_stop)
line("same ctx, same stop IDs", Dp, same_stop & r["same_ctx"])
line("same ctx, same stop IDs, no timepoint", Dp, same_stop & r["same_ctx"] & notp)
line("same ctx, same stop IDs, no stop", Dp, same_stop & r["same_ctx"] & (r["a_nids"] == 0))
line("same ctx, different stops, corrected", Dc, ~same_stop & r["same_ctx"])
line("diverging ctx, raw", Dp, ~r["same_ctx"])
line("diverging ctx, corrected", Dc, ~r["same_ctx"])
out("\n== per date-hour cell (also holds route x hour interactions)")
line("all pairs", Dp, allm, cellwise=True)
line("same stop IDs, same ctx", Dp, same_stop & r["same_ctx"], cellwise=True)

out("\n== what explains the rest (corrected D; filter as stated; ctx+IDs = same ctx and same stop IDs)")
base = r["same_ctx"]
line("same ctx, same stop IDs, drop the 1% of units with most excess", Dp, same_stop & base & ~top_units(Dp, same_stop & base))
tA, tB = np.abs(r["a_tout"]), np.abs(r["b_tout"])
iA, iB = np.abs(r["a_tin"]), np.abs(r["b_tin"])
line("same ctx", Dc, base)
line("diverging: one turns out (>45 deg), other straight (<20)", Dc, ~base & (((tA > 45) & (tB < 20)) | ((tB > 45) & (tA < 20))))
line("diverging: both straight-ish (<20) at both ends", Dc, ~base & (tA < 20) & (tB < 20) & (iA < 20) & (iB < 20))
line("diverging: one turns in (>45), other straight", Dc, ~base & (((iA > 45) & (iB < 20)) | ((iB > 45) & (iA < 20))))
line("same ctx+IDs, bus lane", Dc, base & same_stop & (r["bus_lane"] == 1))
line("same ctx+IDs, no bus lane", Dc, base & same_stop & (r["bus_lane"] == 0))
line("same ctx+IDs, one side RapidRide", Dc, base & same_stop & ((r["a_rapid"] + r["b_rapid"]) == 1))
line("same ctx+IDs, neither RapidRide", Dc, base & same_stop & ((r["a_rapid"] + r["b_rapid"]) == 0))
gap = np.abs(r["a_spk"] - r["b_spk"])
line("same ctx+IDs, stop density gap >= 1/km", Dc, base & same_stop & (gap >= 1))
line("same ctx+IDs, stop density gap < 0.5/km", Dc, base & same_stop & (gap < 0.5))
adj = (r["a_sbefore"] != r["b_sbefore"]) | (r["a_safter"] != r["b_safter"])
line("same ctx+IDs, adjacent-link stops differ", Dc, base & same_stop & adj)
line("same ctx+IDs, adjacent-link stops equal", Dc, base & same_stop & ~adj)
for i, p in enumerate(PERIODS):
    line(f"same ctx+IDs, {p}", Dc, base & same_stop & (r["period"] == i))

# Oriented means for the turn confound: turner - straight, on diverging pairs.
out("\n== oriented: the shape that turns at the segment's end against the one that goes straight (diverging pairs, corrected)")
for lab, ta, tb in [("turns out", tA, tB), ("turns in", iA, iB)]:
    m = ~base & (w >= MIN_W) & (((ta > 45) & (tb < 20)) | ((tb > 45) & (ta < 20)))
    sg = np.where(ta > 45, 1.0, -1.0)
    num = (sg * Dc * w)[m]
    sn = np.bincount(seg[m], num, minlength=nseg)
    sd = np.bincount(seg[m], (w * T)[m], minlength=nseg)
    sw = np.bincount(seg[m], w[m], minlength=nseg)
    Wd = draws(nseg)
    bt = (Wd @ sn) / (Wd @ sw)
    btr = (Wd @ sn) / (Wd @ sd)
    out(f"  {lab}: turner - straight {sn.sum() / sw.sum():+.2f} s [{np.percentile(bt, 2.5):+.2f}, {np.percentile(bt, 97.5):+.2f}],"
        f" {100 * sn.sum() / sd.sum():+.1f}% of T [{100 * np.percentile(btr, 2.5):+.1f}, {100 * np.percentile(btr, 97.5):+.1f}]"
        f" on {int((sw > 0).sum())} segments")

# Oriented route-kind effects on same-stop-ID, same-ctx pairs (raw D; same stops, so no correction).
out("\n== oriented, same ctx and same stop IDs: X - other, by what distinguishes the routes")
veh = c.sql(f"""select shape, avg((series in (43, 44, 45))::int) trolley from '{DIR}/passages.parquet'
               where day <> 65 group by 1""").fetchnumpy()
tro = np.zeros(int(veh["shape"].max()) + 1)
tro[veh["shape"].astype(int)] = veh["trolley"]
ta_, tb_ = tro[r["sa"].astype(int)], tro[r["sb"].astype(int)]


def oriented(label, xa, xb, m):
    """xa / xb: A / B is the X side; units where exactly one is."""
    m = m & (w >= MIN_W) & (xa != xb)
    sg = np.where(xa, 1.0, -1.0)
    sn = np.bincount(seg[m], (sg * Dp * w)[m], minlength=nseg)
    sw = np.bincount(seg[m], w[m], minlength=nseg)
    st = np.bincount(seg[m], (w * T)[m], minlength=nseg)
    Wd = draws(nseg)
    bt = (Wd @ sn) / (Wd @ sw)
    btr = (Wd @ sn) / (Wd @ st)
    out(f"  {label:<44} {sn.sum() / sw.sum():+.2f} s [{np.percentile(bt, 2.5):+.2f}, {np.percentile(bt, 97.5):+.2f}]"
        f"  {100 * sn.sum() / st.sum():+.1f}% of T [{100 * np.percentile(btr, 2.5):+.1f}, {100 * np.percentile(btr, 97.5):+.1f}]"
        f"  on {int((sw > 0).sum())} segments")


sb_ = same_stop & base
oriented("trolleybus route (>80% trolley) vs <20%", ta_ > 0.8, tb_ > 0.8, sb_ & (np.minimum(ta_, tb_) < 0.2))
oriented("RapidRide vs other", r["a_rapid"] == 1, r["b_rapid"] == 1, sb_)
oriented("RapidRide vs other, signal on segment", r["a_rapid"] == 1, r["b_rapid"] == 1, sb_ & (r["signals"] > 0))
oriented("RapidRide vs other, no signal", r["a_rapid"] == 1, r["b_rapid"] == 1, sb_ & (r["signals"] == 0))
oriented("express route (<1 stop/km) vs local (>=2)", r["a_spk"] < 1, r["b_spk"] < 1, sb_ & (np.maximum(r["a_spk"], r["b_spk"]) >= 2))
oriented("timepoint on segment vs not (same IDs)", r["a_tp"] > 0, r["b_tp"] > 0, sb_)

# Two segments away: a shape about to turn two segments on may already hold another lane.
out("\n== same ctx and same stop IDs, by whether the shapes also agree two segments before and after")
two = c.sql(f"""select a.shape, a.shape_segment, coalesce(n2.segment_id::bigint, -1) next2, coalesce(p2.segment_id::bigint, -1) prev2
  from '{DIR}/shape_segs.parquet' a
  left join '{DIR}/shape_segs.parquet' n2 on n2.shape = a.shape and n2.shape_segment = a.shape_segment + 2
  left join '{DIR}/shape_segs.parquet' p2 on p2.shape = a.shape and p2.shape_segment + 2 = a.shape_segment""").fetchnumpy()
lut = {(int(s), int(k)): (int(n2), int(p2)) for s, k, n2, p2 in zip(two["shape"], two["shape_segment"], two["next2"], two["prev2"])}
ka = np.array([lut[(int(s), int(k))] for s, k in zip(r["sa"], r["ssa"])])
kb = np.array([lut[(int(s), int(k))] for s, k in zip(r["sb"], r["ssb"])])
ctx2 = (ka[:, 0] == kb[:, 0]) & (ka[:, 1] == kb[:, 1]) & (ka[:, 0] >= 0) & (ka[:, 1] >= 0)
line("same 2-away ctx", Dp, sb_ & ctx2)
line("different 2-away ctx", Dp, sb_ & ~ctx2)
line("same 2-away ctx, drop top 1%", Dp, sb_ & ctx2 & ~top_units(Dp, sb_ & ctx2))
line("same 2-away ctx, no trolley side (<20% each)", Dp, sb_ & ctx2 & (np.maximum(ta_, tb_) < 0.2))
