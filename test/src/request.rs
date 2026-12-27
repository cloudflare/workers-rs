use crate::SomeSharedData;

use super::ApiData;
use futures_util::StreamExt;
use futures_util::TryStreamExt;
use serde::Deserialize;
use serde::Serialize;
use std::time::Duration;
use worker::Env;
use worker::{
    console_log, ok, web_sys, AbortSignal, Date, Delay, Request, Response, ResponseBody,
    ResponseBuilder, Result,
};

#[allow(clippy::needless_pass_by_value)]
pub fn handle_a_request(req: Request, _env: Env, _data: SomeSharedData) -> Result<Response> {
    Response::ok(format!(
        "req at: {}, located at: {:?}, within: {}",
        req.path(),
        req.cf().map(|cf| cf.coordinates().unwrap_or_default()),
        req.cf().map_or(String::from("No CF properties"), |cf| cf
            .region()
            .unwrap_or_else(|| "unknown region".into()))
    ))
}

pub async fn handle_async_request(
    req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    Response::ok(format!(
        "[async] req at: {}, located at: {:?}, within: {}",
        req.path(),
        req.cf().map(|cf| cf.coordinates().unwrap_or_default()),
        req.cf().map_or(String::from("No CF properties"), |cf| cf
            .region()
            .unwrap_or_else(|| "unknown region".into()))
    ))
}

pub async fn handle_test_data(_req: Request, _env: Env, data: SomeSharedData) -> Result<Response> {
    // just here to test data works
    if data.regex.is_match("2014-01-01") {
        Response::ok("data ok")
    } else {
        Response::error("bad match", 500)
    }
}

pub async fn handle_xor(mut req: Request, _env: Env, _data: SomeSharedData) -> Result<Response> {
    let url = req.url()?;
    let num: u8 = match url.path_segments().unwrap().nth(1).unwrap().parse() {
        Ok(num) => num,
        Err(_) => return Response::error("invalid byte", 400),
    };

    let xor_stream = req.stream()?.map_ok(move |mut buf| {
        buf.iter_mut().for_each(|x| *x ^= num);
        buf
    });

    Response::from_stream(xor_stream)
}

pub async fn handle_headers(req: Request, _env: Env, _data: SomeSharedData) -> Result<Response> {
    let mut headers: http::HeaderMap = req.headers().into();
    headers.append("Hello", "World!".parse().unwrap());

    ResponseBuilder::new()
        .with_headers(headers.into())
        .ok("returned your headers to you.")
}

#[worker::send]
pub async fn handle_post_file_size(
    mut req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let bytes = req.bytes().await?;
    Response::ok(format!("size = {}", bytes.len()))
}

#[worker::send]
pub async fn handle_async_text_echo(
    mut req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    Response::ok(req.text().await?)
}

pub async fn handle_secret(_req: Request, env: Env, _data: SomeSharedData) -> Result<Response> {
    Response::ok(env.secret("SOME_SECRET")?.to_string())
}

pub async fn handle_var(_req: Request, env: Env, _data: SomeSharedData) -> Result<Response> {
    Response::ok(env.var("SOME_VARIABLE")?.to_string())
}

pub async fn handle_object_var(_req: Request, env: Env, _: SomeSharedData) -> Result<Response> {
    #[derive(Serialize, Deserialize, PartialEq, Eq)]
    struct Obj {
        foo: i32,
        bar: String,
    }
    let obj = env.object_var::<Obj>("SOME_OBJECT_VARIABLE")?;
    Response::from_json(&obj)
}

pub async fn handle_bytes(_req: Request, _env: Env, _data: SomeSharedData) -> Result<Response> {
    Response::from_bytes(vec![1, 2, 3, 4, 5, 6, 7])
}

#[worker::send]
pub async fn handle_api_data(
    mut req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let data = req.bytes().await?;
    let mut todo: ApiData = match serde_json::from_slice(&data) {
        Ok(todo) => todo,
        Err(e) => {
            return Response::ok(e.to_string());
        }
    };

    unsafe { todo.title.as_mut_vec().reverse() };

    console_log!("todo = (title {}) (id {})", todo.title, todo.user_id);

    Response::from_bytes(serde_json::to_vec(&todo)?)
}

