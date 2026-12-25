---
"workers-rs": patch
---

An abort of the WebAssembly instance in a `worker-build --emscripten` build now condemns its isolate with `abortIsolate()`, as it does on `wasm32-unknown-unknown`. Emscripten runs no callbacks once the instance has aborted, so Tokio timers and sockets never woke again and every later request to the isolate was canceled as hung. The requests in flight now fail and the next request starts a new isolate.
