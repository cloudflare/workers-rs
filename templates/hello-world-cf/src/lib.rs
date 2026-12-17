use worker::*;

#[event(fetch)]
async fn fetch(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    match req.path().as_str() {
        // A KV namespace: cf dev keeps its state in .cloudflare/state.
        "/count" => {
            let kv = env.kv("KV")?;
            let count = kv
                .get("count")
                .text()
                .await?
                .and_then(|n| n.parse::<u64>().ok())
                .unwrap_or(0)
                + 1;
            kv.put("count", count.to_string())?.execute().await?;
            Response::ok(format!("{count}\n"))
        }
        // A text binding from cloudflare.config.ts.
        _ => Response::ok(format!("{}\n", env.var("GREETING")?.to_string())),
    }
}
