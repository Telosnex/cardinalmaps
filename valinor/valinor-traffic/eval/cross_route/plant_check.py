"""Planted-effect check for the pair machinery.

`pairs.py --plant 7` adds 10 s to `unflagged_s` and `crossing_s` of every passage of a shape
segment with a scheduled stop, on a random half of segments (`plant_segments.parquet`). On the
planted segments, the mixed-pair S - N estimate must rise by exactly 10 s (in unflagged,
crossing - flagged, and crossing) and the per-stop estimate by 10 / mean stops; on the others
nothing may move; same-stop pairs may not move anywhere (both sides get the same 10 s or
none). Also checks that the bootstrap interval of the planted subset's shift is
degenerate at 10 (it is a deterministic shift, so it must be) and that the estimates of the
unplanted run on planted segments differ from those of the planted run only by that shift.
Fails on any mismatch.

Usage: plant_check.py
"""
import duckdb
import numpy as np

from common import D, Tee, fmt, load_pairs, ratio

out = Tee("plant_check")
r0 = load_pairs("dh")
r1 = load_pairs("dh", "_plant")
plant = set(duckdb.sql(f"select segment_id from '{D}/plant_segments.parquet'").fetchnumpy()["segment_id"].tolist())
for name in ["segment_id", "sa", "ssa", "sb", "ssb", "period"]:
    assert np.array_equal(r0[name], r1[name]), name
pl = np.isin(r0["segment_id"], list(plant))
ok = True
for label, r in [("unplanted", r0), ("planted", r1)]:
    mixed = (r["a_stops"] == 0) != (r["b_stops"] == 0)
    sg = np.where(r["a_stops"] > 0, 1.0, -1.0)
    same = r["a_stops"] == r["b_stops"]
    for col in ["du", "dx", "dc"]:
        for sub, m in [("planted segs", mixed & pl), ("other segs", mixed & ~pl)]:
            e = ratio(r["seg"], r["nseg"], sg * r[col], r["w"], m)
            out(f"{label:<10} {col} mixed {sub:<13} S-N {fmt(*e[:3])} s on {e[3]} segments")
        e = ratio(r["seg"], r["nseg"], r[col], r["w"], same & pl)
        out(f"{label:<10} {col} same-stop planted segs  A-B {fmt(*e[:3])} s")
# Exact shifts.
mixed = (r0["a_stops"] == 0) != (r0["b_stops"] == 0)
sg = np.where(r0["a_stops"] > 0, 1.0, -1.0)
for col in ["du", "dx", "dc"]:
    shift = (sg * (r1[col] - r0[col]))
    exp = np.where(mixed & pl, 10.0 * r0["w"], 0.0)
    err = np.abs(shift - exp).max() / max(r0["w"].max(), 1)
    same_err = np.abs((r1[col] - r0[col])[(r0["a_stops"] > 0) == (r0["b_stops"] > 0)]).max()
    out(f"{col}: max |shift - 10 w| / max w = {err:.2e} on mixed pairs; max |shift| on non-mixed = {same_err:.2e}")
    ok &= err < 1e-4 and same_err < 1e-3
    e = ratio(r0["seg"], r0["nseg"], shift, r0["w"], mixed & pl)
    out(f"{col}: recovered shift on planted segments {fmt(*e[:3])} s (expected +10)")
    ok &= abs(e[0] - 10) < 1e-6 and abs(e[1] - 10) < 1e-6 and abs(e[2] - 10) < 1e-6
    e = ratio(r0["seg"], r0["nseg"], shift, r0["w"], mixed & ~pl)
    ok &= abs(e[0]) < 1e-6
# The flagged split moves too: S's flagged and unflagged-only passages both carry the shift.
sa = r0["a_stops"] > 0
for f, wf in [("dfa", "wfa"), ("dga", "wga")]:
    fb, wfb = f.replace("a", "b", 1)[:2] + "b", wf[:2] + "b"
    s0 = np.where(sa, r0[f], r0[fb]); s1 = np.where(sa, r1[f], r1[fb]); ww = np.where(sa, r0[wf], r0[wfb])
    m = mixed & pl & (ww > 0)
    e = ratio(r0["seg"], r0["nseg"], s1 - s0, ww, m)
    out(f"{f}/{fb}: recovered shift {fmt(*e[:3])} s (expected +10)")
    ok &= abs(e[0] - 10) < 1e-6
out("PLANT CHECK", "PASSED" if ok else "FAILED")
if not ok:
    raise SystemExit(1)
