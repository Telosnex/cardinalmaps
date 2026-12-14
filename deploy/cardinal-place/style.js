import headway from "../../crates/sparkle_harness/styles/headway.json" with { type: "json" };

// Use the app's style and the current planet archive. The two auxiliary
// low-zoom sources are local to the renderer. Let GL JS use system fonts.
const { glyphs, sprite, ...base } = headway;
// The selected place has its own pin. Hide competing POIs and their app-only
// symbol layout, which relies on Sparkle's custom sorting and icon fallbacks.
const layers = base.layers.filter(layer =>
  !layer.source || (layer.source === "openmaptiles" && layer.id !== "poi")
);
for (const { layout } of layers) {
  if (!layout) continue;
  delete layout["fill-extrusion-rounded-corner-distance"];
  if (layout["text-font"]) layout["text-font"] = ["Arial", "sans-serif"];
}

// As in lib/map/selection.dart, keep area boundaries below place labels.
const polygon = ["==", ["geometry-type"], "Polygon"];
layers.splice(layers.findIndex(layer => layer.type === "symbol"), 0, {
  id: "selection-fill", type: "fill", source: "selection", filter: polygon,
  paint: { "fill-color": "#1a73e8", "fill-opacity": 0.12 },
}, {
  id: "selection-outline", type: "line", source: "selection", filter: polygon,
  paint: { "line-color": "#1a73e8", "line-width": 2 },
});

// Same two tinted sprites, in drawing order, as lib/map/selection.dart.
for (const [part, color] of [["trim", "#FFFFFF"], ["body", ["get", "color"]]]) {
  layers.push({
    id: `selection-pin-${part}`,
    type: "symbol",
    source: "selection",
    filter: ["==", ["geometry-type"], "Point"],
    layout: {
      "icon-image": `selection_pin_${part}`,
      "icon-anchor": "bottom",
      "icon-allow-overlap": true,
      "icon-ignore-placement": true,
    },
    paint: { "icon-color": color },
  });
}

export function mapStyle(release) {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(release)) throw new Error("Invalid map release");
  const { type, encoding, attribution } = base.sources.openmaptiles;
  return {
    ...base,
    sources: {
      selection: { type: "geojson", data: { type: "FeatureCollection", features: [] } },
      openmaptiles: {
        type, encoding, attribution, maxzoom: 14,
        tiles: [`https://tiles.cardinalmaps.co/${release}/planet/{z}/{x}/{y}.mlt`],
      },
    },
    layers,
  };
}
