---
"workers-rs": patch
---

`get_bulk(..).text_with_metadata()` and `json_with_metadata()` now return `(None, None)` for a key that does not exist. One missing key used to fail the whole lookup with `TypeError: Reflect.get called on non-object`.
