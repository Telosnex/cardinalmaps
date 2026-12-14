import assert from "node:assert/strict";
import { test } from "node:test";
import { validateStyleMin } from "@maplibre/maplibre-gl-style-spec";
import { placeCard } from "./card.js";
import { camera, previewStyle } from "./public/map.js";
import { appLink, voiceFragment } from "./public/app-link.js";
import worker from "./worker.js";

const request = path => worker.fetch(new Request("https://cardinal.place" + path));
const result = {
  id: "poi:28349", kind: "poi", name: "A & B", center: [-122, 47],
  feature: { bbox: [-122.1, 46.99, -121.9, 47.01] },
  admins: [{ placetype: "locality", name: "Seattle" }],
  address: { housenumber: "1", street: "First Ave", unit: "5", postcode: "98101" },
  osm: {
    type: "node", id: 1,
    tags: {
      amenity: "ice_cream", "addr:state": "WA", "contact:phone": "+1 (206) 555-0100",
      website: "https://example.org/", opening_hours: "24/7", wikidata: "Q42",
    },
  },
};

test("one lookup by stable ID, with a card and a separate OSM fix link", async t => {
  const lookup = t.mock.method(globalThis, "fetch", () => Response.json({ result }));
  const response = await request("/poi/28349?unused=yes#ignored");
  assert.equal(response.status, 200);
  assert.equal(lookup.mock.callCount(), 1);
  assert.equal(String(lookup.mock.calls[0].arguments[0]),
    "https://api.cardinalmaps.co/geocoder/v1/place?id=poi%3A28349");
  const html = await response.text();
  for (const text of [
    "A &amp; B", "Ice cream", "1 First Ave, Unit 5, Seattle, WA 98101", "24/7",
    'href="tel:+12065550100"', 'href="https://example.org/"',
    'href="https://www.openstreetmap.org/node/1"', "obtainium://app/",
    "Coming soon to other app marketplaces", "[-122.1,46.99,-121.9,47.01]",
  ]) assert.ok(html.includes(text), text);
  assert.doesNotMatch(html, /wikidata|Q42|unused|ignored/i);
});

test("Seattle uses its own WOF record and city boundary", async t => {
  const geometry = { type: "MultiPolygon", coordinates: [[[
    [-122.4, 47.5], [-122.3, 47.6], [-122.4, 47.7], [-122.4, 47.5],
  ]]] };
  const city = {
    id: "wof:101730401", kind: "admin", name: "Seattle", center: [-122.33, 47.67],
    admins: [{ name: "King County" }, { name: "Washington" }],
    feature: { bbox: [-122.4, 47.5, -122.3, 47.7], geometry },
  };
  const lookup = t.mock.method(globalThis, "fetch", () => Response.json({ result: city }));
  const response = await request("/wof/101730401");
  assert.equal(response.status, 200);
  assert.equal(lookup.mock.calls[0].arguments[0].searchParams.get("id"), city.id);
  const html = await response.text();
  assert.match(html, /Seattle/);
  assert.match(html, /King County, Washington/);
  assert.doesNotMatch(html, /openstreetmap.org\/note/);
  assert.deepEqual(placeCard(city).map.boundary, geometry);
  assert.deepEqual(placeCard(city).map.bbox, city.feature.bbox);
});

