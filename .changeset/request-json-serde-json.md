---
"workers-rs": patch
---

`Request::json` parses the body bytes with `serde_json` instead of calling `Request.json()` and converting the result with `serde-wasm-bindgen`, which costs about half the CPU for a 100 KB body and a third for 1 MB. Parse errors are now `Error::SerdeJsonError`, and integers past 2^53 keep their exact value instead of being rounded by `JSON.parse`.
