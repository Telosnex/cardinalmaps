"""Free against fixed bus-stop terms: how the separated fit's coefficients move, by road class at
weekday 03:00, 08:00, and 17:00 and by period (passage-row-weighted mean of the hourly rows; weekday
slots as eval/bus, weekend = Saturday and Sunday), and what the time factor does to a prior's running
speed (default speed / time factor, so speed change = free / fixed - 1).

Usage: compare_fits.py <free.csv> <fixed.csv> [<label>]
"""
import csv
import sys
from collections import defaultdict

free_p, fixed_p = sys.argv[1:3]
label = sys.argv[3] if len(sys.argv) > 3 else ""
COLS = ["time_factor", "sig_minor_s", "sig_major_s", "stopsign_s", "bus_stop_s_per_km"]


def read(p):
    return {(r["road_class"], r["day_type"], r["hour"]): r for r in csv.DictReader(open(p))}


A, B = read(free_p), read(fixed_p)
assert A.keys() == B.keys(), "the two fits have different groups"
SLOTS = [("night", lambda d, h: d == "weekday" and (h < 6 or h >= 22)), ("am_peak", lambda d, h: d == "weekday" and 6 <= h < 10),
         ("midday", lambda d, h: d == "weekday" and 10 <= h < 15), ("pm_peak", lambda d, h: d == "weekday" and 15 <= h < 19),
         ("evening", lambda d, h: d == "weekday" and 19 <= h < 22), ("weekend", lambda d, h: d in ("saturday", "sunday"))]
classes = sorted({k[0] for k in A})
print(f"== {label}: free -> fixed (time factor; signal minor / major, stop sign s; bus stop s/km); prior running speed change")
print(f"{'class':<13} {'when':<9} {'n':>6}  {'time_factor':>15}  {'speed':>7}  {'sig_minor':>13}  {'sig_major':>13}  {'stopsign':>13}  {'stop_s/km':>13}")


def row(cl, when, ks):
    if not ks:
        return
    n = sum(int(A[k]["n"]) for k in ks)
    m = lambda T, c: sum(int(T[k]["n"]) * float(T[k][c]) for k in ks) / n
    tf0, tf1 = m(A, "time_factor"), m(B, "time_factor")
    cells = [f"{m(A, c):6.2f}->{m(B, c):6.2f}" for c in COLS[1:]]
    print(f"{cl:<13} {when:<9} {n:>6}  {tf0:6.3f}->{tf1:6.3f}  {100 * (tf0 / tf1 - 1):+6.1f}%  " + "  ".join(cells))


for cl in classes:
    for h in (3, 8, 17):
        row(cl, f"wd {h:02d}", [k for k in A if k == (cl, "weekday", str(h))])
    for name, f in SLOTS:
        row(cl, name, [k for k in A if k[0] == cl and k[2] != "all" and f(k[1], int(k[2]))])
    row(cl, "all", [k for k in A if k == (cl, "all", "all")])
