---
"workers-rs": minor
---

`worker-build --dev` source maps now list each function's parameters and variables, so Chrome DevTools shows them in the Scope pane: worker-build passes wasm-bindgen's `--source-map-variables` (0.2.131 or later) and raises the Cargo profile's `debug` to `full` when it is lower, with a warning. `source-map-variables = false` in `[package.metadata.wasm-pack.profile.dev]` leaves them out, which keeps the map several times smaller. Builds that run wasm-opt, which drops the variables, and `--emscripten` builds are unchanged.
