//! `POST /echo` served by an `axum::Router` under the `http` feature: the request's
//! `ByteStream` is the axum body, and the axum response converts back as any other
//! `http_body::Body` does.

use axum::body::Body;
use axum::http::HeaderMap;
use axum::routing::post;
use axum::Router;
use tower_service::Service;
use worker::{HttpRequest, HttpResponse, Response, Result};

async fn echo(headers: HeaderMap, body: String) -> String {
    let name = headers
        .get("x-name")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    format!("{name}: {body}")
}

pub async fn handle(req: HttpRequest) -> Result<HttpResponse> {
    let mut router = Router::new().route("/echo", post(echo));
    let res = match router.call(req.map(Body::new)).await {
        Ok(res) => res,
        Err(never) => match never {},
    };
    Response::try_from(res)?.try_into()
}
