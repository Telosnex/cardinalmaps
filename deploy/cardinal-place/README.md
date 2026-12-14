# cardinal.place

`https://cardinal.place/poi/41525622` opens the card for `poi:41525622`
(the Space Needle). `https://cardinal.place/wof/101730401` opens Seattle
using its Who’s On First ID and shows the city boundary. Only the ID and
its namespace travel in the link. The
native apps use the normal place store, including the offline setting.
The Cloudflare Worker renders the address, basic details and Open Graph
metadata from Airmail's `/v1/place`. Only the interactive map needs JavaScript.

## Address sharing

`https://cardinal.place/address/<payload>` carries the formatted address
and its pin. The payload is unpadded base64url of UTF-8 JSON, for example
`{"address":"1530 Post Alley, Seattle, WA 98101","lat":47.6095,"lon":-122.3414}`.
The app and Worker accept up to 1536 encoded characters, a nonblank address
of up to 320 UTF-16 code units without control characters or line breaks,
and coordinates in degrees. Both open the supplied pin without a lookup.
The app stores each address and pin under a local digest, so units in the
same building can be saved separately.

Anyone with the link can read or change the address and coordinates.
The path reaches the Worker and can appear in logs and link previews.
The app includes the unit when present and omits saved names and notes.

## Map preview

MapLibre GL JS runs in the browser. The Worker adapts Cardinal's Headway
style to the current map release. The build copies the sprites, launcher
icon and MapLibre distribution into the static assets. The map uses the
app's selected-place pin sprites. No Flutter build is required.

## Social previews

The initial HTML includes Open Graph and X large-image card tags. A crawler
can fetch `/preview/poi/41525622.png`, `/preview/wof/101730401.png` or
`/preview/address/<payload>.png` without loading MapLibre or running scripts.
The page and image share the same place lookup and address validation.
Query parameters and fragments stay out of preview URLs. Voice links keep
the generic icon and text.

The Worker decodes the same release of Cardinal's MLT tiles as the browser.
It draws a simplified map, selected pin or area boundary, name, address or
parent areas, and launcher icon. Resvg renders the 1200 × 630 PNG in
WebAssembly. The map fills the left half and the larger text and logo sit
on the right. A square center crop keeps the pin but can cut off text.
Long captions wrap and truncate in the image. The HTML and image alt text
retain the full label, including scripts outside the bundled Noto Sans font.

The Worker caches completed POI and area images for one day. A tile outage
leaves the caption and selection on a plain background without caching it.
Shared address images bypass the Worker cache and use `private, no-store`.
The recipient's service may still fetch and retain a preview, including
the unit number and coordinates. Avoid pasting private links into debuggers.

## Local checks

Use Node 22.12+, Wrangler 4, and the Rust toolchain for the workspace.
The browser preview uses the same `speech` crate as the app. Run these
commands from this directory.

```sh
rustup target add wasm32-unknown-unknown
npm ci --ignore-scripts
npm test
wrangler deploy --dry-run
wrangler dev
```

Wrangler runs `npm run build` before serving or bundling. The build uses
the `wasm-bindgen` version pinned in `crates/speech_web/Cargo.toml`.
If a matching CLI is unavailable, Cargo installs it under the Rust target
directory and subsequent builds reuse it. Set `WASM_BINDGEN` to supply
your own matching executable.

Open
`http://localhost:8787/poi/41525622` and check the address, fix link, pin
and install button. Resize the browser. Check that scrolling on the map
scrolls the page. Open the two example PNG paths above, check the pin and
boundary, and check a square center crop. Tests use fixtures. The local
preview uses public data.

## Release

- Keep the `ASSETS` binding for the preview font and logo. Check the Worker
  CPU budget for uncached image requests. Measure a dense city and a large
  area after deployment. Check a public POI and area link in Messages,
  WhatsApp, Slack, Discord, Facebook, LinkedIn and X. Look for the correct
  image, readable crop and a working tap through to the original link.

