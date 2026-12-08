---
"workers-rs": patch
---

`Response::bytes`, `Response::text` and `Response::json` now read a stream body, such as a fetched response, with a single `arrayBuffer()` call instead of awaiting it chunk by chunk.
