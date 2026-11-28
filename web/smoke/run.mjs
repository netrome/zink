// Runs the wasm smoke (crates/zink-client/src/wasm_smoke.rs) under Node.
// Usage: node run.mjs <pkg-dir> <relay-spec>
import { createRequire } from "node:module";
import { resolve } from "node:path";

const [pkg, spec] = process.argv.slice(2);
const { smoke } = createRequire(import.meta.url)(resolve(pkg, "zink_client.js"));
const deadline = setTimeout(() => {
  console.error("wasm smoke: FAILED: no result after 60 s");
  process.exit(1);
}, 60_000);
try {
  console.log(`wasm smoke: ok — ${await smoke(spec)}`);
  clearTimeout(deadline);
  process.exit(0);
} catch (error) {
  console.error(`wasm smoke: FAILED: ${error?.message ?? error}`);
  process.exit(1);
}
