# Emscripten SQLx example

> **Experimental Preview**

```sh
git clone --recurse-submodules https://github.com/cloudflare/workers-rs
cd workers-rs/examples/emscripten-sqlx
npx wrangler dev
```

Connects to PostgreSQL through a Hyperdrive binding using SQLx, runs `SELECT uuidv7()::text` and returns the generated UUID.

This requires a running PostgreSQL 18+ database (for `uuidv7()`). Update `localConnectionString` in `wrangler.toml` if needed.

A deployed Hyperdrive binding gives the database as a hostname, which released
Tokio cannot resolve on this target yet. So `Cargo.toml` patches Tokio to the
`1.55.0-cf.emscripten` tag of `guybedford/tokio`: Tokio 1.55.0 plus
[tokio#8920](https://github.com/tokio-rs/tokio/pull/8920). See the
[emscripten-tcp example](../emscripten-tcp/README.md) for the details.
