# worker-build

This is a tool to be used as a custom build command for a Cloudflare Workers project.

```toml
# wrangler.toml
main = "build/index.js"

[build]
command = "cargo install -q worker-build && worker-build --release"
```

For a source checkout, use the matching wasm-bindgen and worker-build
binaries described in the [workspace README](../README.md).

`worker-build` resolves the project's Cargo configuration and environment
before adding the `js_sys_unstable_apis` cfg. Set compiler flags in
`.cargo/config.toml`, `RUSTFLAGS` or `CARGO_ENCODED_RUSTFLAGS`. A `--config`
override for `rustflags` passed through to `cargo build` comes too late:
the combined `CARGO_ENCODED_RUSTFLAGS` takes precedence.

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

## Compilation hints

V8 compiles a Wasm function the first time it's called, so a Worker's first request waits for
every function it runs to compile. The build adds a `metadata.code.compilation_priority` section
asking V8 to compile the functions of workers-rs and its dependencies that first requests run
while the module loads instead. Functions are listed by name (`src/hints/sdk.txt`) and resolved
through the module's name section, so a module without one, such as one built with
`strip = true`, gets no hints. A name more than 8 functions have, as generic instantiations
often do under Rust's legacy symbol mangling, is skipped. `wasm-opt` arguments that drop names
still drop them, after the hints are resolved. Runtimes that don't read the section ignore it.
`--emscripten` builds get no hints, and `--no-compile-hints` leaves the section out.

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

