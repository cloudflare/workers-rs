---
"workers-rs": minor
---

Add `Env::vectorize` and the `worker::vectorize` module, bindings for [Vectorize](https://developers.cloudflare.com/vectorize/) (V2) indexes. `Vectorize` covers `insert`, `upsert`, `query`, `query_by_id`, `get_by_ids`, `delete_by_ids` and `describe`, with helpers for `f32` embeddings and for building metadata and filters from any `Serialize` value.
