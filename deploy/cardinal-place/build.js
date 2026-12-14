// Serve JS, CSS, workers and art from cardinal.place itself.
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";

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

const target = "wasm32-unknown-unknown";
const targetDir = process.env.CARGO_TARGET_DIR ?? "../../crates/target";
execFileSync("cargo", [
  "build", "--locked", "--release", "--manifest-path", "../../crates/Cargo.toml",
  "--target-dir", targetDir, "--target", target, "-p", "speech_web",
], {
  stdio: "inherit", env: { ...process.env, RUSTFLAGS: "-C target-feature=+simd128" },
});
execFileSync(process.env.WASM_BINDGEN ?? "wasm-bindgen", [
  "--target", "web", "--out-dir", out, "--no-typescript",
  `${targetDir}/${target}/release/speech_web.wasm`,
], { stdio: "inherit" });

// Single source of truth for both players. Fail if the Dart list format changes.
const source = readFileSync("../../flutter/cardinal/lib/speech/navigation_voice_samples.dart", "utf8");
const prompts = Array.from(source.matchAll(/^  '([^'\\]+)',$/gm), m => m[1]);
if (new Set(prompts).size !== 100 || prompts.length !== 100) throw Error("Check navigationVoiceSamples");
writeFileSync(`${out}/prompts.js`, `export default ${JSON.stringify(prompts)};\n`);
