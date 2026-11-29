"""Questions 1 and 2: is there a live signal after the historical profile, and how far does it reach?

Residual of a set of passages: r = log((U + K) / (E + K)), U the summed sampled car-relevant time
(`unflagged_s`) and E the summed LOWO profile expectation, K = 20 s of prior. A cell counts only
when E >= MIN_E (about one report's worth), so every r rests on real evidence.

Noise control: vehicles are split in two halves by a hash of `vehicle_id`. "Now" always uses one
half and "later" (or the other stretch) the other half, so a slow bus never correlates with itself
and single-passage noise is independent between the two sides. The covariance between the halves
is then the covariance of the shared (traffic) signal only; the same-time, same-corridor half-vs-half
covariance is the signal variance, and cov(lag) / cov(0) estimates the signal's true
autocorrelation.

Q1 (persistence): corridor = a stretch plus the overlapping parts of other routes' stretches
(shared graph edges). Now = passages *exiting* in [t - 15, t); later = passages *entering* in
[t + lag, t + lag + 15). "lag 0 / same window" uses each passage's midpoint time on both sides.
Also with the network-wide factor of each window removed from both sides.

Q2 (reach): own-stretch residuals (no pooling), same 15-minute window by midpoint time, half A on
stretch s against half B on stretch s', for s' on the same shape downstream/upstream, other routes on
shared edges, the opposite direction of the same OSM ways, and other roads nearby (s' shares no edge
with any stretch of s's route, and no way), by distance.

Q2 lagged: neighbour's exits in [t - 15, t) (one half) against the stretch's entries in [t, t + 15)
(other half): does a neighbour's state now say something about here, next? (The simultaneous
version is symmetric in upstream / downstream by construction; the lagged one is not.)

Decomposition: the share of the same-window signal covariance explained by the network-wide factor
of the window, of the whole day, and by repeatable time-of-day structure the hourly profile misses
(the corridor's mean time in that 15-minute slot relative to its hour, same day type, other weeks
only).

Usage:
    uv run --with duckdb --with numpy --with pyarrow --with scipy q12_signal.py
Writes OUT/signal.json.
"""

import json
import os
import sys
import time

import numpy as np
import pyarrow.parquet as pq
from scipy.spatial import cKDTree

from common import DATA, GROUPS, PERIODS, Data, period_of

K = 20.0
MIN_E = 20.0
B = 5  # minutes per block
NB = 300  # blocks per day
LAGS = [0, 5, 15, 30, 60, 120]
Q2_DAY_STRIDE = int(sys.argv[1]) if len(sys.argv) > 1 else 2  # Q2 on every n-th day
DIST_BINS = [0, 500, 1000, 2000, 5000]
rng = np.random.default_rng(7)


def resid(U, E):
    r = np.log((U + K) / (E + K)).astype(np.float32)
    r[E < MIN_E] = np.nan
    return r


