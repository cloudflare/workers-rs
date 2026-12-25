---
"workers-rs": patch
---

Updates dependencies to their latest releases. `worker` now requires at least Tokio 1.55, `http` 1.6, `bytes` 1.12, `url` 2.5.9, `chrono` 0.4.46, `wasm-streams` 0.7.1 and serde 1.0.230, so a project with an older `Cargo.lock` may need a `cargo update`. `worker-build` no longer depends on `binary-install`, `glob` or `parking_lot`, none of which it used.
