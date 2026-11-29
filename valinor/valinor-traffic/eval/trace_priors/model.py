"""The model under test and its estimator, vectorised over units and over pooling constants.

    pace(c, k, t) = default pace x level(c, k) x (1 + depth_p(c, k) x shape_g(t)) x hour(c, k, t)

Observations of a unit (an area and a class) are, per hour of week t, the running seconds
`s[t]`, the default seconds `d[t]` (the same length at the default speed), and the kilometres
`km[t]`, summed over sessions; the observed pace ratio is s / d.

Choices (the design leaves them open):

- Shape. Per region and class group, a rank-1 fit of the pooled ratios,
  s[u, t] ~ d[u, t] x a[u] x R[t], by alternating ratio estimates, so that which units were
  seen at which hours doesn't leak into R. Free flow is the mean of R over its lowest tenth of
  hours; the excess e = max(R / R_free - 1, 0) is divided by its maximum within each period,
  so the shape runs from 0 (free flow) to 1 (the period's worst hour) and a period's depth is
  the excess pace at its worst hour.
- Level is free-flow pace over default pace: shape 0. Every observation informs it; its
  evidence is all the kilometres.
- Depth per period, with evidence sum(km x shape^2) (kilometres at the period's worst hour
  equivalent), so a drive at 03:00 tells almost nothing about the PM depth.
- Level and depths are one penalised weighted least squares per unit (`fit`), whose
  penalties are the design's shrinkage, value = (n x observed + k x parent) / (n + k).
- An optional hour tier: a multiplicative residual per hour shrunk toward 1, evidence km[t].
"""
import numpy as np

from common import HOW, period_of

FREE_SHARE = 0.10


def shape_fit(s, d, per, n_periods, iters=30):
    """Regional shape from units' pooled observations.

    s, d: [U, 168] arrays (running and default seconds) of the region's units of one class group.
    Returns (shape [168] in [0, 1], R [168] relative profile, r_free, a [U] unit factors).
    """
    a = np.ones(s.shape[0])
    for _ in range(iters):
        R = s.sum(0) / np.maximum((d * a[:, None]).sum(0), 1e-9)
        a = s.sum(1) / np.maximum((d * R[None, :]).sum(1), 1e-9)
    seen = d.sum(0) > 0
    if not seen.all():
        # Hours no unit saw: the neighbouring hours' mean (cyclic), so that the shape is defined.
        Rs = R.copy()
        for t in np.flatnonzero(~seen):
            lo, hi = (t - 1) % HOW, (t + 1) % HOW
            Rs[t] = np.mean([R[x] for x in (lo, hi) if seen[x]] or [np.nan])
        R = Rs
    q = np.sort(R[np.isfinite(R)])
    r_free = q[: max(1, int(round(FREE_SHARE * len(q))))].mean()
    e = np.maximum(np.nan_to_num(R / r_free - 1.0), 0.0)
    shape = np.zeros(HOW)
    for p in range(n_periods):
        m = per == p
        top = e[m].max()
        if top > 0:
            shape[m] = e[m] / top
    return shape, R / r_free, r_free, a


