---
"workers-rs": patch
---

A panic in a handler now fails the request with an error that has the stack where the panic happened. With the default `panic=abort`, a panic in an async handler trapped outside the call, so the request hung until the runtime canceled it, with no stack; now every call waiting on the aborted instance fails with the panic hook's `Rust panic:` error, or with the trap when there was no panic, as for `std::process::abort()` or running out of memory. With `--panic-unwind`, the `PanicError` keeps its name and message but gets the panic hook's stack, rather than one that starts where the panic was caught.
