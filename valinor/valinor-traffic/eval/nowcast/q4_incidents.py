"""Question 4: sudden slowdowns — how often, how fast they can be detected, how long they last.

Corridor of a stretch: the stretch plus other routes' stretches sharing at least half of the shorter
one's length (so one bus contributes one passage). Time in 5-minute bins of passage entry.

Retrospective episodes (what really happened, using all passages, future included):
  - a bin is *slow* when the corridor's pooled ratio (U + K) / (E + K) >= 2 with E >= MIN_E;
  - *normal* when E >= MIN_E and the ratio < 1.5; otherwise unknown (no or too little evidence);
  - an episode is a run of slow bins, bridging up to 3 unknown bins but no normal bin, spanning
    >= 10 minutes (>= 2 bins) from first to last slow bin, with slow passages (u >= 1.5 e) from at
    least 2 distinct vehicles.
  Duration = first slow bin start to last slow bin end (a lower bound; the true end lies before
  the next normal bin, reported as the upper bound).

Online detectors (real time, every minute tau, passages with exit_ts < tau - LATENCY):
  - D1: pooled ratio of exits in the last 15 minutes >= 2 with E >= MIN_E (one bus may fire it);
  - D2: the same, with at least 2 passages.
  Latency = first firing at or after onset - onset, where onset is the earliest entry among the
  episode's slow passages. Precision = share of D1 / D2 alarm onsets (rising edges) that
  fall within an episode (from 15 minutes before its onset to its end).

Episodes on overlapping stretches or on the same route within 500 m that overlap in time are
merged into incidents.

Planted test (--plant): 200 injected 3x slowdowns of 30 minutes over 1 km of a route on random
days; reports recall and latency.

Null reference (--null): each passage's u / e shuffled among its stretch's passages of the same day,
so any episodes found are noise; their count is the false-episode rate of the definition.

Usage:
    uv run --with duckdb --with numpy --with pyarrow --with scipy q4_incidents.py [--plant | --null]
Writes OUT/incidents[_planted|_null].json and .parquet.
"""

import json
import os
import sys
import time

import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq
import scipy.sparse as sp

from common import DATA, GROUPS, PERIODS, Data, period_of

K = 20.0
MIN_E = 30.0
LATENCY = 2
BIN = 5
NB = 300
rng = np.random.default_rng(5)
t0 = time.time()


def log(*a):
    print(f"[{time.time() - t0:6.0f}s]", *a, flush=True)


def strong_overlap(D):
    a, b, sh = D.ov_a, D.ov_b, D.ov_shared
    keep = (a == b) | ((sh >= 0.5 * np.minimum(D.length[a], D.length[b])) & (D.shape[a] != D.shape[b]))
    w = np.minimum(sh / D.length[b], 1.0)
    w[a == b] = 1.0
    return sp.csr_matrix((w[keep], (a[keep], b[keep])), shape=(D.S, D.S))


def runs(mask_slow, mask_normal, max_gap=3):
    """Episodes per row: list of (row, first_bin, last_bin) of slow-bin runs bridging <= max_gap
    unknown bins and no normal bin."""
    out = []
    rows = np.nonzero(mask_slow.any(1))[0]
    for r in rows:
        sl = np.nonzero(mask_slow[r])[0]
        nm = mask_normal[r]
        start = prev = sl[0]
        for b in sl[1:]:
            if b - prev - 1 <= max_gap and not nm[prev + 1 : b].any():
                prev = b
                continue
            out.append((r, start, prev))
            start = prev = b
        out.append((r, start, prev))
    return out


