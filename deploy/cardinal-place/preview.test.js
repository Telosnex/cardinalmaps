import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { encodeTile } from "@maplibre/mlt";
import { initWasm, Resvg } from "@resvg/resvg-wasm";
import { viewport } from "./preview-map.js";
import { captionLines } from "./preview.js";
import worker from "./worker.js";

await initWasm(readFileSync(new URL(import.meta.resolve("@resvg/resvg-wasm/index_bg.wasm"))));
const font = readFileSync("../../flutter/cardinal/assets/map/fonts/NotoSans[wght].ttf");
const icon = readFileSync("../../flutter/cardinal/assets/icon/icon.png");
const origin = "https://cardinal.place";
const env = { ASSETS: { fetch(url) {
  if (url === origin + "/vendor/icon.png") return new Response(icon);
  if (url === origin + "/vendor/NotoSans.ttf") return new Response(font);
  assert.fail(url);
} } };
const request = (path, method = "GET") =>
  worker.fetch(new Request(origin + path, { method }), env, { waitUntil() {} });

const poi = {
  id: "poi:42", country_code: "US", kind: "poi", name: 'A & "B"', center: [-122, 47],
  address: { housenumber: "100", street: "Main St" },
  admins: [{ name: "Seattle", placetype: "locality" }],
};
const city = {
  id: "wof:1", kind: "admin", name: "Seattle", center: [-122, 47],
  admins: [{ name: "King County" }, { name: "Washington" }],
  feature: {
    bbox: [-123, 46, -121, 48],
    geometry: { type: "MultiPolygon", coordinates: [[[[-123, 46], [-121, 46], [-122, 48], [-123, 46]]]] },
  },
};
const pin = "/pin/47.620500,-122.349300";
const address = "/address/" + Buffer.from(JSON.stringify({
  address: 'A <B> & "C", Zürich', lat: 47, lon: -122,
})).toString("base64url");

const water = encodeTile([{ name: "water", features: [{
  geometry: { type: "Polygon", coordinates: [[[0, 0], [4096, 0], [4096, 4096], [0, 4096]]] },
}] }]);

function fixtures(t, { offline = false } = {}) {
  return t.mock.method(globalThis, "fetch", async url => {
    if (String(url).startsWith("https://api.cardinalmaps.co/geocoder/v1/search?")) {
      return Response.json({ results: [poi] });
    }
    if (String(url) === "https://api.cardinalmaps.co/geocoder/v1/place?id=poi%3A42") return Response.json({ result: poi });
    if (String(url) === "https://api.cardinalmaps.co/geocoder/v1/place?id=wof%3A1") return Response.json({ result: city });
    if (url === "https://public.cardinalmaps.co/releases/latest.json") return Response.json({ map: "2026-11-17" });
    assert.match(url, /^https:\/\/tiles\.cardinalmaps\.co\/2026-11-17\/planet\/\d+\/\d+\/\d+\.mlt$/);
    return offline ? new Response(null, { status: 503 }) : new Response(water);
  });
}

test("metadata is in the initial HTML and uses only the validated canonical path", async t => {
  const network = fixtures(t);
  for (const [path, title, description] of [
    ["/poi/42", "A &amp; &quot;B&quot;", "100 Main St, Seattle"],
    ["/wof/1", "Seattle", "King County, Washington"],
    [pin, "Dropped pin", "47.620500, -122.349300"],
    ["/address/" + Buffer.from(JSON.stringify({
      address: "100 Main St, Seattle", lat: 47, lon: -122,
    })).toString("base64url"), "100 Main St, Seattle", "Shared address · 47.000000, -122.000000"],
  ]) {
    const html = await (await request(path + "?open=1#private")).text();
    const head = html.split("</head>")[0];
    for (const [name, value] of Object.entries({
      "og:url": origin + path, "og:type": "website", "og:title": title, "og:description": description,
      "og:image": origin + "/preview" + path + ".png", "og:image:type": "image/png",
      "og:image:width": 1200, "og:image:height": 630, "og:image:alt": `Map of ${title} · ${description}`,
      "twitter:card": "summary_large_image", "twitter:title": title, "twitter:description": description,
      "twitter:image": origin + "/preview" + path + ".png", "twitter:image:alt": `Map of ${title} · ${description}`,
    })) assert.ok(head.includes(`"${name}" content="${value}"`), name);
    assert.doesNotMatch(head, /open=1|private/);
  }
  const voice = await (await request("/voice/" + "a".repeat(32) + "#private&name=Alex")).text();
  assert.match(voice, /twitter:image" content="https:\/\/cardinal.place\/vendor\/icon.png/);
  assert.doesNotMatch(voice, /private|Alex|aaaaaaaa|summary_large_image/);
  assert.equal(network.mock.callCount(), 3);
});

async function pixels(response) {
  assert.equal(response.status, 200);
  assert.equal(response.headers.get("Content-Type"), "image/png");
  const png = Buffer.from(await response.arrayBuffer());
  assert.equal(png.subarray(0, 8).toString("hex"), "89504e470d0a1a0a");
  assert.equal(png.readUInt32BE(16), 1200);
  assert.equal(png.readUInt32BE(20), 630);
  const doc = new Resvg(`<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="1200" height="630">
    <image width="1200" height="630" xlink:href="https://example.org/test.png"/></svg>`);
  doc.resolveImage("https://example.org/test.png", png);
  const image = doc.render();
  const data = image.pixels;
  image.free();
  doc.free();
  return (x, y) => Array.from(data.slice((y * 1200 + x) * 4, (y * 1200 + x) * 4 + 3));
}

