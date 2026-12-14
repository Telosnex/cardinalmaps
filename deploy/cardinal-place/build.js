// Serve JS, CSS, workers and art from cardinal.place itself.
import { execFileSync, spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";

const out = "public/vendor";
mkdirSync(out, { recursive: true });
for (const file of ["maplibre-gl-csp.js", "maplibre-gl-csp-worker.js", "maplibre-gl.css", "LICENSE.txt"]) {
  copyFileSync(`node_modules/maplibre-gl/dist/${file}`, `${out}/${file}`);
}
const assets = "../../flutter/cardinal/assets";
copyFileSync(`${assets}/icon/icon.png`, `${out}/icon.png`);
copyFileSync(`${assets}/map/fonts/NotoSans[wght].ttf`, `${out}/NotoSans.ttf`);
copyFileSync(`${assets}/map/fonts/NotoSans-OFL.txt`, `${out}/NotoSans-OFL.txt`);
// The sprite index carries the pixel ratio. Use the app's 2x atlas on both displays.
for (const ext of ["json", "png"]) {
  for (const scale of ["", "@2x"]) {
    copyFileSync(`${assets}/map/sprites@2x.${ext}`, `${out}/sprites${scale}.${ext}`);
  }
}

const target = "wasm32-unknown-unknown";
const targetDir = process.env.CARGO_TARGET_DIR ?? "../../crates/target";

// The CLI and the Rust crate must agree on the bindings format. Use the
// exact pin from speech_web and keep any fallback install out of public/.
function wasmBindgen() {
  if (process.env.WASM_BINDGEN) return process.env.WASM_BINDGEN;
  const manifest = readFileSync("../../crates/speech_web/Cargo.toml", "utf8");
  const version = manifest.match(/^wasm-bindgen\s*=\s*"=(\d+\.\d+\.\d+)"/m)?.[1];
  if (!version) throw Error("Pin wasm-bindgen exactly in speech_web");
  const root = `${targetDir}/wasm-bindgen-cli-${version}`;
  const local = `${root}/bin/wasm-bindgen${process.platform === "win32" ? ".exe" : ""}`;
  if (existsSync(local)) return local;
  const check = spawnSync("wasm-bindgen", ["--version"], { encoding: "utf8" });
  if (check.status === 0 && check.stdout?.trim() === `wasm-bindgen ${version}`) return "wasm-bindgen";
  console.log(`Installing wasm-bindgen ${version} in ${root}`);
  execFileSync("cargo", [
    "install", "wasm-bindgen-cli", "--version", `=${version}`, "--locked",
    "--bin", "wasm-bindgen", "--root", root,
  ], { stdio: "inherit" });
  return local;
}

execFileSync("cargo", [
  "build", "--locked", "--release", "--manifest-path", "../../crates/Cargo.toml",
  "--target-dir", targetDir, "--target", target, "-p", "speech_web",
], {
  stdio: "inherit", env: { ...process.env, RUSTFLAGS: "-C target-feature=+simd128" },
});
execFileSync(wasmBindgen(), [
  "--target", "web", "--out-dir", out, "--no-typescript",
  `${targetDir}/${target}/release/speech_web.wasm`,
], { stdio: "inherit" });

// Single source of truth for both players. Fail if the Dart list format changes.
const source = readFileSync("../../flutter/cardinal/lib/speech/navigation_voice_samples.dart", "utf8");
const prompts = Array.from(source.matchAll(/^  '([^'\\]+)',$/gm), m => m[1]);
if (new Set(prompts).size !== 100 || prompts.length !== 100) throw Error("Check navigationVoiceSamples");
writeFileSync(`${out}/prompts.js`, `export default ${JSON.stringify(prompts)};\n`);
