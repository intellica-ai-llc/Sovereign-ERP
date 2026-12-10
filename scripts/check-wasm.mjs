// Parity check for the browser build: runs the compiled WebAssembly on the built-in sample and compares
// its report with the native command-line report byte for byte. Usage: node check-wasm.mjs <wasm> <native-report>
import { readFileSync } from "node:fs";
const [wasmPath, nativePath] = process.argv.slice(2);
const { instance } = await WebAssembly.instantiate(readFileSync(wasmPath), {});
const x = instance.exports;
x.sov_reset();
x.sov_load_sample();
for (const c of "2026-11-23") x.sov_as_of_byte(c.charCodeAt(0));
if (x.sov_run(0) !== 0) { console.error("wasm run failed"); process.exit(1); }
const n = x.sov_out_len(), b = new Uint8Array(n);
for (let i = 0; i < n; i++) b[i] = x.sov_out_byte(i);
const wasmText = new TextDecoder().decode(b);
if (wasmText !== readFileSync(nativePath, "utf8")) { console.error("MISMATCH: browser build differs from the command line"); process.exit(1); }
console.log("check-wasm: browser build matches the command line byte for byte");
