---
"workers-rs": minor
---

`source-map-variables = true` in a `[package.metadata.wasm-pack.profile.*]` with `source-map = true` lists each function's parameters and variables in the source map, so Chrome DevTools shows them in the Scope pane: worker-build passes wasm-bindgen's `--source-map-variables` (0.2.131 or later) and raises the Cargo profile's `debug` to `full` when it is lower, with a warning. The variables make the map several times larger. wasm-opt drops them, so the setting needs a build that skips it, as `--dev` builds do by default, and warns that it has no effect when wasm-opt runs or for `--emscripten`.
