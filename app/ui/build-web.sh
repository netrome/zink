#!/bin/sh
# Build the web shell into app/dist-web/: the same UI with the command layer
# and client linked in (feature `web`), plus the static files beside it.
# The result is a plain static bundle any HTTPS host can serve.
# cargo + the wasm-bindgen CLI — no extra toolchain.
set -e
cd "$(dirname "$0")"
cargo build --target wasm32-unknown-unknown --release --features web
rm -rf ../dist-web
mkdir -p ../dist-web
wasm-bindgen --target web --no-typescript \
  --out-dir ../dist-web/pkg \
  target/wasm32-unknown-unknown/release/zink_ui.wasm
cp ../dist/index.html ../dist/*.svg ../dist-web/
echo "built app/dist-web"
