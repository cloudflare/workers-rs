---
"workers-rs": patch
---

Converting an `Error::D1` to a `JsValue`, as happens when a queue handler returns it, now gives the original JavaScript error instead of a new one built from its debug output.
