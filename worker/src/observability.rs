//! Custom trace spans for Workers Observability.
//!
//! Binds the `tracing` export of `cloudflare:workers` ([custom spans][api]). Spans opened here
//! appear in the trace waterfall next to the automatic `fetch` / KV / D1 spans, with durations
//! measured by the platform, and are recorded only when tracing is enabled for the Worker
//! (`observability.traces.enabled` in `wrangler.toml`) and the invocation is sampled.
//!
//! ```ignore
//! use worker::observability::{enter_span, enter_span_async};
//!
//! enter_span_async("handle_request", |span| async move {
//!     span.set_attribute("http.path", "/items");
//!     let rows = env.d1("DB")?.prepare("SELECT ...").all().await?; // nests under the span
//!     enter_span("render", |child| {
//!         child.set_attribute("rows", rows.len());
//!     });
//! })
//! .await;
//! ```
//!
//! ## Nesting
//!
//! The platform parents each new span, and each runtime span such as `fetch`, under the span
//! active on the JS async context. Rust futures are polled by an executor that runs every pending
//! task from one shared microtask, so that context is not the task's own. The spans here therefore
//! follow the [`tracing::Instrument`] model: a span is made active again on every poll of the
//! future it instruments ([`Span::instrument`]), or for the duration of a closure
//! ([`Span::in_scope`]). Concurrent futures each nest under their own span.
//!
//! [api]: https://developers.cloudflare.com/workers/observability/traces/custom-spans/
//! [`tracing::Instrument`]: https://docs.rs/tracing/latest/tracing/trait.Instrument.html

use std::cell::Cell;
use std::fmt::Display;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::task::{Context, Poll};

use pin_project::pin_project;
use wasm_bindgen::closure::ScopedClosure;
use wasm_bindgen::{JsCast, JsValue};
use worker_sys::{TracingSpan, TRACING};

thread_local! {
    /// Whether any custom span has been started in this isolate via [`start_span`].
    ///
    /// While `false`, [`in_current_span`] skips capturing the invocation's root span via JS FFI,
    /// and [`Instrumented::poll`] polls the inner future directly without calling `isActiveSpan`.
    static CUSTOM_SPANS_USED: Cell<bool> = const { Cell::new(false) };

    /// Raw pointer to the `span` slot of the currently-polling unpopulated [`Instrumented`]
    /// future on this thread.
    ///
    /// Published for the duration of a single `Instrumented::poll` call via [`RootSlotGuard`] so
    /// that a subsequent [`start_span`] call can lazily capture and store the root invocation span
    /// before entering a custom span.
    static CURRENT_ROOT_SPAN_SLOT: Cell<Option<*mut Option<Span>>> = const { Cell::new(None) };
}

/// RAII guard that publishes an [`Instrumented`] future's `span` slot in
/// [`CURRENT_ROOT_SPAN_SLOT`] for one poll and restores the previous value on return or unwind.
struct RootSlotGuard {
    prev: Option<*mut Option<Span>>,
}

impl RootSlotGuard {
    fn push(slot: *mut Option<Span>) -> Self {
        let prev = CURRENT_ROOT_SPAN_SLOT.replace(Some(slot));
        Self { prev }
    }
}

impl Drop for RootSlotGuard {
    fn drop(&mut self) {
        CURRENT_ROOT_SPAN_SLOT.set(self.prev);
    }
}

/// Lazily populates the currently-polling [`Instrumented`] future's root span slot, if one is
/// registered and still `None`, using `get_span`.
///
/// Called from [`start_span`] before `tracing.startSpan(name)` so that even the very first
/// request in a cold isolate (or any request whose `Instrumented` future was created before
/// `CUSTOM_SPANS_USED` became `true`) captures its root invocation span while that span is still
/// active on the JS async context, and restores it on subsequent polls after awaited custom spans
/// end.
fn populate_root_span_slot_with(get_span: impl FnOnce() -> Option<Span>) {
    if let Some(ptr) = CURRENT_ROOT_SPAN_SLOT.get() {
        // SAFETY: `ptr` was published by an active `Instrumented::poll` frame on this thread.
        // `self: Pin<&mut Instrumented<F>>` keeps the struct pinned and exclusively borrowed for
        // the entire duration of `poll`, `RootSlotGuard` restores `CURRENT_ROOT_SPAN_SLOT` before
        // `poll` returns or unwinds, and `Instrumented::poll` holds no live Rust reference to
        // `self.span` while polling `self.inner`.
        if unsafe { (*ptr).is_none() } {
            let span = get_span();
            // SAFETY: Same lifetime and aliasing guarantees as above; no Rust reference to `*ptr`
            // is held across `get_span()`.
            unsafe {
                *ptr = span;
            }
        }
    }
}

