---
"worker": patch
---

Store Durable Object values and WebSocket attachments with maps serialized as plain objects instead of JavaScript `Map`s, matching what JavaScript code would write. Maps with non-string keys now return an error from `put` (use `put_raw` for those).
