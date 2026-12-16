use worker::*;

#[event(fetch)]
async fn fetch(
    _req: Request,
    _env: wasm_bindgen::JsValue,
    _ctx: ExecutionContext,
) -> Result<Response> {
    Response::builder().ok("Hello World!")
}
