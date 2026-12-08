//! A [`tracing_subscriber::Layer`] that mirrors [`tracing`] spans into custom spans.
//!
//! Field visitors collect into plain data ([`SpanFields`], [`EventFields`]) that is applied to
//! the JS span afterwards. Visiting formats user `Debug` / `Display` values, which may themselves
//! emit `tracing` events, so it must never run while a span's registry extensions are locked: the
//! global dispatcher has no reentrancy guard, and on wasm a second lock attempt aborts the
//! isolate.

use std::any::TypeId;
use std::fmt::Debug;
use std::future::Future;
use std::marker::PhantomData;
use std::pin::Pin;
use std::task::{Context as TaskContext, Poll};

use pin_project::pin_project;
use tracing::field::{Field, Visit};
use tracing::{span, Dispatch, Event, Level, Metadata, Subscriber};
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::Layer;

use super::{active_span, start_span, Instrumented, Span, SpanStatus};
use crate::send::SendWrapper;

/// Per-span state, stored in the registry's extensions. Registry extensions must be
/// `Send + Sync`, which a JS span is not; a Worker isolate is single-threaded.
struct WorkersSpan(SendWrapper<SpanState>);

struct SpanState {
    span: Span,
    /// Cached `is_traced` at creation: an untraced span never becomes traced, so attribute
    /// building and JS calls are skipped for it.
    traced: bool,
    status: StatusFields,
    /// The message of the first error event inside the span, if any.
    error: Option<Option<String>>,
}

/// The `otel.status_code` and `otel.status_description` fields recorded so far.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct StatusFields {
    code: Option<StatusCode>,
    description: Option<String>,
}

impl StatusFields {
    fn merge(&mut self, other: StatusFields) {
        if other.code.is_some() {
            self.code = other.code;
        }
        if other.description.is_some() {
            self.description = other.description;
        }
    }
}

