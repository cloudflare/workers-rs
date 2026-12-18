// Regenerates worker-build/src/hints/sdk.txt from the functions this example's
// first requests compile.
//
//   WORKERD_BIN=/path/to/workerd node examples/compile-hints/regenerate.mjs
import { execFileSync, spawn } from "node:child_process";
import { cpSync, existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import net from "node:net";
import { tmpdir } from "node:os";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";

const EXAMPLE = dirname(fileURLToPath(import.meta.url));
const ROOT = join(EXAMPLE, "../..");
const SDK = join(ROOT, "worker-build/src/hints/sdk.txt");
const CRATE = "compile_hints";
const PORT = Number(process.env.PORT ?? 8791);
// The MSRV, the pinned toolchain and stable, so the list matches what users build with.
const msrv = readFileSync(join(ROOT, "Cargo.toml"), "utf8").match(/^rust-version = "([\d.]+)"/m)[1];
const pinned = readFileSync(join(ROOT, "rust-toolchain.toml"), "utf8").match(/^channel = "([^"]+)"/m)[1];
const TOOLCHAINS = process.env.TOOLCHAINS?.split(/\s+/).filter(Boolean) ?? [
  ...new Set([msrv.split(".").length === 2 ? `${msrv}.0` : msrv, pinned, "stable"]),
];
const REQUESTS = [
  ["GET", "/"],
  ["GET", "/user/42"],
  ["GET", "/headers"],
  ["GET", "/fetch"],
  ["POST", "/order", '{"user":"u1","items":[{"qty":1,"price":9.5},{"qty":2,"price":10.5}]}'],
];

const workerd =
  process.env.WORKERD_BIN ??
  (existsSync(join(ROOT, "node_modules/.bin/workerd")) ? join(ROOT, "node_modules/.bin/workerd") : "workerd");

const found = new Set();
for (const toolchain of TOOLCHAINS) {
  const env = { ...process.env, RUSTUP_TOOLCHAIN: toolchain };
  execFileSync("cargo", ["run", "-q", "-p", "worker-build", "--bin", "worker-build", "--", "--no-compile-hints", "--release"], {
    cwd: EXAMPLE,
    env,
    stdio: ["ignore", process.stderr, "inherit"],
  });
  const wasm = readFileSync(join(EXAMPLE, "build/index_bg.wasm"));
  const names = functionNames(wasm);
  if (names.size === 0) throw new Error("index_bg.wasm has no name section");
  const compiled = await trace();
  let added = 0;
  for (const f of compiled) {
    const name = names.get(f);
    if (name === undefined) continue;
    const n = normalize(name);
    if (isNumbered(n) || mentionsCrate(n)) continue;
    if (!found.has(n)) added++;
    found.add(n);
  }
  console.error(`${toolchain}: ${compiled.size} functions compiled, ${added} new names`);
}

