import { decodeTile } from "@maplibre/mlt";
import { latestRelease, tileTemplate } from "./style.js";

export const width = 1200;
export const height = 630;
export const mapWidth = width / 2;

// Web Mercator, in fractions of the world.
const x = lon => (lon + 180) / 360;
function y(lat) {
  const radians = Math.max(-85.051129, Math.min(85.051129, lat)) * Math.PI / 180;
  return 0.5 - Math.asinh(Math.tan(radians)) / (2 * Math.PI);
}

export function viewport({ center, bbox, boundary }) {
  let cx = x(center[0]), cy = y(center[1]);
  let scale = 1200 * 2 ** 14;
  if (boundary && bbox) {
    const [west, south, east, north] = bbox;
    const dx = x(east) - x(west) + (east < west ? 1 : 0);
    const dy = Math.abs(y(south) - y(north));
    cx = x(west) + dx / 2;
    cy = y(north) + dy / 2;
    scale = Math.min(scale, 510 / dx, 510 / dy);
  }
  // Center boundaries above the credits. Nudge the pin toward the text
  // so a centered square thumbnail still contains the whole marker.
  const left = cx * scale - (boundary ? mapWidth / 2 : 350);
  const top = cy * scale - (boundary ? 297 : 370);
  // Overzoom the vector tiles so even a dense street map needs at most
  // two columns and two rows. Wrap x but never y.
  const z = Math.max(0, Math.floor(Math.log2(scale / height)));
  const n = 2 ** z;
  const size = scale / n;
  const tiles = [];
  for (let i = Math.floor(left / size); i < (left + mapWidth) / size; i++) {
    for (let j = Math.max(0, Math.floor(top / size)); j < Math.min(n, (top + height) / size); j++) {
      tiles.push({ z, x: (i % n + n) % n, y: j, size, left: i * size - left, top: j * size - top });
    }
  }
  function project([lon, lat]) {
    const wrapped = x(lon) + Math.round(cx - x(lon));
    return [Math.round(wrapped * scale - left), Math.round(y(lat) * scale - top)];
  }
  return { tiles, project };
}

// Deliberately sparse at thumbnail size. Group paths by paint so road
// casings join across intersections and the SVG stays small.
function paints(z) {
  const stroke = z >= 13 ? 1 : z >= 10 ? 0.65 : 0.4;
  return {
    green: `fill="#b9dfbf"`,
    building: `fill="#dcd8cf"`,
    water: `fill="#92cfe9"`,
    river: `fill="none" stroke="#92cfe9" stroke-width="${5 * stroke}"`,
    street: `fill="none" stroke="#fff" stroke-width="${9 * stroke}"`,
    road: `fill="none" stroke="#fff" stroke-width="${17 * stroke}"`,
    highway: `fill="none" stroke="#ffd27c" stroke-width="${11 * stroke}"`,
  };
}

function layer(name, kind) {
  switch (name) {
    case "landcover": return "green";
    case "landuse": return ["pitch", "recreation_ground", "cemetery", "park"].includes(kind) && "green";
    case "building": return "building";
    case "water": return "water";
    case "waterway": return "river";
    case "transportation":
      if (["motorway", "trunk", "primary"].includes(kind)) return "highway";
      if (["secondary", "tertiary"].includes(kind)) return "road";
      if (["minor", "service", "residential"].includes(kind)) return "street";
  }
}

function tileArt(bytes, { size, left, top, z }, id) {
  const paths = {};
  for (const table of decodeTile(bytes)) {
    if (!["landcover", "landuse", "building", "water", "waterway", "transportation"].includes(table.name)) continue;
    const factor = size / table.extent;
    const classes = table.getPropertyVector("class");
    const shapes = table.geometryVector.getGeometries();
    for (let i = 0; i < shapes.length; i++) {
      const key = layer(table.name, classes?.getValue(i));
      if (!key) continue;
      for (const line of shapes[i]) {
        const points = line.map(p => [Math.round(left + p.x * factor), Math.round(top + p.y * factor)]);
        if (points.every(([x]) => x < -10) || points.every(([x]) => x > mapWidth + 10) ||
            points.every(([, y]) => y < -10) || points.every(([, y]) => y > height + 10)) continue;
        paths[key] = (paths[key] ?? "") + "M" + points.join(" ");
      }
    }
  }
  paths.road = (paths.road ?? "") + (paths.highway ?? "");
  const art = Object.entries(paints(z)).map(([key, style]) =>
    paths[key] ? `<path ${style} d="${paths[key]}"/>` : "").join("");
  return `<clipPath id="tile${id}"><rect x="${left}" y="${top}" width="${size}" height="${size}"/></clipPath>
    <g clip-path="url(#tile${id})" stroke-linecap="round" stroke-linejoin="round">${art}</g>`;
}

export async function basemap(tiles) {
  const signal = AbortSignal.timeout(3500);
  const template = tileTemplate(await latestRelease(signal));
  const parts = await Promise.all(tiles.map(async (tile, i) => {
    const url = template.replace("{z}", tile.z).replace("{x}", tile.x).replace("{y}", tile.y);
    const response = await fetch(url, { signal });
    if (!response.ok) throw new Error("Tile unavailable");
    return tileArt(new Uint8Array(await response.arrayBuffer()), tile, i);
  }));
  return parts.join("");
}

export function selection({ boundary, center, color }, project) {
  if (boundary) {
    const polygons = boundary.type === "Polygon" ? [boundary.coordinates] : boundary.coordinates;
    const path = polygons.flat().map(ring => "M" + ring.map(project).join(" ") + "Z").join("");
    return `<path d="${path}" fill="#1a73e8" fill-opacity=".24" fill-rule="evenodd"
      stroke="#1557bc" stroke-width="5" stroke-linejoin="round"/>`;
  }
  return `<g transform="translate(${project(center)})">
    <ellipse rx="31" ry="9" fill="#261c20" opacity=".2"/>
    <path d="M0 0 C-12 -19 -55 -58 -55 -92 A55 55 0 1 1 55 -92 C55 -58 12 -19 0 0Z"
      fill="${color}" stroke="#fff" stroke-width="8" stroke-linejoin="round"/>
    <circle cy="-92" r="19" fill="#fff"/>
  </g>`;
}
