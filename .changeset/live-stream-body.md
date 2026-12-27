---
"workers-rs": minor
---

`ResponseInitBuilder::from_stream` and `readable_stream_from` drop a Rust stream on a reader's cancel only at its next write, so a stream waiting for its next chunk stays alive until it yields. For streams that can wait indefinitely, such as event streams and long polls, use `from_live_stream` or `live_readable_stream_from`, which drop the stream as soon as the reader cancels.
