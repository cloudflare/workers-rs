// Takes the pre-init snapshot of an Emscripten build with its own JS glue:
//
//   node emscripten_pre_init.mjs <config.json>
//
// The glue is loaded as it is, from a directory that holds it, its snippets
// and the module. wasm-bindgen's glue hands the snapshot to the function at
// `globalThis[Symbol.for(config.hook)]` right after the pre-init functions
// ran; this saves it there and stops the glue, so nothing after pre-init
// runs. Emscripten's C runtime imports the functions call (heap growth,
// clocks) are answered by the glue itself; every call is logged with its
// result and a digest of the memory after it, so two runs can be compared.
// A pre-init function that calls one of wasm-bindgen's imports, or changes a
// mutable global or a table's size, makes the glue abort with a message
// naming it, which this prints.
//
// It needs Node 22.15 or later. The glue loads the module with `import
// source`, which Node only parses from 24, so the hooks below turn each such
// import into the `WebAssembly.Module` it stands for.
//
// The config has:
//   glue      the glue's path, in the directory above
//   hook      the `Symbol.for` key of the snapshot hook
//   seed      which variant of the environment to run in (see `perturb`)
//   wasm      the module the glue loads; the random numbers the glue hands
//             out are drawn from its hash
//   acorn     the directory with Emscripten's `acorn` package, to read the
//             glue's imports
//   out       { snapshot, state }: where to write the snapshot and the rest
import fs from "node:fs";
import path from "node:path";
import nodeModule from "node:module";
import nodeCrypto from "node:crypto";
import { pathToFileURL, fileURLToPath } from "node:url";

// `module.registerHooks`, which loads the glue's imports in-thread, came in
// Node 22.15.
const { registerHooks } = nodeModule;
if (typeof registerHooks !== "function") {
  process.stderr.write(
    `pre-init: the snapshot of an Emscripten build needs Node 22.15 or later, for ` +
      `module.registerHooks, but this is Node ${process.versions.node} (set NODE_BIN to a ` +
      `newer one)\n`,
  );
  process.exit(1);
}
const { hash } = nodeCrypto;

const config = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));

function fail(message) {
  process.stderr.write(`${message}\n`);
  process.exit(1);
}

// Emscripten's JS parser, loaded the first time a module needs reading.
let acornModule;
function acorn() {
  if (!acornModule) {
    const require = nodeModule.createRequire(path.join(config.acorn, "worker-build.js"));
    acornModule = require("acorn");
  }
  return acornModule;
}
const ACORN_OPTIONS = { ecmaVersion: "latest", sourceType: "module" };

// `import source x from "./m.wasm"` binds `x` to the compiled module, which
// is what `new WebAssembly.Module` of the file's bytes gives. Node before 24
// can't parse the import, and acorn needs a plugin that not every emsdk
// ships, so each one is found with acorn's tokenizer, which knows strings,
// comments and regexes apart from code, and replaced by that.
const compileFor = Symbol.for("worker-build.pre-init.compile");
globalThis[compileFor] = (url) => new WebAssembly.Module(fs.readFileSync(new URL(url)));

function withoutSourceImports(source, url) {
  if (!source.includes("source")) return source;
  const tokens = [...acorn().tokenizer(source, ACORN_OPTIONS)];
  const name = (token, value) =>
    token?.type.label === "name" && (value === undefined || token.value === value);
  let out = "";
  let at = 0;
  for (let i = 0; i < tokens.length; i++) {
    const [keyword, phase, binding, from, specifier, semicolon] = tokens.slice(i, i + 6);
    if (
      keyword.type.keyword !== "import" ||
      !name(phase, "source") ||
      !name(binding) ||
      !name(from, "from") ||
      specifier?.type.label !== "string"
    ) {
      continue;
    }
    const target = new URL(specifier.value, url).href;
    out += source.slice(at, keyword.start);
    out += `const ${binding.value} = globalThis[Symbol.for("worker-build.pre-init.compile")](` +
      `${JSON.stringify(target)});`;
    at = semicolon?.type.label === ";" ? semicolon.end : specifier.end;
    i += 4;
  }
  return out + source.slice(at);
}

