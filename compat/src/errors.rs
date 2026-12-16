use worker::*;

use crate::util::message;

pub async fn handle(segments: &[&str]) -> Result<Response> {
    let body = match segments {
        ["dom-exception"] => match atob("not base64!") {
            Err(JsException::DOMException(e)) => format!("DOMException: {}", e.message()),
            Err(other) => format!("other: {other}"),
            Ok(_) => "no DOMException".to_owned(),
        },
        ["fallback"] => match structured_clone(HTMLRewriter::new()?) {
            Err(e) => message(&e),
            Ok(_) => "no error".to_owned(),
        },
        ["rejected"] => match fetch_with_str("not a url").await {
            Err(e) => e.to_string(),
            Ok(_) => "no error".to_owned(),
        },
        _ => return Response::builder().error("Not Found", 404),
    };
    Response::builder().ok(body)
}
