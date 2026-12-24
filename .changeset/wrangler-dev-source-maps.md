---
"workers-rs": minor
---

Under `wrangler dev`, which sets `WRANGLER_COMMAND=dev` for custom builds from Wrangler 4.64.0, `worker-build --release` now defaults to `source-map = true`, and modules keep their name section, so stack traces show function names where the map isn't applied. An explicit `source-map` in the profile wins. When the wasm-bindgen CLI doesn't have `--source-map`, a `WASM_BINDGEN_BIN` included, the default map is left out without a warning; `--emscripten` and `wrangler deploy` builds are unchanged.
