//! A `#[pre_init]` static in another module.

use serde::Deserialize;
use worker::pre_init;

#[derive(Deserialize)]
pub struct Route {
    pub path: String,
    pub rate: u32,
}

#[derive(Deserialize)]
pub struct Config {
    pub routes: Vec<Route>,
}

#[pre_init]
pub static CONFIG: Config = serde_json::from_str(include_str!("config.json")).unwrap();
