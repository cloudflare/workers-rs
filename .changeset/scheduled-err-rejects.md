---
"workers-rs": patch
---

An `Err` returned from an `#[event(scheduled)]` handler now rejects the handler's promise, as
`#[event(queue)]` and `#[event(email)]` already do, instead of being discarded. The runtime
recorded a failed run as a success. Handlers that return nothing are unchanged.
