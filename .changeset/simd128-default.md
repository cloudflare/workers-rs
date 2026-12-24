---
"workers-rs": minor
---

`worker-build` now compiles `wasm32-unknown-unknown` with Wasm SIMD128 enabled by default and passes `--enable-simd` to `wasm-opt`. To opt out, set `-Ctarget-feature=-simd128` in `RUSTFLAGS` or `.cargo/config.toml`, and `--disable-simd` in the profile's `wasm-opt` args. `--emscripten` builds are unchanged.

`worker-build` also now adds its own Rust flags to the ones Cargo resolves for the project, so `rustflags` set in `.cargo/config.toml` are kept for `--panic-unwind` and `--emscripten` builds too, where they were previously replaced.
