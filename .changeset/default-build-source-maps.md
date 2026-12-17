---
"workers-rs": minor
---

`source-map = true` now writes `build/index_bg.wasm.map` for default builds too, not only `--emscripten` builds. wasm-bindgen builds the map from the DWARF with its `--source-map` flag, which needs wasm-bindgen 0.2.131 or later; with an older one the build warns and has no map. A `WASM_BINDGEN_BIN` is trusted to have the flag. For the map's scopes to describe every function, worker-build raises the Cargo profile's `debug` to `limited`, and `--emscripten` builds the same way so one rule covers both, with a warning, and the deployed module still keeps no DWARF unless `dwarf-debug-info = true`. As with `--emscripten`, the module's function names go into the map, and with `debug = 0`, the release default, the module drops its name section.