/// The status to set on a span when it closes, or `None` to leave it unset. An explicit
/// `otel.status_code` wins over everything else; otherwise `otel.status_description` or an error
/// event fail the span, with the description preferred as the message.
fn final_status(status: StatusFields, error: Option<Option<String>>) -> Option<SpanStatus> {
    match (status.code, status.description, error) {
        (Some(StatusCode::Ok), _, _) => Some(SpanStatus::Ok),
        (Some(StatusCode::Unset), _, _) | (None, None, None) => None,
        (Some(StatusCode::Error), description, error) => {
            Some(SpanStatus::Error(description.or(error.flatten())))
        }
        (None, Some(description), _) => Some(SpanStatus::Error(Some(description))),
        (None, None, Some(message)) => Some(SpanStatus::Error(message)),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusCode {
    Unset,
    Ok,
    Error,
}

impl StatusCode {
    /// Parses an `otel.status_code` value, case-insensitively, as `tracing-opentelemetry` does.
    fn parse(value: &str) -> Option<Self> {
        if value.eq_ignore_ascii_case("ok") {
            Some(Self::Ok)
        } else if value.eq_ignore_ascii_case("error") {
            Some(Self::Error)
        } else if value.eq_ignore_ascii_case("unset") {
            Some(Self::Unset)
        } else {
            None
        }
    }
}

/// Looks up the workers span of a `tracing` span id in the subscriber `S`. Found by
/// [`TracingSpanExt`] through [`Dispatch::downcast_ref`], which reaches the layer even when it is
/// nested inside other layers or a per-layer filter.
#[derive(Clone, Copy)]
struct GetSpan(fn(&Dispatch, &span::Id) -> Option<Span>);

/// A [`tracing_subscriber::Layer`] that mirrors every [`tracing`] span into a custom span, so
/// `#[instrument]` and `info_span!` show up in the trace waterfall. Create it with
/// [`tracing_layer`].
///
/// - A workers span is opened when its `tracing` span is created and ended when the `tracing`
///   span closes, i.e. when its last handle is dropped. It is a child of the span active when it
///   was created if that span is its `tracing` parent's workers span or nested inside it, such as
///   an [`enter_span`](super::enter_span) span inside a
///   [`TracingSpanExt::in_workers_scope`] call. Otherwise it is a child of its `tracing` parent's
///   workers span, and for a `tracing` root of the active span. Only spans started from Rust are
///   seen as nested; under a span started by JS code, the `tracing` parent's workers span wins.
/// - The span's fields become attributes, including fields recorded later with
///   [`tracing::Span::record`]. Integers become a JS `number`, as with [`Span::set_attribute`],
///   so values beyond 2^53 lose precision; record such values with `%` to keep them exact.
///   `Debug` and `Display` values (`?x`, `%x`) and errors are recorded as their formatted string.
/// - The [`tracing-opentelemetry`] special fields are honoured: `otel.name` renames the span,
///   `otel.status_code` (`"ok"`, `"error"` or `"unset"`, in any case) sets its status, and
///   `otel.status_description` fails it with that message unless `otel.status_code` says
///   otherwise. `otel.kind` is ignored, and an unrecognised `otel.status_code` is recorded as a
///   plain attribute.
/// - An `ERROR` event inside a span fails it, unless `otel.status_code` says otherwise, and
///   records an exception with the event's `message` or else its `error` field, if it has
///   either. So `#[instrument(err)]` marks the span failed when the function returns `Err`.
///   Other events are left to other layers, such as a `fmt` layer writing to the console.
///
/// Settings, all off or at their default unless set:
///
/// - [`with_location`](Self::with_location): record where each span was created.
/// - [`with_error_level`](Self::with_error_level): which events count as errors.
/// - [`with_return_values`](Self::with_return_values): record `#[instrument(ret)]` values.
/// - [`with_orphan_events`](Self::with_orphan_events): handle events outside any `tracing`
///   span.
///
/// Entering a `tracing` span does not make its workers span active, since `on_enter` and
/// `on_exit` are separate calls and the platform only activates a span for the duration of a
/// callback. So `fetch`, KV and other runtime spans nest under the active workers span, not under
/// an entered `tracing` span. Use [`TracingSpanExt::in_workers_scope`] or
/// [`WorkersInstrument::instrument_workers`] where that matters.
///
/// Use one `TracingLayer` per subscriber. A second one shares the first one's workers spans
/// instead of opening its own, and records error events onto them a second time.
///
/// Filter which spans are mirrored with [`Layer::with_filter`], e.g. by level or target.
///
/// ```ignore
/// use tracing_subscriber::prelude::*;
/// use worker::observability::tracing_layer;
///
/// #[worker::event(start)]
/// fn start() {
///     let layer = tracing_layer()
///         .with_location(true)
///         .with_error_level(tracing::Level::WARN)
///         .with_return_values(true);
///     let _ = tracing_subscriber::registry().with(layer).try_init();
/// }
/// ```
///
/// [`tracing-opentelemetry`]: https://docs.rs/tracing-opentelemetry
pub struct TracingLayer<S> {
    get_span: GetSpan,
    config: Config,
    _subscriber: PhantomData<fn(S)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Config {
    location: bool,
    error_level: Option<Level>,
    return_values: bool,
    orphan_events: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            location: false,
            error_level: Some(Level::ERROR),
            return_values: false,
            orphan_events: false,
        }
    }
}

impl Config {
    /// Whether an event at `level` counts as an error: `level` is at least as severe as
    /// `error_level`. In `tracing`, more severe levels compare as smaller.
    fn is_error(&self, level: Level) -> bool {
        self.error_level
            .is_some_and(|error_level| level <= error_level)
    }
}

/// Create a [`TracingLayer`] with the default settings.
pub fn tracing_layer<S>() -> TracingLayer<S>
where
    S: Subscriber + for<'lookup> LookupSpan<'lookup>,
{
    TracingLayer {
        get_span: GetSpan(get_span::<S>),
        config: Config::default(),
        _subscriber: PhantomData,
    }
}

impl<S> TracingLayer<S> {
    /// Record where each span was created as the `code.file.path`, `code.line.number` and
    /// `code.module.name` attributes, as `tracing-opentelemetry` does. Off by default.
    pub fn with_location(mut self, location: bool) -> Self {
        self.config.location = location;
        self
    }

    /// Treat events at `level` or more severe as errors: each fails its span and records an
    /// exception on it. `None` leaves all events to other layers. Defaults to [`Level::ERROR`].
    pub fn with_error_level(mut self, level: impl Into<Option<Level>>) -> Self {
        self.config.error_level = level.into();
        self
    }

    /// Record the `return` field of events, emitted by `#[instrument(ret)]`, as a `return`
    /// attribute on their span. Off by default, since return values may hold data that should
    /// not leave the Worker.
    pub fn with_return_values(mut self, return_values: bool) -> Self {
        self.config.return_values = return_values;
        self
    }

    /// Apply error events and return values outside any `tracing` span to the active workers
    /// span, such as an [`enter_span`](super::enter_span) span or the invocation's root span. An
    /// error then sets the span's error status immediately, as nothing tells the layer when that
    /// span ends. Events with an explicit `parent:` that this layer does not record are still
    /// ignored. Off by default, since a stray `error!` would otherwise fail the whole
    /// invocation's root span.
    pub fn with_orphan_events(mut self, orphan_events: bool) -> Self {
        self.config.orphan_events = orphan_events;
        self
    }
}

impl<S> Clone for TracingLayer<S> {
    fn clone(&self) -> Self {
        Self {
            get_span: self.get_span,
            config: self.config,
            _subscriber: PhantomData,
        }
    }
}

impl<S> Debug for TracingLayer<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TracingLayer")
            .field("location", &self.config.location)
            .field("error_level", &self.config.error_level)
            .field("return_values", &self.config.return_values)
            .field("orphan_events", &self.config.orphan_events)
            .finish_non_exhaustive()
    }
}

