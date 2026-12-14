import { escape, placeCard } from "./card.js";
import { modelFile, voices } from "./voices.js";
import { mapStyle } from "./style.js";

const packageName = "com.cardinalcarto.cardinal.direct";
const source = "https://github.com/cardinalcarto/cardinalmaps";
const obtainium = "https://apps.obtainium.imranr.dev/redirect?r=obtainium://app/" +
  encodeURIComponent(JSON.stringify({
    id: packageName, url: source, author: "cardinalcarto", name: "Cardinal Maps",
  }));

// The public certificate of the GitHub release APK. Play signs separately.
const android = [{
  relation: ["delegate_permission/common.handle_all_urls"],
  target: {
    namespace: "android_app",
    package_name: packageName,
    sha256_cert_fingerprints: [
      "43:59:44:DA:ED:1E:4F:2B:06:09:2D:F9:39:C0:6A:EF:D4:03:01:DF:B5:43:02:A4:EC:80:E4:14:06:72:F5:60",
    ],
  },
}];
const apple = {
  applinks: {
    details: [{
      appIDs: ["7P2GL6KX8U.com.cardinalcarto.cardinal"],
      components: [{ "/": "/poi/*" }, { "/": "/wof/*" }, { "/": "/voice/*" }],
    }],
  },
};

function page(status, { title, description, subtitle, map, details, voice }) {
  return new Response(`<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>${escape(title)} · Cardinal Maps</title>
  <meta property="og:title" content="${escape(title)}">
  <meta property="og:description" content="${escape(description)}">
  <meta property="og:site_name" content="Cardinal Maps">
  <meta property="og:image" content="https://cardinal.place/vendor/icon.png">
  <link rel="icon" type="image/png" href="/vendor/icon.png">
  ${map ? `<link rel="stylesheet" href="/vendor/maplibre-gl.css">
  <script defer src="/vendor/maplibre-gl-csp.js"></script>
  <script type="module" src="/map.js"></script>` : ""}
  ${voice ? '<script type="module" src="/voice.js"></script>' : ""}
  <link rel="stylesheet" href="/page.css">
</head>
<body>
  <main>
    <header><img src="/vendor/icon.png" alt="" width="40" height="40">Cardinal Maps</header>
    <h1 dir="auto">${escape(title)}</h1>
    ${subtitle ? `<p class="kind" dir="auto">${escape(subtitle)}</p>` : ""}
    <p dir="auto">${escape(description)}</p>
    ${map ? `<div id="map" aria-label="Map of ${escape(title)}" data-place="${escape(JSON.stringify(map))}"></div>` : ""}
    ${voice ? `<div class="preview">
      <blockquote></blockquote>
      <p id="status" role="status">Playing this sample downloads the Pocket TTS 18M model and player (about 42 MB). The voice is decrypted and played on this device.</p>
      <button id="play" disabled>Download and play</button>
    </div>` : ""}
    <section>
      ${details ? `<div>${details}</div>` : ""}
      <footer>
        <a class="install" href="${obtainium}">Install Cardinal Maps via Obtainium</a>
        <p>Coming soon to other app marketplaces</p>
      </footer>
    </section>
    <a class="source" href="${source}">Source code</a>
  </main>
</body>
</html>`, {
    status,
    headers: {
      "Content-Type": "text/html; charset=utf-8",
      "Referrer-Policy": "no-referrer",
      "X-Robots-Tag": "noindex",
      "Content-Security-Policy": voice
        ? "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'"
        : "default-src 'self'; connect-src 'self' https://tiles.cardinalmaps.co; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; base-uri 'none'; frame-ancestors 'none'",
    },
  });
}

const missing = () => page(404, { title: "Place not found", description: "This place may no longer be on the map." });

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    if (url.pathname === "/api/voices" || url.pathname.startsWith("/api/voices/")) {
      return voices(request, env, url.pathname);
    }
    if (request.method !== "GET" && request.method !== "HEAD") {
      return new Response(null, { status: 405, headers: { Allow: "GET, HEAD" } });
    }
    switch (url.pathname) {
      case "/.well-known/assetlinks.json":
        return Response.json(android);
      case "/.well-known/apple-app-site-association":
        return Response.json(apple);
      case "/voice-model/model.gguf":
      case "/voice-model/tokenizer.json":
        return modelFile(url.pathname.split("/").pop());
      case "/style.json":
        try {
          const response = await fetch("https://public.cardinalmaps.co/releases/latest.json");
          if (!response.ok) throw new Error("Release unavailable");
          const { map: release } = await response.json();
          return Response.json(mapStyle(release), {
            headers: { "Cache-Control": "public, max-age=300" },
          });
        } catch {
          return new Response(null, { status: 502 });
        }
      case "/":
        return page(200, { title: "Explore with Cardinal Maps", description: "Open a shared place link to see it on the map." });
    }

    if (/^\/voice\/[a-f0-9]{32}$/.test(url.pathname)) {
      return page(200, {
        title: "Shared navigation voice",
        description: "Preview this voice here, or open the link in Cardinal Maps to install it.",
        voice: true,
      });
    }

    // Never forward the incoming URL, headers or query.
    const match = /^\/(poi|wof)\/([1-9]\d{0,19})$/.exec(url.pathname);
    if (!match || BigInt(match[2]) > 0xffffffffffffffffn) return missing();
    const id = `${match[1]}:${match[2]}`;
    const endpoint = new URL("https://api.cardinalmaps.co/geocoder/v1/place");
    endpoint.searchParams.set("id", id);
    try {
      const response = await fetch(endpoint, { signal: AbortSignal.timeout(10000) });
      if (response.status === 404) return missing();
      if (!response.ok) throw new Error("Lookup failed");
      const { result } = await response.json();
      if (result.id !== id) return missing();
      return page(200, placeCard(result));
    } catch {
      return page(502, { title: "Couldn’t load this place", description: "Please try again in a moment." });
    }
  },
};