/// A handle to a span. Cheap to clone. Calls on a span that has ended are ignored. Two handles
/// are equal when they refer to the same span.
#[derive(Debug, Clone)]
pub struct Span(TracingSpan);

impl PartialEq for Span {
    fn eq(&self, other: &Self) -> bool {
        AsRef::<JsValue>::as_ref(&self.0) == AsRef::<JsValue>::as_ref(&other.0)
    }
}

impl Eq for Span {}

impl Span {
    /// Run `f` with this span active: spans and runtime operations started inside `f` nest under
    /// it. Does not end the span.
    pub fn in_scope<R>(&self, f: impl FnOnce() -> R) -> R {
        let mut f = Some(f);
        let mut out = None;
        // `withActiveSpan` invokes the callback once, synchronously. The callback must not unwind
        // into JS: a panic would reach the closure glue instead of the export boundary. So the
        // unwind is caught here and resumed once `withActiveSpan` has returned, and `f` behaves as
        // if called directly. Without `panic = "unwind"` this is a plain call.
        let mut cb = || {
            if let Some(f) = f.take() {
                out = Some(std::panic::catch_unwind(AssertUnwindSafe(f)));
            }
        };
        let cb = ScopedClosure::<dyn FnMut()>::borrow_mut_aborting(&mut cb);
        let result = TRACING.with(|tracing| tracing.with_active_span(&self.0, &cb));
        drop(cb);
        match (out, f, result) {
            (Some(Ok(value)), _, _) => value,
            (Some(Err(payload)), _, _) => std::panic::resume_unwind(payload),
            (None, Some(f), _) => f(),
            (None, None, Err(err)) => wasm_bindgen::throw_val(err),
            (None, None, Ok(())) => {
                unreachable!("withActiveSpan invokes its callback synchronously")
            }
        }
    }

    /// Wrap `future` so this span is active on every poll. Does not end the span.
    pub fn instrument<F: Future>(&self, future: F) -> Instrumented<F> {
        Instrumented {
            span: Some(self.clone()),
            inner: future,
        }
    }

    /// Attach an attribute: a `bool`, number, or string. Integers become a JS `number`, so values
    /// beyond 2^53 lose precision.
    pub fn set_attribute(&self, key: &str, value: impl AttributeValue) -> &Self {
        value.set_on(&self.0, key);
        self
    }

    /// Whether this span will be recorded: `false` when tracing is disabled, the invocation is
    /// not sampled, or the span has ended. Use it to skip building expensive attributes.
    pub fn is_traced(&self) -> bool {
        self.0.is_traced().unwrap_or(false)
    }

    /// The span's identity, still valid after it ends. All zeros when tracing is disabled, in
    /// which case it must not be propagated.
    pub fn span_context(&self) -> SpanContext {
        let ctx = self.0.span_context().ok();
        SpanContext {
            trace_id: ctx
                .as_ref()
                .and_then(|ctx| ctx.trace_id().ok())
                .unwrap_or_else(|| "0".repeat(32)),
            span_id: ctx
                .as_ref()
                .and_then(|ctx| ctx.span_id().ok())
                .unwrap_or_else(|| "0".repeat(16)),
            trace_flags: ctx.and_then(|ctx| ctx.trace_flags().ok()).unwrap_or(0.0) as u8,
        }
    }

    /// Record an exception event with `exception`'s `Display` output as the message. Does not
    /// change the span's status.
    pub fn record_exception(&self, exception: &(impl Display + ?Sized)) {
        let _ = self.0.record_exception_with_str(&exception.to_string());
    }

    /// Record a JS exception: an `Error`, or an object with a `code`, `name`, or `message`.
    pub fn record_js_exception(&self, exception: &JsValue) {
        let _ = self.0.record_exception(exception);
    }

