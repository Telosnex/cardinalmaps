// Serve JS, CSS, workers and art from cardinal.place itself.
import { copyFileSync, mkdirSync } from "node:fs";

const out = "public/vendor";
mkdirSync(out, { recursive: true });
for (const file of ["maplibre-gl-csp.js", "maplibre-gl-csp-worker.js", "maplibre-gl.css", "LICENSE.txt"]) {
  copyFileSync(`node_modules/maplibre-gl/dist/${file}`, `${out}/${file}`);
}
const assets = "../../flutter/cardinal/assets";
copyFileSync(`${assets}/icon/icon.png`, `${out}/icon.png`);
// The sprite index carries the pixel ratio. Use the app's 2x atlas on both displays.
for (const ext of ["json", "png"]) {
  for (const scale of ["", "@2x"]) {
    copyFileSync(`${assets}/map/sprites@2x.${ext}`, `${out}/sprites${scale}.${ext}`);
  }
}