def main(plant, null):
    D = Data()
    OS = strong_overlap(D)
    shape_len = np.zeros(D.shape.max() + 1)
    np.maximum.at(shape_len, D.shape, D.end_m)
    days = sorted(D.days)[: int(os.environ.get("NOWCAST_MAX_DAYS", len(D.days)))]
    mult = np.ones(len(D.sid), np.float32)
    events = []
    if plant:
        for _ in range(200):
            d = int(rng.choice(days))
            sl = D.day_slice(d)
            while True:
                i = int(rng.integers(sl.start, sl.stop))
                if 180 * 60 <= D.t_in[i] <= 1020 * 60:
                    break
            s0 = int(D.sid[i])
            on = (D.shape == D.shape[s0]) & (D.mid_m >= D.mid_m[s0]) & (D.mid_m <= D.mid_m[s0] + 1000)
            region = np.unique(D.OV[np.nonzero(on)[0]].indices)
            st = int(D.t_in[i])
            hit = np.isin(D.sid[sl], region) & (D.t_in[sl] >= st) & (D.t_in[sl] < st + 1800)
            mult[sl][hit] = 3.0
            events.append({"day": d, "sid": s0, "start_s": st, "region": set(region.tolist()), "n_hit": int(hit.sum())})
    eps = []
    alarms = {"D1": [0, 0], "D2": [0, 0]}  # [alarm onsets, alarm onsets within an episode]
    stretch_minutes = 0.0
    for d in days:
        sl = D.day_slice(d)
        s = D.sid[sl]
        u = D.u[sl].astype(np.float64) * mult[sl]
        e = D.e[sl].astype(np.float64)
        if null:
            # noise-only reference: each passage's ratio u / e shuffled among the same stretch's
            # passages of the day, which keeps every stretch's ratio distribution but destroys any
            # clustering in time
            o1 = np.lexsort((D.t_in[sl], s))
            o2 = np.lexsort((rng.random(len(s)), s))
            rat = u / np.maximum(e, 1e-6)
            rat_new = np.empty_like(rat)
            rat_new[o1] = rat[o2]
            u = rat_new * e
        bi = np.clip(D.t_in[sl] // (60 * BIN), 0, NB - 1)
        U = OS @ np.bincount(s * NB + bi, u, minlength=D.S * NB).reshape(D.S, NB)
        E = OS @ np.bincount(s * NB + bi, e, minlength=D.S * NB).reshape(D.S, NB)
        N = OS @ np.bincount(s * NB + bi, minlength=D.S * NB).reshape(D.S, NB).astype(np.float64)
        ratio = (U + K) / (E + K)
        slow = (ratio >= 2) & (E >= MIN_E)
        normal = (ratio < 1.5) & (E >= MIN_E)
        # online: exits per minute, pooled over 15-minute trailing windows ending at tau - LATENCY
        mo = np.clip(D.t_out[sl] // 60, 0, 1499)
        Uo = OS @ np.bincount(s * 1500 + mo, u, minlength=D.S * 1500).reshape(D.S, 1500)
        Eo = OS @ np.bincount(s * 1500 + mo, e, minlength=D.S * 1500).reshape(D.S, 1500)
        No = OS @ np.bincount(s * 1500 + mo, minlength=D.S * 1500).reshape(D.S, 1500).astype(np.float64)
        cs = lambda X: np.concatenate([np.zeros((X.shape[0], 1)), np.cumsum(X, 1)], 1)
        cU, cE, cN = cs(Uo), cs(Eo), cs(No)
        tau = np.arange(1500)
        b_ = np.clip(tau - LATENCY, 0, 1500)
        a_ = np.clip(tau - LATENCY - 15, 0, 1500)
        wU, wE, wN = cU[:, b_] - cU[:, a_], cE[:, b_] - cE[:, a_], cN[:, b_] - cN[:, a_]
        r1 = (wU + K) / (wE + K)
        fire1 = (r1 >= 2) & (wE >= MIN_E)
        fire2 = fire1 & (wN >= 1.5)
        del cU, cE, cN, Uo, Eo, No, wU, wE
        stretch_minutes += D.S * 1320
        dt = D.dtype(d)
        day_eps = []
        for r, b0, b1 in runs(slow, normal):
            if b1 - b0 < 1:
                continue  # under 10 minutes
            if N[r, b0 : b1 + 1][slow[r, b0 : b1 + 1]].sum() < 1.5:
                continue
            # slow passages (u >= 1.5 e) on the corridor during the episode: at least two
            # distinct vehicles, so one broken-down or held bus is not an incident; onset is the
            # earliest entry among them
            cor = OS[r].indices
            m = np.isin(s, cor) & (bi >= b0) & (bi <= b1) & (u >= 1.5 * e)
            if len(np.unique(D.veh[sl][m])) < 2:
                continue
            onset_s = int(D.t_in[sl][m].min())
            nxt = np.nonzero(normal[r, b1 + 1 :])[0]
            end_hi = (b1 + 1 + nxt[0]) * BIN if len(nxt) else None
            on_min = onset_s // 60
            f1 = np.nonzero(fire1[r, on_min : (b1 + 1) * BIN + 15])[0]
            f2 = np.nonzero(fire2[r, on_min : (b1 + 1) * BIN + 15])[0]
            prior = fire1[r, max(on_min - 15, 0) : on_min].any()
            day_eps.append(
                {
                    "day": d,
                    "date": D.days[d][0],
                    "sid": int(r),
                    "grp": GROUPS[D.grp[r]],
                    "road_class": str(D.road_class[r]),
                    "from_start_m": float(D.start_m[r]),
                    "to_end_m": float(shape_len[D.shape[r]] - D.end_m[r]),
                    "lat": float(D.lat[r]),
                    "lon": float(D.lon[r]),
                    "slow_vehicles": int(len(np.unique(D.veh[sl][m]))),
                    "period": PERIODS[int(period_of(b0 * BIN, dt))],
                    "onset_s": onset_s,
                    "first_bin": int(b0),
                    "last_bin": int(b1),
                    "dur_lo_min": (b1 - b0 + 1) * BIN,
                    "dur_hi_min": None if end_hi is None else end_hi - b0 * BIN,
                    "peak_ratio": float(ratio[r, b0 : b1 + 1].max()),
                    "passages": float(N[r, b0 : b1 + 1].sum()),
                    "lat1_min": float(f1[0] - (onset_s % 60) / 60) if len(f1) else None,
                    "lat2_min": float(f2[0] - (onset_s % 60) / 60) if len(f2) else None,
                    "fired_before": bool(prior),
                    "local": f"{(3 + onset_s // 3600) % 24:02d}:{(onset_s // 60) % 60:02d}",
                }
            )
        # alarm precision: rising edges of fire1 / fire2 from 05:00 to 01:00
        ep_mask = np.zeros_like(fire1)
        for ep in day_eps:
            ep_mask[ep["sid"], max(ep["onset_s"] // 60 - 15, 0) : (ep["last_bin"] + 1) * BIN + 15] = True
        for name, F in (("D1", fire1), ("D2", fire2)):
            rise = F[:, 120:1320] & ~F[:, 119:1319]
            alarms[name][0] += int(rise.sum())
            alarms[name][1] += int((rise & ep_mask[:, 120:1320]).sum())
        eps.extend(day_eps)
        log(f"day {d} {D.days[d][0]}: {len(day_eps)} stretch episodes")
    # merge into incidents: overlapping or same-route-within-500 m stretches, overlapping in time
    n = len(eps)
    parent = list(range(n))

    def find(x):
        while parent[x] != x:
            parent[x] = parent[parent[x]]
            x = parent[x]
        return x

    by_day = {}
    for i, ep in enumerate(eps):
        by_day.setdefault(ep["day"], []).append(i)
    OVb = (D.OV + D.OV.T).tocsr()
    for idx in by_day.values():
        for x in range(len(idx)):
            for y in range(x + 1, len(idx)):
                a, b = eps[idx[x]], eps[idx[y]]
                if a["first_bin"] > b["last_bin"] + 1 or b["first_bin"] > a["last_bin"] + 1:
                    continue
                sa, sb = a["sid"], b["sid"]
                near = OVb[sa, sb] > 0 or (D.shape[sa] == D.shape[sb] and abs(D.mid_m[sa] - D.mid_m[sb]) <= 500)
                if near:
                    parent[find(idx[x])] = find(idx[y])
    inc = {}
    for i in range(n):
        inc.setdefault(find(i), []).append(i)
    for root, members in inc.items():
        for i in members:
            eps[i]["incident"] = int(root)
    tag = "_planted" if plant else "_null" if null else ""
    if eps:
        cols = {k: [ep.get(k) for ep in eps] for k in eps[0]}
        pq.write_table(pa.table(cols), f"{DATA}/incidents{tag}.parquet")
    summary = {"stretch_episodes": n, "incidents": len(inc), "alarms": alarms, "stretch_minutes": stretch_minutes}
    if plant:
        found = []
        for ev in events:
            hits = [ep for ep in eps if ep["day"] == ev["day"] and ep["sid"] in ev["region"]
                    and ep["onset_s"] >= ev["start_s"] - 900 and ep["onset_s"] <= ev["start_s"] + 1800]
            lat1 = [ep["lat1_min"] + (ep["onset_s"] - ev["start_s"]) / 60 for ep in hits if ep["lat1_min"] is not None]
            lat2 = [ep["lat2_min"] + (ep["onset_s"] - ev["start_s"]) / 60 for ep in hits if ep["lat2_min"] is not None]
            found.append({"day": ev["day"], "sid": ev["sid"], "n_hit": ev["n_hit"], "found": bool(hits),
                          "lat1_min": min(lat1) if lat1 else None, "lat2_min": min(lat2) if lat2 else None})
        summary["planted"] = found
    with open(f"{DATA}/incidents{tag}.json", "w") as f:
        json.dump(summary, f, indent=1)
    log(f"{n} stretch episodes, {len(inc)} incidents, alarms {alarms}")


if __name__ == "__main__":
    main("--plant" in sys.argv, "--null" in sys.argv)
