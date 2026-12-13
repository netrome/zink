#!/bin/sh
# The browser tier: lint zink-client for wasm32, then run its wasm tests
# (crates/zink-client/tests/browser.rs) in headless Chromium against a real
# zink-relay on loopback. Needs the dev shell (cargo, the wasm-bindgen CLI,
# chromium, chromedriver). Exits non-zero on any failure.
set -eu
cd "$(dirname "$0")/../.."

work=$(mktemp -d)
relay_pid=
cleanup() {
  [ -n "$relay_pid" ] && kill "$relay_pid" 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT

# Calls that compile for wasm32 but fail when run there (see
# crates/zink-client/clippy.toml) — cheaper to catch here than in a browser.
cargo clippy -q -p zink-client --target wasm32-unknown-unknown \
  --features browser-checks --lib --test browser -- -D warnings
# The app layers above the client: the shared command layer (its tests are
# native) and the web shell's build of the UI, which links all of it. The
# UI's own tests (the QR scanner's decoding) run in the browser.
(cd app/commands && cargo test -q)
(cd app/ui && cargo test --target wasm32-unknown-unknown --features web)
cargo build -q -p zink-relay

# The mailbox endpoint (UDP) and the relay server (TCP), on a port pair
# derived from this process so parallel runs do not collide.
port=$((20000 + $$ % 20000))
relay_port=$((port + 1))
target/debug/zink-relay "$work/relay" --port "$port" --relay-port "$relay_port" \
  >"$work/relay.log" 2>&1 &
relay_pid=$!
id=
for _ in $(seq 1 100); do
  id=$(sed -n 's/^ *endpoint id: //p' "$work/relay.log")
  [ -n "$id" ] && break
  kill -0 "$relay_pid" 2>/dev/null || { cat "$work/relay.log" >&2; exit 1; }
  sleep 0.1
done
[ -n "$id" ] || { echo "relay printed no endpoint id" >&2; cat "$work/relay.log" >&2; exit 1; }

# A dead mailbox socket (TEST-NET-3): a browser has no UDP anyway, so the
# relay URL is the only route. Compiled into the test (a page has no
# environment to read).
export ZINK_SMOKE_RELAY="$id@203.0.113.9:1#http://127.0.0.1:$relay_port"
# The runner's whole-run budget; its default is 20 s.
export WASM_BINDGEN_TEST_TIMEOUT=120
cargo test -p zink-client --target wasm32-unknown-unknown \
  --features browser-checks --test browser "$@"
