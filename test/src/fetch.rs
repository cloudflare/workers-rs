use super::{ApiData, SomeSharedData};
use futures_util::future::Either;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use worker::{
    js_sys, AbortController, Delay, EncodeBody, Env, Fetch, Method, Request, RequestInit, Response,
    Result,
};

#[worker::send]
pub async fn handle_fetch(_req: Request, _env: Env, _data: SomeSharedData) -> Result<Response> {
    let req = Request::new("https://example.com", Method::Post)?;
    let resp = Fetch::Request(req).send().await?;
    let resp2 = Fetch::Url("https://example.com".parse()?).send().await?;
    Response::ok(format!(
        "received responses with codes {} and {}",
        resp.status_code(),
        resp2.status_code()
    ))
}

#[worker::send]
pub async fn handle_fetch_json(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let data: ApiData = Fetch::Url(
        "https://jsonplaceholder.typicode.com/todos/1"
            .parse()
            .unwrap(),
    )
    .send()
    .await?
    .json()
    .await?;
    Response::ok(format!(
        "API Returned user: {} with title: {} and completed: {}",
        data.user_id, data.title, data.completed
    ))
}

#[worker::send]
pub async fn handle_proxy_request(
    req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let uri = req.url()?;
    let url = uri
        .path_segments()
        .unwrap()
        .skip(1)
        .collect::<Vec<_>>()
        .join("/");
    crate::console_log!("{}", url);
    Fetch::Url(url.parse()?).send().await
}

#[worker::send]
pub async fn handle_request_init_fetch(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let init = RequestInit::new();
    Fetch::Request(Request::new_with_init("https://cloudflare.com", &init)?)
        .send()
        .await
}

#[derive(Deserialize)]
struct FusedEcho {
    msg: String,
}

#[worker::send]
pub async fn handle_fused_ffi(
    mut req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let (meta_method, meta_url, meta_hdr) = req.read_meta(|method, url, headers| {
        let mut found = None;
        for (k, v) in headers {
            if k == "x-meta-check" {
                found = Some(v.to_string());
            }
        }
        (method, url.to_string(), found)
    });
    assert_eq!(meta_method, Method::Post);
    assert!(meta_url.ends_with("/fused-ffi"));
    assert_eq!(meta_hdr.as_deref(), Some("hello:world"));

    let payload: FusedEcho = req.json().await?;
    assert_eq!(payload.msg, "ping");

    let r1 = Fetch::send_bytes("https://cloudflare.com").await?;
    assert_eq!(r1.status_code(), 200);
    assert!(!r1.body().is_empty());
    let mut saw_ct = false;
    r1.for_each_header(|k, _| {
        if k == "content-type" {
            saw_ct = true;
        }
    });
    assert!(saw_ct);

    let r2 = Fetch::send_bytes_with_init(
        "https://cloudflare.com",
        &Method::Get,
        &[("x-fused-hdr", "1")],
        None,
    )
    .await?;
    assert_eq!(r2.status_code(), 200);

    let r3 = Fetch::send_url_with_parts(
        "https://cloudflare.com",
        &Method::Get,
        &[("x-fused-hdr", "2")],
        None,
    )
    .await?;
    assert_eq!(r3.status_code(), 200);

    let raw = Response::from_bytes_with_headers(
        b"fused-ok",
        201,
        &[
            ("content-type", "text/plain"),
            ("x-fused-out", "a:b"),
            ("x-multi", "1"),
            ("x-multi", "2"),
        ],
    )?;
    Ok(Response::from(raw))
}

#[worker::send]
pub async fn handle_request_init_fetch_post(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let mut init = RequestInit::new();
    init.method = Method::Post;
    Fetch::Request(Request::new_with_init("https://httpbin.org/post", &init)?)
        .send()
        .await
}

#[worker::send]
pub async fn handle_cancelled_fetch(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let controller = AbortController::default();
    let signal = controller.signal();

    let (tx, rx) = futures_channel::oneshot::channel();

    // Spawns a future that'll make our fetch request and not block this function.
    js_sys::futures::spawn_local({
        async move {
            let fetch = Fetch::Url("https://cloudflare.com".parse().unwrap());
            let res = fetch.send_with_signal(&signal).await;
            tx.send(res).unwrap();
        }
    });

    // And then we try to abort that fetch as soon as we start it, hopefully before
    // cloudflare.com responds.
    controller.abort();

    let res = rx.await.unwrap();
    let res = res.unwrap_or_else(|err| {
        let text = err.to_string();
        Response::ok(text).unwrap()
    });

    Ok(res)
}

#[worker::send]
pub async fn handle_fetch_timeout(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let controller = AbortController::default();
    let signal = controller.signal();

    let fetch_fut = async {
        let fetch = Fetch::Url("https://miniflare.mocks/delay".parse().unwrap());
        let mut res = fetch.send_with_signal(&signal).await?;
        let text = res.text().await?;
        Ok::<String, worker::Error>(text)
    };
    let delay_fut = async {
        Delay::from(Duration::from_millis(100)).await;
        controller.abort();
        Response::ok("Cancelled")
    };

    futures_util::pin_mut!(fetch_fut);
    futures_util::pin_mut!(delay_fut);

    match futures_util::future::select(delay_fut, fetch_fut).await {
        Either::Left((res, cancelled_fut)) => {
            // Ensure that the cancelled future returns an AbortError.
            match cancelled_fut.await {
                Err(e) if e.to_string().contains("AbortError") => { /* Yay! It worked, let's do nothing to celebrate */
                }
                Err(e) => panic!("Fetch errored with a different error than expected: {e:#?}"),
                Ok(text) => panic!("Fetch unexpectedly succeeded: {text}"),
            }

            res
        }
        Either::Right(_) => panic!("Delay future should have resolved first"),
    }
}

#[worker::send]
pub async fn handle_cloned_fetch(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let mut resp = Fetch::Url(
        "https://jsonplaceholder.typicode.com/todos/1"
            .parse()
            .unwrap(),
    )
    .send()
    .await?;
    let mut resp1 = resp.cloned()?;

    let left = resp.text().await?;
    let right = resp1.text().await?;

    Response::ok((left == right).to_string())
}

#[worker::send]
pub async fn handle_cloned_response_attributes(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    #[derive(Serialize, Deserialize, PartialEq, Debug)]
    struct TestCf {
        foo: String,
    }
    let mut resp = Response::builder()
        .with_status(200)
        .with_encode_body(EncodeBody::Manual)
        .with_cf(TestCf {
            foo: "bar".to_owned(),
        })?
        .empty();

    let resp1 = resp.cloned()?;

    assert!(matches!(resp.encode_body(), EncodeBody::Manual));
    assert!(matches!(resp1.encode_body(), EncodeBody::Manual));

    let cf: TestCf = resp.cf()?.unwrap();
    let cf1: TestCf = resp1.cf()?.unwrap();

    assert_eq!(cf, cf1);

    Response::ok("true")
}