test("untrusted OSM content stays text, and an unsafe URL is omitted", async t => {
  t.mock.method(globalThis, "fetch", () => Response.json({ result: {
    ...result, name: '"><script>alert(1)</script>',
    osm: { tags: { website: "javascript:alert(1)", opening_hours: "<img>" } },
  } }));
  const html = await (await request("/poi/28349")).text();
  assert.doesNotMatch(html, /<script>|<img>|javascript:/);
  assert.match(html, /&lt;script&gt;/);
  assert.match(html, /note\/new#map=19\/47.000000\/-122.000000/);
});

test("other namespaces and malformed IDs never reach Airmail or load map JS", async t => {
  const lookup = t.mock.method(globalThis, "fetch", () => assert.fail());
  for (const path of [
    "/voice/abc#key", "/poi/osm:node/1", "/poi/0", "/poi/01", "/poi/1/2",
    "/poi/18446744073709551616",
  ]) {
    const response = await request(path);
    assert.equal(response.status, 404);
    assert.doesNotMatch(await response.text(), /<script/);
  }
  assert.equal(lookup.mock.callCount(), 0);
});

test("a missing POI and a temporary outage produce different pages", async t => {
  for (const [upstream, status] of [[404, 404], [503, 502]]) {
    t.mock.method(globalThis, "fetch", () => new Response(null, { status: upstream }));
    const response = await request("/poi/123");
    assert.equal(response.status, status);
    assert.match(await response.text(), /Install Cardinal Maps/);
  }
});

test("map fits a box, handles a point and wraps across the dateline", () => {
  const { center, feature: { bbox } } = result;
  const view = camera({ center, bbox });
  assert.deepEqual(view.bounds, bbox);
  assert.equal(view.fitBoundsOptions.maxZoom, 14);
  assert.deepEqual(camera({ center, bbox: [...center, ...center] }), { center, zoom: 14 });
  assert.deepEqual(camera({ center }), { center, zoom: 14 });
  assert.deepEqual(camera({ bbox: [179, -5, -179, 5] }).bounds, [179, -5, 181, 5]);
});

test("the selected place uses the app's light pin colors", () => {
  const color = tags => placeCard({ ...result, osm: { tags } }).map.color;
  assert.equal(color({ amenity: "cafe" }), "#C2461B");
  assert.equal(color({ tourism: "attraction", leisure: "park" }), "#2E7D32");
  assert.equal(color({ tourism: "museum" }), "#7F4BB0");
  assert.equal(color({}), "#5F6368");
});

test("style validates with the current MLT archive and web assets", async t => {
  t.mock.method(globalThis, "fetch", () => Response.json({ map: "2026-11-17" }));
  const base = await (await request("/style.json")).json();
  const style = previewStyle(base, placeCard(result).map, "https://cardinal.place");
  assert.deepEqual(validateStyleMin(style), []);
  assert.equal(style.sources.openmaptiles.encoding, "mlt");
  assert.deepEqual(style.sources.openmaptiles.tiles,
    ["https://tiles.cardinalmaps.co/2026-11-17/planet/{z}/{x}/{y}.mlt"]);
  assert.equal(style.sprite, "https://cardinal.place/vendor/sprites");
  const pin = style.layers.slice(-2);
  assert.deepEqual(pin.map(layer => layer.layout["icon-image"]),
    ["selection_pin_trim", "selection_pin_body"]);
  assert.ok(pin.every(layer => layer.layout["icon-anchor"] === "bottom"));
});

test("cached production styles load both sprites from the local preview origin", async t => {
  t.mock.method(globalThis, "fetch", () => Response.json({ map: "2026-11-17" }));
  const base = await (await request("/style.json")).json();
  base.sprite = "http://cardinal.place/vendor/sprites";
  const style = previewStyle(base, placeCard(result).map, "http://127.0.0.1:8787");
  assert.equal(style.sprite, "http://127.0.0.1:8787/vendor/sprites");
  assert.deepEqual(style.sources.selection.data.geometry.coordinates, result.center);
});

test("both Android hosts associate Play and direct builds with their own certificates", async () => {
  const path = "/.well-known/assetlinks.json";
  const response = await request(path);
  assert.equal(response.status, 200);
  assert.match(response.headers.get("content-type"), /application\/json/);
  const links = await response.json();
  const alternate = await worker.fetch(new Request("https://open.cardinal.place" + path));
  assert.equal(alternate.status, 200);
  assert.deepEqual(await alternate.json(), links);
  assert.deepEqual(links.map(link => link.target.package_name),
    ["com.cardinalcarto.cardinal.direct", "com.cardinalcarto.cardinal"]);
  for (const { relation, target } of links) {
    assert.deepEqual(relation, ["delegate_permission/common.handle_all_urls"]);
    assert.equal(target.namespace, "android_app");
    for (const fingerprint of target.sha256_cert_fingerprints) {
      assert.match(fingerprint, /^([0-9A-F]{2}:){31}[0-9A-F]{2}$/);
    }
  }
  const [direct, play] = links.map(link => link.target.sha256_cert_fingerprints);
  assert.equal(direct.length, 1);
  assert.equal(play.length, 2);
  assert.equal(new Set([...direct, ...play]).size, 3);
});

test("Apple association identifies the release app", async () => {
  const apple = await request("/.well-known/apple-app-site-association");
  assert.match(apple.headers.get("Content-Type"), /application\/json/);
  const [app] = (await apple.json()).applinks.details;
  assert.deepEqual(app.appIDs, ["7P2GL6KX8U.com.cardinalcarto.cardinal"]);
  assert.deepEqual(app.components, [{ "/": "/poi/*" }, { "/": "/wof/*" }, { "/": "/voice/*" }]);
});

const origin = "https://cardinal.place";
const env = {
  VOICE_BUCKET: "test-voices", VOICE_ACCESS_KEY_ID: "test-id", VOICE_SECRET_ACCESS_KEY: "test-secret",
  VOICE_UPLOADS: { limit: async () => ({ success: true }) },
};
const upload = (bytes, headers, bindings = env) => worker.fetch(new Request(origin + "/api/voices", {
  method: "POST", body: bytes, headers: { "Content-Type": "application/octet-stream", ...headers },
}), bindings);
const envelope = (length = 512) => {
  const bytes = crypto.getRandomValues(new Uint8Array(length));
  bytes[0] = 1;
  return bytes;
};

test("the voice page needs no credentials or requests to render", async t => {
  const network = t.mock.method(globalThis, "fetch", () => assert.fail());
  const page = await request("/voice/" + "1".repeat(32) + "#private");
  assert.equal(page.status, 200);
  assert.match(page.headers.get("content-security-policy"), /connect-src 'self';/);
  assert.equal(page.headers.get("referrer-policy"), "no-referrer");
  const html = await page.text();
  assert.match(html, /Pocket TTS 18M/);
  assert.match(html, /disabled>Download and play/);
  assert.doesNotMatch(html, /private|maplibre|speech_web|voice-model/);
  assert.equal(network.mock.callCount(), 0);
});

test("signed private PUT and GET with opaque IDs and no client headers", async t => {
  let stored;
  const network = t.mock.method(globalThis, "fetch", async req => {
    assert.match(req.headers.get("authorization"), /^AWS4-HMAC-SHA256 Credential=test-id\//);
    assert.equal(req.redirect, "manual");
    assert.equal(req.headers.has("origin"), false);
    assert.equal(req.headers.has("cookie"), false);
    if (req.method === "PUT") {
      stored = new Uint8Array(await req.arrayBuffer());
      return new Response();
    }
    return new Response(stored, { headers: { "Access-Control-Allow-Origin": "*", "x-amz-id": "secret" } });
  });
  const bytes = envelope(16384);
  const created = await upload(bytes, { Cookie: "private" });
  assert.equal(created.status, 201);
  assert.deepEqual(stored, bytes);
  const { id, namedLinks } = await created.json();
  assert.equal(namedLinks, true);
  assert.match(id, /^[a-f0-9]{32}$/);
  const download = await worker.fetch(new Request(origin + "/api/voices/" + id + "?secret#key", {
    headers: { Origin: origin },
  }), env);
  assert.equal(network.mock.callCount(), 2);
  for (const call of network.mock.calls) {
    assert.equal(call.arguments[0].url, "https://t3.storage.dev/test-voices/voices/v1/" + id);
  }
  assert.equal(download.headers.get("access-control-allow-origin"), origin);
  assert.equal(download.headers.get("x-amz-id"), null);
  assert.match(download.headers.get("cache-control"), /no-store/);
  assert.deepEqual(new Uint8Array(await download.arrayBuffer()), bytes);
});

test("fail closed on size, format, origin, rate limit and missing credentials", async t => {
  const network = t.mock.method(globalThis, "fetch", () => assert.fail());
  assert.equal((await upload(envelope(16385))).status, 413);
  assert.equal((await upload(envelope(16385), { "Content-Length": "512" })).status, 413);
  assert.equal((await upload(envelope(255))).status, 400);
  assert.equal((await upload(new Uint8Array(512))).status, 400);
  assert.equal((await upload(envelope(), { "Content-Type": "text/plain" })).status, 415);
  assert.equal((await upload(envelope(), {}, {})).status, 503);
  assert.equal((await upload(envelope(), {}, {
    ...env, VOICE_UPLOADS: { limit: async () => ({ success: false }) },
  })).status, 429);
  for (const from of ["null", origin + ".example.org", "http://cardinal.place"]) {
    const headers = { Origin: from };
    assert.equal((await upload(envelope(), headers)).status, 403);
    const result = await worker.fetch(new Request(origin + "/api/voices/" + "a".repeat(32), { headers }), env);
    assert.equal(result.status, 403);
    assert.equal(result.headers.has("access-control-allow-origin"), false);
  }
  const preflight = await worker.fetch(new Request(origin + "/api/voices", {
    method: "OPTIONS", headers: { Origin: origin },
  }), env);
  assert.equal(preflight.status, 204);
  assert.equal(preflight.headers.get("access-control-allow-methods"), "POST");
  assert.equal(preflight.headers.get("access-control-allow-origin"), origin);
  assert.equal(network.mock.callCount(), 0);
});

test("never reflect storage errors or large objects", async t => {
  const get = () => worker.fetch(new Request(origin + "/api/voices/" + "a".repeat(32)), env);
  const network = t.mock.method(globalThis, "fetch", async () => new Response(envelope(16385)));
  assert.equal((await get()).status, 502);
  network.mock.mockImplementation(async () => new Response("secret", { status: 404 }));
  const missing = await get();
  assert.equal(missing.status, 404);
  assert.equal(await missing.text(), "");
});

test("preview accepts authenticated English latents only", async () => {
  const { decryptVoice } = await import("./public/voice-format.js");
  const key = crypto.getRandomValues(new Uint8Array(32));
  const fragment = Buffer.from(key).toString("base64url");
  const encrypt = async (model, frames = 2) => {
    const header = JSON.stringify({
      __metadata__: { "cardinal.speech.model": model },
      speaker_wavs: { dtype: "F32", shape: [1, 32, frames], data_offsets: [0, 256] },
    });
    const size = Math.ceil(header.length / 8) * 8;
    const plain = Buffer.alloc(8 + size + 256);
    plain.writeBigUInt64LE(BigInt(size));
    plain.write(header.padEnd(size), 8);
    const iv = crypto.getRandomValues(new Uint8Array(12));
    const cipher = await crypto.subtle.encrypt({
      name: "AES-GCM", iv, additionalData: new TextEncoder().encode("cardinal.place/voice/v1"),
    }, await crypto.subtle.importKey("raw", key, "AES-GCM", false, ["encrypt"]), plain);
    return Buffer.concat([Buffer.of(1), iv, Buffer.from(cipher)]);
  };
  for (const model of ["english_18m_2026-10", "english_2026-10"]) {
    const encrypted = await encrypt(model);
    assert.equal((await decryptVoice(encrypted, fragment)).length, 64);
    encrypted[20] ^= 1;
    await assert.rejects(decryptVoice(encrypted, fragment));
  }
  await assert.rejects(decryptVoice(await encrypt("other"), fragment));
  await assert.rejects(decryptVoice(await encrypt("english_2026-10", 99999), fragment));
});

test("the voice headline has a plain-text name slot and a generic fallback", async () => {
  const key = "A".repeat(43);
  const name = encodeURIComponent("Zoë O’Neill-Sánchez 2");
  const hash = "#" + key + "&name=" + name;
  assert.deepEqual(voiceFragment(hash), { key, name: "Zoë O’Neill-Sánchez 2" });
  assert.deepEqual(voiceFragment("#" + key), { key, name: "" });
  for (const name of ["<img src=x onerror=alert(1)>", "Official Cardinal Maps", "UPDATE REQUIRED",
    "Pay at example.org", "Alex\u202eSupport", "Alex\u200b", "Alex\nInstall now",
    "Alex#Intent;package=other;end", "Alex 👑", "a".repeat(41), "%FF"]) {
    assert.deepEqual(voiceFragment("#" + key + "&name=" + encodeURIComponent(name)), { key, name: "" });
  }
  for (const name of ["O'Brien", "Zoë", "李明", "أحمد", "My voice 2"]) {
    assert.equal(voiceFragment("#" + key + "&name=" + encodeURIComponent(name)).name, name);
  }
  const html = await (await request("/voice/" + "1".repeat(32) + hash)).text();
  assert.ok(!html.includes(key) && !html.includes(name));
  assert.ok(html.includes('<h1>Ride with <bdi id="voice-name">a friend</bdi></h1>'));
  assert.doesNotMatch(html, /Shared as/);
  assert.match(html, /<title>Ride with a friend · Cardinal Maps<\/title>/);
  assert.match(html, /Open in app/);
  assert.match(html, /id="play"[^]*<a id="install-voice" hidden>Install voice<\/a>/);
  assert.match(html, /Cardinal Maps Premium/);
});

test("Android uses the associated host and only targets known packages on explicit handoff", () => {
  const path = "/voice/" + "1".repeat(32);
  const hash = "#" + "A".repeat(43) + "&name=Mary%20Jane";
  const url = new URL(origin + path + "?ignored=1" + hash);
  assert.equal(appLink(url, true), "https://open.cardinal.place" + path + hash);
  for (const [build, suffix] of [["play", ""], ["direct", ".direct"], ["test", ".test.direct"]]) {
    const intent = appLink(new URL(origin + path + "?app=" + build + hash), true);
    const [uri, extra] = intent.split("#Intent;");
    assert.equal(uri, "intent://cardinal.place" + path + hash);
    assert.ok(extra.startsWith("scheme=https;package=com.cardinalcarto.cardinal" + suffix + ";"));
    const fallback = extra.match(/S\.browser_fallback_url=([^;]+);end$/)[1];
    const query = build === "test" ? "?app=test&open=1" : "?open=1";
    assert.equal(decodeURIComponent(fallback), origin + path + query + hash);
  }
  assert.equal(appLink(new URL(origin + path + "?app=other" + hash), true),
    "https://open.cardinal.place" + path + hash);
  assert.equal(appLink(new URL(origin + path), true), null);
  assert.equal(appLink(new URL(origin + "/settings"), true), null);
  for (const place of ["/wof/101730401", "/poi/41525622"]) {
    assert.equal(appLink(new URL(origin + place + "#ignored"), true), "https://open.cardinal.place" + place);
  }
  const injected = appLink(new URL(origin + path + hash + "#Intent;package=other;end"), true, "play");
  assert.equal(injected.split("#Intent;").length, 2);
  assert.doesNotMatch(injected, /other|Mary/);
});

test("the associated host keeps the private fragment client-side and has a fixed fallback", async () => {
  const path = "/voice/" + "1".repeat(32);
  const hash = "#" + "A".repeat(43) + "&name=Alex";
  const app = "https://open.cardinal.place";
  assert.equal(appLink(new URL(origin + path + hash), false), app + path + hash);
  const get = path => worker.fetch(new Request(app + path));
  const result = await get(path + "?ignored=1" + hash);
  assert.equal(result.status, 302);
  assert.equal(result.headers.get("location"), origin + path + "?open=1");
  assert.equal((await get("/api/voices")).status, 404);
  const aasa = "/.well-known/apple-app-site-association";
  assert.deepEqual(await (await get(aasa)).json(), await (await request(aasa)).json());
});
