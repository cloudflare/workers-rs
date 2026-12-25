---
"workers-rs": patch
---

`SqlCursor::one`, `to_array`, `next` and the cursor's `Iterator` now return `Err` when the cursor throws, such as `one()` on a result that is not exactly one row, or a SQLite error raised while reading a row. The JavaScript exception used to escape instead and abort the isolate. Iterating, including with `raw()`, ends after such an error. `worker_sys::SqlStorageCursor::next`, `to_array` and `one` return a `Result` accordingly.
