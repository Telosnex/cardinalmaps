"""Points 1 and 2: stopping against non-stopping patterns of different routes on the same segment,
matched in time; and same-stop pairs.

Mixed pairs: on a segment, one shape has no scheduled stop on it (N) and another, of a different
route, has one or more (S). Per pair the difference S - N of cell means is summed with weights
w = nS nN / (nS + nN) over matched cells (see `pairs.py`); a group's estimate is
sum(w (S - N)) / sum(w), and per stop sum(w (S - N)) / sum(w k). Ratios are sum(w S) / sum(w N).

Fairness filters (cumulative):
- `all`: every mixed pair;
- `ctx`: both shapes come from the same segment and go on to the same one (no turn differs at
  either end);
- `ctx+adj`: also the same number of stops on the link just before and just after, so neither
  side's stop just outside the segment leaks into the comparison unequally.

Usage: stop_effect.py [--cell dh] [--suffix _plant]
"""
import argparse

import numpy as np

from common import CLASSES, PERIODS, Tee, fmt, fmtr, load_pairs, ratio, seg_mean

ap = argparse.ArgumentParser()
ap.add_argument("--cell", default="dh")
ap.add_argument("--suffix", default="")
a = ap.parse_args()
out = Tee(f"stop_effect_{a.cell}{a.suffix}")
r = load_pairs(a.cell, a.suffix)
seg, nseg = r["seg"], r["nseg"]

mixed = (r["a_stops"] == 0) != (r["b_stops"] == 0)
sa = r["a_stops"] > 0  # A is the stopper
sg = np.where(sa, 1.0, -1.0)
w = r["w"]
dU, dX, dC = sg * r["du"], sg * r["dx"], sg * r["dc"]
uS = np.where(sa, r["ua"], r["ub"])
uN = np.where(sa, r["ub"], r["ua"])
pick = lambda col: np.where(sa, r["a_" + col], r["b_" + col])
pickN = lambda col: np.where(sa, r["b_" + col], r["a_" + col])
k = pick("stops").astype(float)
cls = {c: pick(c) for c in ["mid", "far", "near", "both", "other"]}
adj_eq = (pick("sbefore") == pickN("sbefore")) & (pick("safter") == pickN("safter"))
filters = {"all": mixed, "ctx": mixed & r["same_ctx"], "ctx+adj": mixed & r["same_ctx"] & adj_eq}
wfS = np.where(sa, r["wfa"], r["wfb"])
dfS = np.where(sa, r["dfa"], r["dfb"])
wgS = np.where(sa, r["wga"], r["wgb"])
dgS = np.where(sa, r["dga"], r["dgb"])
nS = np.where(sa, r["na"], r["nb"])
nN = np.where(sa, r["nb"], r["na"])

out(f"cell key {a.cell}{a.suffix}: {len(w)} pair-period rows on {nseg} segments; mixed {mixed.sum()} rows "
    f"on {len(np.unique(seg[mixed]))} segments")


def row(label, m):
    est = ratio(seg, nseg, dU, w, m)
    per = ratio(seg, nseg, dU, w * k, m)
    rat = ratio(seg, nseg, uS, uN, m)
    eq = seg_mean(seg, nseg, dU, w * k, m)
    mean_n = uN[m].sum() / max(w[m].sum(), 1e-9)
    out(f"  {label:<26} segs {est[3]:>4}  pairs {len(np.unique(np.c_[seg[m], r['sa'][m], r['sb'][m]], axis=0)) if m.any() else 0:>5}"
        f"  passages S {int(nS[m].sum()):>8} N {int(nN[m].sum()):>8}  N mean {mean_n:5.1f} s"
        f"  S-N {fmt(*est[:3])} s  per stop {fmt(*per[:3])} s  S/N {fmtr(*rat[:3])}"
        f"  per stop, segments equal {fmt(*eq[:3])} s")


out("\n== 1b. Stopping (S) against non-stopping (N) patterns, unflagged_s, by filter")
for f, m in filters.items():
    row(f, m)

base = filters["ctx"]
out("\n== by stops of S on the segment (filter ctx, and ctx+adj)")
for f in ["ctx", "ctx+adj"]:
    for lab, km in [("k=1", k == 1), ("k=2", k == 2), ("k>=3", k >= 3)]:
        row(f"{f} {lab}", filters[f] & km)

out("\n== single-stop S (k=1) by the stop's class and whether the segment has a signal (filter ctx)")
for c in ["mid", "far", "near", "both", "other"]:
    row(f"{c:<5} any, ctx+adj", filters["ctx+adj"] & (k == 1) & (cls[c] == 1))
    for lab, sm in [("no signal", r["signals"] == 0), ("signal", r["signals"] > 0), ("any", np.ones_like(k, bool))]:
        row(f"{c:<5} {lab}", base & (k == 1) & (cls[c] == 1) & sm)

out("\n== by road class (filter ctx)")
for c in CLASSES:
    m = base & (r["road_class"] == c)
    if m.any():
        row(c, m)
out("\n== by bus lane (filter ctx)")
for v in [0, 1]:
    row(f"bus_lane={v}", base & (r["bus_lane"] == v))
out("\n== by period (filter ctx)")
for i, p in enumerate(PERIODS):
    row(p, base & (r["period"] == i))
out("\n== by the non-stopper's kind (filter ctx): N's route has < 1 stop/km overall (express) or not; RapidRide")
spkN = pickN("spk")
row("N express (<1 stop/km)", base & (spkN < 1))
row("N local (>=1 stop/km)", base & (spkN >= 1))
row("N RapidRide", base & (pickN("rapid") == 1))
row("S RapidRide", base & (pick("rapid") == 1))

