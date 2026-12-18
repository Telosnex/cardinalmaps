import "../../flutter/cardinal_address/.dart_tool/formatter.js";
import { sharedAddress } from "./public/address.js";
import { sharedPin } from "./public/pin.js";

export function escape(text) {
  return String(text).replaceAll("&", "&amp;").replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;").replaceAll('"', "&quot;");
}

const join = (parts, separator = " ") => parts.filter(Boolean).join(separator);

// The same Dart formatter and address check as the app, compiled by build:address.
const { format, parameters, resolve } = globalThis.cardinalAddress;

function droppedPin({ lat, lon }) {
  const coordinate = n => n.toFixed(6).replace(/^-0\.000000$/, "0.000000");
  const y = coordinate(lat), x = coordinate(lon);
  return {
    title: "Dropped pin",
    description: `${y}, ${x}`,
    path: `/pin/${y},${x}`,
    map: { center: [lon, lat], color: "#5F6368" },
  };
}

async function addressCard(pin) {
  const endpoint = new URL("https://api.cardinalmaps.co/geocoder/v1/search");
  endpoint.search = new URLSearchParams(parameters(pin));
  try {
    const response = await fetch(endpoint, { signal: AbortSignal.timeout(5000) });
    if (!response.ok) return droppedPin(pin);
    const { results } = await response.json();
    const title = resolve(pin, results);
    if (!title) return droppedPin(pin);
    const { lat, lon } = pin;
    return {
      title,
      description: `Shared address · ${lat.toFixed(6)}, ${lon.toFixed(6)}`,
      map: { center: [lon, lat], color: "#5F6368" },
    };
  } catch {
    return droppedPin(pin);
  }
}

// Tag priority and light-theme pin colors from the app's place/kinds.dart.
const pinColors = {
  healthcare: "#C62828", emergency: "#C62828",
  railway: "#1A65B8", highway: "#1A65B8", public_transport: "#1A65B8",
  aeroway: "#1A65B8", aerialway: "#1A65B8",
  amenity: "#C2461B", shop: "#B02A6B", tourism: "#7F4BB0",
  leisure: "#2E7D32", historic: "#85582A", natural: "#2E7D32",
  craft: "#4E6878", office: "#4E6878", man_made: "#4E6878", barrier: "#4E6878",
};

function label(value) {
  if (!value) return "";
  return value[0].toUpperCase() + value.slice(1).replaceAll("_", " ").replaceAll(";", ", ");
}

function website(value) {
  if (!value) return;
  const url = URL.parse(value.includes(":") ? value : `https://${value}`);
  if (!url || !["http:", "https:"].includes(url.protocol) || url.username || url.password) return;
  return url;
}

function details(tags) {
  const site = website(tags.website || tags["contact:website"]);
  const phone = (tags.phone || tags["contact:phone"] || tags["contact:mobile"])?.split(";")[0].trim();
  const number = phone?.replace(/[ ().-]/g, "");
  const rows = [];
  function row(name, value, href) {
    if (!value) return;
    const text = escape(value);
    const content = href ? `<a href="${escape(href)}">${text}</a>` : text;
    rows.push(`<dt>${name}</dt><dd dir="auto">${content}</dd>`);
  }
  row("Hours", tags.opening_hours?.replaceAll("; ", "\n"));
  row("Phone", phone, /^\+?\d+$/.test(number) ? `tel:${number}` : null);
  row("Website", site?.hostname.replace(/^www\./, ""), site);
  row("Wheelchair access", label(tags.wheelchair));
  return rows.length ? `<dl>${rows.join("")}</dl>` : "";
}

export function placeCard(result) {
  const { name, center, feature, osm } = result;
  if (result.kind === "admin") {
    const geometry = feature?.geometry;
    const polygon = ["Polygon", "MultiPolygon"].includes(geometry?.type);
    return {
      title: name || "Shared area",
      description: join((result.admins ?? []).map(area => area.name), ", ") ||
        label(result.wof?.placetype),
      map: { center, bbox: feature?.bbox, boundary: polygon ? geometry : undefined, color: "#5F6368" },
      details: `<a class="fix" href="https://whosonfirst.org/">Area data from Who’s On First</a>`,
    };
  }
  const tags = osm?.tags ?? {};
  const key = Object.keys(pinColors).find(key => {
    const value = tags[key];
    return value && value !== "yes" && value !== "no" &&
      !(key === "tourism" && value === "attraction");
  }) ?? (tags.tourism === "attraction" ? "tourism" : null);
  const kind = key ? label(tags[key]) : "";
  const [lon, lat] = center;
  // The same "Fix something" destination as the app. Leave a note at the
  // pin if the geocoder has no OSM element to point to.
  const fix = ["node", "way", "relation"].includes(osm?.type) && Number.isSafeInteger(osm.id)
    ? `https://www.openstreetmap.org/${osm.type}/${osm.id}`
    : `https://www.openstreetmap.org/note/new#map=19/${lat.toFixed(6)}/${lon.toFixed(6)}`;
  return {
    title: name || kind || "Shared place",
    subtitle: join([name && kind, label(tags.cuisine)], " · "),
    description: format(result) || `${lat}, ${lon}`,
    map: { center, bbox: feature?.bbox, color: pinColors[key] ?? "#5F6368" },
    details: `${details(tags)}<a class="fix" href="${fix}">Fix something on OpenStreetMap ↗</a>`,
  };
}

// Both the HTML and its preview accept exactly the same links. Never
// forward the incoming URL, headers or query.
export async function lookup(path) {
  if (path.startsWith("/pin/")) {
    const pin = sharedPin(path);
    return pin && droppedPin(pin);
  }
  if (path.startsWith("/address/")) {
    const pin = sharedAddress(path);
    return pin && addressCard(pin);
  }

  const match = /^\/(poi|wof)\/([1-9]\d{0,19})$/.exec(path);
  if (!match || BigInt(match[2]) > 0xffffffffffffffffn) return null;
  const id = `${match[1]}:${match[2]}`;
  const endpoint = new URL("https://api.cardinalmaps.co/geocoder/v1/place");
  endpoint.searchParams.set("id", id);
  const response = await fetch(endpoint, { signal: AbortSignal.timeout(10000) });
  if (response.status === 404) return null;
  if (!response.ok) throw new Error("Lookup failed");
  const { result } = await response.json();
  return result.id === id ? placeCard(result) : null;
}
