"""Y1 (f): holidays and anomalous days.

1. Veterans Day, 2026-11-11 (a Wednesday). Service: runs and passages against the other
   Wednesdays, by hour. Speed: its day-hour cells (>= 3 passages) predicted by hour profiles
   from every other non-holiday day: weekday, Wednesday only, Saturday, Sunday. Whichever
   scores best is what the day behaves like.
2. Anomalous days. Every date's day-hour cells predicted by the weekday (Mon..Sun) x hour mean
   from all other weeks (the holiday left out of training), and the network-wide residual
   sum(n target) / sum(n pred) - 1 per date and period (> 0: slower than usual). Dates are
   ranked by |residual|; the top ones get an hourly profile and their service count.
   Day-hour cells need >= 3 passages and >= 10 training passages, as in y1.py.

Writes days.txt. Usage: days.py
"""
import sys

import numpy as np

from common import EVAL, HOLIDAY, PERIODS, Passages, Tee, date_of, period, score
from profiles import Keys, Targets, mean, sums

sys.stdout = Tee(f"{EVAL}/days.txt")
P = Passages()
K = Keys(P)
ok = P.day != HOLIDAY
DOW = ["", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]

# --- 1. The holiday.
print("== 2026-11-11 (Veterans Day, Wednesday)")
wed = [d for d in np.unique(P.day) if (P.dow[P.day == d][0] == 3) and d != HOLIDAY and d not in (2,)]
runs = {d: len(np.unique(P.run[P.day == d])) for d in wed + [HOLIDAY]}
pas = {d: (P.day == d).sum() for d in wed + [HOLIDAY]}
print(f"runs {runs[HOLIDAY]} vs other Wednesdays median {np.median([runs[d] for d in wed]):.0f} (range {min(runs[d] for d in wed)}-{max(runs[d] for d in wed)});"
      f" passages {pas[HOLIDAY]} vs median {np.median([pas[d] for d in wed]):.0f}")
hol = P.day == HOLIDAY
by_h = np.bincount(P.hour[hol], None, 24)
oth = np.mean([np.bincount(P.hour[P.day == d], None, 24) for d in wed], axis=0)
sat = np.mean([np.bincount(P.hour[P.day == d], None, 24) for d in np.unique(P.day[P.dow == 6]) if d > 2], axis=0)
print("passages by hour, holiday / mean other Wednesday / mean Saturday:")
print("  " + " ".join(f"{h:02d}:{by_h[h] / max(oth[h], 1):.2f}/{sat[h] / max(oth[h], 1):.2f}" for h in range(5, 24)))
T = Targets(P, hol)
train = ok
s_dt, n_dt = sums(K.base, P.u, train, K.size["base"])
s_dw, n_dw = sums(K.dow, P.u, train, K.size["dow"])
idx = T.idx
base_hour = P.s[idx] * 72 + P.hour[idx]
cand = {
    "weekday profile": mean(s_dt, n_dt)[base_hour + 0 * 24],
    "Wednesday profile": mean(s_dw, n_dw)[P.s[idx] * 168 + 2 * 24 + P.hour[idx]],
    "Saturday profile": mean(s_dt, n_dt)[base_hour + 1 * 24],
    "Sunday profile": mean(s_dt, n_dt)[base_hour + 2 * 24],
}
cell = {k: T.of(v) for k, v in cand.items()}
okc = np.all([np.isfinite(v) for v in cell.values()], axis=0) & (n_dt[P.s[T.first] * 72 + P.hour[T.first]] >= 10)
per = period(T.dow, T.hour)
print(f"{okc.sum()} holiday day-hour cells scored (med / mape / bias / xrmse); bias by period after")
for k, p in cell.items():
    sc = score(p[okc], T.target[okc], T.n[okc], T.v[okc])
    pb = " ".join(f"{PERIODS[q]} {score(p[okc & (per == q)], T.target[okc & (per == q)], T.n[okc & (per == q)])[2]:+.1%}"
                  for q in range(5) if (okc & (per == q)).any())
    print(f"  {k:<20} {sc[0]:6.1%} {sc[1]:6.1%} {sc[2]:+6.1%} {sc[4]:6.1%}   {pb}")

# --- 2. Anomalous days: dow x hour profile from all other weeks.
print("\n== Network residual per date: sum(target) / sum(pred) - 1 against the weekday x hour"
      " profile of all other weeks (> 0 = slower than usual)")
days = np.unique(P.day)
res = []
hourly = {}
for wk in range(11):
    tr = ok & (P.week != wk)
    s_d, n_d = sums(K.dow, P.u, tr, K.size["dow"])
    s_b, n_b = sums(K.base, P.u, tr, K.size["base"])
    md = mean(s_d, n_d)
    T = Targets(P, P.week == wk)
    pred = T.of(md[K.dow[T.idx]])
    good = np.isfinite(pred) & (n_b[K.base[T.first]] >= 10)
    for d in np.unique(T.day):
        m = good & (T.day == d)
        r_all = (T.n[m] * T.target[m]).sum() / (T.n[m] * pred[m]).sum() - 1
        per = period(T.dow[m], T.hour[m])
        r_per = {}
        for q in range(6):
            mq = per == q
            if mq.sum() > 100:
                r_per[q] = (T.n[m][mq] * T.target[m][mq]).sum() / (T.n[m][mq] * pred[m][mq]).sum() - 1
        hr = np.full(24, np.nan)
        for h in range(24):
            mh = T.hour[m] == h
            if mh.sum() > 100:
                hr[h] = (T.n[m][mh] * T.target[m][mh]).sum() / (T.n[m][mh] * pred[m][mh]).sum() - 1
        hourly[d] = hr
        n_pass = (P.day == d).sum()
        res.append((d, r_all, r_per, m.sum(), n_pass))
dows = {d: int(P.dow[np.argmax(P.day == d)]) for d in days}
med_pass = {w: np.median([r[4] for r in res if dows[r[0]] == w and r[0] not in (2, 76)]) for w in range(1, 8)}
spread = np.std([r[1] for r in res])
print(f"sd of the daily residual over all dates: {spread:.2%}")
print(f"{'date':<12}{'dow':>4}{'resid':>8}  " + "".join(f"{p:>9}" for p in PERIODS) + f"{'cells':>9}{'service':>9}")
for d, r, rp, nc, npass in sorted(res, key=lambda x: -abs(x[1]))[:15]:
    print(f"{date_of(d):<12}{DOW[dows[d]]:>4}{r:>+8.1%}  " + "".join(f"{rp[q]:>+9.1%}" if q in rp else f"{'':>9}" for q in range(6))
          + f"{nc:>9}{npass / med_pass[dows[d]]:>9.2f}")
print("\n(service = the day's passages / the median for its weekday; 2026-09-09 and 11-22 are partial days)")
print("\nAll dates in order:")
for d, r, rp, nc, npass in sorted(res):
    print(f"  {date_of(d)} {DOW[dows[d]]} {r:+6.1%}  service {npass / med_pass[dows[d]]:.2f}")
print("\nHourly residual (%, 05-23 h) of the 8 most anomalous dates:")
for d, r, *_ in sorted(res, key=lambda x: -abs(x[1]))[:8]:
    print(f"  {date_of(d)} {DOW[dows[d]]}: " + " ".join(f"{h}:{100 * hourly[d][h]:+.0f}" for h in range(5, 24) if np.isfinite(hourly[d][h])))
