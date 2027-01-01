# API docs

`npm run docs` builds the rustdoc of the `worker` crate for
`wasm32-unknown-unknown` into `target/wasm32-unknown-unknown/doc`. The
guides are Markdown files in [`worker/docs`](../worker/docs), rendered as the
`worker::docs` module.

From this directory, `npm ci` installs wrangler, then `npx wrangler dev`
serves the docs locally and `npx wrangler deploy` publishes them as a Worker
with static assets. The `Docs` workflow builds them on every push to `main`
and deploys them once the repository has `CLOUDFLARE_API_TOKEN` and
`CLOUDFLARE_ACCOUNT_ID` secrets.
