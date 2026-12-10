#!/usr/bin/env bash
# Builds the single-file browser demo: dist/demo/index.html (WebAssembly embedded, no other files needed).
# Needs the Rust target wasm32-unknown-unknown (rustup target add wasm32-unknown-unknown).
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --release --target wasm32-unknown-unknown -p sov-wasm --locked
wasm=target/wasm32-unknown-unknown/release/sov_wasm.wasm
mkdir -p dist/demo
# Self-check: the browser build must give exactly the command line's report (needs node).
if command -v node >/dev/null 2>&1; then
  cargo build --release --locked -p sov-cli
  gov=$(mktemp -d)
  target/release/sov demo --export-inventory "$gov" >/dev/null
  target/release/sov inventory "$gov" --as-of 2026-11-23 > "$gov.report"
  node scripts/check-wasm.mjs "$wasm" "$gov.report"
  rm -rf "$gov" "$gov.report"
else
  echo "warning: node not found; skipped the browser-build parity check" >&2
fi
tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT
(base64 -w0 "$wasm" 2>/dev/null || base64 "$wasm" | tr -d '\n') > "$tmp"
# Replace the placeholder by streaming the base64 text from a file (it is too long for an argument).
awk -v f="$tmp" '{ i = index($0, "__WASM_BASE64__"); if (i) { getline b < f; print substr($0, 1, i-1) b substr($0, i+15) } else print }' site/demo/template.html > dist/demo/index.html
echo "built dist/demo/index.html ($(wc -c < dist/demo/index.html) bytes; wasm $(wc -c < "$wasm") bytes)"
echo "sha256: $(sha256sum dist/demo/index.html | cut -d' ' -f1)"
