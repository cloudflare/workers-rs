---
"workers-rs": patch
---

`worker-build --target-dir=<path>` now finds the build output in that directory, as `--target-dir <path>` does. Before, it looked for the `.wasm` in the default target directory and failed, or picked up a stale one. A relative path in `--target-dir=` or `--manifest-path=` is also resolved against the current directory, like the space-separated form, rather than the crate's.
