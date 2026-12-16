---
"workers-rs": minor
---

`source-map = true` now writes `build/index_bg.wasm.map` for default builds too, not only `--emscripten` builds. wasm-bindgen builds the map from the DWARF with its `--source-map` flag, which needs wasm-bindgen 0.2.131 or later; with an older one the build warns and has no map. A `WASM_BINDGEN_BIN` is trusted to have the flag. With a source map, worker-build raises the Cargo profile's `debug` to `limited` (for `--emscripten` builds too) so the map's scopes describe every function, and the deployed module still keeps no DWARF unless `dwarf-debug-info = true`.
