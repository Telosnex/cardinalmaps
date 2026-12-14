import assert from "node:assert/strict";
import { test } from "node:test";
import { validateStyleMin } from "@maplibre/maplibre-gl-style-spec";
import { placeCard } from "./card.js";
import { camera, previewStyle } from "./public/map.js";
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

test("domain verification files identify the release apps", async () => {
  const [android] = await (await request("/.well-known/assetlinks.json")).json();
  assert.equal(android.target.package_name, "com.cardinalcarto.cardinal.direct");
  assert.match(android.target.sha256_cert_fingerprints[0], /^([0-9A-F]{2}:){31}[0-9A-F]{2}$/);
  const apple = await request("/.well-known/apple-app-site-association");
  assert.match(apple.headers.get("Content-Type"), /application\/json/);
  const [app] = (await apple.json()).applinks.details;
  assert.deepEqual(app.appIDs, ["7P2GL6KX8U.com.cardinalcarto.cardinal"]);
  assert.deepEqual(app.components, [{ "/": "/poi/*" }, { "/": "/wof/*" }]);
});
