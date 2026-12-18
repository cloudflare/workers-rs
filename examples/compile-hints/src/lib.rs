//! The Worker regenerate.mjs traces to list the SDK functions a first request
//! compiles (worker-build/src/hints/sdk.txt): a router with text, JSON and
//! path-parameter routes, a JSON body, and an outbound fetch.
use serde::{Deserialize, Serialize};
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
async fn fetch(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    Router::new()
        .get("/", |_, _| Response::ok("Hello World!"))
        .get("/user/:id", |_, ctx| {
            let id = ctx.param("id").map(String::as_str).unwrap_or("");
            Response::from_json(&serde_json::json!({ "id": id }))
        })
        .get_async("/headers", |req, _| async move {
            let headers: Vec<(String, String)> = req.headers().entries().collect();
            Response::from_json(&headers)
        })
        .post_async("/order", |mut req, _| async move {
            let order: Order = req.json().await?;
            let total = order.items.iter().map(|i| f64::from(i.qty) * i.price).sum();
            Response::from_json(&Total {
                user: order.user,
                count: order.items.len(),
                total,
            })
        })
        .get_async("/fetch", |req, _| async move {
            let mut url = req.url()?;
            url.set_path("/");
            let text = Fetch::Url(url).send().await?.text().await?;
            Response::ok(format!("fetched {} bytes", text.len()))
        })
        .run(req, env)
        .await
}
