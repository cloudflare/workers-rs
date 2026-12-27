---
"workers-rs": patch
---

Formatting a `D1Error` with `{}` (or `to_string()`) no longer throws. The `Display` implementation treated the error's `cause`, which the runtime sets to an `Error` object, as a string. It now prints the cause's message, or the error's own message when there is no cause.
