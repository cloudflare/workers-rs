use worker::*;

#[event(fetch)]
async fn fetch(
    _req: HttpRequest,
    _env: wasm_bindgen::JsValue,
    _ctx: ExecutionContext,
) -> Result<HttpResponse> {
    Ok(http::Response::builder()
        .status(http::StatusCode::OK)
        .body(ByteStream::empty())?)
}
