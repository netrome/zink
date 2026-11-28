#!/bin/sh
# The wasm smoke: build zink-client for wasm32, start a real zink-relay on
# loopback, and run two wasm clients through it under Node. Needs the dev
# shell (cargo, wasm-bindgen, node). Exits non-zero on any failure.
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
# crates/zink-client/clippy.toml) — cheaper to catch here than below.
cargo clippy -q -p zink-client --target wasm32-unknown-unknown -- -D warnings
cargo build -q -p zink-client --target wasm32-unknown-unknown
cargo build -q -p zink-relay
wasm-bindgen --target nodejs --no-typescript --out-dir "$work/pkg" \
  target/wasm32-unknown-unknown/debug/zink_client.wasm

# Two free ports: the mailbox endpoint (UDP) and the relay server (TCP).
ports=$(node -e '
  const net = require("node:net");
  const a = net.createServer().listen(0, () => {
    const b = net.createServer().listen(0, () => {
      console.log(a.address().port, b.address().port);
      a.close(); b.close();
    });
  });')
port=${ports% *}
relay_port=${ports#* }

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

# A dead mailbox socket (TEST-NET-3): wasm has no UDP anyway, so the relay
# URL is the only route — the same shape a browser sees.
node web/smoke/run.mjs "$work/pkg" "$id@203.0.113.9:1#http://127.0.0.1:$relay_port"
