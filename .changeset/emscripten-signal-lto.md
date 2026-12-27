---
"workers-rs": patch
---

`signal::is_registered()` and `signal::is_near_cpu_limit()` now work in `worker-build --emscripten` builds with `lto = true`. Fat LTO dropped the `__instance_signal` global, so the runtime could not find it and the CPU-limit signal never arrived.
