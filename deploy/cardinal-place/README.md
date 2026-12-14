# cardinal.place

`https://cardinal.place/poi/41525622` opens the card for `poi:41525622`
(the Space Needle). `https://cardinal.place/wof/101730401` opens Seattle
using its Who’s On First ID and shows the city boundary. Only the ID and
its namespace travel in the link. The
native apps use the normal place store, including the offline setting.
The Cloudflare Worker renders the address, basic details and Open Graph
preview from Airmail's `/v1/place`. Only the map needs JavaScript.

MapLibre GL JS runs in the browser. The Worker adapts Cardinal's Headway
style to the current map release. The build copies the sprites, launcher
icon and MapLibre distribution into the static assets. The map uses the
app's selected-place pin sprites. No Flutter build is required.

## Local checks

From this directory with Node 22.12+ and Wrangler 4:

```sh
npm ci --ignore-scripts
npm test
wrangler deploy --dry-run
wrangler dev
```

Wrangler runs `npm run build` before serving or bundling. Open
`http://localhost:8787/poi/41525622` and check the address, fix link, pin
and install button. Resize the browser. Check that scrolling on the map
scrolls the page. Tests use fixtures. The local preview uses public data.

## Release

- The Worker configuration assumes the cardinal.place zone is on Cloudflare.
  Deploy from this directory with `wrangler deploy`. Verify that both
  `/.well-known/assetlinks.json` and `/.well-known/apple-app-site-association`
  return 200 and JSON over HTTPS without redirects before testing on phones.
- The Android association is for the GitHub/Obtainium APK. Check the public
  certificate with `apksigner verify --print-certs` on a release APK. When
  adding Google Play, add a separate entry for `com.cardinalcarto.cardinal`
  with the Play app signing certificate from Play Console. Keep the direct
  entry. Debug certificates are intentionally excluded.
- Enable Associated Domains for the Runner App ID in Apple Developer and
  refresh its provisioning profile before signing. The association uses
  Runner's team and bundle ID.
- Test the link from a message with the app closed and with a different
  card open. Test the web fallback on a device without the app.

## Future voice links

Reserve `/voice/<opaque-id>#<key>` for a separate handler. The fragment
must stay client-side. Keep the key out of logs, requests, router state,
previews and third-party scripts. Review native link delivery for logging
before enabling that path. The app currently claims `/poi/` and `/wof/`.
