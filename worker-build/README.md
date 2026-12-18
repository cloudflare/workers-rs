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

## Smaller release builds without Wasm names

Release builds keep Wasm function names, which CPU profiles and stack traces show; with
`source-map = true` and `debug = 0`, they move into the source map instead, except under
`wrangler dev` (see below). Explicit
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

## Wasm source maps

A build can write a source map of its Wasm module to `build/index_bg.wasm.map`, mapping offsets in
Wasm stack frames to Rust files and lines:

```toml
[package.metadata.wasm-pack.profile.release]
source-map = true
```

For default builds, wasm-bindgen builds the map from DWARF with `--source-map`, including the scopes
of inlined calls. For the scopes to describe every function, worker-build raises the Cargo profile's
`debug` to `limited`, dependencies included, and warns that it did; build scripts and proc macros
keep theirs, and a per-package `debug` for the crate still wins. With `debug = 0`, the release
default, the module's name section moves into the map as `x_cloudflare_wasm_function_names`, so the
module stays about the size of a build without a map. Setting `debug = "limited"` in the profile
avoids the warning, but the module then keeps its name section. The deployed module keeps the DWARF
only with `dwarf-debug-info = true`. This needs wasm-bindgen 0.2.131 or later; with an older one the
build warns and has no map. A `WASM_BINDGEN_BIN` is trusted to have `--source-map`, and wasm-bindgen
fails the build if it doesn't. `--emscripten` builds get the map from emcc, are raised to `limited`
the same way, and need wasm-bindgen 0.2.129 or later.

Under `wrangler dev`, which runs the build with `WRANGLER_COMMAND=dev` (Wrangler 4.64.0 or later),
release builds default to `source-map = true`, for tools that apply Wasm source maps, and every
build keeps its name section, for stack traces where the map isn't applied. `source-map = false` in
`[package.metadata.wasm-pack.profile.release]` turns the default off. When the wasm-bindgen CLI
doesn't have `--source-map`, including a `WASM_BINDGEN_BIN` without it, the default map is left out
without a warning. `--emscripten` builds don't get it.

`--dev` maps, from `source-map = true` in `[package.metadata.wasm-pack.profile.dev]`, also embed
each source's text, so a debugger can show it without the files. For the standard library's,
install the toolchain's `rust-src` component (`rustup component add rust-src`). The text makes dev
maps several times larger, mostly the standard library's; to leave it out, leave the dev profile's
`source-map` off. Other profiles' maps have no text.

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

