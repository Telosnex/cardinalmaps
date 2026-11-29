"""One evaluation run: every pair at one departure time, against Stadia Maps' traffic.

For each pair this records:
- `base`: our route and ETA without traffic (a valinor server on the original tiles);
- `ours`: our route and ETA with historical traffic (a server on `write-speeds`' tiles);
- `stadia_ours` and `stadia_base`: those routes re-timed by Stadia's `trace_attributes` with
  `auto_traffic` (one call when both routes are the same);
- `stadia_best`: Stadia's own `auto_traffic` route and ETA;
- local extras that cost no Stadia calls: each route's length by road class, and Stadia's
  route timed by our traffic model.

ETA error is `ours` against `stadia_ours`; route regret is `stadia_ours` against `stadia_best`.

Without --at, the run is live: Stadia departs now, and our servers get the same local minute.
With --at (local `YYYY-MM-DDTHH:MM`), both depart then, and Stadia answers from its historical
profile (the same weekday and hour gives the same answer in any week).

Stadia is called gently: one call at a time, at least --min-interval-s apart; the run stops
at the first 429 (a rate limit or an exhausted quota is a reason to stop, not to retry); server
errors are retried at most twice, with backoff; and --max-calls caps the run's requests (retries
included).

The Stadia key is read from --key-file and never printed or written out. Every Stadia request
and response is also kept, in `raw/<run>.jsonl.gz` (one line per call: pair, endpoint, request,
response), so results can be re-derived without calling again.

Usage:
    python3 -I run_eval.py --pairs pairs.csv --base http://127.0.0.1:8011 \\
        --traffic http://127.0.0.1:8012 --out-dir results [--at 2026-11-24T08:00] [--limit 5]
"""

import argparse
import concurrent.futures
import csv
import datetime
import gzip
import json
import pathlib
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import zoneinfo

STADIA = "https://api.stadiamaps.com"
TZ = zoneinfo.ZoneInfo("America/Los_Angeles")
CLASSES = ["motorway", "trunk", "primary", "secondary", "tertiary", "unclassified", "residential",
           "service_other"]


class StopRun(Exception):
    """Stadia said to stop (429), or the call budget is spent: end the whole run."""


class Clients:
    def __init__(self, base, traffic, key, min_interval_s, max_calls):
        self.base = base.rstrip("/")
        self.traffic = traffic.rstrip("/")
        self._key = key
        self.stadia_calls = 0
        self._min_interval_s = min_interval_s
        self._max_calls = max_calls
        # One Stadia call at a time, spaced out, whatever the worker count.
        self._stadia_lock = threading.Lock()
        self._last_call = 0.0
        self.stopped = None

    def _post(self, url, body, retries, counted=False):
        req = urllib.request.Request(url, json.dumps(body).encode(), {"content-type": "application/json"})
        for attempt in range(retries + 1):
            if counted:
                # Every attempt is a request to Stadia, retries included, and counts against the budget.
                if self._max_calls is not None and self.stadia_calls >= self._max_calls:
                    raise StopRun(f"call budget of {self._max_calls} spent")
                self.stadia_calls += 1
            try:
                with urllib.request.urlopen(req, timeout=90) as r:
                    return json.load(r)
            except urllib.error.HTTPError as e:
                text = self._scrub(e.read().decode(errors="replace")[:300])
                if e.code == 429:
                    raise StopRun(f"HTTP 429: {text}") from None
                if e.code >= 500 and attempt < retries:
                    time.sleep(5 * 2 ** attempt)
                    continue
                raise RuntimeError(f"HTTP {e.code}: {text}") from None
            except (urllib.error.URLError, TimeoutError) as e:
                if attempt == retries:
                    raise RuntimeError(self._scrub(str(e))) from None
                time.sleep(5 * 2 ** attempt)
        raise RuntimeError("gave up after retries")

    def _scrub(self, text):
        return text.replace(self._key, "<key>")

    def local(self, server, path, body):
        return self._post(f"{server}/{path}", body, retries=2)

    def stadia(self, path, body, log=None):
        url = f"{STADIA}/{path}?" + urllib.parse.urlencode({"api_key": self._key})
        with self._stadia_lock:
            if self.stopped:
                raise StopRun(self.stopped)
            wait = self._last_call + self._min_interval_s - time.monotonic()
            if wait > 0:
                time.sleep(wait)
            try:
                response = self._post(url, body, retries=2, counted=True)
            except StopRun as e:
                self.stopped = str(e)
                if log is not None:
                    log.append({"endpoint": path, "request": body, "error": str(e)})
                raise
            except RuntimeError as e:
                if log is not None:
                    log.append({"endpoint": path, "request": body, "error": str(e)})
                raise
            finally:
                self._last_call = time.monotonic()
        if log is not None:
            log.append({"endpoint": path, "request": body, "response": response})
        return response


