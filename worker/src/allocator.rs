//! Opt-in [`talc`] global allocator for `wasm32` Workers.
//!
//! Enabled via the `talc-allocator` Cargo feature. Kept strictly opt-in (never
//! in `default` features) because Rust permits only one `#[global_allocator]`
//! per binary, so downstream crates defining their own allocator are never
//! broken.

#[cfg(target_feature = "atomics")]
compile_error!(
    "the `talc-allocator` feature uses `talc::TalckWasm`, which assumes a single-threaded \
     WebAssembly environment and is unsound with `target_feature = \"atomics\"`"
);

// SAFETY: Cloudflare Workers execute WebAssembly modules in a single-threaded
// environment (guarded above against `target_feature = "atomics"`), so
// `TalckWasm`'s unsynchronized locking (`AssumeUnlockable`) cannot race.
// `WasmHandler` handles concurrent `memory.grow` calls safely and takes
// ownership of heap growth for the global allocator. Because this module is
// gated behind the opt-in `talc-allocator` feature, crates that register their
// own `#[global_allocator]` are unaffected unless they explicitly enable it.
#[global_allocator]
static ALLOCATOR: talc::TalckWasm = unsafe { talc::TalckWasm::new_global() };
