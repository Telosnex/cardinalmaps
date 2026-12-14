// Wrangler supplies a precompiled module. Node tests load the same bytes from disk.
import { initWasm } from "@resvg/resvg-wasm";
import wasm from "@resvg/resvg-wasm/index_bg.wasm";

await initWasm(wasm);
export { default } from "./worker.js";