impl<S> Default for TracingLayer<S>
where
    S: Subscriber + for<'lookup> LookupSpan<'lookup>,
{
    fn default() -> Self {
        tracing_layer()
    }
}

fn get_span<S>(dispatch: &Dispatch, id: &span::Id) -> Option<Span>
where
    S: Subscriber + for<'lookup> LookupSpan<'lookup>,
{
    let span = dispatch.downcast_ref::<S>()?.span(id)?;
    let extensions = span.extensions();
    extensions
        .get::<WorkersSpan>()
        .map(|state| state.0.span.clone())
}

/// The workers span of a registry span and whether it is traced, read under a short-lived lock.
fn workers_span_of<S>(span: &tracing_subscriber::registry::SpanRef<'_, S>) -> Option<(Span, bool)>
where
    S: for<'lookup> LookupSpan<'lookup>,
{
    let extensions = span.extensions();
    extensions
        .get::<WorkersSpan>()
        .map(|state| (state.0.span.clone(), state.0.traced))
}

impl<S> Layer<S> for TracingLayer<S>
where
    S: Subscriber + for<'lookup> LookupSpan<'lookup>,
{
    fn on_new_span(&self, attrs: &span::Attributes<'_>, id: &span::Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else { return };
        // Another `TracingLayer` in the same subscriber already mirrored this span.
        if span.extensions().get::<WorkersSpan>().is_some() {
            return;
        }
        let parent = span
            .parent()
            .and_then(|parent| workers_span_of(&parent))
            .map(|(span, _)| span);
        let metadata = attrs.metadata();
        // Nest under the active span when it is the `tracing` parent's workers span or inside
        // it, e.g. an `enter_span` around this span's creation; otherwise under the `tracing`
        // parent's workers span, which an entered `tracing` span does not make active.
        let workers_span = match parent {
            Some(parent) if !parent.is_active_within() => {
                parent.in_scope(|| start_span(metadata.name()))
            }
            _ => start_span(metadata.name()),
        };
        let traced = workers_span.is_traced();
        let mut status = StatusFields::default();
        if traced {
            if self.config.location {
                for (key, value) in location_attributes(metadata) {
                    value.set_on(&workers_span, key);
                }
            }
            let mut fields = SpanFields::default();
            attrs.record(&mut fields);
            status = fields.apply(&workers_span);
        }
        span.extensions_mut()
            .insert(WorkersSpan(SendWrapper(SpanState {
                span: workers_span,
                traced,
                status,
                error: None,
            })));
    }

    fn on_record(&self, id: &span::Id, values: &span::Record<'_>, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else { return };
        let Some((workers_span, true)) = workers_span_of(&span) else {
            return;
        };
        let mut fields = SpanFields::default();
        values.record(&mut fields);
        let status = fields.apply(&workers_span);
        let mut extensions = span.extensions_mut();
        if let Some(WorkersSpan(SendWrapper(state))) = extensions.get_mut() {
            state.status.merge(status);
        }
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let is_error = self.config.is_error(*event.metadata().level());
        if !is_error && !self.config.return_values {
            return;
        }
        match ctx.event_span(event) {
            Some(span) => {
                let Some((workers_span, true)) = workers_span_of(&span) else {
                    return;
                };
                let Some(error) = self.record_event(event, is_error, &workers_span) else {
                    return;
                };
                let mut extensions = span.extensions_mut();
                if let Some(WorkersSpan(SendWrapper(state))) = extensions.get_mut() {
                    state.error.get_or_insert(error);
                }
            }
            None if self.config.orphan_events && event.parent().is_none() => {
                if let Some(span) = active_span().filter(Span::is_traced) {
                    if let Some(message) = self.record_event(event, is_error, &span) {
                        span.set_status(SpanStatus::Error(message));
                    }
                }
            }
            None => {}
        }
    }

    fn on_close(&self, id: span::Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(&id) else { return };
        let Some(WorkersSpan(SendWrapper(state))) = span.extensions_mut().remove() else {
            return;
        };
        if state.traced {
            if let Some(status) = final_status(state.status, state.error) {
                state.span.set_status(status);
            }
        }
        state.span.end();
    }

    unsafe fn downcast_raw(&self, id: TypeId) -> Option<*const ()> {
        if id == TypeId::of::<Self>() {
            Some(self as *const Self as *const ())
        } else if id == TypeId::of::<GetSpan>() {
            Some(&self.get_span as *const GetSpan as *const ())
        } else {
            None
        }
    }
}

impl<S> TracingLayer<S> {
    /// Records `event` onto `span`: an exception if `is_error`, and its `return` field if return
    /// values are recorded. Returns the error status message, `Some(None)` for an error event
    /// with neither a `message` nor an `error` field, or `None` if the event is not an error.
    fn record_event(
        &self,
        event: &Event<'_>,
        is_error: bool,
        span: &Span,
    ) -> Option<Option<String>> {
        let mut fields = EventFields::default();
        event.record(&mut fields);
        if self.config.return_values {
            if let Some(value) = fields.return_value {
                span.set_attribute("return", value);
            }
        }
        if !is_error {
            return None;
        }
        let message = fields.message.or(fields.error);
        if let Some(message) = &message {
            span.record_exception(message);
        }
        Some(message)
    }
}

/// The `code.*` attributes for where a span was created.
fn location_attributes(metadata: &Metadata<'_>) -> Vec<(&'static str, Attribute)> {
    let mut attributes = Vec::new();
    if let Some(file) = metadata.file() {
        attributes.push(("code.file.path", Attribute::String(file.to_owned())));
    }
    if let Some(line) = metadata.line() {
        attributes.push(("code.line.number", Attribute::Number(line.into())));
    }
    if let Some(module) = metadata.module_path() {
        attributes.push(("code.module.name", Attribute::String(module.to_owned())));
    }
    attributes
}

mod sealed {
    pub trait SealedSpan {}
    impl SealedSpan for tracing::Span {}
    pub trait SealedFuture {}
    impl<F: std::future::Future> SealedFuture for F {}
}

/// Access to the workers span that [`TracingLayer`] mirrors a [`tracing::Span`] into.
pub trait TracingSpanExt: sealed::SealedSpan {
    /// The workers span of this `tracing` span. `None` when the span is disabled, or its
    /// subscriber has no [`TracingLayer`] or did not record it. A layer behind
    /// `tracing_subscriber::reload` cannot be found, as `reload` hides the layers it wraps.
    fn workers_span(&self) -> Option<Span>;

    /// Run `f` with this `tracing` span entered and its workers span active, so runtime
    /// operations such as `fetch` inside `f` nest under it. Without a workers span this is
    /// [`tracing::Span::in_scope`].
    fn in_workers_scope<R>(&self, f: impl FnOnce() -> R) -> R;
}

impl TracingSpanExt for tracing::Span {
    fn workers_span(&self) -> Option<Span> {
        self.with_subscriber(|(id, dispatch)| {
            let get_span = dispatch.downcast_ref::<GetSpan>()?;
            (get_span.0)(dispatch, id)
        })
        .flatten()
    }

    fn in_workers_scope<R>(&self, f: impl FnOnce() -> R) -> R {
        match self.workers_span() {
            Some(workers_span) => self.in_scope(|| workers_span.in_scope(f)),
            None => self.in_scope(f),
        }
    }
}

/// A future with a [`tracing::Span`] entered and its workers span active on every poll, from
/// [`WorkersInstrument::instrument_workers`].
#[pin_project]
#[derive(Debug)]
pub struct WorkersInstrumented<F> {
    #[pin]
    inner: tracing::instrument::Instrumented<Instrumented<F>>,
}

impl<F: Future> Future for WorkersInstrumented<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<F::Output> {
        self.project().inner.poll(cx)
    }
}

