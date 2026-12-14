import { Resvg } from "@resvg/resvg-wasm";
import { escape, lookup } from "./card.js";
import { basemap, height, selection, viewport, width } from "./preview-map.js";

const origin = "https://cardinal.place";
const logo = origin + "/vendor/icon.png";

export function socialTags({ title, description, path, map }) {
  const image = map ? `${origin}/preview${path}.png` : logo;
  const alt = map ? escape(`Map of ${title} · ${description}`) : "Cardinal Maps app icon";
  return `<meta name="description" content="${escape(description)}">
  <meta property="og:type" content="website">
  ${path ? `<link rel="canonical" href="${origin}${path}">
  <meta property="og:url" content="${origin}${path}">` : ""}
  <meta property="og:site_name" content="Cardinal Maps">
  <meta property="og:title" content="${escape(title)}">
  <meta property="og:description" content="${escape(description)}">
  <meta property="og:image" content="${image}">
  <meta property="og:image:type" content="image/png">
  <meta property="og:image:width" content="${map ? width : 1024}">
  <meta property="og:image:height" content="${map ? height : 1024}">
  <meta property="og:image:alt" content="${alt}">
  <meta name="twitter:card" content="${map ? "summary_large_image" : "summary"}">
  <meta name="twitter:title" content="${escape(title)}">
  <meta name="twitter:description" content="${escape(description)}">
  <meta name="twitter:image" content="${image}">
  <meta name="twitter:image:alt" content="${alt}">`;
}

const svg = body => `<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"
  width="${width}" height="${height}" font-family="Noto Sans" fill="#261c20">${body}</svg>`;

function measure(text, font) {
  const document = new Resvg(svg(`<text font-size="100">${escape(text)}</text>`), { font });
  const box = document.getBBox();
  const em = (box?.width ?? 0) / 100;
  box?.free();
  document.free();
  return em;
}

// Measure in the same font as the final image. Keep two lines inside a
// square center crop and truncate only at the end of the second line.
export function captionLines(value, font, min) {
  const text = value.replace(/[\p{Cc}\p{Cs}\p{Bidi_Control}\ufffe\uffff]/gu, " ").trim();
  const fits = line => measure(line, font) * min <= 564;
  const chars = Array.from(text).slice(0, 320);
  if (fits(chars.join(""))) return [chars.join("")];

  // Prefer similarly sized lines when the whole label will fit.
  const middle = Math.ceil(chars.length / 2);
  const before = chars.lastIndexOf(" ", middle);
  const after = chars.indexOf(" ", middle);
  const nearest = after >= 0 && after - middle < middle - before ? after : before;
  const splitAt = nearest > 0 ? nearest : middle;
  const balanced = [chars.slice(0, splitAt).join(""), chars.slice(splitAt).join("").trimStart()];
  if (balanced.every(fits)) return balanced;

  function prefix(points, suffix) {
    let lo = 0, hi = points.length;
    while (lo < hi) {
      const mid = Math.ceil((lo + hi) / 2);
      if (fits(points.slice(0, mid).join("") + suffix)) lo = mid;
      else hi = mid - 1;
    }
    return lo;
  }

  const end = prefix(chars, "");
  const space = chars.lastIndexOf(" ", end);
  const split = space > end / 2 ? space : end;
  const second = chars.slice(split).join("").trimStart();
  const lines = [chars.slice(0, split).join(""), second];
  if (!fits(second)) {
    const rest = Array.from(second);
    lines[1] = rest.slice(0, prefix(rest, "…")).join("").trimEnd() + "…";
  }
  return lines;
}

function caption(value, font, heading) {
  const lines = captionLines(value, font, heading ? 38 : 26);
  const limit = heading ? (lines.length === 1 ? 60 : 42) : 30;
  const widest = Math.max(...lines.map(line => measure(line, font)));
  const size = Math.min(limit, Math.floor(566 / widest));
  const baseline = (heading ? 390 : 470) + size * .34;
  return lines.map((line, i) => {
    const y = baseline + (i - (lines.length - 1) / 2) * size * 1.12;
    const style = heading ? 'stroke="#261c20" stroke-width="1.8"' : 'fill="#564c4e"';
    return `<text x="600" y="${y}" font-size="${size}" text-anchor="middle" ${style}>${escape(line)}</text>`;
  }).join("");
}

async function asset(assets, name) {
  const response = await assets.fetch(`${origin}/vendor/${name}`);
  if (!response.ok) throw new Error("Missing preview asset");
  return new Uint8Array(await response.arrayBuffer());
}

export async function render(card, assets) {
  const { tiles, project } = viewport(card.map);
  const [art, face, icon] = await Promise.all([
    basemap(tiles).catch(() => null),
    asset(assets, "NotoSans.ttf"), asset(assets, "icon.png"),
  ]);
  const font = { fontBuffers: [face] };
  const document = new Resvg(svg(`
    <rect width="1200" height="630" fill="#f0ede5"/>
    ${art ?? ""}
    ${selection(card.map, project)}
    <rect x="256" y="333" width="688" height="250" rx="38" fill="#261c20" opacity=".14"/>
    <rect x="256" y="326" width="688" height="250" rx="38" fill="#fff"/>
    ${caption(card.title, font, true)}
    ${caption(card.description, font, false)}
    <clipPath id="logo"><rect x="480" y="513" width="48" height="48" rx="11"/></clipPath>
    <image x="480" y="513" width="48" height="48" clip-path="url(#logo)" xlink:href="${logo}"/>
    <text x="540" y="546" font-size="26" stroke="#261c20" stroke-width="1">Cardinal Maps</text>
    <rect x="0" y="594" width="1200" height="36" fill="white" opacity=".9"/>
    <text x="600" y="619" font-size="19" text-anchor="middle">${art === null ? "Map unavailable" : "© OpenMapTiles.org · © OpenStreetMap contributors"}${card.map.boundary ? " · Who’s On First" : ""}</text>
  `), { font });
  try {
    document.resolveImage(logo, icon);
    const image = document.render();
    try {
      return { png: image.asPng(), complete: art !== null };
    } finally {
      image.free();
    }
  } finally {
    document.free();
  }
}

export async function socialImage(request, env, ctx, path) {
  const cache = path.startsWith("/address/") ? null : globalThis.caches?.default;
  const key = `${origin}/preview${path}.png`;
  const head = request.method === "HEAD";
  const cached = await cache?.match(key);
  if (cached) return head ? new Response(null, cached) : cached;
  try {
    const card = await lookup(path);
    if (!card) return new Response(null, { status: 404 });
    const headers = {
      "Content-Type": "image/png",
      "X-Content-Type-Options": "nosniff",
      "X-Robots-Tag": "noindex",
      "Cache-Control": "private, no-store",
    };
    if (head) return new Response(null, { headers });
    const { png, complete } = await render(card, env.ASSETS);
    if (cache && complete) headers["Cache-Control"] = "public, max-age=86400";
    const response = new Response(png, { headers });
    if (cache && complete) ctx.waitUntil(cache.put(key, response.clone()));
    return response;
  } catch {
    return new Response(null, { status: 502, headers: { "Cache-Control": "no-store" } });
  }
}
