# Developer Setup

Everything needed to build and test zink on a fresh Linux machine (headless is
fine — no GUI tools required anywhere). Reproduces the exact toolchain used in
development; versions are pinned where the ecosystem makes that matter.

Two ways to get the toolchain: **Nix** (§0, reproducible, one command) or the
**manual rustup + downloads** path (§1 onward). The manual sections remain the
source of truth for *what* each target needs; the flake just assembles it.

## 0. Nix (recommended on NixOS / any machine with Nix + flakes)

`flake.nix` pins the whole toolchain via `rust-toolchain.toml` and
`flake.lock` — same Rust (1.97, edition 2024), same `wasm-bindgen` 0.2.126,
same Android SDK 34 / NDK 27.1. Three shells, layered so the common case is
light:

```sh
nix develop            # core + WASM: cargo build / nextest run / clippy / fmt, ./web/smoke/run.sh
nix develop .#desktop  # + webkit2gtk + tauri-cli — the Tauri desktop app
nix develop .#android  # + JDK 21 + Android SDK/NDK + aarch64 target (x86_64-linux only)
```

Each shell exports the env the corresponding manual section sets by hand (the
wasm clang bridge for `ring`, and the Android `JAVA_HOME`/`NDK_HOME`/linker
vars of §3.3/§3.5). The `default` and `desktop` shells work on both
`x86_64-linux` and `aarch64-linux`; the `android` shell is `x86_64-linux` only
(Google ships the NDK toolchain prebuilt for that host). First `.#android`
entry downloads the SDK (~1.5 GB); `cargo tauri android` then pulls Gradle
deps over the network as usual.

On a **non-NixOS host** (Nix installed on Ubuntu/TUXEDO/etc.), Nix's
glvnd/Mesa look for GPU drivers under `/run/opengl-driver` — a NixOS-only
path — so the desktop app would abort at startup with `Could not create
default EGL display: EGL_BAD_PARAMETER`. The `desktop` shell detects the
missing path and points EGL/GBM at the nixpkgs Mesa instead; nothing to do by
hand. (Note the shells are layered by *purpose*, not supersets: `.#android`
does not include the desktop GTK libs.)

The `desktop` shell also folds `GSETTINGS_SCHEMAS_PATH` into `XDG_DATA_DIRS`.
GIO only looks for GSettings schemas under `XDG_DATA_DIRS`; installed GTK apps
get that translation from `wrapGAppsHook`, but a dev shell has no wrapper, so
without it WebKitGTK's file picker (`<input type="file">`, e.g. choosing a
profile picture) kills the process with `No GSettings schemas are installed on
the system`. Again nothing to do by hand.

If you're not on Nix, follow the manual sections below instead.

## 1. Core (all crates, all tests)