/// Instrument a future with a [`tracing::Span`] and its workers span.
pub trait WorkersInstrument: Future + Sized + sealed::SealedFuture {
    /// Like [`tracing::Instrument::instrument`], and also makes the span's workers span active on
    /// every poll, so runtime operations inside the future nest under it. Without a workers span
    /// this is [`tracing::Instrument::instrument`].
    fn instrument_workers(self, span: tracing::Span) -> WorkersInstrumented<Self> {
        let inner = Instrumented {
            span: span.workers_span(),
            inner: self,
        };
        WorkersInstrumented {
            inner: tracing::Instrument::instrument(inner, span),
        }
    }

    /// [`instrument_workers`](Self::instrument_workers) with the current `tracing` span,
    /// [`tracing::Span::current`]. Compare [`in_current_span`](super::in_current_span), which
    /// uses the active workers span.
    fn in_current_tracing_span(self) -> WorkersInstrumented<Self> {
        self.instrument_workers(tracing::Span::current())
    }
}

impl<F: Future> WorkersInstrument for F {}

/// An attribute value collected from a `tracing` field.
#[derive(Debug, Clone, PartialEq)]
enum Attribute {
    Bool(bool),
    Number(f64),
    String(String),
}

impl Attribute {
    fn set_on(self, span: &Span, key: &str) {
        match self {
            Self::Bool(value) => span.set_attribute(key, value),
            Self::Number(value) => span.set_attribute(key, value),
            Self::String(value) => span.set_attribute(key, value),
        };
    }
}

