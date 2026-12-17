import { Resvg } from "@resvg/resvg-wasm";
import { escape, lookup } from "./card.js";
import { basemap, height, mapWidth, selection, viewport, width } from "./preview-map.js";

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

const inset = 48;
const textWidth = width - mapWidth - 2 * inset;
const textLeft = mapWidth + inset;

// Break at words where possible, including for long sender-supplied
// addresses. Only the last visible line gets an ellipsis.
export function captionLines(value, font, min, maxLines) {
  const text = value.replace(/[\p{Cc}\p{Cs}\p{Bidi_Control}\ufffe\uffff]/gu, " ").trim();
  const fits = line => measure(line, font) * min <= textWidth;
  let chars = Array.from(text).slice(0, 320);
  const lines = [];
  while (!fits(chars.join(""))) {
    const last = lines.length === maxLines - 1;
    let lo = 0, hi = chars.length;
    while (lo < hi) {
      const mid = Math.ceil((lo + hi) / 2);
      if (fits(chars.slice(0, mid).join("") + (last ? "…" : ""))) lo = mid;
      else hi = mid - 1;
    }
    if (last) return [...lines, chars.slice(0, lo).join("").trimEnd() + "…"];
    const space = chars.lastIndexOf(" ", lo);
    // Prefer whole address components on their own lines.
    const comma = chars.lastIndexOf(",", lo - 1);
    let end = space > 0 ? space : lo;
    if (comma >= lo * .4 && chars[comma + 1] === " ") end = comma + 1;
    lines.push(chars.slice(0, end).join("").replace(/[ ,·]+$/, ""));
    chars = chars.slice(chars[end] === " " ? end + 1 : end);
  }
  return [...lines, chars.join("")];
}

function caption(value, font, heading) {
  const lines = heading ? captionLines(value, font, 54, 3) : captionLines(value, font, 44, 4);
  const limit = heading ? [80, 68, 56][lines.length - 1] : 48;
  const widest = Math.max(...lines.map(line => measure(line, font)));
  const size = Math.min(limit, Math.floor(textWidth / widest));
  const step = size * (heading ? 1.1 : 1.24);
  const style = heading ? 'stroke="#261c20" stroke-width="2.6"' : 'fill="#564c4e"';
  return {
    height: step * lines.length,
    draw: top => lines.map((line, i) =>
      `<text x="${textLeft}" y="${top + step * (i + .5) + size * .34}" font-size="${size}" ${style}>${escape(line)}</text>`
    ).join(""),
  };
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
  const title = caption(card.title, font, true);
  const address = caption(card.description, font, false);
  const gap = 24;
  const top = (500 - title.height - gap - address.height) / 2;
  const document = new Resvg(svg(`
    <rect width="${mapWidth}" height="${height}" fill="#f0ede5"/>
    ${art ?? ""}
    ${selection(card.map, project)}
    <rect y="594" width="${mapWidth}" height="36" fill="white" opacity=".9"/>
    <text x="300" y="618" font-size="17" text-anchor="middle">${art === null ? "Map unavailable" : "© OpenMapTiles.org · © OpenStreetMap contributors"}${card.map.boundary ? " · Who’s On First" : ""}</text>
    <rect x="${mapWidth}" width="${width - mapWidth}" height="${height}" fill="#fcfaf7"/>
    ${title.draw(top)}
    ${address.draw(top + title.height + gap)}
    <clipPath id="logo"><rect x="${textLeft}" y="508" width="72" height="72" rx="16"/></clipPath>
    <image x="${textLeft}" y="508" width="72" height="72" clip-path="url(#logo)" xlink:href="${logo}"/>
    <text x="${textLeft + 90}" y="557" font-size="36" stroke="#261c20" stroke-width="1.4">Cardinal Maps</text>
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
  const cache = /^\/(?:poi|wof)\//.test(path) ? globalThis.caches?.default : null;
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
