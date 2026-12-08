# Custom trace spans

Records Rust spans in the Workers Observability trace waterfall, next to the automatic `fetch`
spans:

- `enter_span_async` / `enter_span` wrap the request and its steps in spans.
- Two upstream fetches run concurrently, each nested under its own span.
- `worker::observability::tracing_layer` (the `tracing` feature) records `tracing` spans as
  platform spans and their fields as attributes, so `#[instrument]` shows up with no
  Workers-specific code. `instrument_workers` also makes a `tracing` span active, so the `fetch`
  inside it nests under it.

Tracing must be enabled for the Worker; see `wrangler.toml`.

```sh
npx wrangler deploy
```