/// The fields of a span, collected without touching the span.
#[derive(Debug, Default, PartialEq)]
struct SpanFields {
    attributes: Vec<(&'static str, Attribute)>,
    name: Option<String>,
    status: StatusFields,
}

impl SpanFields {
    /// Sets the attributes and name on `span`, and returns the status fields for the span state.
    fn apply(self, span: &Span) -> StatusFields {
        if let Some(name) = self.name {
            span.update_name(name);
        }
        for (key, value) in self.attributes {
            value.set_on(span, key);
        }
        self.status
    }

    /// Handles an `otel.*` field given as a string. Returns `false` for an ordinary field, and for
    /// an unrecognised `otel.status_code`, which is then recorded as an attribute.
    fn special(&mut self, field: &Field, value: &str) -> bool {
        match field.name() {
            "otel.name" => self.name = Some(value.to_owned()),
            "otel.status_code" => match StatusCode::parse(value) {
                Some(code) => self.status.code = Some(code),
                None => return false,
            },
            "otel.status_description" => self.status.description = Some(value.to_owned()),
            "otel.kind" => {}
            _ => return false,
        }
        true
    }

    fn push(&mut self, field: &Field, value: Attribute) {
        self.attributes.push((field.name(), value));
    }
}

impl Visit for SpanFields {
    fn record_str(&mut self, field: &Field, value: &str) {
        if !self.special(field, value) {
            self.push(field, Attribute::String(value.to_owned()));
        }
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.push(field, Attribute::Bool(value));
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.push(field, Attribute::Number(value as f64));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.push(field, Attribute::Number(value as f64));
    }

    fn record_i128(&mut self, field: &Field, value: i128) {
        self.push(field, Attribute::Number(value as f64));
    }

