---
"workers-rs": patch
---

`worker` now requires wasm-bindgen 0.2.131. This is the first wasm-bindgen release with `--source-map`, so a project on this release gets a map for default builds with `source-map = true`. `worker-build` runs the wasm-bindgen CLI that matches the version in the project's `Cargo.lock`.