// What the glue imports from outside its directory (`cloudflare:workers`, an
// npm package) only exists in a Worker. Each such module is replaced by one
// with the same exports, each of which throws when it's used. The glue only
// calls them from bindings, which pre-init can't reach, but it has to load.

const STUB = "worker-build-pre-init-stub:";
// The directory with the glue: only its modules' imports are replaced.
const appUrl = pathToFileURL(fs.realpathSync(path.dirname(config.glue)) + path.sep).href;
const isPlatform = (specifier) =>
  !/^(\.{0,2}\/|file:|node:|data:)/.test(specifier) && !path.isAbsolute(specifier);

function importedNames(parentUrl, specifier) {
  const source = withoutSourceImports(fs.readFileSync(fileURLToPath(parentUrl), "utf8"), parentUrl);
  const program = acorn().parse(source, ACORN_OPTIONS);
  const names = new Set();
  for (const node of program.body) {
    if (node.source?.value !== specifier) continue;
    if (node.type === "ImportDeclaration") {
      for (const s of node.specifiers) {
        if (s.type === "ImportDefaultSpecifier") names.add("default");
        if (s.type === "ImportSpecifier") names.add(s.imported.name ?? s.imported.value);
      }
    } else if (node.type === "ExportNamedDeclaration") {
      for (const s of node.specifiers) names.add(s.local.name ?? s.local.value);
    }
  }
  return [...names];
}

const stubFor = Symbol.for("worker-build.pre-init.stub");
globalThis[stubFor] = function stub(what) {
  const unavailable = () => {
    throw new Error(`${what} only exists in a Worker, not while pre-init's snapshot is taken`);
  };
  return new Proxy(unavailable, {
    get: (target, key) =>
      typeof key === "symbol" ? target[key] : globalThis[stubFor](`${what}.${key}`),
    construct: unavailable,
  });
};

registerHooks({
  resolve(specifier, context, nextResolve) {
    if (!isPlatform(specifier) || !context.parentURL?.startsWith(appUrl)) {
      return nextResolve(specifier, context);
    }
    const query = new URLSearchParams({ specifier, parent: context.parentURL });
    return { url: `${STUB}?${query}`, shortCircuit: true };
  },
  load(url, context, nextLoad) {
    if (!url.startsWith(STUB)) {
      const loaded = nextLoad(url, context);
      if (loaded.format !== "module" || !url.startsWith("file:")) return loaded;
      return { ...loaded, source: withoutSourceImports(String(loaded.source), url) };
    }
    const query = new URLSearchParams(url.slice(STUB.length + 1));
    const specifier = query.get("specifier");
    const lines = importedNames(query.get("parent"), specifier).map((name, i) => {
      const what = JSON.stringify(`${specifier}'s ${name}`);
      return `const v${i} = globalThis[Symbol.for("worker-build.pre-init.stub")](${what});\n` +
        `export { v${i} as ${JSON.stringify(name)} };`;
    });
    return { format: "module", source: lines.join("\n"), shortCircuit: true };
  },
});

