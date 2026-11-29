# Offline mode: states and what each surface does

Status: built on `online-routing` (2026-11-28). One setting, `offlineMode`
(`lib/offline/offline_mode.dart`), off by default, replaces search's Offline/Online
choice (`search.online`). It's on the Offline tab, where that choice was, and mirrored
as a row on the Settings page, in a General section of its own above Subscription.

While it's on, the app makes no network request the user didn't start: no online
search, no satellite, no GTFS-RT, and no map tiles beyond the downloaded regions and
what the tile cache already holds. Downloads the user starts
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
unavailable (no store in this build); the network up or down.

Routing is always on the device for now, in every state: the local router for every
mode, and outside the downloaded regions the existing "outside the offline area"
message. In-house online routing (hosted Valinor) will come later, and will respect
offline mode.

### Offline mode on

Every combination of premium and network is the same:

| Surface | Does |
| --- | --- |
| Search | On the device only. When it finds nothing, the results say "Nothing offline. Try online?" with Search online, which searches that text online once (and, with the network down, fails as an online search does today: "Search failed: …"). The next text goes to the device again. |
| Place details | From the device. |
| Map tiles | Downloaded MBTiles, then tiles the HTTP tile cache already holds, never revalidated. Nothing is fetched, so a place in neither is blank exactly as an unreachable tile server leaves it today (the coarser tile stretched over it, or the background), with no error logged per tile. The TileJSON is read from the cache. |
| Transit | Timetables only. No GTFS-RT fetch; messages already received are used until they expire, as when a fetch fails. |
| Satellite | Its gate (`unlockPremium(context, PremiumFeature.satellite)`) answers false without opening the paywall. |

### Offline mode off

| Surface | Network up | Network down |
| --- | --- | --- |
| Search | Online geocoder; the try-online row never appears | Online geocoder fails: "Search failed: …" (no automatic switch to the device) |
| Place details | Online geocoder (the device for `local:` IDs) | fails; the page says it's missing, as today |
| Map tiles | As before: downloaded tiles first, then the tile server, cached and revalidated | As before: downloaded and cached tiles; the rest retried with backoff |
| Transit | GTFS-RT fetched for plans and Nearby | Fetch fails quietly; timetables only |
| Satellite | Gate as `docs/premium.md`: active allows, else the paywall | same (the layer itself isn't built) |
