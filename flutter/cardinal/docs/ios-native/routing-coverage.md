# iOS routing coverage

In [App Store Connect](https://appstoreconnect.apple.com/apps), select Cardinal → the iOS version → **Routing App Coverage File** → **Choose File**. Upload [routing-coverage.geojson](routing-coverage.geojson) and verify that it finishes processing. Apple [requires this file before review](https://developer.apple.com/documentation/appstoreconnectapi/routing-app-coverages). Keep it out of the app bundle.

The 20 outlines enclose all 1,596 populated 4° cells in the [December 5, 2026 routing release](https://public.cardinalmaps.co/releases/routing/2026-12-05/release.json). They approximate road routing regions. Some cells include open water, and transit availability varies. Storefront availability is configured separately.

To recheck against another release, save its routing `release.json` and run this from `flutter/cardinal`. Only the metadata is needed.

```sh
uv run tool/check_routing_coverage.py /path/to/release.json
```

For a [Maps handoff check](https://developer.apple.com/library/archive/documentation/UserExperience/Conceptual/LocationAwarenessPG/ProvidingDirections/ProvidingDirections.html), select the file under **Edit Scheme → Run → Options → Routing App Coverage File** where available. Install on a device or simulator. In Maps, request directions from San Francisco City Hall to the Ferry Building. Choose Cardinal and verify both endpoints and the travel mode with Cardinal closed and already running. If Maps omits Cardinal, check Console for GeoJSON errors.
