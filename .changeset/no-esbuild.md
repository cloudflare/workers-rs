---
"workers-rs": minor
---

`worker-build` no longer bundles its output with esbuild. `build/index.js` is now the entry of a module graph, importing the Wasm module and any wasm-bindgen `build/snippets/`, for the consumer to bundle. Wrangler does this by default; with `--no-bundle` or an explicit Miniflare manifest the extra modules must be included. Minification is left to the consumer, so `NO_MINIFY` no longer has any effect.

`--no-panic-recovery` produces the same output layout without forcing wasm-bindgen's abort handler. The `CUSTOM_SHIM` environment variable is no longer supported.
