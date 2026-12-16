use js_sys::Uint8Array;
use worker::*;

pub async fn handle(segments: &[&str]) -> Result<Response> {
    let body = match segments {
        ["digest"] => {
            let sum = crypto
                .with(|c| c.subtle().digest("SHA-256", "hello".as_bytes()))
                .await?;
            hex::encode(sum.to_vec())
        }
        ["random"] => {
            let array = crypto.with(|c| c.get_random_values(Uint8Array::new_with_length(8)))?;
            hex::encode(array.to_vec())
        }
        ["uuid"] => crypto.with(|c| c.random_uuid())?,
        _ => return Response::builder().error("Not Found", 404),
    };
    Response::builder().ok(body)
}
