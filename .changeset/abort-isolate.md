---
"workers-rs": minor
---

An abort of the WebAssembly instance now condemns its isolate instead of reinitializing the instance in place. A panic with the default `panic=abort`, an `unreachable` trap, a stack overflow or running out of memory calls `abortIsolate()` from `cloudflare:workers`: the requests in flight on that isolate fail, and the next request starts a new isolate. So does a JavaScript exception thrown through an import that isn't marked `catch`, which aborts the instance in a `panic=abort` build. For a panic, the reason given to the runtime is the panic's message and stack. With `--panic-unwind`, a panic or such an exception still fails only its own request.

This needs workerd 1.20260429.1 or later, with no compatibility flag; on an older local Wrangler or Miniflare, where `cloudflare:workers` has no `abortIsolate` export, the aborted instance stays in place and every later request to it fails, which a warning in the console reports. Locally, workerd ends its process on `abortIsolate()`, which Miniflare restarts.

`worker-build` no longer emits `__wbg_reset_state` or wraps exported classes in proxies that rebuilt them after a reset, so every build has the one plain shim, and `--no-panic-recovery` is deprecated and has no effect: an abort always condemns the isolate, and `--panic-unwind` is the way to keep a panic to its own request.
