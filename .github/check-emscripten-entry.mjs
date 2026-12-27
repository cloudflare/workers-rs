// Starts an Emscripten bundle with its own `index.js` as the Worker's main
// module, as wrangler runs it (the compat suite wraps the bundle in an entry
// of its own), and checks that it serves and that the runtime found the
// module's CPU-limit signal.
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join, resolve, sep } from "node:path";
import { Miniflare } from "miniflare";

const dir = resolve(process.argv[2]);
const modules = {};
for (const path of readdirSync(dir, { recursive: true, encoding: "utf8" })) {
  const file = join(dir, path);
  if (!/\.(wasm|m?js)$/.test(path) || !statSync(file).isFile()) continue;
  const bytes = readFileSync(file);
  modules[path.replaceAll(sep, "/")] = path.endsWith(".wasm")
    ? { type: "wasm", contents: new Uint8Array(bytes) }
    : { type: "esm", contents: bytes.toString("utf8") };
}
const flags = readFileSync(join(dir, "compat-flags"), "utf8").split("\n").filter(Boolean);
const mf = new Miniflare({
  workers: [
    {
      config: {
        name: "emscripten-entry",
        compatibilityDate: "2026-03-17",
        compatibilityFlags: flags,
        manifest: { mainModule: "index.js", modulesRoot: dir, modules },
      },
    },
  ],
});
try {
  const response = await mf.dispatchFetch("http://localhost/signal/poll");
  const body = await response.text();
  if (response.status !== 200 || !body.startsWith("true:")) {
    throw new Error(`/signal/poll answered ${response.status}: ${body}`);
  }
  console.log(`/signal/poll: ${body}`);
} finally {
  await mf.dispose();
}
