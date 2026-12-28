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

## Pre-initialization (`#[worker::pre_init]`)

Work a worker does before it can serve, such as compiling regexes, parsing an embedded
configuration or building a lookup table into statics, can run at build time instead of on the
first request. Mark a static with `#[worker::pre_init]`:

```rust
#[worker::pre_init]
static RULES: RegexSet = RegexSet::new(PATTERNS).unwrap();
```

or a function:

```rust
static RULES: LazyLock<RegexSet> = LazyLock::new(|| RegexSet::new(PATTERNS).unwrap());

#[worker::pre_init]
fn init() {
    LazyLock::force(&RULES);
}
```

wasm-bindgen makes this work the first step of the module's start sequence, before the
`#[wasm_bindgen(start)]` functions: the statics, then the function, once per instance. When Node
(22 or later; 22.15 for `--emscripten`) is found, it runs them at build time instead and writes the memory they leave into
the module's data segments, so each instance starts with the work done. The module grows by the
memory left in use, including freed allocations the allocator keeps.

After the snapshot nothing calls the initializers, so they are dropped along with the code only
they use, unless the request path can still reach them. A `#[worker::pre_init]` static has no path
back to its initializer; a `LazyLock` does, since every read checks whether it's built yet, so the
regex compiler or parser it used stays in the module. On the example worker the static form keeps
the module the size of a build without pre-initialization; the `LazyLock` form grows it by a third.

The work may only run Rust code. A call into JavaScript (`console_log!`, `Date`, randomness,
`js_sys`/`web_sys`, bindings) fails the build, or traps when the module starts if the build ran
without the snapshot. A panic fails the build, and so does leaving a mutable global or the size of
a table changed: the snapshot only keeps the memory. Without Node, or with `WORKER_BUILD_PRE_INIT=0`,
it runs when the module is instantiated. `WORKER_BUILD_PRE_INIT=1` fails the build when
the snapshot can't be taken. It needs a wasm-bindgen with `--experimental-pre-init-snapshot`.

### With `--emscripten`

Emscripten builds run the work from the glue's init callback, once the module is instantiated
and before Emscripten sets up its file system and runs the static constructors. The snapshot
loads the module with its own Emscripten JS glue in Node (22.15 or later), runs the work there,
and stops the glue afterwards; wasm-bindgen then writes the memory it left into the module. The glue answers the calls the C library makes into it, such as
growing the heap or reading the clock. The work runs twice, with different clocks, time zone and
working directory, and the build fails if anything it left differs between the runs, naming the
call that answered differently: a snapshot would otherwise keep the build machine's time or
environment for every instance.

Random numbers are the exception. Rust's `HashMap`s seed themselves from them, and so does the
`regex` crate's compiler, so both runs draw the same ones, from a hash of the module, and the
snapshot keeps them. Every instance starts with the same hash keys, as every
`wasm32-unknown-unknown` build does, and the same module always gives the same snapshot. Don't
make secrets in pre-initialization.

Node is required: a Worker can't draw random numbers outside a handler, so without the snapshot
most of this work would abort the module when it starts. When Node isn't found the build fails
and says so. `WORKER_BUILD_PRE_INIT=0` builds without the snapshot anyway: the work then runs when
the module is instantiated, which only works if it draws no random numbers. A call into
JavaScript fails the build, or aborts the module when it starts without the snapshot, naming the
static or function that made it.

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

- **`NODE_BIN`**: Path to the `node` binary (22 or later, 22.15 for `--emscripten`) that runs `#[worker::pre_init]` functions at build time.

- **`WORKER_BUILD_PRE_INIT`**: `0` runs `#[worker::pre_init]` functions at instantiation; `1` fails the build when they can't run at build time.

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

