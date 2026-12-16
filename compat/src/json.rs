use serde::{Deserialize, Serialize};
use worker::*;

use crate::util::message;

#[derive(Deserialize, Serialize)]
struct Order {
    item: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    quantity: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tags: Option<Vec<String>>,
}

pub async fn handle_order(req: Request) -> Result<Response> {
    let body = match req.json().await {
        Ok(body) => body,
        Err(e) => return Response::builder().error(message(&e), 400),
    };
    let order: Order = serde_wasm_bindgen::from_value(body)?;
    let reply = Order {
        item: order.item.to_uppercase(),
        quantity: order.quantity.map(|quantity| quantity * 2.0),
        tags: order.tags.map(|mut tags| {
            tags.push("more".to_owned());
            tags
        }),
    };
    Response::builder().from_json(&reply)
}

pub fn handle_parse(segments: &[&str]) -> Result<Response> {
    let body = match segments {
        ["invalid"] => match js_sys::JSON::parse("{oops") {
            Err(e) => Error::from(e).to_string(),
            Ok(_) => "parsed".to_owned(),
        },
        ["round-trip"] => {
            let value = js_sys::JSON::parse(r#"{"a":[1,2,{"b":null}],"c":"d"}"#)?;
            js_sys::JSON::stringify(&value)?.unwrap_or_default()
        }
        _ => return Response::builder().error("Not Found", 404),
    };
    Response::builder().ok(body)
}
