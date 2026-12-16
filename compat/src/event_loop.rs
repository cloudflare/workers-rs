//! The `tokio` feature's routes: the handlers run on Tokio's event loop, a
//! fetch on its own and a Durable Object's methods on the one they share.

use std::time::Duration;

use worker::*;

use crate::Env;

pub async fn handle(env: Env, segments: &[&str]) -> Result<Response> {
    match segments {
        ["spawn"] => Response::builder().ok(spawn_and_sleep().await?),
        // Tokio's clock is paused and moved past the delay: only a `Delay` on
        // Tokio's timer is then due.
        ["delay"] => {
            let start = js_sys::Date::now();
            tokio::time::pause();
            let delay = tokio::task::spawn_local(Delay::from(Duration::from_secs(3600)));
            tokio::task::yield_now().await;
            tokio::time::advance(Duration::from_secs(3601)).await;
            delay.await.map_err(|e| Error::from(e.to_string()))?;
            Response::builder().ok(format!("{}", js_sys::Date::now() - start < 60_000.0))
        }
        ["durable"] => {
            let namespace = env.my_class();
            let stub = namespace.get(&namespace.id_from_name("tokio")?)?;
            stub.fetch_with_str("https://fake-host/tokio").await
        }
        _ => Response::builder().error("Not Found", 404),
    }
}

/// A `tokio::spawn` task and a `spawn_local` one holding a JS value, each
/// across a `tokio::time::sleep`, and a `Delay` beside them.
pub async fn spawn_and_sleep() -> Result<String> {
    let start = js_sys::Date::now();
    let sent = tokio::spawn(async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        20
    });
    let label = js_sys::JsString::from("local");
    let local = tokio::task::spawn_local(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        String::from(label)
    });
    Delay::from(Duration::from_millis(20)).await;
    let sent = sent.await.map_err(|e| Error::from(e.to_string()))?;
    let local = local.await.map_err(|e| Error::from(e.to_string()))?;
    let waited = js_sys::Date::now() - start >= 20.0;
    Ok(format!("{sent} {local} {waited}"))
}
