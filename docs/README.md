# API docs

`npm run docs` builds the rustdoc of the `worker` crate for
`wasm32-unknown-unknown` into `target/wasm32-unknown-unknown/doc`.

`npx wrangler dev --config docs/wrangler.jsonc` serves it locally, and
`npx wrangler deploy --config docs/wrangler.jsonc` publishes it as a Worker
with static assets. The `Docs` workflow does both on every push to `main`
once the repository has `CLOUDFLARE_API_TOKEN` and `CLOUDFLARE_ACCOUNT_ID`
secrets.
