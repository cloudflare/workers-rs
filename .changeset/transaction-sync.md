---
"workers-rs": minor
---

Add `Storage::transaction_sync` for SQLite-backed Durable Objects, binding `storage.transactionSync()`. The closure runs synchronously inside a transaction and can borrow from its scope. Returning `Err` rolls the transaction back and returns that error to the caller.