test("raster puts MLT art and the pin on the left, with the name, address and logo on the right", async t => {
  fixtures(t);
  const pixel = await pixels(await request("/preview/poi/42.png"));
  assert.deepEqual(pixel(50, 20), [146, 207, 233]);
  assert.deepEqual(pixel(350, 245), [95, 99, 104]);
  assert.deepEqual(pixel(599, 20), [146, 207, 233]);
  assert.deepEqual(pixel(600, 20), [252, 250, 247]);
  for (const [left, right, y] of [[648, 720, 540], [648, 1152, 210], [648, 1152, 320]]) {
    assert.ok(Array.from({ length: right - left }, (_, i) => pixel(left + i, y)).some(rgb => rgb[1] < 150));
  }
});

test("a fitted area has a tinted boundary instead of a point, including across the dateline", async t => {
  fixtures(t);
  const pixel = await pixels(await request("/preview/wof/1.png"));
  assert.ok(pixel(300, 297)[0] < pixel(50, 20)[0]);
  const view = viewport({ center: [180, 0], bbox: [179, -1, -179, 1], boundary: true });
  assert.ok(view.tiles.some(tile => tile.x === 0));
  assert.ok(view.tiles.some(tile => tile.x === 2 ** tile.z - 1));
  for (const [lon, lat] of [[179, -1], [-179, 1]]) {
    const [x, y] = view.project([lon, lat]);
    assert.ok(x >= 45 && x <= 555 && y >= 42 && y <= 552);
  }
});

function mockCache(t) {
  const cache = new Map();
  const previous = globalThis.caches;
  globalThis.caches = { default: {
    match: t.mock.fn(key => cache.get(key)?.clone()),
    put: t.mock.fn((key, response) => cache.set(key, response)),
  } };
  t.after(() => {
    if (previous === undefined) delete globalThis.caches;
    else globalThis.caches = previous;
  });
  return globalThis.caches.default;
}

test("public cache hits ignore query parameters and skip the lookup and tiles", async t => {
  const network = fixtures(t);
  const cache = mockCache(t);
  const first = await request("/preview/poi/42.png?open=1");
  assert.equal(first.headers.get("Cache-Control"), "public, max-age=86400");
  const calls = network.mock.callCount();
  const second = await request("/preview/poi/42.png");
  assert.deepEqual(await second.arrayBuffer(), await first.arrayBuffer());
  assert.equal((await request("/preview/poi/42.png", "HEAD")).body, null);
  assert.equal(network.mock.callCount(), calls);
  assert.equal(cache.put.mock.callCount(), 1);
});

test("a direct unverified address preview renders the same uncached PNG as a pin", async t => {
  const network = fixtures(t);
  const cache = mockCache(t);
  const images = [];
  for (const path of [address, "/pin/47.000000,-122.000000"]) {
    const response = await request("/preview" + path + ".png");
    assert.equal(response.headers.get("Cache-Control"), "private, no-store");
    images.push(await response.clone().arrayBuffer());
    const pixel = await pixels(response);
    assert.deepEqual(pixel(350, 245), [95, 99, 104]);
  }
  assert.equal(cache.match.mock.callCount(), 0);
  assert.equal(cache.put.mock.callCount(), 0);
  assert.deepEqual(images[0], images[1]);
  assert.equal(network.mock.calls.filter(call => String(call.arguments[0]).includes("geocoder")).length, 1);
});

test("tile failure still gives an uncached, labeled pin", async t => {
  fixtures(t, { offline: true });
  const cache = mockCache(t);
  const response = await request("/preview/poi/42.png");
  assert.match(response.headers.get("Cache-Control"), /no-store/);
  assert.equal(cache.put.mock.callCount(), 0);
  const pixel = await pixels(response);
  assert.deepEqual(pixel(50, 20), [240, 237, 229]);
  assert.deepEqual(pixel(350, 245), [95, 99, 104]);
});

test("preview validation, HEAD and lookup failures do no rendering work", async t => {
  const network = t.mock.method(globalThis, "fetch", () => Response.json({ result: poi }));
  for (const path of ["/poi/01", "/wof/18446744073709551616", "/address/invalid", "/voice/" + "a".repeat(32)]) {
    assert.equal((await request("/preview" + path + ".png")).status, 404);
  }
  assert.equal((await request("/preview/poi/42.png", "POST")).status, 405);
  assert.equal(network.mock.callCount(), 0);
  const head = await request("/preview/poi/42.png", "HEAD");
  assert.equal(head.headers.get("Content-Type"), "image/png");
  assert.equal(head.body, null);
  assert.equal((await request("/preview/poi/43.png")).status, 404);
  network.mock.mockImplementation(() => new Response(null, { status: 503 }));
  assert.equal((await request("/preview/poi/42.png")).status, 502);
  assert.equal(network.mock.callCount(), 3);
});

test("a street, locality and country can each take a full line", () => {
  const face = { fontBuffers: [font] };
  assert.deepEqual(captionLines("400 Broad Street, Seattle, WA 98109, United States", face, 44, 4),
    ["400 Broad Street", "Seattle, WA 98109", "United States"]);
});

test("long titles retain a continuous prefix and fit three lines", () => {
  const face = { fontBuffers: [font] };
  const name = "International Museum of Flight and Space and Other Objects With Very Long Names";
  const lines = captionLines(name, face, 54, 3);
  assert.equal(lines.length, 3);
  assert.ok(name.startsWith(lines.join(" ").slice(0, -1)));
  assert.match(lines[2], /…$/);
  assert.ok(captionLines("W".repeat(320), face, 54, 3).every(line => line.length <= 10));
});
