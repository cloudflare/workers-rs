//! The pre-init-static example built with `--emscripten`: the regexes are
//! compiled and the configuration parsed at build time, so the first request
//! doesn't pay for them. Reading a `#[pre_init]` static has no "build it now"
//! fallback, so the snapshotted module doesn't carry the regex compiler or the
//! JSON parser that built them.

mod config;

use config::CONFIG;
use regex::Regex;
use worker::*;

fn main() {}

#[pre_init]
static EMAIL: Regex = Regex::new(r"^[\w.+-]+@[\w-]+\.[\w.-]+$").unwrap();
#[pre_init]
static SEMVER: Regex = Regex::new(r"^v?(\d+)\.(\d+)\.(\d+)(?:-([\w.]+))?$").unwrap();

#[event(fetch)]
async fn fetch(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    Router::new()
        .get("/check/:value", |_, ctx| {
            let value = ctx.param("value").unwrap();
            let route = CONFIG.routes.iter().find(|r| r.path == "/v1/users");
            Response::from_json(&serde_json::json!({
                "email": EMAIL.is_match(value),
                "major": SEMVER.captures(value).map(|c| c[1].to_string()),
                "rate": route.map(|r| r.rate),
            }))
        })
        .run(req, env)
        .await
}