const header = readFileSync(SDK, "utf8").match(/^(#.*\n)*/)[0];
const sorted = [...found].sort((a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b)));
writeFileSync(SDK, header + sorted.map((n) => n + "\n").join(""));
console.error(`${relative(ROOT, SDK)}: ${sorted.length} names`);

// Runs the build in workerd, sends REQUESTS, and returns what V8 compiled.
async function trace() {
  const dir = mkdtempSync(join(tmpdir(), "compile-hints-"));
  try {
    cpSync(join(EXAMPLE, "build"), dir, { recursive: true });
    writeFileSync(join(dir, "email-stub.js"), "export default { EmailMessage: class EmailMessage {} };\n");
    writeFileSync(join(dir, "config.capnp"), config(dir));
    const child = spawn(workerd, ["serve", "--experimental", "config.capnp"], {
      cwd: dir,
      stdio: ["ignore", "pipe", "pipe"],
    });
    let log = "";
    child.stdout.on("data", (d) => (log += d));
    child.stderr.on("data", (d) => (log += d));
    const exited = new Promise((r) => child.on("exit", r));
    try {
      for (let i = 0; !(await listening()); i++) {
        if (i > 1200 || child.exitCode !== null) throw new Error(`workerd isn't listening on ${PORT}:\n${log}`);
        await new Promise((r) => setTimeout(r, 50));
      }
      for (const [method, path, body] of REQUESTS) {
        const res = await fetch(`http://127.0.0.1:${PORT}${path}`, {
          method,
          body,
          headers: body ? { "content-type": "application/json" } : {},
          signal: AbortSignal.timeout(60_000),
        });
        await res.text();
        if (res.status !== 200) throw new Error(`${method} ${path}: ${res.status}\n${log}`);
      }
      await new Promise((r) => setTimeout(r, 500));
    } finally {
      child.kill();
      await exited;
    }
    const byModule = new Map();
    for (const [, mod, f] of log.matchAll(/Compiled function (0x[0-9a-f]+)#(\d+) using Liftoff/g)) {
      if (!byModule.has(mod)) byModule.set(mod, new Set());
      byModule.get(mod).add(Number(f));
    }
    const compiled = [...byModule.values()].sort((a, b) => b.size - a.size)[0];
    if (!compiled) throw new Error(`workerd traced no Wasm compilation:\n${log}`);
    return compiled;
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

function listening() {
  return new Promise((r) => {
    const s = net.connect(PORT, "127.0.0.1");
    s.on("connect", () => (s.destroy(), r(true)));
    s.on("error", () => r(false));
  });
}

// A workerd config serving the build's modules, the entry point first.
function config(dir) {
  const modules = [];
  const walk = (rel) => {
    for (const e of readdirSync(join(dir, rel), { withFileTypes: true })) {
      const path = rel ? `${rel}/${e.name}` : e.name;
      // worker/shim.mjs only re-exports index.js.
      if (e.isDirectory()) path !== "worker" && walk(path);
      else if (/\.(m?js|wasm)$/.test(path) && path !== "email-stub.js") modules.push(path);
    }
  };
  walk("");
  modules.sort((a, b) => (a === "index.js" ? -1 : b === "index.js" ? 1 : a < b ? -1 : a > b ? 1 : 0));
  const list = modules
    .map((m) => `(name = "${m}", ${m.endsWith(".wasm") ? "wasm" : "esModule"} = embed "${m}")`)
    .join(",\n      ");
  return `using Workerd = import "/workerd/workerd.capnp";
const config :Workerd.Config = (
  services = [
    (name = "main", worker = (
      modules = [
      ${list}
      ],
      compatibilityDate = "2026-03-17",
      compatibilityFlags = ["nodejs_compat"],
      globalOutbound = "local",
    )),
    (name = "local", network = (allow = ["local"])),
  ],
  sockets = [(name = "http", address = "127.0.0.1:${PORT}", http = (), service = "main")],
  v8Flags = ["--trace-wasm-compilation-times"],
  extensions = [(modules = [
    (name = "cloudflare-internal:email", esModule = embed "email-stub.js", internal = true),
  ])],
);
`;
}

// Same as normalize in hints.rs.
function normalize(name) {
  return name
    .replace(/\.\d+$/, "")
    .replace(/::h[0-9a-f]{16}(?= |$)/g, "")
    .replace(/\[[0-9a-f]{8,16}\]/g, "");
}

// wasm-bindgen names some functions by a counter, which changes between builds.
function isNumbered(name) {
  return /^[A-Z][A-Za-z0-9]*\(/.test(name) || name.includes("__wasm_bindgen_func_elem_") || name.includes("wrapper_");
}

// The example's own functions, whose paths start with its crate name.
function mentionsCrate(name) {
  return new RegExp(`(^|[^A-Za-z0-9_])${CRATE}::`).test(name);
}

// A module's name section: function index -> name.
function functionNames(b) {
  let i = 8;
  const leb = () => {
    let v = 0;
    for (let s = 0; ; s += 7) {
      const c = b[i++];
      v += (c & 0x7f) * 2 ** s;
      if (c < 0x80) return v;
    }
  };
  const names = new Map();
  while (i < b.length) {
    const id = b[i++];
    const end = leb() + i;
    if (id === 0) {
      const l = leb();
      const name = b.subarray(i, i + l).toString();
      i += l;
      while (name === "name" && i < end) {
        const sub = b[i++];
        const subEnd = leb() + i;
        if (sub === 1) {
          for (let n = leb(); n > 0; n--) {
            const f = leb();
            const l = leb();
            names.set(f, b.subarray(i, i + l).toString());
            i += l;
          }
        }
        i = subEnd;
      }
    }
    i = end;
  }
  return names;
}
