use super::SomeSharedData;
use futures_channel::oneshot;
use futures_util::future::{join, select, Either};
use std::cell::RefCell;
use std::pin::pin;
use std::time::Duration;
use tracing::instrument::WithSubscriber;
use tracing::Instrument;
use tracing_subscriber::layer::SubscriberExt;
use worker::observability::{
    active_span, enter_span, enter_span_async, start_span, tracing_layer, Span, SpanStatus,
    TracingSpanExt, WorkersInstrument,
};
use worker::{js_sys, Delay, Env, Request, Response, Result};

fn is_active(span: &Span) -> bool {
    active_span().as_ref() == Some(span)
}

/// Sync spans: values come back out, nesting follows `enter_span` / `in_scope`, the enclosing
/// span is restored afterwards, and the span API is callable on open and ended spans.
pub fn handle_spans(_req: Request, _env: Env, _data: SomeSharedData) -> Result<Response> {
    let root = active_span().expect("inside an invocation");
    let mut calls = 0;

    let (value, outer_active, inner_active) = enter_span("outer", |outer| {
        calls += 1;
        outer
            .set_attribute("kind", "sync")
            .set_attribute("count", 7)
            .set_attribute("ratio", 0.5)
            .set_attribute("ok", true)
            .set_attribute("owned", String::from("string"));
        let (inner, inner_active) = enter_span("inner", |inner| (21, is_active(inner)));
        (inner * 2, is_active(outer), inner_active)
    });

    let manual = start_span("manual");
    let manual_active_before = is_active(&manual);
    let manual_active_in_scope = manual.in_scope(|| is_active(&manual));
    manual.record_exception("plain message");
    manual.record_exception(&worker::Error::RustError("rust error".into()));
    manual.record_js_exception(&js_sys::Error::new("js error").into());
    manual
        .update_name("manual-renamed")
        .set_status(SpanStatus::Error(Some("failed".into())));
    let _ = manual.span_context();
    manual.end();
    manual.end();
    manual.set_attribute("after_end", true);

    Response::from_json(&serde_json::json!({
        "value": value,
        "calls": calls,
        "outer_active": outer_active,
        "inner_active": inner_active,
        "manual_active_before": manual_active_before,
        "manual_active_in_scope": manual_active_in_scope,
        "root_restored": is_active(&root),
    }))
}

/// Async spans stay active across `.await`s, and borrowed (non-`'static`) state can be used
/// inside them.
#[worker::send]
pub async fn handle_async_spans(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let root = active_span().expect("inside an invocation");
    let owned = String::from("borrowed");
    let borrowed = &owned;

    let (before, after, nested, value) = enter_span_async("async-outer", |span| async move {
        let before = is_active(&span);
        Delay::from(Duration::from_millis(5)).await;
        let after = is_active(&span);
        let nested = enter_span_async("async-inner", |inner| async move {
            Delay::from(Duration::from_millis(1)).await;
            is_active(&inner)
        })
        .await;
        (before, after && is_active(&span), nested, borrowed.len())
    })
    .await;

    Response::from_json(&serde_json::json!({
        "before": before,
        "after": after,
        "nested": nested,
        "value": value,
        "root_restored": is_active(&root),
    }))
}

/// Concurrent spans polled by the same executor tick each see their own span on every poll.
#[worker::send]
pub async fn handle_concurrent_spans(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let task = |name: &'static str, ms: u64| {
        enter_span_async(name, move |span| async move {
            let mut seen = vec![is_active(&span)];
            for _ in 0..3 {
                Delay::from(Duration::from_millis(ms)).await;
                seen.push(is_active(&span));
            }
            seen
        })
    };
    let (a, b) = futures_util::future::join(task("task-a", 3), task("task-b", 7)).await;

    Response::from_json(&serde_json::json!({ "a": a, "b": b }))
}

thread_local! {
    static STASHED_SPAN: RefCell<Option<Span>> = const { RefCell::new(None) };
}

pub fn handle_stash_span(_req: Request, _env: Env, _data: SomeSharedData) -> Result<Response> {
    STASHED_SPAN.with(|stashed| *stashed.borrow_mut() = Some(start_span("stashed")));
    Response::ok("stashed")
}

pub fn handle_foreign_span(_req: Request, _env: Env, _data: SomeSharedData) -> Result<Response> {
    let span = STASHED_SPAN
        .with(|stashed| stashed.borrow_mut().take())
        .expect("a span stashed by an earlier request");
    let value = span.in_scope(|| 42);
    span.set_attribute("foreign", true)
        .update_name("foreign")
        .set_status(SpanStatus::Ok);
    span.record_exception("foreign");
    let traced = span.is_traced();
    let _ = span.span_context();
    span.end();
    Response::from_json(&serde_json::json!({ "value": value, "traced": traced }))
}