- **Rust** (stable, ≥ 1.97, edition 2024) via [rustup](https://rustup.rs).
- That's it: `cargo build && cargo test` from the repo root.

```sh
cargo build
cargo test
cargo clippy --all-targets --all-features -- -D warnings
cargo fmt --all --check
```

## 2. WASM (browser client)

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.126 --locked
```

⚠️ The `wasm-bindgen` CLI version must **exactly match** the `wasm-bindgen`
crate version in `Cargo.lock` (currently 0.2.126) — check with
`cargo tree -i wasm-bindgen` after dependency bumps, and reinstall the CLI to
match.

Also Chromium and a matching `chromedriver` (set `CHROMEDRIVER` to its path
and `CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-runner`),
for the browser tier: `./web/smoke/run.sh` lints `zink-client` for wasm32,
starts a `zink-relay` on loopback, and runs `crates/zink-client/tests/browser.rs`
in headless Chromium — the IndexedDB store against the store contract, and two
wasm clients through the relay. Add `-- --nocapture` to see its timings.

The web app itself: `./app/ui/build-web.sh` builds the static bundle into
`app/dist-web/`; serve that directory with any static file server (§6 for a
public one). A deploy is replacing the directory's contents: `sw.js` carries
a hash of the bundle, so browsers that have the app pick the new one up on
their own (it takes over on the launch after it has downloaded).
`./web/e2e/run.sh` builds it and drives headless browsers through setup,
a camera scan of a contact code (a video file stands in for the camera), a
chat against a local relay, a setup from an invite link, then a redeploy and a launch with the host gone
(needs `python3` as well).

## 3. Android (native phone client)

No Android Studio needed — everything installs from the command line into
`~/android/`. Total download ≈ 1.5 GB.

### 3.1 JDK 21 (required by `sdkmanager` and Gradle)

```sh
mkdir -p ~/android && cd ~/android
curl -sL -o jdk.tar.gz \
  "https://api.adoptium.net/v3/binary/latest/21/ga/linux/x64/jdk/hotspot/normal/eclipse"
tar xzf jdk.tar.gz && rm jdk.tar.gz && mv jdk-21* jdk
```

### 3.2 Android SDK command-line tools + packages

```sh
cd ~/android
curl -sL -o cmdtools.zip \
  "https://dl.google.com/android/repository/commandlinetools-linux-13114758_latest.zip"
mkdir -p sdk/cmdline-tools
unzip -q cmdtools.zip -d sdk/cmdline-tools
mv sdk/cmdline-tools/cmdline-tools sdk/cmdline-tools/latest
rm cmdtools.zip

export JAVA_HOME=~/android/jdk
yes | sdk/cmdline-tools/latest/bin/sdkmanager --licenses
sdk/cmdline-tools/latest/bin/sdkmanager \
  "platform-tools" "platforms;android-36" "build-tools;35.0.0" "ndk;27.1.12297006"
```

⚠️ The `platforms;android-N` and `build-tools;N` versions must match what
`cargo tauri android`'s generated Gradle project requests — see
`app/src-tauri/gen/android/app/build.gradle.kts` (`compileSdk`/`targetSdk`)
and the Android Gradle Plugin version in `gen/android/build.gradle.kts`
(AGP picks a default build-tools). Currently AGP 8.11 → `compileSdk 36`,
`build-tools;35.0.0`. On this writable SDK a mismatch just makes Gradle
download the missing component on first build; **under the Nix flake (§0)
the SDK is read-only, so the flake must pin these exactly** — bump both
places together when Tauri/AGP moves.

### 3.3 Environment (add to your shell rc)

```sh
export JAVA_HOME="$HOME/android/jdk"
export ANDROID_HOME="$HOME/android/sdk"
export NDK_HOME="$ANDROID_HOME/ndk/27.1.12297006"
export PATH="$JAVA_HOME/bin:$ANDROID_HOME/platform-tools:$ANDROID_HOME/cmdline-tools/latest/bin:$PATH"
```

### 3.4 Rust target

```sh
rustup target add aarch64-linux-android   # 64-bit ARM — every modern phone
```

(Add `armv7-linux-androideabi`, `x86_64-linux-android` only if you need old
devices or an emulator.)

### 3.5 Smoke test the cross-compile

Tauri configures the NDK toolchain automatically during `tauri android build`;
for a raw `cargo` cross-build the three env vars below do the same job (the
`CC`/`AR` pair is what C-code build scripts like blake3's look for):

```sh
NDK_BIN="$NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$NDK_BIN/aarch64-linux-android24-clang"
export CC_aarch64_linux_android="$NDK_BIN/aarch64-linux-android24-clang"
export AR_aarch64_linux_android="$NDK_BIN/llvm-ar"

cargo build -p zink-protocol --target aarch64-linux-android   # all the crypto
cargo build -p zink-relay --lib --target aarch64-linux-android # iroh + tokio + ring
```

Both must finish clean — they prove the whole crypto and networking stack
cross-compiles before any app scaffolding enters the picture.

### 3.6 Building the app (`app/`)

```sh
cargo install tauri-cli --locked            # once
cd app/src-tauri
cargo tauri android init                    # once per checkout (generates gen/android)
cargo tauri android build --debug --target aarch64
# → gen/android/app/build/outputs/apk/universal/debug/app-universal-debug.apk
```

The webview UI is a Leptos crate (`app/ui`, wasm32-only) compiled into
`app/dist/pkg/` by `app/ui/build.sh` — the `wasm-bindgen` CLI of §2, no
extra toolchain. `tauri.conf.json` runs the script
automatically before `cargo tauri dev` / `build`; run it by hand after UI
changes if you sideload APKs some other way. `app/dto` holds the command
wire types shared by `app/src-tauri` and `app/ui`.

Notes:
- The app crate is **excluded from the workspace** — its *desktop* build needs
  system webkit2gtk (see [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/)
  for the `apt` packages; only needed on machines building the desktop app).
  Android builds need nothing beyond §3.1–3.4.
- Debug APKs are auto-signed and sideloadable; signed release builds are §3.8.
- The app's `Cargo.toml` sets `[profile.dev] debug = false, strip = "debuginfo"` —
  without it the debug APK is ~350 MB of Rust debuginfo. Debug via `adb logcat`.
- Gradle repackages APKs **in place**: after big dependency changes the APK can
  carry dead space from stale entries. `rm -rf gen/android/app/build/outputs`
  and rebuild to compact it.

### 3.7 Deploying to a phone

Two ways to get the APK onto a device:

**Over USB (adb):** enable *Developer options → USB debugging* on the phone,
then `adb devices` (or `adb pair` for wireless debugging), and
`adb install <apk>`.

**Over HTTP (no cable — how it's been done in dev):** serve the APK from the
build machine and download it on the phone's browser. From the repo root:

```sh
APK=app/src-tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-debug.apk
# serve just that file's directory on :8080 (Ctrl-C to stop — don't leave it running)
python3 -m http.server 8080 --directory "$(dirname "$APK")"
# on the phone, browse to http://<build-machine-ip>:8080/app-universal-debug.apk
```

Android warns about installing from an unknown source (debug builds are
sideloadable; "install anyway"). Reinstalling a newer build over the same
`identifier` upgrades in place — device key and data survive. **Stop the
server when done** (`Ctrl-C`, or `pkill -f 'http.server 8080'`) rather than
leaving a stray listener bound.

First launch (C4c) asks for two things: **notification permission**
(Android 13+) and the **battery-optimization exemption** — grant both, or
background delivery will stall under Doze (live-delivery.md §5). The
persistent "zink is connected" notification is the foreground service that
keeps live delivery running; it's minimum-importance and collapses out of
the way.

### 3.8 Making a signed release

Every block below is copy-paste as is: run them in order, in one terminal,
inside `nix develop .#android` (it provides `keytool`, `apksigner`, `zipalign`
and `adb`). The only value you ever type is the new version number in step 2.
Nothing stores the keystore password; `keytool` and `apksigner` prompt for it.