out("\n== 2. The stop effect per stop in three measures (filter ctx; s per scheduled stop)")
out("   unflagged_s = sampled time without STOPPED_AT reports; crossing-flagged = interpolated time less flagged;"
    " crossing = interpolated, nothing removed")
for lab, m in [("all", base), ("k=1 mid", base & (k == 1) & (cls["mid"] == 1)),
               ("k=1 far", base & (k == 1) & (cls["far"] == 1)), ("k=1 near", base & (k == 1) & (cls["near"] == 1)),
               ("k=1 both", base & (k == 1) & (cls["both"] == 1)), ("k=1 other", base & (k == 1) & (cls["other"] == 1)),
               ("ctx+adj", filters["ctx+adj"])]:
    u = ratio(seg, nseg, dU, w * k, m)
    x = ratio(seg, nseg, dX, w * k, m)
    cc = ratio(seg, nseg, dC, w * k, m)
    out(f"  {lab:<10} unflagged {fmt(*u[:3])}  crossing-flagged {fmt(*x[:3])}  crossing {fmt(*cc[:3])}  "
        f"-> flags remove {fmt(*ratio(seg, nseg, dC - dX, w * k, m)[:3])} s/stop")

out("\n== 2. Conditioning on the stopper's passage: S passages with a flagged report vs N, and without vs N "
    "(filter ctx; seconds, not per stop)")
out("   (selection on a sampling outcome: a passage with a flagged report also lost the moving seconds its flagged"
    " report's weight covered, and one without kept any dwell its reports straddled)")
for lab, m in [("all", base), ("k=1", base & (k == 1)), ("k=1 mid", base & (k == 1) & (cls["mid"] == 1)),
               ("k=1 near", base & (k == 1) & (cls["near"] == 1)), ("k=1 far", base & (k == 1) & (cls["far"] == 1))]:
    f_ = ratio(seg, nseg, dfS, wfS, m)
    g_ = ratio(seg, nseg, dgS, wgS, m)
    share = wfS[m].sum() / max((wfS[m] + wgS[m]).sum(), 1e-9)
    out(f"  {lab:<9} S flagged - N {fmt(*f_[:3])}   S unflagged-only - N {fmt(*g_[:3])}   (flagged share of S weight {share:.2f})")

out("\n== how often the stopper visibly stops: S's share of passages with a flagged report on the segment (filter ctx, k=1)")
fs = wfS / np.maximum(wfS + wgS, 1e-9)
for lab, fm in [("< 0.2", fs < 0.2), ("0.2-0.4", (fs >= 0.2) & (fs < 0.4)), ("0.4-0.6", (fs >= 0.4) & (fs < 0.6)), (">= 0.6", fs >= 0.6)]:
    row(f"flag share {lab}", base & (k == 1) & fm)
    row(f"flag share {lab}, not near", base & (k == 1) & fm & (cls["near"] == 0))

# Flagged-report rate of stoppers (passages with a flagged report per scheduled stop).
out("\n== same-stop pairs (1a): both shapes have the same stops by class on the segment (filter ctx); "
    "A = the route with more stops per km overall")
same = np.ones_like(mixed)
for c in ["stops", "mid", "far", "near", "both", "other"]:
    same &= r["a_" + c] == r["b_" + c]
# orient: L = higher stops per km overall (more local), E = lower
la = r["a_spk"] >= r["b_spk"]
sgl = np.where(la, 1.0, -1.0)
dL = sgl * r["du"]
uL = np.where(la, r["ua"], r["ub"])
uE = np.where(la, r["ub"], r["ua"])
spk_gap = np.abs(r["a_spk"] - r["b_spk"])
for lab, m in [("all same-stop", same & r["same_ctx"]), ("  both 0 stops", same & r["same_ctx"] & (r["a_stops"] == 0)),
               ("  both 1 stop", same & r["same_ctx"] & (r["a_stops"] == 1)),
               ("  spk gap >= 1/km", same & r["same_ctx"] & (spk_gap >= 1)),
               ("  spk gap < 0.5/km", same & r["same_ctx"] & (spk_gap < 0.5))]:
    e = ratio(seg, nseg, dL, w, m)
    rt = ratio(seg, nseg, uL, uE, m)
    out(f"  {lab:<20} segs {e[3]:>4}  L-E {fmt(*e[:3])} s  L/E {fmtr(*rt[:3])}")

out("\n== spillover: no stop on the segment for either side (same stop IDs: none), same ctx; one side has a stop on the "
    "adjacent link and the other doesn't (s per adjacent stop, X - other)")
none = r["same_ctx"] & (r["a_nids"] == 0) & (r["b_nids"] == 0) & (r["a_stops"] == 0) & (r["b_stops"] == 0)
for lab, ca, cb, oa, ob in [("stop on the link after (approach)", r["a_safter"], r["b_safter"], r["a_sbefore"], r["b_sbefore"]),
                            ("stop on the link before (departure)", r["a_sbefore"], r["b_sbefore"], r["a_safter"], r["b_safter"])]:
    m = none & (ca != cb) & (oa == ob)
    sgn = np.sign(ca.astype(float) - cb)
    dk = np.abs(ca.astype(float) - cb)
    e = ratio(seg, nseg, sgn * r["du"], w * dk, m)
    eq = seg_mean(seg, nseg, sgn * r["du"], w * dk, m)
    out(f"  {lab:<38} per adjacent stop {fmt(*e[:3])} s, segments equal {fmt(*eq[:3])} s on {e[3]} segments")