thread_local! {
    static PARKED: RefCell<Option<oneshot::Sender<()>>> = const { RefCell::new(None) };
}

/// Parks until another request runs `handle_wake_parked`, so the next poll of this handler, and
/// of the `in_current_span` wrapper around it, happens in that request's context.
#[worker::send]
pub async fn handle_park(_req: Request, _env: Env, _data: SomeSharedData) -> Result<Response> {
    let (tx, rx) = oneshot::channel();
    PARKED.with(|parked| *parked.borrow_mut() = Some(tx));
    // The pending timer keeps the runtime from cancelling the parked request as hung.
    let timeout = pin!(Delay::from(Duration::from_secs(5)));
    match select(rx, timeout).await {
        Either::Left(_) => Response::empty(),
        Either::Right(_) => Response::error("not woken", 504),
    }
}

pub fn handle_wake_parked(_req: Request, _env: Env, _data: SomeSharedData) -> Result<Response> {
    match PARKED.with(|parked| parked.borrow_mut().take()) {
        Some(tx) => {
            let _ = tx.send(());
            Response::ok("woken")
        }
        None => Response::error("nothing parked", 404),
    }
}

/// The tracing layer: each `tracing` span gets its own workers span, stable across lookups, and
/// `in_workers_scope` makes it active. Tracing is disabled on the test worker, so spans are
/// untraced and the layer skips fields, `otel.*` fields and error events entirely; those are
/// covered by the unit tests in `worker/src/observability/tracing_layer.rs`. Parent/child
/// structure is not observable here either.
pub fn handle_tracing_layer(_req: Request, _env: Env, _data: SomeSharedData) -> Result<Response> {
    let root = active_span().expect("inside an invocation");
    let outside = tracing::info_span!("outside");
    let subscriber = tracing_subscriber::registry().with(tracing_layer());
    let mut result = tracing::subscriber::with_default(subscriber, || {
        let outer = tracing::info_span!(
            "outer",
            kind = "sync",
            count = 7,
            big = u64::MAX,
            debug = ?Some(1),
            otel.name = "outer-renamed",
            otel.kind = "server",
            otel.status_code = tracing::field::Empty,
            value = tracing::field::Empty
        );
        let outer_span = outer.workers_span();
        let (inner_differs, inner_stable, inner_active, inner_scoped) = outer.in_scope(|| {
            let inner = tracing::info_span!("inner", ok = true);
            let inner_span = inner
                .workers_span()
                .expect("a workers span for the inner span");
            let active = inner_span.in_scope(|| is_active(&inner_span));
            let scoped = inner.in_workers_scope(|| is_active(&inner_span));
            let _entered = inner.enter();
            tracing::error!(error = "boom", "failed");
            tracing::error!(error = %worker::Error::RustError("second".into()));
            tracing::info!("not an error");
            (
                outer_span.as_ref() != Some(&inner_span),
                inner.workers_span().as_ref() == Some(&inner_span),
                active,
                scoped,
            )
        });
        outer.record("value", 1.5);
        outer.record("otel.status_code", "Ok");
        drop(outer);
        serde_json::json!({
            "outer": outer_span.is_some(),
            "inner_differs": inner_differs,
            "inner_stable": inner_stable,
            "inner_active": inner_active,
            "inner_scoped": inner_scoped,
            "none": tracing::Span::none().workers_span().is_none(),
            "none_scoped": tracing::Span::none().in_workers_scope(|| is_active(&root)),
        })
    });
    result["outside"] = outside.workers_span().is_none().into();
    result["root_restored"] = is_active(&root).into();
    Response::from_json(&result)
}

#[tracing::instrument(err, ret)]
fn checked_half(n: i32) -> std::result::Result<i32, String> {
    let current = tracing::Span::current().workers_span();
    assert!(current.is_some(), "an instrumented fn has a workers span");
    if n % 2 == 0 {
        Ok(n / 2)
    } else {
        Err(format!("{n} is odd"))
    }
}

#[tracing::instrument]
fn nested_helper() -> Span {
    tracing::Span::current()
        .workers_span()
        .expect("an instrumented fn has a workers span")
}

