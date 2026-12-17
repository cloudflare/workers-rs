---
"workers-rs": minor
---

`worker-build` writes cf's Build Output (`.cloudflare/output/v1`) when the crate has a `cloudflare.config.ts`, so `cf deploy --prebuilt` deploys the Worker it built, and takes `--mode` to evaluate the config in. A new `hello-world-cf` template serves the Worker with `cf dev`, rebuilding it on changes. Crates without `cloudflare.config.ts` build as before.
