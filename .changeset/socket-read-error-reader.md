---
"workers-rs": patch
---

Reading from a `Socket` again after a failed read now returns the stream's error. The reader lock was not released on the error path, so the next read threw `TypeError: ReadableStream is locked`.
