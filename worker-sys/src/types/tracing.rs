use wasm_bindgen::closure::ScopedClosure;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(module = "cloudflare:workers")]
extern "C" {
    /// The `tracing` export of `cloudflare:workers` (custom trace spans).
    #[wasm_bindgen(thread_local_v2, js_name = tracing)]
    pub static TRACING: Tracing;
}

#[wasm_bindgen(inline_js = "
import { tracing } from 'cloudflare:workers';
// The span each span was started under, for spans started through `startSpan` below. The
// platform does not expose a span's parent. Weak, so ended spans are not kept alive.
const parents = new WeakMap();
function activeSpan() {
  try { return tracing.getActiveSpan(); } catch { return undefined; }
}
export function isActiveSpan(span) {
  return activeSpan() === span;
}
export function startSpan(name) {
  const parent = activeSpan();
  const span = tracing.startSpan(name);
  if (parent !== undefined && typeof span === 'object' && span !== null) {
    parents.set(span, parent);
  }
  return span;
}
export function isDescendant(span, ancestor) {
  // Bounded in case of a cycle, which the platform should never produce.
  for (let depth = 0; span !== undefined && depth < 1024; depth++) {
    if (span === ancestor) return true;
    span = parents.get(span);
  }
  return false;
}
export function isActiveWithin(ancestor) {
  return isDescendant(activeSpan(), ancestor);
}
")]
extern "C" {
    /// Whether `span` is the active span. `false` when the async context belongs to another
    /// request, where `getActiveSpan` throws.
    #[wasm_bindgen(js_name = isActiveSpan)]
    pub fn is_active_span(span: &TracingSpan) -> bool;

    /// `tracing.startSpan`, also recording the active span as the new span's parent for
    /// [`is_descendant`] and [`is_active_within`].
    #[wasm_bindgen(catch, js_name = startSpan)]
    pub fn start_span_tracked(name: &str) -> Result<TracingSpan, JsValue>;

    /// Whether `span` is `ancestor` or was started, through [`start_span_tracked`], under it or
    /// under one of its descendants.
    #[wasm_bindgen(js_name = isDescendant)]
    pub fn is_descendant(span: &TracingSpan, ancestor: &TracingSpan) -> bool;

    /// [`is_descendant`] for the active span. `false` when there is no active span or it belongs
    /// to another request.
    #[wasm_bindgen(js_name = isActiveWithin)]
    pub fn is_active_within(ancestor: &TracingSpan) -> bool;
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(extends = js_sys::Object)]
    #[derive(Debug, Clone)]
    pub type Tracing;

    /// `startSpan`: a child of the active span that does not itself become active.
    #[wasm_bindgen(catch, method, js_name = startSpan)]
    pub fn start_span(this: &Tracing, name: &str) -> Result<TracingSpan, JsValue>;

    /// `getActiveSpan`: `undefined` outside an invocation.
    #[wasm_bindgen(catch, method, js_name = getActiveSpan)]
    pub fn get_active_span(this: &Tracing) -> Result<Option<TracingSpan>, JsValue>;

    /// `withActiveSpan`: makes an existing span active while the callback runs, which
    /// it invokes exactly once, synchronously.
    #[wasm_bindgen(catch, method, js_name = withActiveSpan)]
    pub fn with_active_span(
        this: &Tracing,
        span: &TracingSpan,
        cb: &ScopedClosure<dyn FnMut()>,
    ) -> Result<(), JsValue>;

    /// Named `TracingSpan` to leave `Span` free for the `worker` wrapper.
    #[wasm_bindgen(extends = js_sys::Object, js_name = Span)]
    #[derive(Debug, Clone)]
    pub type TracingSpan;

    #[wasm_bindgen(catch, method, getter, js_name = isTraced)]
    pub fn is_traced(this: &TracingSpan) -> Result<bool, JsValue>;

    #[wasm_bindgen(catch, method, js_name = spanContext)]
    pub fn span_context(this: &TracingSpan) -> Result<TracingSpanContext, JsValue>;

    #[wasm_bindgen(catch, method, js_name = setAttribute)]
    pub fn set_attribute(this: &TracingSpan, key: &str, value: bool) -> Result<(), JsValue>;
    #[wasm_bindgen(catch, method, js_name = setAttribute)]
    pub fn set_attribute_with_f64(this: &TracingSpan, key: &str, value: f64)
        -> Result<(), JsValue>;
    #[wasm_bindgen(catch, method, js_name = setAttribute)]
    pub fn set_attribute_with_str(
        this: &TracingSpan,
        key: &str,
        value: &str,
    ) -> Result<(), JsValue>;

    #[wasm_bindgen(catch, method, js_name = recordException)]
    pub fn record_exception_with_str(this: &TracingSpan, message: &str) -> Result<(), JsValue>;
    /// `recordException` with an `Error` or a `{ code?, name?, message?, stack? }` object.
    #[wasm_bindgen(catch, method, js_name = recordException)]
    pub fn record_exception(this: &TracingSpan, exception: &JsValue) -> Result<(), JsValue>;

    #[wasm_bindgen(catch, method, js_name = updateName)]
    pub fn update_name(this: &TracingSpan, name: &str) -> Result<(), JsValue>;

    /// `setStatus({ code, message? })`.
    #[wasm_bindgen(catch, method, js_name = setStatus)]
    pub fn set_status(this: &TracingSpan, status: &js_sys::Object) -> Result<(), JsValue>;

    /// Idempotent.
    #[wasm_bindgen(catch, method)]
    pub fn end(this: &TracingSpan) -> Result<(), JsValue>;

    #[wasm_bindgen(extends = js_sys::Object)]
    #[derive(Debug, Clone)]
    pub type TracingSpanContext;

    #[wasm_bindgen(catch, method, getter, js_name = traceId)]
    pub fn trace_id(this: &TracingSpanContext) -> Result<String, JsValue>;
    #[wasm_bindgen(catch, method, getter, js_name = spanId)]
    pub fn span_id(this: &TracingSpanContext) -> Result<String, JsValue>;
    #[wasm_bindgen(catch, method, getter, js_name = traceFlags)]
    pub fn trace_flags(this: &TracingSpanContext) -> Result<f64, JsValue>;
}
