// Builds both Workers, serves them under `wrangler dev` on port 9041 and
// checks each route of the caller.
//
//   WORKER_BUILD=.../worker-build WASM_BINDGEN_BIN=.../wasm-bindgen \
//   WRANGLER=.../wrangler node test/run.mjs
import { spawn, spawnSync } from "node:child_process";
import { rmSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const port = Number(process.env.PORT ?? 9041);
// How long `wrangler dev` may take to be ready, and each request to answer.
const startupTimeout = Number(process.env.STARTUP_TIMEOUT_MS ?? 120_000);
const requestTimeout = Number(process.env.REQUEST_TIMEOUT_MS ?? 30_000);
const env = { ...process.env, WRANGLER_SEND_METRICS: "false", NO_UPDATE_NOTIFIER: "1" };

const cases = [
  ["/greet", "Hello, Ada"],
  ["/add", "5"],
  ["/factorial", "2432902008176640000"],
  ["/describe", "tea 2"],
  ["/fail", "RangeError too big"],
  ["/fail-rust", "Error: from rust"],
  ["/missing", 'TypeError: The RPC receiver does not implement the method "nope".'],
  ["/dynamic", "Some(9.0)"],
  ["/serde", "cake 1"],
  ["/pipeline", "15"],
  ["/pipeline-dynamic", "Some(3.0)"],
  [
    "/chain-failed",
    Array(3).fill("TypeError: RPC property `missing` is not callable (found undefined)").join(" | "),
  ],
  ["/target", "103 | Error: RPC stub used after being disposed."],
  ["/target-param", "8 freed 1"],
  ["/date", "1700000001000"],
  ["/bytes", "[250, 3, 2, 1]"],
  ["/map", "size=4 l=Some(2.0)"],
  ["/stream-out", "3 2 1 "],
  ["/stream-in", "15"],
  ["/callback", "41"],
  ["/do?name=run", "1"],
  ["/do-via-entrypoint?name=run", "11"],
  ["/do?name=run", "12"],
  ["/exports", "Hello, self"],
];

if (!process.argv.includes("--no-build")) {
  for (const worker of ["callee", "caller"]) {
    const built = spawnSync(env.WORKER_BUILD ?? "worker-build", ["--dev", "--no-opt"], {
      cwd: join(root, worker),
      env,
      stdio: "inherit",
    });
    if (built.status !== 0) process.exit(1);
  }
}

// The Durable Object counts start from zero on each run.
rmSync(join(root, ".wrangler/test-state"), { recursive: true, force: true });
const wrangler = spawn(
  env.WRANGLER ?? "wrangler",
  [
    "dev",
    "-c", "caller/wrangler.toml",
    "-c", "callee/wrangler.toml",
    "--port", String(port),
    "--inspector-port", String(port + 1),
    "--ip", "127.0.0.1",
    "--persist-to", ".wrangler/test-state",
    "--show-interactive-dev-session=false",
  ],
  { cwd: root, env, stdio: ["ignore", "pipe", "pipe"] },
);
let log = "";
const ready = new Promise((resolve, reject) => {
  const read = (chunk) => {
    log += chunk;
    if (log.includes("Ready on")) resolve();
  };
  wrangler.stdout.on("data", read);
  wrangler.stderr.on("data", read);
  wrangler.on("exit", (code) => reject(new Error(`wrangler exited with ${code}\n${log}`)));
  setTimeout(
    () => reject(new Error(`wrangler dev not ready after ${startupTimeout} ms\n${log}`)),
    startupTimeout,
  ).unref();
});

let failed = 0;
try {
  await ready;
  for (const [path, expected] of cases) {
    let status, body;
    try {
      const response = await fetch(`http://127.0.0.1:${port}${path}`, {
        signal: AbortSignal.timeout(requestTimeout),
      });
      status = response.status;
      body = await response.text();
    } catch (e) {
      status = "error";
      body = String(e);
    }
    const ok = status === 200 && body === expected;
    if (!ok) failed++;
    console.log(`${ok ? "ok  " : "FAIL"} ${path} ${ok ? "" : `-> ${status} ${JSON.stringify(body)}`}`);
  }
} finally {
  wrangler.kill("SIGTERM");
}
console.log(`${cases.length - failed}/${cases.length} passed`);
if (failed) {
  console.log(log);
  process.exit(1);
}
