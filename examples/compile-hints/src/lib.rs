//! The Worker regenerate.mjs traces to build worker-build/src/hints/sdk.txt.
use serde::{Deserialize, Serialize};
use wasm_bindgen::JsValue;
use worker::*;

#[derive(Deserialize)]
struct Order {
    user: String,
    items: Vec<Item>,
}

#[derive(Deserialize)]
struct Item {
    qty: u32,
    price: f64,
}

#[derive(Serialize)]
struct Total {
    user: String,
    count: usize,
    total: f64,
}

#[event(fetch)]
async fn fetch(req: Request, env: JsValue, _ctx: ExecutionContext) -> Result<Response> {
    Router::new()
        .get("/", |_, _| Response::builder().ok("Hello World!"))
        .get("/user/:id", |_, ctx| {
            let id = ctx.param("id").map(String::as_str).unwrap_or("");
            Response::builder().from_json(&serde_json::json!({ "id": id }))
        })
        .get_async("/headers", |req, _| async move {
            let headers = http::HeaderMap::try_from(&req.headers())?;
            let headers: Vec<(&str, &str)> = headers
                .iter()
                .map(|(name, value)| (name.as_str(), value.to_str().unwrap_or("")))
                .collect();
            Response::builder().from_json(&headers)
        })
        .post_async("/order", |req, _| async move {
            let order: Order = req.json_into().await?;
            let total = order.items.iter().map(|i| f64::from(i.qty) * i.price).sum();
            Response::builder().from_json(&Total {
                user: order.user,
                count: order.items.len(),
                total,
            })
        })
        .get_async("/fetch", |req, _| async move {
            let mut url = url::Url::parse(&req.url())?;
            url.set_path("/");
            let text = Fetch::from(url).send().await?.text().await?;
            Response::builder().ok(format!("fetched {} bytes", text.len()))
        })
        .run(req, env)
        .await
}
