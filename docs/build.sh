#!/usr/bin/env bash
# Build the `worker` API docs into target/wasm32-unknown-unknown/doc, ready
# for docs/wrangler.jsonc to serve as static assets.
set -euo pipefail
cd "$(dirname "$0")/.."

RUSTDOCFLAGS="--cfg js_sys_unstable_apis" \
  cargo doc --locked -p worker --target wasm32-unknown-unknown --no-deps --all-features

out=target/wasm32-unknown-unknown/doc
# rustdoc writes no index.html at the root or for a bare /worker; send them
# to the crate's page.
cat > "$out/_redirects" <<'REDIRECTS'
/ /worker/index.html 302
/worker /worker/index.html 302
/worker/ /worker/index.html 302
REDIRECTS
# Cargo's lock file for the doc directory isn't part of the site.
echo ".lock" > "$out/.assetsignore"
