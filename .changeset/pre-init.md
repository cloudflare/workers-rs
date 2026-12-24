---
"workers-rs": minor
---

Add `#[worker::pre_init]`, which builds statics at build time. `#[pre_init] static NAME: T = expr;` runs `expr` once while `worker-build` builds the Worker, and the memory it leaves is written into the module, so the work (compiling regexes, parsing config, building tables) is already done when the Worker starts. Code only the initializers used is then dropped. `#[pre_init] fn` runs a function the same way. It works for `wasm32-unknown-unknown` and `--emscripten` builds and needs Node 22.15 or later at build time. A pre-init that calls JavaScript, or whose result depends on the clock, fails the build. `WORKER_BUILD_PRE_INIT=0` runs the work when the Worker starts instead; on `--emscripten` that fails if it draws random numbers, as building a `HashMap` does.
