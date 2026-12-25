---
"workers-rs": patch
---

`Headers::get_all` now returns `Err` when the runtime rejects the header name (anything other than `Set-Cookie`) instead of letting the JavaScript exception escape, which aborted the isolate. `worker_sys::ext::HeadersExt::get_all` returns a `Result` accordingly.