/// Which workers span a `tracing` span nests under when the two span APIs are mixed: the active
/// span when it is inside the `tracing` parent's workers span, the `tracing` parent's otherwise.
pub fn handle_tracing_layer_parents(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let root = active_span().expect("inside an invocation");
    let subscriber = tracing_subscriber::registry().with(tracing_layer());
    let result = tracing::subscriber::with_default(subscriber, || {
        // `handler`'s workers span is active, so `db` nests under it, and `helper` under `db`.
        let handler = tracing::info_span!("handler");
        let handler_span = handler.workers_span().expect("a workers span");
        let (db, helper) =
            handler.in_workers_scope(|| enter_span("db", |db| (db.clone(), nested_helper())));

        // Only the `tracing` span is entered: `db` nests under the root span, outside `handler`,
        // so `helper` keeps its `tracing` parent's workers span.
        let plain = tracing::info_span!("plain");
        let plain_span = plain.workers_span().expect("a workers span");
        let (plain_db, plain_helper) =
            plain.in_scope(|| enter_span("db", |db| (db.clone(), nested_helper())));

        serde_json::json!({
            "db_in_handler": db.is_descendant_of(&handler_span),
            "helper_in_db": helper.is_descendant_of(&db) && helper != db,
            "plain_db_outside": !plain_db.is_descendant_of(&plain_span),
            "plain_helper_in_plain": plain_helper.is_descendant_of(&plain_span),
            "plain_helper_not_in_db": !plain_helper.is_descendant_of(&plain_db),
            "handler_in_root": handler_span.is_descendant_of(&root),
        })
    });
    let mut result = result;
    result["root_restored"] = is_active(&root).into();
    Response::from_json(&result)
}

/// Every layer setting enabled, with `#[instrument(err, ret)]` and events inside and outside
/// any `tracing` span. With tracing disabled the settings' code paths do not run (see
/// `handle_tracing_layer`), so this only checks that such a subscriber builds, that
/// `#[instrument]` functions get a workers span and return normally, and that the root span is
/// left active.
pub fn handle_tracing_layer_settings(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let root = active_span().expect("inside an invocation");
    let layer = tracing_layer()
        .with_location(true)
        .with_error_level(tracing::Level::WARN)
        .with_return_values(true)
        .with_orphan_events(true);
    let subscriber = tracing_subscriber::registry().with(layer);
    let result = tracing::subscriber::with_default(subscriber, || {
        let outer = tracing::info_span!("settings");
        let results = outer.in_workers_scope(|| (checked_half(4), checked_half(3)));
        tracing::warn!("outside any tracing span");
        tracing::info!(r#return = 1, "orphan return value");
        let disabled = tracing_layer::<tracing_subscriber::Registry>().with_error_level(None);
        serde_json::json!({
            "ok": results.0 == Ok(2),
            "err": results.1 == Err("3 is odd".into()),
            "debug": format!("{disabled:?}").contains("error_level: None"),
        })
    });
    let mut result = result;
    result["root_restored"] = is_active(&root).into();
    Response::from_json(&result)
}

/// `instrument_workers` keeps each future's workers span active across awaits, also while
/// another instrumented future runs concurrently.
#[worker::send]
pub async fn handle_async_tracing_layer(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let root = active_span().expect("inside an invocation");
    let subscriber = tracing_subscriber::registry().with(tracing_layer());
    let dispatch = tracing::Dispatch::new(subscriber);
    let (a, b) = tracing::dispatcher::with_default(&dispatch, || {
        (tracing::info_span!("a"), tracing::info_span!("b"))
    });

    async fn observe(ms: u64) -> Vec<bool> {
        let expected = tracing::Span::current().workers_span();
        let mut seen = Vec::new();
        for _ in 0..2 {
            seen.push(expected.is_some() && active_span() == expected);
            Delay::from(Duration::from_millis(ms)).await;
        }
        seen.push(expected.is_some() && active_span() == expected);
        seen
    }

    let (a, b) = WithSubscriber::with_subscriber(
        join(
            observe(3).instrument_workers(a),
            observe(5).instrument_workers(b),
        ),
        dispatch.clone(),
    )
    .await;

    // A plain `tracing::Instrument` still finds the workers span, but does not activate it.
    let span = tracing::dispatcher::with_default(&dispatch, || tracing::info_span!("plain"));
    let expected = span.workers_span();
    let plain_active = WithSubscriber::with_subscriber(
        async {
            Delay::from(Duration::from_millis(1)).await;
            tracing::Span::current().workers_span() == expected && is_active(&root)
        }
        .instrument(span),
        dispatch,
    )
    .await;

    Response::from_json(&serde_json::json!({
        "a": a,
        "b": b,
        "plain_finds_span_root_active": plain_active,
        "root_restored": is_active(&root),
    }))
}
