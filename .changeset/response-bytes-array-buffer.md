---
"workers-rs": patch
---

`Response::bytes`, `text` and `json` read a stream body with one `arrayBuffer()` call instead of pulling it through a reader chunk by chunk, and so does `ForwardableEmailMessage::raw_bytes`. The runtime hands out chunks of about 4 KiB, each costing a promise round trip, so reading a 1 MB subrequest body takes about 4x less CPU. Reading a body a second time, or one whose stream was aborted partway, now returns an error instead of an empty or truncated body.
