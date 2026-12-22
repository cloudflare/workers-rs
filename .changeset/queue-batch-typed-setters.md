---
"workers-rs": patch
---

`Queue::send_batch` and `Queue::send_raw_batch` build each message with typed setters and cached content type strings, which halves the instructions and the JS garbage per message.
