---
"workers-rs": patch
---

`--emscripten` builds, `--release` included, now export `__instance_signal` and `__instance_terminated` under those names, so the runtime's CPU-limit signal reaches the Worker and `signal::is_registered()` returns true.
