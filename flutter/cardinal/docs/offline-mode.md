# Offline mode: states and what each surface does

Status: built on `online-routing` (2026-11-28). One setting, `offlineMode`
(`lib/offline/offline_mode.dart`), off by default, replaces search's Offline/Online
choice (`search.online`). It's on the Offline tab, where that choice was, and mirrored
as a row on the Settings page, in a General section of its own above Subscription.

While it's on, the app makes no network request the user didn't start: no online
search, no relay routes, no satellite, no GTFS-RT, and no map tiles beyond the
downloaded regions and what the tile cache already holds. Downloads the user starts
still run (planning and fetching a region, its Who's On First areas), and so do
RevenueCat's checks.

## The setting

| Key | Stored | Reads as |
| --- | --- | --- |
| `offlineMode` | `true` / `false` once set (by the switch, or by the migration) | `false` until then |
| `search.online` (old) | never written again | read once, by the migration |
| `search.onlineFallback` (old) | never written again | not read: the remembered Always/Never is dropped |

Migration (`migrateOfflineMode`, run once at start, before anything asks the mode):

| `offlineMode` stored | `search.online` stored | Then |
| --- | --- | --- |
| yes | any | nothing |
| no | `false` | `offlineMode` = `true` |
| no | `true` | `offlineMode` = `false` |
| no | no row (never touched, or a fresh install) | nothing: reads as `false` |

`search.online`'s default was `false`, but a default is never stored: the settings
table has a row only for a setting that was set, and the Offline tab's control was the
only writer. So "stored `false`" (someone chose Offline after choosing Online) is told
apart from "never chose" (no row), and only the first gets offline mode on.

Until the first read of the setting (milliseconds after launch) the mode is unknown;
everything that would go online waits for it, and search stays on the device.

Toggling takes effect for the next request: each one asks the mode when it starts. A
request already under way finishes. The map stops (or resumes) fetching tiles at once;
tiles already being fetched finish.

## States

Axes: offline mode on/off; `premium` active, inactive (or still loading), or
unavailable (no store in this build); the relay configured (`CARDINAL_PREMIUM_RELAY_URL`)
or not; the network up or down.

### Offline mode on

Every combination of premium, relay and network is the same:

| Surface | Does |
| --- | --- |
| Search | On the device only. When it finds nothing, the results say "Nothing offline. Try online?" with Search online, which searches that text online once (and, with the network down, fails as an online search does today: "Search failed: …"). The next text goes to the device again. |
| Place details | From the device. |
| Routing | The local router only, for every mode. No "Without traffic" note: there's nothing it's without that the user didn't choose. Outside the downloaded regions: the existing "outside the offline area" message. |
| Map tiles | Downloaded MBTiles, then tiles the HTTP tile cache already holds, never revalidated. Nothing is fetched, so a place in neither is blank exactly as an unreachable tile server leaves it today (the coarser tile stretched over it, or the background), with no error logged per tile. The TileJSON is read from the cache. |
| Transit | Timetables only. No GTFS-RT fetch; messages already received are used until they expire, as when a fetch fails. |
| Satellite | Its gate (`unlockPremium(context, PremiumFeature.satellite)`) answers false without opening the paywall. |

### Offline mode off

Search, tiles, transit and satellite don't depend on the relay:

| Surface | Network up | Network down |
| --- | --- | --- |
| Search | Online geocoder; the try-online row never appears | Online geocoder fails: "Search failed: …" (no automatic switch to the device) |
| Place details | Online geocoder (the device for `local:` IDs) | fails; the page says it's missing, as today |
| Map tiles | As before: downloaded tiles first, then the tile server, cached and revalidated | As before: downloaded and cached tiles; the rest retried with backoff |
| Transit | GTFS-RT fetched for plans and Nearby | Fetch fails quietly; timetables only |
| Satellite | Gate as `docs/premium.md`: active allows, else the paywall | same (the layer itself isn't built) |

Routing, offline mode off:

| Premium | Relay | Network | New driving route | Driving reroute | Walking, cycling |
| --- | --- | --- | --- | --- | --- |
| active | configured | up | The relay's traffic-aware routes | The relay's | local |
| active | configured | down, or the relay fails | Local routes with "Without traffic" in each row's caption (after Fastest/slower and Shortest, before Ferry, No freeways and Tolls; the caption line's height is fixed, so nothing reflows), if the downloaded regions cover the trip; else the existing outside-area or no-area message | Local, silently | local |
| active | configured | relay answers "no route" (`NoRoute`, `NoSegment`, `DistanceExceeded`) | "No route found": a real answer, no fallback | Navigation's existing reroute failure | local |
| active | not configured | any | local, no note | local | local |
| inactive or loading | any | any | local, no note | local | local |
| unavailable | any | any | local, no note | local | local |

Every request to the relay is `POST <relay>/route` with Ferrostar's Valhalla body
(the local router's options: 3 alternates when planning, none when rerouting; the
device's language; the app's units), `User-Agent: Cardinal/<version>`, and no
`Origin`, `Referer` or `Sec-*` header.

"The relay fails" is: no connection, a timeout (10 s for a new route, 5 s for a
reroute), any 5xx, 429, any refusal of the relay's own (`{"error", "message"}`, such
as 400 `option` or 403 `user_agent`), a body that isn't JSON, and any answer from the
upstream router that Ferrostar reads as a failure rather than as no route. An abort is
none of these: it ends the request, and nothing falls back.

Transit routing never goes to the relay, in any state.
