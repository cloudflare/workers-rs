---
"workers-rs": minor
---

`worker-build --dev` source maps now carry each source's text in `sourcesContent`, so a debugger such as Chrome DevTools can show the Rust code without reading the files the map names. The standard library's text comes from the toolchain's `rust-src` component, only when it matches the toolchain that built the code, and its vendored crates' text from there too. Other profiles' maps are unchanged.
