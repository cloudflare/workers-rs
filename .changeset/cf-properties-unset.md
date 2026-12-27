---
"workers-rs": patch
---

`CfProperties` no longer sends `cacheKey`, `cacheTtl`, `cacheTtlByStatus`, `minify`, `polish` or `resolveOverride` when they are `None`. Before, setting any one property also sent an empty `cacheKey` and `resolveOverride`, `polish: "off"` and `cacheTtl: 0`, which forces the response to be cached and to expire immediately.
