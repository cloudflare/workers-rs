---
"workers-rs": patch
---

`FixedLengthStream` now ends after reporting a length mismatch. It used to return the same error on every poll, so collecting a stream that was shorter or longer than declared never finished.
