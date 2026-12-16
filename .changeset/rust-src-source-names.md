---
"workers-rs": patch
---

Source maps now name standard library files compiled from the toolchain's `rust-src` component `/rustc/<commit-hash>/...`, like the precompiled standard library's, instead of by their full path under `~/.rustup`. This applies only when `rust-src` came from the release of the toolchain that built the code; other toolchains keep their paths.
