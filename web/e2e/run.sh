#!/bin/sh
# The web shell, end to end, in headless Chromium: builds the web bundle,
# starts a real zink-relay and a static file server on loopback, and runs
# web/e2e/chat.py against them. Needs the dev shell plus python3 (the
# WebDriver client and the file server). Exits non-zero on any failure.
set -eu
cd "$(dirname "$0")/../.."

work=$(mktemp -d)
pids=
cleanup() {
  # shellcheck disable=SC2086
  [ -n "$pids" ] && kill $pids 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT

app/ui/build-web.sh
cargo build -q -p zink-relay

# Six ports derived from this process, so parallel runs do not collide:
# a relay's mailbox (UDP) and relay server, the same for a second relay,
# the app's file server, chromedriver.
port=$((21000 + $$ % 10000))
relay_port=$((port + 1))
app_port=$((port + 2))
driver_port=$((port + 3))
closed_port=$((port + 4))
closed_relay_port=$((port + 5))

target/debug/zink-relay "$work/relay" --port "$port" --relay-port "$relay_port" \
  >"$work/relay.log" 2>&1 &
pids="$pids $!"
# A second relay that gives nobody a mailbox: its allow-list is empty.
: >"$work/nobody"
target/debug/zink-relay "$work/closed" --port "$closed_port" --relay-port "$closed_relay_port" \
  --allow-list "$work/nobody" >"$work/closed.log" 2>&1 &
pids="$pids $!"
# A copy of the bundle, as a host would hold it: the run deploys a new
# version into it, and then takes the host away. Served from a sub-path,
# which a bundle that named its files from the host's root would not survive.
mkdir "$work/host"
cp -r app/dist-web "$work/host/app"
(cd "$work/host" && exec python3 -m http.server "$app_port" --bind 127.0.0.1 >/dev/null 2>&1) &
pids="$pids $!"
echo $! >"$work/app-host.pid"
"${CHROMEDRIVER:-chromedriver}" --port="$driver_port" >"$work/driver.log" 2>&1 &
pids="$pids $!"

# The endpoint id a relay printed to its log, once it has.
endpoint_id() {
  for _ in $(seq 1 100); do
    found=$(sed -n 's/^ *endpoint id: //p' "$1")
    [ -n "$found" ] && { echo "$found"; return; }
    sleep 0.1
  done
  echo "relay printed no endpoint id" >&2
  cat "$1" >&2
  exit 1
}
id=$(endpoint_id "$work/relay.log")
closed_id=$(endpoint_id "$work/closed.log")
for _ in $(seq 1 100); do
  python3 -c "import urllib.request; urllib.request.urlopen('http://127.0.0.1:$driver_port/status', timeout=1)" \
    2>/dev/null && break
  sleep 0.1
done

# A dead mailbox socket: a browser has no UDP, so the relay URL is the route.
python3 web/e2e/chat.py "http://127.0.0.1:$driver_port" "http://127.0.0.1:$app_port/app/" \
  "$id@203.0.113.9:1#http://127.0.0.1:$relay_port" "$work" \
  "$closed_id@203.0.113.9:1#http://127.0.0.1:$closed_relay_port"
