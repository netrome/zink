#!/bin/sh
# Build the web shell into app/dist-web/: the same UI with the command layer
# and client linked in (feature `web`), plus the static files beside it —
# the page the Tauri shell also uses, and what makes it an installable app
# (app/web/: manifest, icons, service worker).
# The result is a plain static bundle any HTTPS host can serve.
# cargo + the wasm-bindgen CLI — no extra toolchain.
set -eu
cd "$(dirname "$0")"
cargo build --target wasm32-unknown-unknown --release --features web
out=../dist-web
rm -rf "$out"
mkdir -p "$out"
wasm-bindgen --target web --no-typescript \
  --out-dir "$out/pkg" \
  target/wasm32-unknown-unknown/release/zink_ui.wasm
cp ../dist/*.svg ../web/manifest.webmanifest ../web/*.png "$out/"
# The shared page, plus the lines only an installable web app wants.
sed '/<title>zink<\/title>/r ../web/head.html' ../dist/index.html >"$out/index.html"

# The service worker keeps a copy of every file in the bundle, named by a
# hash of them all: any change to any file makes a new worker, which is
# what tells a browser there is a new version.
files=$(cd "$out" && find . -type f | sed 's|^\./||' | LC_ALL=C sort)
version=$(cd "$out" && printf '%s\n' "$files" | xargs sha256sum | sha256sum | cut -c1-16)
list=$(printf '%s\n' "$files" | sed 's|.*|"&"|' | paste -sd, -)
sed -e "s|__VERSION__|$version|" -e "s|__FILES__|[$list]|" ../web/sw.js >"$out/sw.js"
echo "built app/dist-web ($version)"