pub async fn handle_nonsense_repeat(
    _req: Request,
    _env: Env,
    data: SomeSharedData,
) -> Result<Response> {
    if data.regex.is_match("2014-01-01") {
        Response::ok("data ok")
    } else {
        Response::error("bad match", 500)
    }
}

pub async fn handle_status(req: Request, _env: Env, _data: SomeSharedData) -> Result<Response> {
    let uri = req.url()?;
    let mut segments = uri.path_segments().unwrap();
    let code = segments.nth(1);
    if let Some(code) = code {
        return match code.parse::<u16>() {
            Ok(status) => ResponseBuilder::new()
                .with_status(status)
                .ok("You set the status code!"),
            Err(_e) => Response::error("Failed to parse your status code.", 400),
        };
    }

    Response::error("Bad Request", 400)
}

pub async fn handle_redirect_default(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    Response::redirect("https://example.com".parse().unwrap())
}

pub async fn handle_redirect_307(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    Response::redirect_with_status("https://example.com".parse().unwrap(), 307)
}

pub async fn handle_now(_req: Request, _env: Env, _data: SomeSharedData) -> Result<Response> {
    let now = chrono::Utc::now();
    let js_date: Date = now.into();
    Response::ok(js_date.to_string())
}

#[worker::send]
pub async fn handle_cloned(_req: Request, _env: Env, _data: SomeSharedData) -> Result<Response> {
    let mut resp = Response::ok("Hello")?;
    let mut resp1 = resp.cloned()?;

    let left = resp.text().await?;
    let right = resp1.text().await?;

    Response::ok((left == right).to_string())
}

#[worker::send]
pub async fn handle_cloned_stream(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let stream =
        futures_util::stream::repeat(())
            .take(10)
            .enumerate()
            .then(|(index, ())| async move {
                Delay::from(Duration::from_millis(100)).await;
                ok::Ok(index.to_string().into_bytes())
            });

    let mut resp = Response::from_stream(stream)?;
    let mut resp1 = resp.cloned()?;

    let left = resp.text().await?;
    let right = resp1.text().await?;

    Response::ok((left == right).to_string())
}

/// `Response::bytes` on a stream body returns the whole body, and an error rather than
/// an empty or truncated one for a body already read or a stream aborted partway.
#[worker::send]
pub async fn handle_response_stream_bytes(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let chunk = |i: u8| vec![i; 4096];
    let chunks: Vec<Result<Vec<u8>>> = (0..=255).map(|i| Ok(chunk(i))).collect();
    let mut resp = Response::from_stream(futures_util::stream::iter(chunks))?;
    let whole = resp.bytes().await? == (0..=255).flat_map(chunk).collect::<Vec<u8>>();
    let reread = resp.bytes().await.is_err();

    let mut resp = Response::from_stream(futures_util::stream::iter([
        Ok(b"partial".to_vec()),
        Err(worker::Error::RustError("Error: aborted".into())),
    ]))?;
    let aborted = resp.bytes().await.is_err();

    Response::ok(format!(
        "whole={whole} reread_err={reread} aborted_err={aborted}"
    ))
}

/// Races a short `Delay` against a long one and drops the loser. Exercises the `Delay`
/// drop path (`clearTimeout` with the handle `setTimeout` returned) under both timer
/// implementations, numeric ids and Node.js `Timeout` objects. What this guards is the
/// Rust-side binding type: under the type-checked glue of `--dev` builds, declaring the
/// handle as a number panics as soon as `setTimeout` returns an object. The runtime itself
/// accepts any value in `clearTimeout`, so cancellation is not observable from here.
#[worker::send]
pub async fn handle_delay_race(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let short = Delay::from(Duration::from_millis(50));
    let long = Delay::from(Duration::from_millis(300));

    // `Delay` is `Unpin`, so `select` takes it by value and hands the loser back owned.
    let winner = match futures_util::future::select(short, long).await {
        futures_util::future::Either::Left((_, long)) => {
            drop(long);
            "short"
        }
        futures_util::future::Either::Right(_) => "long",
    };

    Response::ok(winner)
}

