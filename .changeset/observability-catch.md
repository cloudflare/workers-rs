---
"workers-rs": patch
---

The `worker-sys` tracing bindings now `catch` JS exceptions and return `Result`, and `worker::observability` treats a failed span call as a no-op. `in_scope` runs the closure without the span when `withActiveSpan` refuses to activate it. Before, an exception, for example from a span used in another request's async context, unwound through the wasm frames and could skip Rust destructors, leaving borrows and locks set for every later request on the isolate.
