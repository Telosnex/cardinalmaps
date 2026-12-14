const maxZoom = 14;

// Point features have a zero-area bbox. An east edge west of the west
// edge means the box crosses the antimeridian.
export function camera({ center, bbox }) {
  if (!bbox) return { center, zoom: maxZoom };
  const [west, south, east, north] = bbox;
  if (west === east && south === north) return { center, zoom: maxZoom };
  return {
    bounds: [west, south, east < west ? east + 360 : east, north],
    fitBoundsOptions: { padding: 58, maxZoom },
  };
}

// Wrangler can give the Worker the production hostname even on localhost.
// MapLibre needs an absolute sprite URL on the browser's actual origin.
export function previewStyle(style, place, origin) {
  style.sprite = new URL("/vendor/sprites", origin).href;
  style.sources.selection.data = {
    type: "Feature",
    geometry: place.boundary ?? { type: "Point", coordinates: place.center },
    properties: { color: place.color },
  };
  return style;
}

async function showMap(container) {
  const place = JSON.parse(container.dataset.place);
  const response = await fetch("/style.json");
  if (!response.ok) throw new Error(`Map style returned ${response.status}`);
  const style = previewStyle(await response.json(), place, location.origin);
  maplibregl.setWorkerUrl("/vendor/maplibre-gl-csp-worker.js");
  const view = camera(place);
  const map = new maplibregl.Map({
    container, style, interactive: false, maxZoom,
    ...view,
  });

  const { bounds, fitBoundsOptions } = view;
  if (bounds) {
    map.on("resize", () => map.fitBounds(bounds, { ...fitBoundsOptions, animate: false }));
  }
}

if (typeof document !== "undefined") {
  const container = document.getElementById("map");
  // A single failed sprite or tile can still leave a usable map. Only
  // replace the canvas if fetching the style or creating the map failed.
  showMap(container).catch(error => {
    console.error("Map initialization failed", error);
    container.classList.add("unavailable");
    container.textContent = "Map unavailable";
  });
}
