# worker-build

This is a tool to be used as a custom build command for a Cloudflare Workers project.

```toml
# wrangler.toml
# ...

[build]
command = "cargo install -q worker-build && worker-build --release"

[build.upload]
dir    = "build/worker"
format = "modules"
main   = "./shim.mjs"

[[build.upload.rules]]
globs = ["**/*.wasm"]
type  = "CompiledWasm"
```

## cf projects (`cloudflare.config.ts`)

When the crate root has a `cloudflare.config.ts`, the config of the
[cf](https://www.npmjs.com/package/cf) CLI, worker-build also writes the Worker it built as cf's
Build Output, `.cloudflare/output/v1`, which `cf deploy --prebuilt` deploys. It loads the config
with the cf the project installs, through node, so the project needs node and
`npm install --save-dev cf`. The config's entrypoint is the `index.js` worker-build writes there:

```ts
// cloudflare.config.ts
import { defineConfig } from "cf/config";
import * as entrypoint from "./.cloudflare/output/v1/workers/default/bundle/index.js" with { type: "cf-worker" };

export default defineConfig({
  worker: { name: "my-worker", entrypoint, compatibilityDate: "2026-11-01" },
});
```

`--mode <mode>` evaluates the config in that mode and records it in the Build Output, as
`cf deploy --prebuilt --mode <mode>` expects. `cf dev` serves the Worker through wrangler, with
worker-build as its custom build; the `hello-world-cf` template shows the setup.

## Smaller release builds without Wasm names

Release builds keep Wasm function names, which CPU profiles and stack traces show. Explicit
`wasm-opt` arguments are passed through as written, plus only the `--enable-*` features the
Workers runtime needs, so they don't keep names unless they include `-g`:

```toml
[package.metadata.wasm-pack.profile.release]
# names dropped
wasm-opt = ["-O"]
# names kept
# wasm-opt = ["-O", "-g"]
```

Use this instead of `strip = true` in the Cargo profile, which makes the linker drop every custom
section that later steps and tools rely on.

## Wasm source maps (`--emscripten`)

An `--emscripten` build can write a source map of its Wasm module to `build/index_bg.wasm.map`,
mapping offsets in Wasm stack frames to Rust files and lines:

```toml
[package.metadata.wasm-pack.profile.release]
source-map = true
```

emcc builds the map from DWARF line tables before Binaryen optimizes and keeps them out of the
module. Source maps need wasm-bindgen 0.2.129 or later.

## Environment Variables

You can override the default binary lookup/download behavior by setting these environment variables:

- **`WASM_BINDGEN_BIN`**: Path to a custom `wasm-bindgen` binary. When set, worker-build will use this binary instead of downloading or looking for a globally installed version.

- **`WASM_OPT_BIN`**: Path to a custom `wasm-opt` binary. When set, worker-build will use this binary instead of downloading one.

- **`EMSCRIPTEN`**: Under `--emscripten`, an emscripten frontend checkout (the directory holding
  `emcc`), used as-is without patching.
- **`EMSDK`**: Under `--emscripten`, an emsdk install providing the LLVM and Binaryen backend
  (`$EMSDK/upstream`) and Node.

### Example

```bash
export WASM_BINDGEN_BIN=/path/to/custom/wasm-bindgen
export WASM_OPT_BIN=/path/to/custom/wasm-opt
worker-build --release
```