The keystore lives on the machine that signs, never on a shared build server.
If you build and sign on the same machine (the laptop), use the blocks as
they are. For a split setup, see the end of this section.

**1. Set up variables** (every session; run from anywhere in the repo):

```sh
cd "$(git rev-parse --show-toplevel)"
KS="$HOME/.local/share/zink-signing/zink-release.jks"
CONF=app/src-tauri/tauri.conf.json
ID=$(sed -n 's/.*"identifier": *"\([^"]*\)".*/\1/p' "$CONF")
UNSIGNED="$PWD/app/src-tauri/gen/android/app/build/outputs/apk/universal/release/app-universal-release-unsigned.apk"
BT=$(ls -d "$ANDROID_HOME"/build-tools/* | tail -1)
echo "app id: $ID   keystore: $KS"
```

**One-time: create the release keystore.** Refuses to overwrite an existing
one. `keytool` asks for the password and the certificate's name fields:

```sh
[ -e "$KS" ] && echo "keystore exists: $KS (see 'Recreating' below)" || {
  mkdir -p "$(dirname "$KS")" && chmod 700 "$(dirname "$KS")"
  keytool -genkeypair -v -keystore "$KS" \
    -alias zink -keyalg EC -groupname secp256r1 -validity 10000
  chmod 600 "$KS"
}
```

The name/organization fields build the certificate's Distinguished Name —
cosmetic, immutable, and embedded (publicly readable) in every signed APK;
a name or "zink" is fine. **Back up the keystore file and its password.**
Android identifies the app by this certificate forever: lose either and every
phone must uninstall and reinstall, wiping its device key. A new certificate,
even one made from the same key, counts as a different app.

**Recreating the keystore** (deliberately; every phone then needs the
uninstall in step 5):

```sh
rm -f "$KS"   # then rerun the create block above
```

**2. Bump the version.** Android derives `versionCode` from it
(major·1 000 000 + minor·1 000 + patch) and refuses an upgrade that doesn't
increase it. Type the new version here, and nowhere else:

