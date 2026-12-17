# {{project-name}}

A Rust Worker set up for [cf](https://www.npmjs.com/package/cf), the Cloudflare CLI: a fetch
handler with a text binding and a KV namespace, declared in `cloudflare.config.ts`.

## Setup

You need Rust with the `wasm32-unknown-unknown` target, node `^22.23.0`, `^24.22.0` or
`^26.12.0` (what cf needs), and `worker-build`:

```sh
cargo install worker-build@^0.9
npm install
```

cf support in `worker-build` is not in a release yet. Until it is, install it from a checkout of
workers-rs with `cargo install --path worker-build`.

## Develop

```sh
npx cf dev --port 8787
```

`cf dev` builds the Worker, serves it in a local workerd, and builds it again when a file in
`src/` or `Cargo.toml` changes. The KV namespace's local state is kept in `.cloudflare/state`
across reloads, and secrets come from `.dev.vars`.

## Deploy

```sh
worker-build --release
npx cf deploy --prebuilt
```

`npx cf deploy --prebuilt --dry-run` shows what would be uploaded without uploading it. Plain
`npx cf deploy` also works: it builds through wrangler first, which runs `worker-build` the same
way `cf dev` does.

## How it fits together

`cloudflare.config.ts` is the Worker's config: its name, compatibility date and bindings. Its
entrypoint is the `index.js` that `worker-build` writes into cf's Build Output,
`.cloudflare/output/v1`. The file doesn't need to exist before the first build.

When the crate has a `cloudflare.config.ts`, `worker-build` loads it with the project's cf
(through node) and writes the Build Output after it builds the crate into `build/`. That is the
directory `cf deploy --prebuilt` uploads. With `--mode <mode>`, the config is evaluated in that
mode, and the Build Output records it, so `cf deploy --prebuilt --mode <mode>` deploys it.

cf has no Rust dev server of its own yet. `cf dev` runs the dev server the project installs,
which is wrangler, and `wrangler.config.ts` makes `worker-build` wrangler's custom build:

```ts
build: {
  command: "worker-build --release",   // plus --mode <mode> under cf dev --mode
  watchDir: ["src", "Cargo.toml"],
},
noBundle: true,
rules: [{ type: "ESModule", globs: ["**/*.js"] }],
```

wrangler runs the command before it serves the entrypoint, runs it again on every change in
`watchDir`, and reloads the Worker after each build. It serves the modules as they are, the way
`cf deploy --prebuilt` uploads them. If the Worker uses a local crate outside `src/`, add its
directory to `watchDir`. For faster rebuilds while developing, use `worker-build --dev` in the
command, at the cost of a larger and slower module.

The template pins cf 1.0.0-rc.5 and wrangler 4.168.0, whose workerd supports compatibility
dates up to 2026-11-30, so the compatibility date is 2026-11-01.