    /// Set the span's status. [`SpanStatus::Ok`] is final.
    pub fn set_status(&self, status: SpanStatus) -> &Self {
        let (code, message) = match status {
            SpanStatus::Unset => ("unset", None),
            SpanStatus::Ok => ("ok", None),
            SpanStatus::Error(message) => ("error", message),
        };
        let obj = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&obj, &"code".into(), &code.into());
        if let Some(message) = message {
            let _ = js_sys::Reflect::set(&obj, &"message".into(), &message.into());
        }
        let _ = self.0.set_status(&obj);
        self
    }

    /// Rename the span, e.g. once the matched route is known.
    pub fn update_name(&self, name: impl AsRef<str>) -> &Self {
        let _ = self.0.update_name(name.as_ref());
        self
    }

    /// End the span. Idempotent.
    pub fn end(&self) {
        let _ = self.0.end();
    }
}

/// A future with a [`Span`] active on every poll, from [`Span::instrument`] or
/// [`in_current_span`].
#[pin_project]
#[derive(Debug)]
pub struct Instrumented<F> {
    span: Option<Span>,
    #[pin]
    inner: F,
}

impl<F: Future> Future for Instrumented<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        let this = self.project();
        if let Some(span) = this.span.as_ref() {
            // The executor's microtask usually already carries this span, as continuations
            // registered during the previous poll captured it, so re-entering is skipped then.
            if !worker_sys::is_active_span(&span.0) {
                return span.in_scope(|| this.inner.poll(cx));
            }
            return this.inner.poll(cx);
        }

        // Fast path when no root span has been captured yet: zero JS/C++ FFI calls.
        // Convert `this.span` (`&mut Option<Span>`) to a raw pointer and do not access `this.span`
        // again until `_guard` drops, so `start_span` can populate it through
        // `CURRENT_ROOT_SPAN_SLOT` without aliasing a live Rust reference.
        let span_ptr: *mut Option<Span> = this.span;
        let _guard = RootSlotGuard::push(span_ptr);
        this.inner.poll(cx)
    }
}

/// The identity of a [`Span`]: the required fields of an OpenTelemetry `SpanContext`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpanContext {
    /// 32 lowercase hex characters, shared by every span in the invocation.
    pub trace_id: String,
    /// 16 lowercase hex characters.
    pub span_id: String,
    /// W3C trace flags.
    pub trace_flags: u8,
}

/// A span status, following the OpenTelemetry model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpanStatus {
    Unset,
    Ok,
    /// A failure, with an optional developer-facing message.
    Error(Option<String>),
}

mod sealed {
    pub trait Sealed {}
}

/// A value accepted by [`Span::set_attribute`]: the JS `boolean | number | string` union.
pub trait AttributeValue: sealed::Sealed {
    #[doc(hidden)]
    fn set_on(self, span: &TracingSpan, key: &str);
}

impl sealed::Sealed for bool {}
impl AttributeValue for bool {
    fn set_on(self, span: &TracingSpan, key: &str) {
        let _ = span.set_attribute(key, self);
    }
}

impl sealed::Sealed for &str {}
impl AttributeValue for &str {
    fn set_on(self, span: &TracingSpan, key: &str) {
        let _ = span.set_attribute_with_str(key, self);
    }
}

impl sealed::Sealed for String {}
impl AttributeValue for String {
    fn set_on(self, span: &TracingSpan, key: &str) {
        let _ = span.set_attribute_with_str(key, &self);
    }
}

impl sealed::Sealed for &String {}
impl AttributeValue for &String {
    fn set_on(self, span: &TracingSpan, key: &str) {
        let _ = span.set_attribute_with_str(key, self);
    }
}

macro_rules! attribute_value_num {
    ($($t:ty),*) => {$(
        impl sealed::Sealed for $t {}
        impl AttributeValue for $t {
            fn set_on(self, span: &TracingSpan, key: &str) {
                let _ = span.set_attribute_with_f64(key, self as f64);
            }
        }
    )*};
}
attribute_value_num!(i8, i16, i32, i64, isize, u8, u16, u32, u64, usize, f32, f64);