- Deploy the Worker from this directory with `wrangler deploy` before
  releasing the Android builds. On both `cardinal.place` and
  `open.cardinal.place`, verify that
  `/.well-known/assetlinks.json` and `/.well-known/apple-app-site-association`
  return 200 and JSON over HTTPS without redirects before testing on phones.
- Android has separate associations for the GitHub/Obtainium APK
  (`com.cardinalcarto.cardinal.direct`) and Google Play
  (`com.cardinalcarto.cardinal`). Keep the signing certificates separate.
  Check the direct APK with `apksigner verify --print-certs`. For Play,
  use the SHA-256 fingerprints under **App signing key certificate** in
  Play Console. Include all active signing keys, including any separate
  classical key for Android 16 and earlier. Exclude upload and debug keys.
- Check each production install with `adb shell pm get-app-links --user 0 PACKAGE`.
  Expect both hosts to be verified. Test each package separately because
  Android chooses one default handler per domain.
- Enable Associated Domains for the Runner App ID in Apple Developer and
  refresh its provisioning profile before signing. The association uses
  Runner's team and bundle ID. Both hosts serve the same association file.
  Safari follows the second associated hostname to open a link from the
  web page. If the app doesn't open, the Worker redirects to the original
  page without receiving the fragment.
- Test the link from a message with the app closed and with a different
  card open. Test the web fallback on a device without the app.
- **Open in app** and **Install voice** use `open.cardinal.place` so the
  OS can choose the installed app. If Android returns to the web preview,
  select Google Play or Obtainium/GitHub to target that package directly.
  For testing in the Android browser, add `?app=play`, `?app=direct` or
  `?app=test` before the `#` (or after the ID for a place). The last
  option targets `.test.direct`. Leave public links free of these parameters.

## Voice sharing

The app creates a fresh AES-256-GCM key for each share. A link looks like
`https://cardinal.place/voice/<32 lowercase hex digits>#<base64url key>&name=Alex`.
The app adds the label only when the upload response includes `namedLinks: true`,
so sharing continues to work with the previous Worker during rollout.
Older links with just the key still work. The optional percent-encoded
label and 32-byte key stay in the fragment. The unverified name is a
suggestion for installation. Changing it does not affect decryption.
Both clients drop labels that resemble instructions, contain control
characters or fall outside the short name format. The browser inserts the
label as plain text in the “Ride with …” heading. The browser tab title,
Open Graph metadata and action text stay generic.

Anyone who receives the full link
can obtain a copy. Treat it as private, including in logs and test reports.
Deleting the original from the phone does not revoke links.

`POST /api/voices` takes an octet stream and returns a new random ID.
`GET /api/voices/<id>` returns the encrypted envelope. Version 1 is a single
byte 0x01, 12-byte nonce, ciphertext and a 16-byte tag, with UTF-8
`cardinal.place/voice/v1` as additional authenticated data. Both directions
are capped at 16 KiB including framing. The service cannot inspect plaintext.
Both clients check the English speaker tensor before passing it to speech.
The app uploads neither a recording nor a display name.

Keep the Tigris bucket private. Scope the Worker key to reading and writing
objects under `voices/v1/`. Configure these Worker secrets via interactive
input or a secret store, never in source or the app.

```sh
wrangler secret put VOICE_BUCKET
wrangler secret put VOICE_ACCESS_KEY_ID
wrangler secret put VOICE_SECRET_ACCESS_KEY
```

Browser requests with an Origin must come from `https://cardinal.place`.
Native requests without Origin are allowed. CORS does not authenticate a
client. Anonymous uploads are rate limited by IP at the edge. Monitor costs
and abuse. No automatic expiry or revocation is implemented here.

The page waits for Download and play before fetching the voice, WASM or
pinned public English 18M weights. Update the release in `voices.js` and
both SHA-256 digests in `public/voice-worker.js` together. The build reads
the app's 100 sample directions. To check playback with a test link, verify
that a second sample uses a different direction without another download.
Test installation with speech missing, standard and enhanced, and offline
mode. Local Wrangler has no production bindings. Use a separate test bucket
and ignored `.dev.vars` for local storage checks.