def route_summary(trip):
    s = trip["summary"]
    return {"time_s": s["time"], "length_km": s["length"], "shape": trip["legs"][0]["shape"]}


def last_elapsed(trace):
    """The re-timed duration: the last edge's end node's elapsed time."""
    edges = trace.get("edges") or []
    if not edges:
        return None
    return edges[-1].get("end_node", {}).get("elapsed_time")


def class_shares(trace):
    """Kilometers by road class over a trace's edges."""
    km = {c: 0.0 for c in CLASSES}
    for e in trace.get("edges") or []:
        c = e.get("road_class")
        if c in km:
            km[c] += e.get("length", 0.0)
    return {c: round(v, 3) for c, v in km.items()}


def evaluate(clients, pair, ours_dt, stadia_dt, log, retime_base=True, best_route=True):
    locs = [{"lat": float(pair["from_lat"]), "lon": float(pair["from_lon"])},
            {"lat": float(pair["to_lat"]), "lon": float(pair["to_lon"])}]
    attrs = {"filters": {"attributes": ["edge.length", "edge.road_class", "node.elapsed_time"],
                         "action": "include"}}
    row = {k: pair[k] for k in ("pair", "band", "straight_km")}
    base = route_summary(clients.local(clients.base, "route", {"locations": locs, "costing": "auto",
                                                               "date_time": ours_dt})["trip"])
    ours = route_summary(clients.local(clients.traffic, "route", {"locations": locs, "costing": "auto",
                                                                  "date_time": ours_dt})["trip"])
    same = base["shape"] == ours["shape"]
    row.update(base_s=base["time_s"], base_km=base["length_km"], ours_s=ours["time_s"],
               ours_km=ours["length_km"], same_route=same)

    def stadia_trace(shape):
        t = clients.stadia("trace_attributes/v1", {"encoded_polyline": shape, "costing": "auto_traffic",
                                                   "shape_match": "map_snap", "date_time": stadia_dt, **attrs},
                           log)
        return last_elapsed(t), t.get("confidence_score")

    row["stadia_ours_s"], row["stadia_ours_confidence"] = stadia_trace(ours["shape"])
    if same:
        row["stadia_base_s"], row["stadia_base_confidence"] = row["stadia_ours_s"], row["stadia_ours_confidence"]
    elif retime_base:
        row["stadia_base_s"], row["stadia_base_confidence"] = stadia_trace(base["shape"])
    ours_trace = None
    if not best_route:
        ours_trace = clients.local(clients.traffic, "trace_attributes",
                                   {"encoded_polyline": ours["shape"], "costing": "auto",
                                    "shape_match": "edge_walk", "date_time": ours_dt, **attrs})
        row["ours_km_by_class"] = class_shares(ours_trace)
        return row
    best = route_summary(clients.stadia("route/v1", {"locations": locs, "costing": "auto_traffic",
                                                     "date_time": stadia_dt}, log)["trip"])
    row.update(stadia_best_s=best["time_s"], stadia_best_km=best["length_km"])

    # Local extras: road classes of each route, and Stadia's route under our model.
    def local_trace(shape, match):
        return clients.local(clients.traffic, "trace_attributes",
                             {"encoded_polyline": shape, "costing": "auto", "shape_match": match,
                              "date_time": ours_dt, **attrs})

    ours_trace = local_trace(ours["shape"], "edge_walk")
    row["ours_km_by_class"] = class_shares(ours_trace)
    row["base_km_by_class"] = row["ours_km_by_class"] if same else class_shares(local_trace(base["shape"], "edge_walk"))
    try:
        best_trace = local_trace(best["shape"], "map_snap")
        row["stadia_best_km_by_class"] = class_shares(best_trace)
        row["ours_model_on_stadia_best_s"] = last_elapsed(best_trace)
    except RuntimeError as e:
        row["stadia_best_local_error"] = str(e)
    return row


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--pairs", required=True)
    ap.add_argument("--base", required=True, help="valinor on the original tiles")
    ap.add_argument("--traffic", required=True, help="valinor on the traffic tiles")
    ap.add_argument("--out-dir", required=True)
    ap.add_argument("--key-file", default=str(pathlib.Path.home() / ".stadia-key"))
    ap.add_argument("--at", help="local depart time YYYY-MM-DDTHH:MM; live (now) without it")
    ap.add_argument("--limit", type=int, help="only the first N pairs")
    ap.add_argument("--workers", type=int, default=1,
                    help="pairs in flight; Stadia calls are serialized regardless")
    ap.add_argument("--min-interval-s", type=float, default=1.0,
                    help="the least time between Stadia calls")
    ap.add_argument("--max-calls", type=int, help="stop the run after this many Stadia calls")
    ap.add_argument("--no-base-retime", action="store_true",
                    help="don't spend a Stadia call re-timing the no-traffic route when it differs")
    ap.add_argument("--best-route-every", type=int, default=1,
                    help="ask Stadia for its own route for every Nth pair only (0: never)")
    args = ap.parse_args()

    key = pathlib.Path(args.key_file).read_text().strip()
    if args.at:
        depart = datetime.datetime.strptime(args.at, "%Y-%m-%dT%H:%M")
        mode, stadia_dt = "historical", {"type": 1, "value": args.at}
    else:
        depart = datetime.datetime.now(TZ).replace(second=0, microsecond=0, tzinfo=None)
        mode, stadia_dt = "live", {"type": 0}
    local_value = depart.strftime("%Y-%m-%dT%H:%M")
    ours_dt = {"type": 1, "value": local_value}

    with open(args.pairs, newline="") as f:
        pairs = list(csv.DictReader(f))[: args.limit]
    clients = Clients(args.base, args.traffic, key, args.min_interval_s, args.max_calls)
    out_dir = pathlib.Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    run = f"{mode}-{local_value.replace(':', '')}"
    out = out_dir / f"{run}.jsonl"
    (out_dir / "raw").mkdir(exist_ok=True)
    raw_path = out_dir / "raw" / f"{run}.jsonl.gz"
    started = time.time()
    ok = failed = 0
    logs = {p["pair"]: [] for p in pairs}
    with (out.open("w") as f, gzip.open(raw_path, "wt") as raw,
          concurrent.futures.ThreadPoolExecutor(args.workers) as pool):
        futures = {pool.submit(evaluate, clients, p, ours_dt, stadia_dt, logs[p["pair"]],
                               not args.no_base_retime,
                               args.best_route_every > 0 and i % args.best_route_every == 0): p
                   for i, p in enumerate(pairs)}
        for fut in concurrent.futures.as_completed(futures):
            p = futures[fut]
            for call in logs[p["pair"]]:
                raw.write(json.dumps({"pair": p["pair"], "depart_local": local_value, "mode": mode,
                                      **call}) + "\n")
            try:
                row = fut.result()
                ok += 1
            except StopRun as e:
                # Record why, and let the queued pairs fail fast on the same stop.
                row = {"pair": p["pair"], "band": p["band"], "error": f"stopped: {e}"}
                failed += 1
            except Exception as e:  # noqa: BLE001 - record and carry on with the other pairs
                row = {"pair": p["pair"], "band": p["band"], "error": clients._scrub(str(e))}
                failed += 1
            row.update(mode=mode, depart_local=local_value)
            f.write(json.dumps(row) + "\n")
    print(f"{out}: {ok} ok, {failed} failed, {clients.stadia_calls} Stadia calls, "
          f"{time.time() - started:.0f} s")
    if clients.stopped:
        print(f"stopped early: {clients.stopped}")
        raise SystemExit(3)


if __name__ == "__main__":
    main()
