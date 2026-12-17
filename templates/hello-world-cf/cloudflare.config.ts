// The Worker: worker-build builds the crate into .cloudflare/output, whose
// index.js is the entrypoint. `cf deploy --prebuilt` deploys it, and `cf dev`
// serves it, building and rebuilding it with the command in wrangler.config.ts
// (README.md).
import { bindings, defineConfig } from "cf/config";
import * as entrypoint from "./.cloudflare/output/v1/workers/default/bundle/index.js" with { type: "cf-worker" };

export default defineConfig({
  worker: {
    name: "{{project-name}}",
    entrypoint,
    compatibilityDate: "2026-11-01",
    env: {
      KV: bindings.kv(),
      GREETING: bindings.text("Hello from Rust"),
    },
  },
});
