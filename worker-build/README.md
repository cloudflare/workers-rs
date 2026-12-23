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

Release builds keep Wasm function names, which CPU profiles and stack traces show; with
`source-map = true` and `debug = 0`, they move into the source map instead (see below). Explicit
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

V8 compiles a Wasm function the first time it's called, so a Worker's first request waits for every
function it runs to compile. The build adds a `metadata.code.compilation_priority` section asking V8
to compile the functions of workers-rs and its dependencies that first requests run while the module
loads instead. Functions are listed by name (`src/hints/sdk.txt`) and resolved through the module's
name section, so a module without one, such as one built with `strip = true`, gets no hints. A name
shared by more than 8 functions, as generic instantiations often do under Rust's legacy symbol
mangling, is skipped. `wasm-opt` arguments without `-g` still drop the names, after the hints are
resolved. A module with DWARF (`dwarf-debug-info`) or a source map gets no hints from such
arguments, since wasm-opt would keep the DWARF and optimize less around it, and the arguments drop
the source map. `--emscripten` builds have emcc keep the name section for the hints, then drop it
unless the Cargo profile's `debug`, or `-g`, `-Cdebuginfo` or a debug `-Clink-arg` in the rustflags
or flag in `EMCC_CFLAGS`, would have kept it. The section moves the code, so a source map's offsets
move with it. Runtimes that don't read the section ignore it, and V8 reads it only with
`--wasm-compilation-hints`, which workerd takes in its config's `v8Flags`. `--no-compile-hints`
leaves the section out.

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

`--dev` maps, from `source-map = true` in `[package.metadata.wasm-pack.profile.dev]`, also embed
each source's text, so a debugger can show it without the files. For the standard library's,
install the toolchain's `rust-src` component (`rustup component add rust-src`). The text makes dev
maps several times larger, mostly the standard library's; to leave it out, leave the dev profile's
`source-map` off. Other profiles' maps have no text.

With `source-map-variables = true` as well, the map lists each function's parameters and
variables, so Chrome DevTools shows them in the Scope pane:

```toml
[package.metadata.wasm-pack.profile.dev]
source-map = true
source-map-variables = true
```

worker-build passes `--source-map-variables` to wasm-bindgen and needs `debug = "full"`, which
Cargo's dev profile already uses; a lower `debug` is raised to it, with a warning, and a per-package
`debug` for the crate still wins, which the build warns about instead. The expressions that read
the variables' values make the map several times larger. wasm-opt drops the variables, so the
setting needs a build that skips it, as the dev profile does by default, or with `--no-opt` or
`wasm-opt = false`; when wasm-opt runs, and for `--emscripten` builds, whose map emcc writes, the
build warns that the setting has no effect.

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