// The environment the glue answers imports from, which the two runs
// change: the clocks, the time zone and the working directory. The state a
// pre-init leaves mustn't depend on any of them, since the snapshot would
// keep the build machine's. Random numbers are drawn from a hash of the
// module, the same in both runs and in every build of it: a snapshot keeps
// the ones pre-init drew, which any instance could have drawn (Rust's hash
// maps seed themselves from them), and the build stays reproducible.
let drewRandom = false;
function perturb(seed, random) {
  let block = 0;
  let pool = new Uint8Array(0);
  const nextByte = () => {
    if (!pool.length) {
      pool = new Uint8Array(
        hash("sha256", Buffer.concat([Buffer.from(random, "hex"), Buffer.from(String(block++))]), "buffer"),
      );
    }
    const byte = pool[0];
    pool = pool.subarray(1);
    return byte;
  };
  const shift = seed * 1_000_000_000_000;
  const now = Date.now;
  const RealDate = Date;
  class ShiftedDate extends RealDate {
    constructor(...args) {
      super(...(args.length ? args : [now() + shift]));
    }
    static now() {
      return now() + shift;
    }
  }
  globalThis.Date = ShiftedDate;
  const performanceNow = performance.now.bind(performance);
  performance.now = () => performanceNow() + shift;
  const hrtime = process.hrtime.bigint;
  process.hrtime.bigint = () => hrtime() + BigInt(shift) * 1_000_000n;
  Math.random = () => {
    drewRandom ||= inPreInit;
    let value = 0;
    for (let i = 0; i < 6; i++) value = value * 256 + nextByte();
    return value / 2 ** 48;
  };
  crypto.getRandomValues = (view) => {
    drewRandom ||= inPreInit;
    const bytes = new Uint8Array(view.buffer, view.byteOffset, view.byteLength);
    for (let i = 0; i < bytes.length; i++) bytes[i] = nextByte();
    return view;
  };
  process.env.TZ = seed % 2 ? "UTC" : "Pacific/Chatham";
  const cwd = fs.mkdtempSync(path.join(path.dirname(config.out.state), `cwd-${seed}-`));
  process.chdir(cwd);
  process.on("exit", () => fs.rmSync(cwd, { recursive: true, force: true }));
}

// Emscripten prints what it aborts with, then throws it. The module's own
// exception handling can catch what it throws and trap later, so the first
// message printed is the one reported, below.
const consoleError = console.error;
let aborted;
console.error = (...args) => {
  const line = args.join(" ");
  if (line.startsWith("Aborted(")) aborted ??= line;
  else consoleError(...args);
};

const STOP = Symbol("pre-init done");
// Set from the module's instantiation until the snapshot: the calls the
// state can depend on.
let inPreInit = false;
let memory;
const calls = [];

const memoryDigest = () => hash("sha256", new Uint8Array(memory.buffer), "hex");

function wrapImport(name, value) {
  if (typeof value !== "function") return value;
  // The glue isn't minified, so its functions keep the names of Emscripten's
  // library functions, which say more than the module's import names.
  const what = value.name || name;
  return function (...args) {
    const result = value.apply(this, args);
    if (inPreInit && memory) {
      calls.push({
        import: what,
        args: args.map(String),
        result: String(result),
        memory: memoryDigest(),
      });
    }
    return result;
  };
}

globalThis[Symbol.for(config.hook)] = (snapshot) => {
  inPreInit = false;
  fs.writeFileSync(config.out.snapshot, snapshot);
  fs.writeFileSync(config.out.state, JSON.stringify({ calls, drewRandom }));
  throw STOP;
};

const instantiate = WebAssembly.instantiate;
WebAssembly.instantiate = async function (source, imports) {
  const wrapped = {};
  for (const [module, fields] of Object.entries(imports ?? {})) {
    wrapped[module] = {};
    for (const [name, value] of Object.entries(fields)) {
      if (value instanceof WebAssembly.Memory) memory = value;
      wrapped[module][name] = wrapImport(name, value);
    }
  }
  const result = await instantiate.call(WebAssembly, source, wrapped);
  const instance = result instanceof WebAssembly.Instance ? result : result.instance;
  memory = Object.values(instance.exports).find((e) => e instanceof WebAssembly.Memory) ?? memory;
  inPreInit = true;
  return result;
};

function failWith(error) {
  if (error === STOP) process.exit(0);
  const message = String(aborted ?? error?.message ?? error).replace(/^Aborted\((.*)\)$/s, "$1");
  // wasm-bindgen's messages, for a JS call or a changed global or table.
  if (message.startsWith("pre-init: ")) fail(message);
  fail(
    error instanceof WebAssembly.RuntimeError
      ? `pre-init trapped: ${message}`
      : `pre-init: the glue failed before the snapshot: ${error?.stack ?? error}`,
  );
}
process.on("unhandledRejection", failWith);
process.on("uncaughtException", failWith);

perturb(config.seed, hash("sha256", fs.readFileSync(config.wasm), "hex"));
try {
  await import(pathToFileURL(config.glue));
} catch (e) {
  failWith(e);
}
fail("pre-init: the glue started without taking the snapshot");
