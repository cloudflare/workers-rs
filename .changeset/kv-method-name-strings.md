---
"workers-rs": patch
---

`Env::kv` reuses the JS strings it looks up the namespace's methods with, instead of creating five of them on every call.
