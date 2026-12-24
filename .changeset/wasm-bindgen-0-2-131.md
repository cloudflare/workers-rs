---
"workers-rs": patch
---

`worker-build` now builds with wasm-bindgen 0.2.131 instead of 0.2.130. This is the first wasm-bindgen release with `--source-map`, so `source-map = true` writes a map for default builds on the pinned toolchain.
