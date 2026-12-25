---
"workers-rs": minor
---

`ListOptions` for `Storage::list_with_options` and `Transaction::list_with_options` gains `start_after`, `allow_concurrency` and `no_cache`, the remaining fields of the runtime's `DurableObjectListOptions`. `start_after` lists the keys after a given key, which is what paging through a large Durable Object needs.