/// Open a span under the active span, without making it active. End it with [`Span::end`]; make
/// it active with [`Span::in_scope`] or [`Span::instrument`].
pub fn start_span(name: &str) -> Span {
    // Flip `CUSTOM_SPANS_USED` so future `in_current_span` wrappers eagerly capture the active
    // span, and lazily populate any currently-polling unpopulated `Instrumented` root span slot
    // *before* calling `tracing.startSpan(name)`. This guarantees that even the very first
    // request in a cold isolate captures its root invocation span while it is still active and
    // restores it on subsequent polls (for example, after an awaited custom span ends).
    CUSTOM_SPANS_USED.set(true);
    populate_root_span_slot_with(active_span);
    Span(
        TRACING
            .with(|tracing| tracing.start_span(name))
            .unwrap_or_else(|_| JsValue::UNDEFINED.unchecked_into()),
    )
}

/// The span active on the current async context, or the invocation's root span outside any
/// custom span. `None` outside an invocation.
pub fn active_span() -> Option<Span> {
    TRACING
        .with(|tracing| tracing.get_active_span())
        .ok()
        .flatten()
        .map(Span)
}

/// Wrap `future` so the span active now is active on every poll. Every `#[event]` handler,
/// Durable Object method, and `wait_until` future is wrapped this way, so code outside any custom
/// span sees the span it started under rather than whichever span the executor last polled in.
pub fn in_current_span<F: Future>(future: F) -> Instrumented<F> {
    let span = if CUSTOM_SPANS_USED.get() {
        active_span()
    } else {
        None
    };
    Instrumented {
        span,
        inner: future,
    }
}

/// Ends the span when dropped, so a panic or a cancelled future still closes it.
struct EndOnDrop(Span);

impl Drop for EndOnDrop {
    fn drop(&mut self) {
        self.0.end();
    }
}

/// Run `f` inside a new span named `name`, and end the span when `f` returns.
pub fn enter_span<T>(name: &str, f: impl FnOnce(&Span) -> T) -> T {
    let guard = EndOnDrop(start_span(name));
    guard.0.in_scope(|| f(&guard.0))
}

