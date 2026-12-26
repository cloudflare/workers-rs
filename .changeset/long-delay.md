---
"workers-rs": patch
---

A `Delay` longer than about 24.8 days no longer finishes early, often immediately. The duration overflowed the `i32` passed to `setTimeout`; it is now capped at `i32::MAX` milliseconds.
