---
"workers-rs": patch
---

`Delay` now wakes the waker from its latest poll. It used to keep the waker from its first poll, so a `Delay` polled first with a different waker, such as `now_or_never()`'s no-op waker or another task's, never completed.