```sh
grep -m1 '"version"' "$CONF"                       # the current one
NEW_VERSION=0.1.1
sed -i "0,/\"version\": *\"[^\"]*\"/s//\"version\": \"$NEW_VERSION\"/" "$CONF"
grep -m1 '"version"' "$CONF"                       # confirm
```

Skip this step on a first install or a reinstall after an uninstall. The
version only has to increase for an in-place upgrade.

**3. Build unsigned** (and check alignment: AGP already aligns when it
packages, so the check is belt-and-braces):

```sh
(cd app/src-tauri && cargo tauri android build --apk --target aarch64)
"$BT"/zipalign -c -P 16 4 "$UNSIGNED" && echo aligned
```

**4. Sign and verify** (prompts for the keystore password):

```sh
VERSION=$(sed -n '0,/"version"/s/.*"version": *"\([^"]*\)".*/\1/p' "$CONF")
SIGNED="$PWD/target/zink-$VERSION.apk"
mkdir -p target
"$BT"/apksigner sign --ks "$KS" --ks-key-alias zink --out "$SIGNED" "$UNSIGNED"
"$BT"/apksigner verify --print-certs "$SIGNED"
echo "signed: $SIGNED"
```

**5. Install over USB** (enable *Developer options → USB debugging* on the
phone):

```sh
adb devices
adb install -r "$SIGNED"
```

If it fails with `INSTALL_FAILED_UPDATE_INCOMPATIBLE`, the phone's build was
signed with a different key: a debug build, or a release from a keystore you
have since recreated. Uninstall and install fresh. **This wipes app data**:
the phone gets a new device identity and must re-pair (and be re-added to a
relay allow-list, §5):

```sh
adb uninstall "$ID" && adb install "$SIGNED"
```

Until a release keystore exists, phones run **debug** builds signed by
whichever machine built them (`~/.android/debug.keystore` is per machine), so
a debug build from a different machine is also a signature change.