def blocks(D, s, minute, w):
    m = np.clip(minute // B, 0, NB - 1)
    return np.bincount(s * NB + m, weights=w, minlength=D.S * NB).reshape(D.S, NB)


def win(X, start_block, nblocks=3):
    """Sum over blocks [start, start + nblocks) for each start (columns)."""
    C = np.zeros((X.shape[0], X.shape[1] + 1))
    np.cumsum(X, axis=1, out=C[:, 1:])
    st = np.clip(start_block, 0, NB)
    en = np.clip(start_block + nblocks, 0, NB)
    return C[:, en] - C[:, st]


class Acc:
    """Sums for correlations, per (key, day)."""

    def __init__(self, nkeys, ndays):
        self.s = np.zeros((nkeys, ndays, 6))

    def add(self, key, d, x, y):
        ok = ~(np.isnan(x) | np.isnan(y))
        k, x, y = key[ok], x[ok].astype(np.float64), y[ok].astype(np.float64)
        n = self.s.shape[0]
        for c, w in enumerate([None, x, y, x * x, y * y, x * y]):
            self.s[:, d, c] += np.bincount(k, weights=w, minlength=n)


def stats(s):
    """corr, cov, n from summed moments s[..., 6]."""
    n, sx, sy, sxx, syy, sxy = np.moveaxis(s, -1, 0)
    with np.errstate(invalid="ignore", divide="ignore"):
        cov = sxy / n - sx * sy / n**2
        vx = sxx / n - (sx / n) ** 2
        vy = syy / n - (sy / n) ** 2
        return cov / np.sqrt(vx * vy), cov, n


def boot(s, f, nb=200):
    """Bootstrap over days of f(summed moments); s is (keys, days, 6)."""
    nd = s.shape[1]
    full = f(s.sum(1))
    reps = []
    for _ in range(nb):
        idx = rng.integers(0, nd, nd)
        reps.append(f(s[:, idx].sum(1)))
    reps = np.array(reps)
    return full, np.nanpercentile(reps, 2.5, axis=0), np.nanpercentile(reps, 97.5, axis=0)


def main():
    t0 = time.time()
    D = Data()
    S = D.S
    ndays = int(os.environ.get("NOWCAST_MAX_DAYS", len(D.days)))
    print(f"loaded {len(D.sid)} passages in {time.time() - t0:.0f}s", flush=True)

    # Decision times: every 15 min (every 3rd block), from 05:00 to 01:00 local.
    tb = np.arange(2 * 60 // B, 22 * 60 // B, 3)  # in blocks since 03:00
    G = len(GROUPS)
    P = len(PERIODS)

    # ---- Q2 pair sets ----------------------------------------------------------------------
    order = np.lexsort((D.mid_m, D.shape))
    pairs = {}  # name -> (i, j)
    # same shape, along-shape distance between midpoints
    sh_sorted = D.shape[order]
    starts = np.searchsorted(sh_sorted, np.arange(D.shape.max() + 2))
    di, dj, dd = [], [], []
    for k in range(D.shape.max() + 1):
        idx = order[starts[k] : starts[k + 1]]
        m = D.mid_m[idx]
        for off in range(1, 60):
            if off >= len(idx):
                break
            dist = m[off:] - m[:-off]
            keep = dist <= DIST_BINS[-1]
            if not keep.any():
                break
            di.append(idx[:-off][keep])
            dj.append(idx[off:][keep])
            dd.append(dist[keep])
    di, dj, dd = np.concatenate(di), np.concatenate(dj), np.concatenate(dd)
    for b in range(4):
        sel = (dd > DIST_BINS[b]) & (dd <= DIST_BINS[b + 1])
        # j is downstream of i
        pairs[f"downstream {DIST_BINS[b] / 1000:g}-{DIST_BINS[b + 1] / 1000:g} km"] = (di[sel], dj[sel])
        pairs[f"upstream {DIST_BINS[b] / 1000:g}-{DIST_BINS[b + 1] / 1000:g} km"] = (dj[sel], di[sel])
    # other routes on shared edges (at least half of the shorter stretch shared)
    a, b_, shm = D.ov_a, D.ov_b, D.ov_shared
    sel = (a != b_) & (shm >= 0.5 * np.minimum(D.length[a], D.length[b_])) & (D.shape[a] != D.shape[b_])
    pairs["other route, shared edges"] = (a[sel], b_[sel])
    pairs["same stretch (reference)"] = (np.arange(S), np.arange(S))
    # opposite direction: same OSM way, other direction
    se = pq.read_table(f"{DATA}/../passages-rhd/stretch_edges.parquet", columns=["stretch_id", "way_id", "way_forward"])
    sw = np.unique(
        np.stack(
            [se["stretch_id"].to_numpy().astype(np.int64), se["way_id"].to_numpy().astype(np.int64), se["way_forward"].to_numpy().astype(np.int64)],
            1,
        ),
        axis=0,
    )
    by_way = {}
    for s_, w_, f_ in sw:
        by_way.setdefault(int(w_), ([], []))[int(f_)].append(int(s_))
    oa, ob = [], []
    for bwd, fwd in by_way.values():
        for x in fwd:
            for y in bwd:
                oa.append(x)
                ob.append(y)
    oa, ob = np.array(oa, dtype=np.int64), np.array(ob, dtype=np.int64)
    pairs["opposite direction, same way"] = (np.concatenate([oa, ob]), np.concatenate([ob, oa]))
    # nearby other roads
    lat0 = np.nanmean(D.lat)
    xy = np.stack([D.lon * 111320 * np.cos(np.radians(lat0)), D.lat * 110540], 1)
    tree = cKDTree(xy)
    # stretches each shape touches (its own plus anything sharing edges with them), and ways
    touched = {}
    ov_shape = D.shape[a]
    for k in range(D.shape.max() + 1):
        touched[k] = set(b_[ov_shape == k].tolist())
    way_of = {}
    for s_, w_ in zip(sw[:, 0], sw[:, 1]):
        way_of.setdefault(int(s_), set()).add(int(w_))
    ni, nj, nbin = [], [], []
    for i in range(S):
        cand = tree.query_ball_point(xy[i], DIST_BINS[-1])
        cand = np.array(cand)
        dist = np.hypot(*(xy[cand] - xy[i]).T)
        tk = touched[D.shape[i]]
        wi = way_of.get(i, set())
        for bb in range(4):
            c = cand[(dist > DIST_BINS[bb]) & (dist <= DIST_BINS[bb + 1])]
            if len(c) == 0:
                continue
            c = rng.permutation(c)
            got = 0
            for j in c:
                if j in tk or (way_of.get(int(j), set()) & wi):
                    continue
                ni.append(i)
                nj.append(j)
                nbin.append(bb)
                got += 1
                if got >= 15:
                    break
    ni, nj, nbin = np.array(ni), np.array(nj), np.array(nbin)
    for bb in range(4):
        sel = nbin == bb
        pairs[f"other road {DIST_BINS[bb] / 1000:g}-{DIST_BINS[bb + 1] / 1000:g} km"] = (ni[sel], nj[sel])
    pair_names = list(pairs)
    for n in pair_names:
        print(f"  pairs {n}: {len(pairs[n][0])}", flush=True)
    print(f"pairs built in {time.time() - t0:.0f}s", flush=True)

    # ---- accumulators ------------------------------------------------------------------------
    nl = len(LAGS) + 1
    q1 = Acc(nl * G * P, ndays)  # corridor-pooled
    q1n = Acc(nl * G * P, ndays)  # network factor removed
    q2 = Acc(len(pair_names) * G * P, ndays)
    dec = Acc(4 * G * P, ndays)  # (rA, rB), (rA, net window), (rA, net day), (rA, repeatable)
    # repeatable time-of-day structure: per (stretch, day type, window) sums by week, all vehicles
    nw = len(tb)
    weeks = sorted({w for _, w, _ in D.days.values()})
    rep_U = np.zeros((3, len(weeks), S, nw), dtype=np.float32)
    rep_N = np.zeros((3, len(weeks), S, nw), dtype=np.float32)
    q2lag = Acc(len(pair_names) * G * P, ndays)
    keep_rA = {}  # day -> (rA mid-window pooled for half 0 and 1)

    for d in range(ndays):
        sl = D.day_slice(d)
        dt = D.dtype(d)
        s = D.sid[sl]
        u, e, h = D.u[sl].astype(np.float64), D.e[sl].astype(np.float64), D.half[sl]
        m_in, m_out, m_mid = D.t_in[sl] // 60, D.t_out[sl] // 60, (D.t_in[sl] + D.t_out[sl]) // 120
        per = period_of(tb * B, dt)
        X = {}
        for hh in (0, 1):
            w = h == hh
            for name, m in (("out", m_out), ("in", m_in), ("mid", m_mid)):
                Ub = blocks(D, s[w], m[w], u[w])
                Eb = blocks(D, s[w], m[w], e[w])
                X[hh, name, "own"] = (Ub, Eb)
                X[hh, name, "pool"] = (D.OV @ Ub, D.OV @ Eb)
        gkey = D.grp[:, None] * P + per[None, :]  # (S, nw)
        for hh in (0, 1):
            oh = 1 - hh
            # now: exits in [t-15, t) -> blocks [tb-3, tb)
            Un, En = X[hh, "out", "pool"]
            Un, En = win(Un, tb - 3), win(En, tb - 3)
            rn = resid(Un, En)
            gn = np.log((Un.sum(0) + K) / (En.sum(0) + K))
            # same window, midpoints
            Ua, Ea = X[hh, "mid", "pool"]
            Ub_, Eb_ = X[oh, "mid", "pool"]
            Ua, Ea, Ub_, Eb_ = win(Ua, tb), win(Ea, tb), win(Ub_, tb), win(Eb_, tb)
            ra, rb = resid(Ua, Ea), resid(Ub_, Eb_)
            ga, gb = np.log((Ua.sum(0) + K) / (Ea.sum(0) + K)), np.log((Ub_.sum(0) + K) / (Eb_.sum(0) + K))
            keep_rA.setdefault(d, {})[hh] = ra
            q1.add((0 * G * P + gkey).ravel(), d, ra.ravel(), rb.ravel())
            q1n.add((0 * G * P + gkey).ravel(), d, (ra - ga).ravel(), (rb - gb).ravel())
            # day-level network factor (other half, whole day)
            UbD, EbD = X[oh, "mid", "own"]
            gday = np.log((UbD.sum() + K) / (EbD.sum() + K))
            dec.add((0 * G * P + gkey).ravel(), d, ra.ravel(), rb.ravel())
            dec.add((1 * G * P + gkey).ravel(), d, ra.ravel(), np.broadcast_to(gb, ra.shape).ravel())
            dec.add((2 * G * P + gkey).ravel(), d, ra.ravel(), np.full(ra.size, gday, np.float32))
            for li, lag in enumerate(LAGS):
                Ul, El = X[oh, "in", "pool"]
                st = tb + lag // B
                Ul, El = win(Ul, st), win(El, st)
                rl = resid(Ul, El)
                gl = np.log((Ul.sum(0) + K) / (El.sum(0) + K))
                key = ((li + 1) * G * P + gkey).ravel()
                q1.add(key, d, rn.ravel(), rl.ravel())
                q1n.add(key, d, (rn - gn).ravel(), (rl - gl).ravel())
        # repeatable structure sums (all vehicles, pooled corridor, midpoints)
        wk = weeks.index(D.week(d))
        Nq = D.OV @ blocks(D, s, m_mid, np.ones(len(s)))
        rep_N[dt, wk] += win(Nq, tb).astype(np.float32)
        for hh in (0, 1):
            Uq, _ = X[hh, "mid", "pool"]
            rep_U[dt, wk] += win(Uq, tb).astype(np.float32)
        # Q2
        if d % Q2_DAY_STRIDE == 0:
            for hh in (0, 1):
                Ua, Ea = X[hh, "mid", "own"]
                Ub_, Eb_ = X[1 - hh, "mid", "own"]
                RA = resid(win(Ua, tb), win(Ea, tb))
                RB = resid(win(Ub_, tb), win(Eb_, tb))
                # lagged: neighbour j's exits in [t-15, t) (half hh) against target i's entries in
                # [t, t+15) (other half)
                Ux, Ex = X[hh, "out", "own"]
                Ui, Ei = X[1 - hh, "in", "own"]
                RN = resid(win(Ux, tb - 3), win(Ex, tb - 3))
                RL = resid(win(Ui, tb), win(Ei, tb))
                for pi, n in enumerate(pair_names):
                    i, j = pairs[n]
                    for c0 in range(0, len(i), 300_000):
                        ii, jj = i[c0 : c0 + 300_000], j[c0 : c0 + 300_000]
                        key = pi * G * P + D.grp[ii][:, None] * P + per[None, :]
                        q2.add(key.ravel(), d, RA[ii].ravel(), RB[jj].ravel())
                        q2lag.add(key.ravel(), d, RL[ii].ravel(), RN[jj].ravel())
        print(f"day {d} {D.days[d][0]} done {time.time() - t0:.0f}s", flush=True)

    # repeatable: for day d (week w, type dt), the stretch's slot residual over other weeks
    for d in range(ndays):
        dt = D.dtype(d)
        wk = weeks.index(D.week(d))
        # the slot's mean time relative to its hour's mean, in other weeks only (no profile
        # involved, so the evaluated week's data can't leak in through other weeks' profiles)
        Uo = rep_U[dt].sum(0) - rep_U[dt, wk]
        No = rep_N[dt].sum(0) - rep_N[dt, wk]
        hU = Uo.reshape(S, nw // 4, 4).sum(2).repeat(4, 1)
        hN = No.reshape(S, nw // 4, 4).sum(2).repeat(4, 1)
        hm = (hU + 1) / (hN + 1e-3)
        rr = np.log((Uo + 5 * hm) / (No + 5) / hm)
        per = period_of(tb * B, dt)
        gkey = D.grp[:, None] * P + per[None, :]
        for hh in (0, 1):
            dec.add((3 * G * P + gkey).ravel(), d, keep_rA[d][hh].ravel(), rr.ravel())

    # ---- summarise ---------------------------------------------------------------------------
    out = {"lags_min": LAGS, "groups": GROUPS, "periods": PERIODS, "K": K, "MIN_E": MIN_E}
    np.savez_compressed(f"{DATA}/signal_sums.npz", q1=q1.s, q1n=q1n.s, q2=q2.s, q2lag=q2lag.s, dec=dec.s, pair_names=np.array(pair_names))

    def summarise(acc, nk, ref):
        s = acc.s.reshape(nk, G, P, ndays, 6)
        res = {}
        # all groups x all periods, per group (all periods), per period (all groups)
        views = {
            "all": s.sum((1, 2)),
            **{f"grp:{g}": s[:, gi].sum(1) for gi, g in enumerate(GROUPS)},
            **{f"period:{p}": s[:, :, pi].sum(1) for pi, p in enumerate(PERIODS)},
        }
        for vname, v in views.items():
            corr, lo, hi = boot(v, lambda x: stats(x)[0])
            cov, clo, chi = boot(v, lambda x: stats(x)[1] / stats(x)[1][ref])
            n = v.sum(1)[:, 0]
            res[vname] = {"corr": corr.tolist(), "corr_lo": lo.tolist(), "corr_hi": hi.tolist(),
                          "cov_rel": cov.tolist(), "cov_rel_lo": clo.tolist(), "cov_rel_hi": chi.tolist(), "n": n.tolist()}
        return res

    out["q1"] = summarise(q1, nl, 0)
    out["q1_net_removed"] = summarise(q1n, nl, 0)
    out["q2_pairs"] = pair_names
    out["q2"] = summarise(q2, len(pair_names), pair_names.index("same stretch (reference)"))
    out["decomposition"] = summarise(dec, 4, 0)
    out["q2_lagged"] = summarise(q2lag, len(pair_names), pair_names.index("same stretch (reference)"))
    with open(f"{DATA}/signal.json", "w") as f:
        json.dump(out, f, indent=1)
    print(f"done {time.time() - t0:.0f}s")


if __name__ == "__main__":
    main()
