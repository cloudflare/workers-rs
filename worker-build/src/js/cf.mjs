// worker-build's helper for cf projects, run by node with the project's cf:
// loads cloudflare.config.ts and writes the Build Output (.cloudflare/output/v1)
// that `cf deploy --prebuilt` deploys and `cf dev` serves.
//
//   node cf.mjs <project dir> <bundle dir> <worker-build version> [<mode>]
//
// The default Worker's modules are the bundle dir's .js, .mjs and .wasm files,
// with index.js as the main module.
import { createRequire } from "node:module";
import { existsSync, readFileSync, realpathSync } from "node:fs";
import { copyFile, mkdir, readdir } from "node:fs/promises";
import { dirname, join, relative, sep } from "node:path";
import { pathToFileURL } from "node:url";

const [project, bundle, version, mode] = process.argv.slice(2);
const configFile = join(project, "cloudflare.config.ts");

// pkgDir is the directory of the package `name` as `from` resolves it: cf from
// the project, and cf's own dependencies from cf, wherever the package manager
// put them.
function pkgDir(name, from) {
  for (const dir of createRequire(join(from, "noop.js")).resolve.paths(name) ?? []) {
    const d = join(dir, name);
    if (existsSync(join(d, "package.json"))) return realpathSync(d);
  }
  throw new Error(`no ${name} found from ${from}: install cf in the project (npm install --save-dev cf)`);
}

async function importPkg(dir) {
  const pkg = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
  const dot = pkg.exports?.["."];
  const entry = typeof dot === "string" ? dot : (dot?.import ?? dot?.default ?? pkg.main);
  return import(pathToFileURL(join(dir, entry)).href);
}

const cf = pkgDir("cf", project);
const { loadAndParseConfig } = await importPkg(pkgDir("@cloudflare/config", cf));
const out = await importPkg(pkgDir("@cloudflare/build-output-utils", cf));

const { result } = await loadAndParseConfig(configFile, { isPreview: false, mode: mode || undefined });
if (!result.success) {
  const issues = result.error.issues.map((i) => `  ${i.path.join(".") || "(root)"}: ${i.message}`);
  console.error(`${configFile} is not a valid config:\n${issues.join("\n")}`);
  process.exit(1);
}
const { worker, containers, ...settings } = result.data;
if (containers?.length) {
  console.error(`${configFile} declares containers, which worker-build doesn't build`);
  process.exit(1);
}

const modules = {};
for (const entry of await readdir(bundle, { recursive: true, withFileTypes: true })) {
  if (!entry.isFile()) continue;
  const path = relative(bundle, join(entry.parentPath, entry.name)).split(sep).join("/");
  // worker/shim.mjs is an alias of index.js kept for older wrangler configs.
  if (path.startsWith("worker/")) continue;
  const type = /\.m?js$/.test(path) ? "esm" : path.endsWith(".wasm") ? "wasm" : null;
  if (type) modules[path] = { type };
}
if (modules["index.js"]?.type !== "esm") {
  console.error(`${bundle} has no index.js`);
  process.exit(1);
}

await out.cleanBuildOutputDir(project);
await out.writeRootConfig({
  root: project,
  settings,
  buildContext: { isPreview: false, ...(mode ? { mode } : {}) },
  producer: { name: "worker-build", version },
});
const bundleDir = out.getWorkerBundleDir(project);
for (const path of Object.keys(modules)) {
  await mkdir(dirname(join(bundleDir, path)), { recursive: true });
  await copyFile(join(bundle, path), join(bundleDir, path));
}
await out.writeWorkerConfig({
  root: project,
  config: worker,
  manifest: { type: "complete", mainModule: "index.js", modules },
});
