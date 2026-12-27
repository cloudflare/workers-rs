---
"workers-rs": patch
---

Type checks such as `dyn_into::<Fetcher>()` no longer overflow the stack. The `JsCast::instanceof` implementations of `Fetcher`, `Queue` and `AnalyticsEngineDataset` called themselves. They now compare the object's constructor name.
