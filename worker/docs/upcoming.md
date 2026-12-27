These features are proposed for workers-rs but are not in this release. The
APIs below may change before they land. Don't depend on them yet.

# Pre-initialization: `#[pre_init]`

Status: draft pull request
([#1209](https://github.com/cloudflare/workers-rs/pull/1209)). It needs a
wasm-bindgen release that includes
[wasm-bindgen#5552](https://github.com/wasm-bindgen/wasm-bindgen/pull/5552).

`#[pre_init]` builds a static at build time. `worker-build` runs the
initializer once and writes the memory it leaves into the module, so the work
is already done when the Worker starts.

```rust,ignore
#[pre_init]
static ROUTES: RegexSet = RegexSet::new(PATTERNS).unwrap();

// In a handler:
ROUTES.is_match(path)
```

As proposed:

- A `#[pre_init]` static has no lazy fallback, so the initializer is removed
  from the module after the snapshot. `#[pre_init] fn` runs a function the same
  way, for state that doesn't fit a static.
- An initializer that calls JavaScript fails the build.
- Building needs Node 22.15 or later.
- Random numbers drawn during pre-initialization are the same in every
  instance, so don't create secrets there.

Until it lands, build expensive state lazily with `std::sync::LazyLock`.

# Compilation hints

Status: open pull request
([#1205](https://github.com/cloudflare/workers-rs/pull/1205)).

V8 compiles a WebAssembly function on its first call, so the first request
waits for the SDK functions it runs to compile. With this change,
`worker-build` adds a `metadata.code.compilation_priority` section that lists
those functions, so V8 compiles them while the module loads. It needs no code
changes. `worker-build --no-compile-hints` turns it off.

# Streaming bodies through `IdentityTransformStream`

Status: open pull request
([#1229](https://github.com/cloudflare/workers-rs/pull/1229)).

It makes Rust-made stream bodies and stream reads faster, and adds
`ResponseInitBuilder::from_live_stream` for streams that can wait indefinitely
between chunks, such as event streams. See [streaming](crate::docs::streaming).