/// Awaits `delay` with a backstop: "hung" means the delay never woke the task. The backstop
/// is polled first, so a delay that completed without waking the task still loses.
async fn await_or_hang(delay: Delay) -> &'static str {
    let backstop = Delay::from(Duration::from_millis(1000));
    match futures_util::future::select(backstop, delay).await {
        futures_util::future::Either::Left(_) => "hung",
        futures_util::future::Either::Right(_) => "woken",
    }
}

/// Polls a delay first with a no-op waker, then awaits it with the task's own waker.
#[worker::send]
pub async fn handle_delay_noop_waker(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let mut delay = Delay::from(Duration::from_millis(50));
    assert!(futures_util::FutureExt::now_or_never(&mut delay).is_none());
    Response::ok(await_or_hang(delay).await)
}

/// Loses a race in a spawned task, then is awaited by the handler's task.
#[worker::send]
pub async fn handle_delay_moved_task(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let (tx, rx) = futures_channel::oneshot::channel();
    worker::js_sys::futures::spawn_local(async move {
        let long = Delay::from(Duration::from_millis(100));
        let short = Delay::from(Duration::from_millis(1));
        if let futures_util::future::Either::Right((_, long)) =
            futures_util::future::select(long, short).await
        {
            let _ = tx.send(long);
        }
    });
    let delay = rx.await.expect("the short delay wins the race");
    Response::ok(await_or_hang(delay).await)
}

pub async fn handle_custom_response_body(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    Response::from_body(ResponseBody::Body(vec![b'h', b'e', b'l', b'l', b'o']))
}

#[worker::send]
pub async fn handle_wait_delay(req: Request, _env: Env, _data: SomeSharedData) -> Result<Response> {
    let uri = req.url()?;
    let mut segments = uri.path_segments().unwrap();
    let delay = segments.nth(1);
    let delay: Delay = match delay.unwrap().parse() {
        Ok(delay) => Duration::from_millis(delay).into(),
        Err(_) => return Response::error("invalid delay", 400),
    };

    // Wait for the delay to pass
    delay.await;

    Response::ok("Waited!\n")
}

/// Reports the incoming request's signal and that of a request constructed with an aborted one.
#[allow(clippy::needless_pass_by_value)]
pub fn handle_request_signal(req: Request, _env: Env, _data: SomeSharedData) -> Result<Response> {
    let incoming = req.signal();

    let init = web_sys::RequestInit::new();
    init.set_signal(Some(&AbortSignal::abort_with_reason("stop")));
    let constructed: Request =
        web_sys::Request::new_with_str_and_init("https://example.com", &init)?.into();
    let signal = constructed.signal();
    let reason = signal.reason().as_string();

    Response::ok(format!(
        "incoming aborted: {}, constructed aborted: {}, reason: {}",
        incoming.aborted(),
        signal.aborted(),
        reason.as_deref().unwrap_or("none"),
    ))
}

/// `request.cf.timezone` is optional in workers-types; answer with the name or `none`.
#[allow(clippy::needless_pass_by_value)]
pub fn handle_cf_timezone_name(req: Request, _env: Env, _data: SomeSharedData) -> Result<Response> {
    let Some(cf) = req.cf() else {
        return Response::error("no cf", 500);
    };
    Response::ok(cf.timezone_name().unwrap_or_else(|| "none".to_string()))
}

#[cfg(feature = "http")]
pub async fn handle_exact_length_response(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<http::Response<axum::body::Body>, worker::Error> {
    Ok(http::Response::builder()
        .status(http::StatusCode::OK)
        .body(axum::body::Body::from("exact-length"))
        .unwrap())
}

#[cfg(not(feature = "http"))]
pub async fn handle_exact_length_response(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    Response::ok("exact-length")
}