    fn record_u128(&mut self, field: &Field, value: u128) {
        self.push(field, Attribute::Number(value as f64));
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        self.push(field, Attribute::Number(value));
    }

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        self.push(field, Attribute::String(value.to_string()));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        // `%x` reaches here as a `Debug` that formats with `Display`, so `otel.*` fields set with
        // `%` or `?` are honoured too, the latter with one pair of surrounding quotes removed.
        let value = format!("{value:?}");
        let unquoted = value
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
            .unwrap_or(&value);
        if !self.special(field, unquoted) {
            self.push(field, Attribute::String(value));
        }
    }
}

/// The `message`, `error` and `return` fields of an event.
#[derive(Debug, Default, PartialEq, Eq)]
struct EventFields {
    message: Option<String>,
    error: Option<String>,
    return_value: Option<String>,
}

impl EventFields {
    fn set(&mut self, field: &Field, value: String) {
        match field.name() {
            "message" => self.message = Some(value),
            "error" => self.error = Some(value),
            "return" => self.return_value = Some(value),
            _ => {}
        }
    }
}

impl Visit for EventFields {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.set(field, value.to_owned());
    }

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        self.set(field, value.to_string());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        self.set(field, format!("{value:?}"));
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use tracing::field::Empty;
    use tracing_subscriber::layer::SubscriberExt;

    use super::*;

    #[derive(Debug, PartialEq)]
    enum Captured {
        New(SpanFields, Vec<(&'static str, Attribute)>),
        Record(SpanFields),
        Event(EventFields),
    }

    thread_local! {
        static CAPTURED: RefCell<Vec<Captured>> = const { RefCell::new(Vec::new()) };
    }

    /// Runs the visitors the way `TracingLayer` does, without JS spans.
    struct Capture;

    impl<S: Subscriber> Layer<S> for Capture {
        fn on_new_span(&self, attrs: &span::Attributes<'_>, _: &span::Id, _: Context<'_, S>) {
            let mut fields = SpanFields::default();
            attrs.record(&mut fields);
            let location = location_attributes(attrs.metadata());
            CAPTURED.with_borrow_mut(|c| c.push(Captured::New(fields, location)));
        }

        fn on_record(&self, _: &span::Id, values: &span::Record<'_>, _: Context<'_, S>) {
            let mut fields = SpanFields::default();
            values.record(&mut fields);
            CAPTURED.with_borrow_mut(|c| c.push(Captured::Record(fields)));
        }

        fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
            let mut fields = EventFields::default();
            event.record(&mut fields);
            CAPTURED.with_borrow_mut(|c| c.push(Captured::Event(fields)));
        }
    }

    fn capture(f: impl FnOnce()) -> Vec<Captured> {
        CAPTURED.with_borrow_mut(Vec::clear);
        tracing::subscriber::with_default(tracing_subscriber::registry().with(Capture), f);
        CAPTURED.with_borrow_mut(std::mem::take)
    }

    fn string(value: &str) -> Attribute {
        Attribute::String(value.to_owned())
    }

    #[test]
    fn span_fields() {
        let captured = capture(|| {
            let span = tracing::info_span!(
                "s",
                flag = true,
                count = 7,
                big = u64::MAX,
                ratio = 0.5,
                text = "plain",
                debug = ?Some(1),
                display = %"shown",
                quoted = ?"keeps quotes",
                otel.name = ?"renamed",
                otel.kind = "server",
                otel.status_code = "bogus",
                otel.status_description = Empty,
            );
            span.record("otel.status_code", "ERROR");
            span.record("otel.status_description", "why");
        });
        let [Captured::New(fields, location), Captured::Record(first), Captured::Record(second)] =
            &captured[..]
        else {
            panic!("unexpected callbacks: {captured:?}");
        };
        assert_eq!(
            fields.attributes,
            [
                ("flag", Attribute::Bool(true)),
                ("count", Attribute::Number(7.0)),
                ("big", Attribute::Number(u64::MAX as f64)),
                ("ratio", Attribute::Number(0.5)),
                ("text", string("plain")),
                ("debug", string("Some(1)")),
                ("display", string("shown")),
                ("quoted", string("\"keeps quotes\"")),
                ("otel.status_code", string("bogus")),
            ]
        );
        assert_eq!(fields.name.as_deref(), Some("renamed"));
        assert_eq!(fields.status, StatusFields::default());

        assert_eq!(first.status.code, Some(StatusCode::Error));
        assert_eq!(second.status.description.as_deref(), Some("why"));
        assert!(first.attributes.is_empty() && second.attributes.is_empty());

        let keys: Vec<_> = location.iter().map(|(key, _)| *key).collect();
        assert_eq!(
            keys,
            ["code.file.path", "code.line.number", "code.module.name"]
        );
        assert_eq!(location[0].1, string(file!()));
        assert_eq!(location[2].1, string(module_path!()));
    }

    #[test]
    fn event_fields() {
        let err = std::io::Error::other("disk full");
        let captured = capture(|| {
            tracing::error!(error = "boom", "failed {}", 1);
            tracing::error!(error = &err as &(dyn std::error::Error + 'static));
            tracing::info!(r#return = ?Some(3));
        });
        assert_eq!(
            captured,
            [
                Captured::Event(EventFields {
                    message: Some("failed 1".into()),
                    error: Some("boom".into()),
                    return_value: None,
                }),
                Captured::Event(EventFields {
                    message: None,
                    error: Some("disk full".into()),
                    return_value: None,
                }),
                Captured::Event(EventFields {
                    message: None,
                    error: None,
                    return_value: Some("Some(3)".into()),
                }),
            ]
        );
    }

    #[test]
    fn status_fields_merge() {
        let mut status = StatusFields {
            code: Some(StatusCode::Error),
            description: None,
        };
        status.merge(StatusFields {
            code: None,
            description: Some("why".into()),
        });
        assert_eq!(status.code, Some(StatusCode::Error));
        assert_eq!(status.description.as_deref(), Some("why"));
    }

    #[test]
    fn parses_status_codes_case_insensitively() {
        assert_eq!(StatusCode::parse("ok"), Some(StatusCode::Ok));
        assert_eq!(StatusCode::parse("Error"), Some(StatusCode::Error));
        assert_eq!(StatusCode::parse("UNSET"), Some(StatusCode::Unset));
        assert_eq!(StatusCode::parse("failed"), None);
    }

    #[test]
    fn error_level() {
        let config = Config::default();
        assert!(config.is_error(Level::ERROR));
        assert!(!config.is_error(Level::WARN));

        let warn = Config {
            error_level: Some(Level::WARN),
            ..config
        };
        assert!(warn.is_error(Level::ERROR));
        assert!(warn.is_error(Level::WARN));
        assert!(!warn.is_error(Level::INFO));

        let off = Config {
            error_level: None,
            ..config
        };
        assert!(!off.is_error(Level::ERROR));
    }

    #[test]
    fn final_status_precedence() {
        let msg = |s: &str| Some(s.to_owned());
        let status = |code, description: Option<String>| StatusFields { code, description };
        assert_eq!(final_status(status(None, None), None), None);
        assert_eq!(
            final_status(status(None, None), Some(msg("boom"))),
            Some(SpanStatus::Error(msg("boom")))
        );
        assert_eq!(
            final_status(status(None, None), Some(None)),
            Some(SpanStatus::Error(None))
        );
        // A description alone fails the span, as in `tracing-opentelemetry`.
        assert_eq!(
            final_status(status(None, msg("why")), None),
            Some(SpanStatus::Error(msg("why")))
        );
        assert_eq!(
            final_status(status(None, msg("why")), Some(msg("boom"))),
            Some(SpanStatus::Error(msg("why")))
        );
        assert_eq!(
            final_status(status(Some(StatusCode::Ok), msg("why")), Some(msg("boom"))),
            Some(SpanStatus::Ok)
        );
        assert_eq!(
            final_status(
                status(Some(StatusCode::Unset), msg("why")),
                Some(msg("boom"))
            ),
            None
        );
        assert_eq!(
            final_status(status(Some(StatusCode::Error), None), None),
            Some(SpanStatus::Error(None))
        );
        assert_eq!(
            final_status(status(Some(StatusCode::Error), None), Some(msg("boom"))),
            Some(SpanStatus::Error(msg("boom")))
        );
    }
}
