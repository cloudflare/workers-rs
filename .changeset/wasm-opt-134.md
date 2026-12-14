---
"workers-rs": patch
---

`worker-build` now runs wasm-opt from Binaryen 134 instead of 133 on default builds. Binaryen 134 keeps a Wasm source map's scopes through wasm-opt, which 133 drops. `--emscripten` builds are unchanged, since emcc runs the Binaryen bundled with emsdk.
