# eng-0017: Browser demo in WebAssembly, and its one lint exception

- Status: accepted
- Date: 2026-11-26

## Context
A prospect should be able to see `sov inventory` work in minutes without installing a binary or trusting us with their data. A page that runs the analysis inside the browser, and can be *shown* to send nothing, removes both frictions. The workspace forbids `unsafe_code` and prefers no third-party dependencies (eng-0003), and exporting functions from a WebAssembly module normally needs either `no_mangle` (which the `unsafe_code` lint flags) or a binding generator such as wasm-bindgen (a dependency plus a build tool).

## Decision
- New crate `sov-wasm` compiles to a ~185 KB module. All work is done by `sov_cli::inventory_from_files`, the function the command line is tested against, so the browser and the command line cannot drift apart.
- **Integer-only interface** (reset, name byte, data bytes packed four to a call, run, output byte): no pointers, no shared memory, no glue code to trust, no dependency, no `unsafe` block.
- **One lint exception, narrowly scoped:** the crate does not inherit the workspace lint table; it denies `unsafe_code` and allows it in a single module (`abi`) that holds only `#[no_mangle]` attributes forwarding to safe functions. The other lints match the workspace. A reviewer can audit the exception by reading one 50-line module.
- **The page is one self-contained HTML file** (`site/demo/template.html`, built by `scripts/build-demo.sh` into `dist/demo/index.html`) with a Content-Security-Policy of `default-src 'none'; connect-src 'none'` plus what WebAssembly needs. It can load nothing and send nothing, and a "prove it" button shows the browser refusing a request.
- **The build checks itself:** `scripts/check-wasm.mjs` runs the compiled module on the sample and compares its report with the native one byte for byte; the build fails on any difference.
- **Not yet public.** eng-0015 says distribution is private under reviewed terms until counsel has reviewed the evaluation notice. Compiled code in a public page is distribution. Until counsel agrees, host the page at an unlisted address or behind a login, with the evaluation notice visible (the page already says "Evaluation build" and is marked noindex).

## Consequences
Rung 0 of the wedge ladder (arc42 Appendix O, U9) is shareable by link. Tested in headless Firefox (sample, file picker, network-block proof) and in Node (byte parity with the command line). Not tested on Safari, Chrome or phones, and not tested on very large files: input is handed over in memory a few bytes per call, which should be adequate for tens of megabytes but is unmeasured for login logs in the hundreds of megabytes. The module has no persistent storage; closing the tab forgets everything.
