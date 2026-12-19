---
"workers-rs": patch
---

`GetOptionsBuilder::json` and `json_with_metadata` fetch the value as an `ArrayBuffer` and parse it with `serde_json` instead of using `type: "json"` and converting the result with `serde-wasm-bindgen`, which costs about half the CPU for a 100 KB value and a third for 1 MB. Parse errors are now `KvError::Serialization`. The bulk getters keep `type: "json"`, as bulk reads only support text and JSON.