/// Run the future `f` returns inside a new span named `name`, and end the span when it
/// completes or is dropped.
pub async fn enter_span_async<F, Fut>(name: &str, f: F) -> Fut::Output
where
    F: FnOnce(Span) -> Fut,
    Fut: Future,
{
    let guard = EndOnDrop(start_span(name));
    let future = guard.0.in_scope(|| f(guard.0.clone()));
    guard.0.instrument(future).await
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::future::poll_fn;
    use std::pin::pin;
    use std::task::Waker;

    /// Resets thread-local observability state before and after each test so tests remain
    /// isolated even when run on a shared thread.
    struct StateReset;

    impl StateReset {
        fn new() -> Self {
            CUSTOM_SPANS_USED.set(false);
            CURRENT_ROOT_SPAN_SLOT.set(None);
            Self
        }
    }

    impl Drop for StateReset {
        fn drop(&mut self) {
            CUSTOM_SPANS_USED.set(false);
            CURRENT_ROOT_SPAN_SLOT.set(None);
        }
    }

    /// Construct a dummy `Span` backed by the reserved `JsValue::UNDEFINED` constant, which never
    /// invokes wasm-bindgen FFI on host targets (including on drop).
    fn dummy_span() -> Span {
        Span(JsValue::UNDEFINED.unchecked_into())
    }

    #[test]
    fn in_current_span_skips_capture_before_custom_spans_used() {
        let _reset = StateReset::new();
        let mut fut = pin!(in_current_span(async { 42 }));
        assert!(fut.as_ref().span.is_none());

        let mut cx = Context::from_waker(Waker::noop());
        assert_eq!(fut.as_mut().poll(&mut cx), Poll::Ready(42));
        assert!(fut.as_ref().span.is_none());
        assert!(CURRENT_ROOT_SPAN_SLOT.get().is_none());
    }

    #[test]
    fn lazy_slot_populated_once_during_poll_and_cleared_on_return() {
        let _reset = StateReset::new();
        let first_called = Cell::new(false);
        let second_called = Cell::new(false);

        let mut fut = pin!(in_current_span(poll_fn(|_| {
            assert!(CURRENT_ROOT_SPAN_SLOT.get().is_some());
            populate_root_span_slot_with(|| {
                first_called.set(true);
                Some(dummy_span())
            });
            // Subsequent calls in the same poll must not overwrite the captured root span.
            populate_root_span_slot_with(|| {
                second_called.set(true);
                Some(dummy_span())
            });
            Poll::Ready("done")
        })));

        let mut cx = Context::from_waker(Waker::noop());
        assert_eq!(fut.as_mut().poll(&mut cx), Poll::Ready("done"));
        assert!(first_called.get());
        assert!(!second_called.get());
        assert!(CURRENT_ROOT_SPAN_SLOT.get().is_none());
        assert!(fut.as_ref().get_ref().span.is_some());
    }

    #[test]
    fn nested_instrumented_restores_outer_slot() {
        let _reset = StateReset::new();
        let inner_populated = Cell::new(false);
        let outer_populated = Cell::new(false);

        let mut outer = pin!(in_current_span(poll_fn(|cx| {
            let outer_slot = CURRENT_ROOT_SPAN_SLOT
                .get()
                .expect("outer slot should be active");

            let mut inner = pin!(in_current_span(poll_fn(|_| {
                let inner_slot = CURRENT_ROOT_SPAN_SLOT
                    .get()
                    .expect("inner slot should be active");
                assert_ne!(inner_slot, outer_slot);
                populate_root_span_slot_with(|| {
                    inner_populated.set(true);
                    Some(dummy_span())
                });
                Poll::Ready(())
            })));

            assert_eq!(inner.as_mut().poll(cx), Poll::Ready(()));
            assert!(inner_populated.get());
            assert!(inner.as_ref().get_ref().span.is_some());

            // Inner guard dropped: outer slot must be active again and still empty.
            assert_eq!(CURRENT_ROOT_SPAN_SLOT.get(), Some(outer_slot));
            populate_root_span_slot_with(|| {
                outer_populated.set(true);
                Some(dummy_span())
            });
            Poll::Ready(())
        })));

        let mut cx = Context::from_waker(Waker::noop());
        assert_eq!(outer.as_mut().poll(&mut cx), Poll::Ready(()));
        assert!(outer_populated.get());
        assert!(CURRENT_ROOT_SPAN_SLOT.get().is_none());
        assert!(outer.as_ref().get_ref().span.is_some());
    }

    #[test]
    fn panic_unwind_restores_slot() {
        let _reset = StateReset::new();

        // Top-level panic restores CURRENT_ROOT_SPAN_SLOT to None.
        let top_res = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let mut fut = pin!(in_current_span(poll_fn(|_| -> Poll<()> {
                assert!(CURRENT_ROOT_SPAN_SLOT.get().is_some());
                panic!("boom");
            })));
            let mut cx = Context::from_waker(Waker::noop());
            let _ = fut.as_mut().poll(&mut cx);
        }));
        assert!(top_res.is_err());
        assert!(CURRENT_ROOT_SPAN_SLOT.get().is_none());

        // Nested panic restores outer slot so outer can still populate it safely.
        let mut outer = pin!(in_current_span(poll_fn(|cx| {
            let outer_slot = CURRENT_ROOT_SPAN_SLOT
                .get()
                .expect("outer slot should be active");
            let inner_res = std::panic::catch_unwind(AssertUnwindSafe(|| {
                let mut inner = pin!(in_current_span(poll_fn(|_| -> Poll<()> {
                    assert_ne!(CURRENT_ROOT_SPAN_SLOT.get(), Some(outer_slot));
                    panic!("nested boom");
                })));
                let _ = inner.as_mut().poll(cx);
            }));
            assert!(inner_res.is_err());
            assert_eq!(CURRENT_ROOT_SPAN_SLOT.get(), Some(outer_slot));
            populate_root_span_slot_with(|| Some(dummy_span()));
            Poll::Ready(())
        })));

        let mut cx = Context::from_waker(Waker::noop());
        assert_eq!(outer.as_mut().poll(&mut cx), Poll::Ready(()));
        assert!(CURRENT_ROOT_SPAN_SLOT.get().is_none());
        assert!(outer.as_ref().get_ref().span.is_some());
    }

    #[test]
    fn populate_without_active_slot_is_noop() {
        let _reset = StateReset::new();
        let mut called = false;
        populate_root_span_slot_with(|| {
            called = true;
            Some(dummy_span())
        });
        assert!(!called);
        assert!(CURRENT_ROOT_SPAN_SLOT.get().is_none());
    }
}
