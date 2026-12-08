use std::any::TypeId;
use std::fmt::Debug;
use std::marker::PhantomData;

use tracing::field::{Field, Visit};
use tracing::{span, Dispatch, Event, Level, Subscriber};
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::Layer;

use super::{start_span, Span, SpanStatus};
use crate::send::SendWrapper;

struct WorkersSpan(SendWrapper<Span>);

#[derive(Clone, Copy)]
struct GetSpan(fn(&Dispatch, &span::Id) -> Option<Span>);

pub struct TracingLayer<S> {
    get_span: GetSpan,
    _subscriber: PhantomData<fn(S)>,
}

pub fn tracing_layer<S>() -> TracingLayer<S>
where
    S: Subscriber + for<'lookup> LookupSpan<'lookup>,
{
    TracingLayer {
        get_span: GetSpan(get_span::<S>),
        _subscriber: PhantomData,
    }
}

impl<S> Debug for TracingLayer<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TracingLayer").finish_non_exhaustive()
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
        .map(|span| span.0 .0.clone())
}

impl<S> Layer<S> for TracingLayer<S>
where
    S: Subscriber + for<'lookup> LookupSpan<'lookup>,
{
    fn on_new_span(&self, attrs: &span::Attributes<'_>, id: &span::Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else { return };
        let parent = span.parent().and_then(|parent| {
            let extensions = parent.extensions();
            extensions
                .get::<WorkersSpan>()
                .map(|span| span.0 .0.clone())
        });
        let name = attrs.metadata().name();
        let workers_span = match parent {
            Some(parent) => parent.in_scope(|| start_span(name)),
            None => start_span(name),
        };
        if workers_span.is_traced() {
            attrs.record(&mut Attributes(&workers_span));
        }
        span.extensions_mut()
            .insert(WorkersSpan(SendWrapper(workers_span)));
    }

    fn on_record(&self, id: &span::Id, values: &span::Record<'_>, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else { return };
        let extensions = span.extensions();
        if let Some(WorkersSpan(SendWrapper(workers_span))) = extensions.get() {
            if workers_span.is_traced() {
                values.record(&mut Attributes(workers_span));
            }
        }
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        if *event.metadata().level() != Level::ERROR {
            return;
        }
        let Some(span) = ctx.event_span(event) else {
            return;
        };
        let extensions = span.extensions();
        if let Some(WorkersSpan(SendWrapper(workers_span))) = extensions.get() {
            if workers_span.is_traced() {
                let mut message = ErrorMessage::default();
                event.record(&mut message);
                let message = message.message.or(message.error);
                if let Some(message) = &message {
                    workers_span.record_exception(message);
                }
                workers_span.set_status(SpanStatus::Error(message));
            }
        }
    }

    fn on_close(&self, id: span::Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(&id) else { return };
        let extensions = span.extensions();
        if let Some(WorkersSpan(SendWrapper(workers_span))) = extensions.get() {
            workers_span.end();
        }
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

pub trait TracingSpanExt {
    fn workers_span(&self) -> Option<Span>;
}

impl TracingSpanExt for tracing::Span {
    fn workers_span(&self) -> Option<Span> {
        self.with_subscriber(|(id, dispatch)| {
            let get_span = dispatch.downcast_ref::<GetSpan>()?;
            (get_span.0)(dispatch, id)
        })
        .flatten()
    }
}

struct Attributes<'a>(&'a Span);

impl Visit for Attributes<'_> {
    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "otel.status_code" => {
                if value == "error" {
                    self.0.set_status(SpanStatus::Error(None));
                }
            }
            "otel.kind" => {}
            name => {
                self.0.set_attribute(name, value);
            }
        }
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.0.set_attribute(field.name(), value);
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.0.set_attribute(field.name(), value);
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.0.set_attribute(field.name(), value);
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        self.0.set_attribute(field.name(), value);
    }

    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        self.0.set_attribute(field.name(), format!("{value:?}"));
    }
}

#[derive(Default)]
struct ErrorMessage {
    message: Option<String>,
    error: Option<String>,
}

impl Visit for ErrorMessage {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.record_debug(field, &format_args!("{value}"));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        match field.name() {
            "message" => self.message = Some(format!("{value:?}")),
            "error" => self.error = Some(format!("{value:?}")),
            _ => {}
        }
    }
}
