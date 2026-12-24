---
"workers-rs": patch
---

`MessageEvent::bytes()` no longer returns empty data for binary WebSocket messages. From compatibility date 2026-03-17, the `websocket_standard_binary_type` flag makes binary frames arrive as a `Blob`, which `bytes()` turned into `Some(vec![])` without an error. `WebSocket::accept()` now sets `binaryType` to `"arraybuffer"` so frames arrive as bytes again, and `bytes()` returns `None` for a payload that isn't an `ArrayBuffer` instead of an empty `Vec`.