def fit(s, d, km, shape, per, n_periods, L_par, D_par, kL, kD):
    """Level and depths of units, shrunk toward their parents, in one closed form.

    s, d, km: [..., U, 168]; L_par: [..., U]; D_par: [..., U, P]; kL, kD broadcast against
    [..., U] (pass arrays shaped [K, 1] to fit K pooling constants at once on a leading axis).
    Returns L [..., U], D [..., U, P], and the evidence n_L [..., U], n_D [..., U, P].

    Minimises, per unit, with y = s / d per hour and b_p = L x D_p,
        sum_t km_t (y_t - L - b_p(t) shape_t)^2 + kL (L - L_par)^2 + sum_p kD (b_p - D_par_p L)^2,
    a 4 x 4 linear system. Its curvature in L is n_L = sum km and in b_p is
    n_D = sum_(t in p) km shape^2, so each parameter is (n obs + k parent) / (n + k) given the
    others: the design's shrinkage, solved jointly (alternating the two closed forms converges
    too slowly when a unit's hours are few). The depth penalty is relative to the unit's own
    level, so a level that moves carries the parent's depth with it.
    """
    P = n_periods
    onehot = (per[None, :] == np.arange(P)[:, None]).astype(float)  # [P, 168]
    with np.errstate(invalid="ignore", divide="ignore"):
        y = np.where(d > 0, s / np.where(d > 0, d, 1.0), 0.0)
    X = np.concatenate([np.ones((1, HOW)), onehot * shape[None, :]], 0)  # [1+P, 168]
    A = np.einsum("...t,it,jt->...ij", km, X, X)  # [..., U, 1+P, 1+P]
    r = np.einsum("...t,it->...i", km * y, X)
    n_L, n_D = A[..., 0, 0], np.diagonal(A, axis1=-2, axis2=-1)[..., 1:]
    kL = np.asarray(kL, float)
    kD = np.asarray(kD, float)
    shp = np.broadcast_shapes(A.shape[:-2], np.shape(L_par), kL.shape, kD.shape)
    A = np.broadcast_to(A, shp + A.shape[-2:]).copy()
    r = np.broadcast_to(r, shp + r.shape[-1:]).copy()
    L_par = np.broadcast_to(L_par, shp)
    D_par = np.broadcast_to(D_par, shp + (P,))
    kL, kD = np.broadcast_to(kL, shp), np.broadcast_to(kD, shp)
    A[..., 0, 0] += kL
    r[..., 0] += kL * L_par
    for p in range(P):
        # kD (b_p - D_par_p L)^2 = kD c^T a a^T c with c = e_(1+p) - D_par_p e_0
        A[..., 1 + p, 1 + p] += kD
        A[..., 0, 1 + p] -= kD * D_par[..., p]
        A[..., 1 + p, 0] -= kD * D_par[..., p]
        A[..., 0, 0] += kD * D_par[..., p] ** 2
    # Directions with neither data nor a penalty (k = 0 and no kilometres): pin to the parent.
    for i in range(1 + P):
        empty = A[..., i, i] <= 0
        A[..., i, i] = np.where(empty, 1.0, A[..., i, i])
        par = L_par if i == 0 else D_par[..., i - 1] * L_par
        r[..., i] = np.where(empty, par, r[..., i])
        if i > 0:
            A[..., i, 0] = np.where(empty, -D_par[..., i - 1], A[..., i, 0])
            r[..., i] = np.where(empty, 0.0, r[..., i])
    a = np.linalg.solve(A, r[..., None])[..., 0]
    L = a[..., 0]
    D = a[..., 1:] / L[..., None]
    return L, D, np.broadcast_to(n_L, shp), np.broadcast_to(n_D, shp + (P,))


def shrink(n, obs, k, parent):
    """(n obs + k parent) / (n + k), and the parent where there is no evidence and k is 0."""
    tot = n + k
    with np.errstate(invalid="ignore", divide="ignore"):
        v = (n * obs + k * parent) / np.where(tot > 0, tot, 1.0)
    return np.where(tot > 0, v, parent)


def predict(L, D, shape, per, n_periods):
    """Model pace ratio [..., U, 168]."""
    onehot = (per[None, :] == np.arange(n_periods)[:, None]).astype(float)
    g = 1.0 + np.einsum("...p,pt->...t", D, onehot) * shape
    return L[..., None] * np.maximum(g, 0.2)


def hour_tier(pred, s, d, km, kh):
    """Shrunk per-hour multiplicative residual on top of `pred` (kh = inf leaves pred)."""
    with np.errstate(invalid="ignore", divide="ignore"):
        r = np.where(d > 0, s / (d * pred), 1.0)
    if np.isinf(kh):
        return pred
    return pred * (km * r + kh) / (km + kh)


def naive(s, d, fallback):
    """Per-hour cell mean where there is data, else the fallback prediction."""
    with np.errstate(invalid="ignore", divide="ignore"):
        return np.where(d > 0, s / np.where(d > 0, d, 1), fallback)


def default_periods(scheme="3", split=13):
    return period_of(np.arange(HOW), split=split, scheme=scheme)
