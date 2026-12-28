//! Statics that `#[pre_init]` builds at build time: the regexes are compiled
//! and the configuration parsed before the first request, so it doesn't pay
//! for them.

use regex::Regex;
use serde::Deserialize;
use std::sync::LazyLock;
use worker::*;

#[derive(Deserialize)]
struct Route {
    path: String,
    rate: u32,
}

#[derive(Deserialize)]
struct Config {
    routes: Vec<Route>,
}

static EMAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\w.+-]+@[\w-]+\.[\w.-]+$").unwrap());
static SEMVER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^v?(\d+)\.(\d+)\.(\d+)(?:-([\w.]+))?$").unwrap());
static CONFIG: LazyLock<Config> =
    LazyLock::new(|| serde_json::from_str(include_str!("config.json")).unwrap());

#[pre_init]
fn init() {
    LazyLock::force(&EMAIL);
    LazyLock::force(&SEMVER);
    LazyLock::force(&CONFIG);
}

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
