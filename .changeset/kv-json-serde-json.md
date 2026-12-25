---
"workers-rs": patch
---

The KV `json` and `json_with_metadata` getters, single and bulk, parse the stored value with `serde_json`, the encoding `put` writes, instead of using `type: "json"` and converting the result with `serde-wasm-bindgen`. Single reads fetch the value as an `ArrayBuffer`, which costs about half the CPU for a 100 KB value and a third for 1 MB.

Integers above 2^53 and maps with non-string keys now read back exactly. Values that only `JSON.parse` accepted are now errors: a float such as `1.0` for an integer field, duplicate keys in a struct, lone surrogates, and nesting deeper than 128 levels. Parse errors are `KvError::Serialization`.