**6. Distribute (optional):** attach the APK to a GitHub release, and phones
running [Obtainium](https://github.com/ImranR98/Obtainium) pointed at the
repo get notified and can install updates. Serving over HTTP as in §3.7 works
too. Either way, upgrades are protected by Android's same-signature rule.

```sh
gh release create "v$VERSION" "$SIGNED"
```

**Split build/sign machines.** Run steps 1–3 on the build machine. Then, on
the signing machine (needs only `apksigner`: `nix shell nixpkgs#apksigner`),
set `KS` as in step 1 and fetch the unsigned APK. `BUILD` and `REPO` are the
two values to fill in:

```sh
BUILD=zep; REPO=m/zink
UNSIGNED="$PWD/app-universal-release-unsigned.apk"
scp "$BUILD:$REPO/app/src-tauri/gen/android/app/build/outputs/apk/universal/release/app-universal-release-unsigned.apk" "$UNSIGNED"
```

Then run step 4 with `apksigner` instead of `"$BT"/apksigner`, and with
`VERSION` set by hand, since there's no checkout.

In-Gradle signing also works on a machine that holds the keystore: put a
`keystore.properties` at `app/src-tauri/gen/android/` (the path is
gitignored). It does store the password in a file, which this flow avoids:

```properties
keyAlias=zink
password=<keystore password>
storeFile=/absolute/path/to/zink-release.jks
```

Without it (the normal case), the release build emits
`app-universal-release-unsigned.apk`.

## 4. Optional

- **Node.js ≥ 20** — only for the browser/service-worker unit tests
  (`node --test`, see STYLE.md); no npm packages needed.

## 5. Deploying the relay

On any Linux server with a public IP — no domain, TLS, or root needed
(one `sudo` for lingering aside). Browser clients need more: §6.

```sh
cargo build --release -p zink-relay
cp target/release/zink-relay ~/.local/bin/
cp deploy/zink-relay.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now zink-relay
sudo loginctl enable-linger $USER     # start on boot without a login session
journalctl --user -u zink-relay | grep 'relay spec:'   # what clients paste
                                                       # into their profile
```

⚠️ The unit runs `~/.local/bin/zink-relay` — `cargo install` puts binaries in
`~/.cargo/bin`, which the service never looks at. Deploy with the `cp` above.
To verify what's actually deployed vs. built:

```sh
~/.local/bin/zink-relay --version      # what the service will run
target/release/zink-relay --version    # what you just built
journalctl --user -u zink-relay -n 5   # the running relay logs its version
                                       # + build commit on every start
```

- Data (mailboxes, blob cache, the relay's identity key) lives in
  `~/zink-relay-data`; the endpoint id, `--port 4400` (mailbox QUIC/UDP), and
  `--relay-port 4401` (embedded iroh relay server, plain HTTP/TCP — D0b peer
  rendezvous; clients home to it) are stable, so the printed relay spec
  `<id>@<ip:4400>#http://<ip>:4401` survives restarts and reboots. Since De2
  the relay also answers QUIC address discovery (QAD) on **UDP at the
  `--relay-port` number** (the same-port convention clients derive it by) —
  so 4400/udp, 4401/tcp **and 4401/udp** must all be reachable. QAD failing
  is soft but slow: clients fall back to the pre-De2 behavior (~3 s stall on
  every open, disco-only address discovery).
- New key files (`relay.key`, client `device.key`) are written `0600`. A key
  created before that change keeps its old mode — `chmod 600` it once.
- Abuse caps: 30-day mailbox retention, 1024 items **and 8 MiB** per mailbox,
  30-day blob TTL, 64 MiB max blob (oversized pushes are *evicted on the next
  sweep* — iroh-blobs 0.103 cannot reject a push mid-stream), and a **total
  blob budget** (default 2 GiB).
- **Bounding the data dir (R1/R2).** The relay prints both ceilings and their
  sum on every start, so you never read source to learn the worst case:

  ```
  mailboxes: allow-list /…/allowed-keys · max 128 · ≤ 8 MiB each → ≤ 1024 MiB total
  blobs: ungated pushes, ≤ 64 MiB each · budget 2048 MiB (oldest evicted first)
  → data dir bounded at ≈ 3072 MiB total
  ```

  `--blob-budget <MiB>` moves the blob half; `--max-mailboxes` the other.
  Blob pushes are **deliberately ungated** — a sender pushing an image for
  your friend is legitimate and will not be on any allow-list — so bytes,
  not identity, are what bound them. Over budget, the hourly sweep evicts
  oldest-pushed first. On a box running other services, also gate
  registration to people you know:

  ```sh
  # one hex key per line; '#' comments. `zink-cli pubkey <key-file>` prints one.
  printf '%s   # alice laptop\n' "$ALICE_KEY" >> ~/zink-relay-allowed
  # then add to the unit's ExecStart:
  #   --allow-list %h/zink-relay-allowed [--max-mailboxes 32]
  ```

  The file is **re-read on every registration**, so appending a friend takes
  effect immediately — no restart, no reload signal. A **missing or unreadable
  file permits nobody** (fails closed), so a typo'd path locks the relay down
  rather than silently reopening it. Without `--allow-list` the relay is open
  to any key and bounded only by `--max-mailboxes` (default 128), which is
  first-come-first-served — fine for a throwaway, not for a shared box.
- **Wakes.** A device may register a wake URL; the relay POSTs it (empty
  body) when that device's mail sits undrained. The URL is client-supplied,
  so the default policy is `https` to public addresses only, no redirects.
  To contact only the push gateways you choose, or none:

  ```sh
  # add to the unit's ExecStart, one of:
  #   --wake-hosts push.example.org
  #   --wake off
  ```

  The relay prints the policy in effect on start (`wakes: …`).
- **What the ceiling does *not* cover:** a full mailbox silently skips new
  deposits, so someone who fills a friend's 8 MiB can crowd out their real
  mail until they drain. Bounding storage is what creates that; the fix is
  SPEC §8's deferred capability grant, not a bigger cap. Reaching it needs
  their device key *and* their relay's dial string — i.e. their QR — so
  there is no internet-scannable surface today.

## 6. Hosting the web app

Two things on the public internet: a static file host with HTTPS for the
app, and a relay whose relay server answers at an `https://` URL. Whoever
hosts the app is trusted with its code (ADR 0005).

**The bundle.** Build it, or take it from a release:

```sh
./app/ui/build-web.sh                                   # → app/dist-web/
tar -czf "zink-web-$VERSION.tar.gz" -C app/dist-web .   # the release artifact
gh release upload "v$VERSION" "zink-web-$VERSION.tar.gz"
```

```sh
sudo mkdir -p /srv/zink-web
sudo tar -xzf "zink-web-$VERSION.tar.gz" -C /srv/zink-web
```

With Nix, `nix build .#zink-web` is the same directory as a package: a
server config takes it from this flake's `packages.<system>.zink-web` and
points its file server at the store path.

Any static host will do, at a hostname's root or under a path. To update,
replace the directory's contents: browsers that have the app fetch the new
one on their next launch and run it from the launch after.

**The relay.** Give it the URL the proxy will answer at, and the relay
port iroh clients expect when a URL names none:

```sh
zink-relay ~/zink-relay-data --port 4400 --relay-port 7842 \
  --public-url https://zink.example
```

Open 443/tcp, 4400/udp and 7842/udp. The `relay spec:` it prints now names
the `https://` URL; that spec (or its QR) is what users add.

⚠️ Moving a running relay to another `--relay-port` breaks the
`http://<ip>:<port>` URL in specs already handed out. To keep the old port,
forward 7842/udp to it instead.

**The proxy** (Caddy), one hostname for both — the app under `/app/`,
everything else to the relay:

```
zink.example {
	redir /app /app/
	handle_path /app/* {
		root * /srv/zink-web
		file_server
	}
	handle {
		reverse_proxy 127.0.0.1:7842
	}
}
```

Or a hostname each:

```
app.zink.example {
	root * /srv/zink-web
	file_server
}
relay.zink.example {
	reverse_proxy 127.0.0.1:7842
}
```

Another proxy must pass WebSocket upgrades through to the relay (the
`Upgrade` and `Connection` headers); Caddy does without being told.

**Check it:**

```sh
curl -s -o /dev/null -w '%{http_code}\n' https://zink.example/ping   # 200: the relay, through the proxy
curl -s -o /dev/null -w '%{http_code}\n' https://zink.example/app/   # 200: the app
```

Then open `https://zink.example/app/`, set up with the relay spec, and send
a friend the invite link from the Me screen.

**With `--allow-list`,** an invited friend is refused until their key is in
the file. Setup shows them the key when that happens; append it (§5) and
have them scan or paste your code again.

## 7. Deploying the push gateway

`zink-push` turns a relay's wake POST into an FCM push (project 14). One
gateway serves one app build: the one built against the same Firebase
project. It needs a host with HTTPS (a reverse proxy) and holds one secret.

Firebase, once:

1. [console.firebase.google.com](https://console.firebase.google.com) →
   **Add project**.
2. In the project: **Add app → Android**, package name `se.blankfors.zink`.
3. [console.cloud.google.com](https://console.cloud.google.com), same
   project → **IAM & Admin → Service accounts → Create service account**,
   role **Firebase Cloud Messaging API Admin**.
4. On that account: **Keys → Add key → Create new key → JSON**. This
   downloads the service-account JSON.

⚠️ That JSON is a credential: anyone holding it can send pushes as the app.
Do not put it in the repo. The key under Firebase's own **Project settings →
Service accounts** also works but administers the whole project; do not use
it here.

With Nix, `nix build .#zink-push` is the binary as a package, for a server
config to run with the JSON as a secret it manages. Otherwise, on the
gateway host:

```sh
cargo build --release -p zink-push
cp target/release/zink-push ~/.local/bin/
mkdir -p ~/zink-push && chmod 700 ~/zink-push
install -m 600 /path/to/downloaded-key.json ~/zink-push/service-account.json
cp deploy/zink-push.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now zink-push
sudo loginctl enable-linger $USER
journalctl --user -u zink-push -n 5    # version, project id, listen address
```

Reverse proxy: forward `https://<push-host>/` to `127.0.0.1:4410`.

Check it:

```sh
curl -i -X POST https://<push-host>/fcm/not-a-real-token
journalctl --user -u zink-push -n 3
```

- `502` with `fcm: 400` in the log: Google accepted the key and refused the
  made-up token. The gateway works.
- `502` with `token endpoint: …` in the log: Google refused the key.
- `204`: sent (only with a real token from an installed app).
- `410`: the token is dead; a relay forgets the wake URL on this answer.

The wake URL an app registers is `https://<push-host>/fcm/<its token>`. A
relay run with `--wake-hosts` must list `<push-host>`.
