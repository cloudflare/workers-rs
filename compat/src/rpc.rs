use js_sys::{Array, Number, TypeError, Uint8Array};
use wasm_bindgen::prelude::*;
use worker::*;

use crate::env::GreeterStubStyle;
use crate::util::query;
use crate::Env;

#[entrypoint]
pub struct Greeter {
    env: Env,
}

impl WorkerEntrypoint for Greeter {
    type Env = Env;

    fn new(_ctx: ExecutionContext, env: Env) -> Self {
        Self { env }
    }
}

#[wasm_bindgen]
impl Greeter {
    pub fn greet(&self, name: String, style: Option<String>) -> String {
        let greeting = format!("{}, {name}", self.env.greeting());
        match style.as_deref() {
            Some("loud") => format!("{}!", greeting.to_uppercase()),
            _ => greeting,
        }
    }

    pub fn checksum(&self, bytes: &[u8]) -> u32 {
        bytes.iter().map(|byte| u32::from(*byte)).sum()
    }

    pub fn factorial(&self, n: u32) -> u64 {
        (1..=u64::from(n)).product()
    }

    pub fn divide(&self, a: u32, b: u32) -> Result<Array<Number>, JsValue> {
        if b == 0 {
            return Err(TypeError::new("division by zero").into());
        }
        Ok(Array::of2(&Number::from(a / b), &Number::from(a % b)))
    }
}

fn number(req: &Request, name: &str) -> Result<u32> {
    query(req, name)?
        .parse()
        .map_err(|_| Error::Rust(format!("`{name}` is not a number")))
}

pub async fn handle(req: Request, env: Env, segments: &[&str]) -> Result<Response> {
    let greeter = env.greeter();
    let body = match segments {
        ["greet"] => {
            let name = query(&req, "name")?;
            match query(&req, "style")?.as_str() {
                "" => greeter.greet(name).await?,
                "loud" => {
                    greeter
                        .greet_with_style(name, GreeterStubStyle::Loud)
                        .await?
                }
                _ => {
                    greeter
                        .greet_with_style(name, GreeterStubStyle::Plain)
                        .await?
                }
            }
        }
        ["checksum"] => {
            let bytes = Uint8Array::from(&[1u8, 2, 3, 250][..]);
            greeter.checksum(&bytes).await?.to_string()
        }
        ["factorial"] => format!("{}", greeter.factorial(number(&req, "n")?).await?),
        ["divide"] => match greeter.divide(number(&req, "a")?, number(&req, "b")?).await {
            Ok(pair) => format!("{} {}", pair.get0().value_of(), pair.get1().value_of()),
            Err(e) => e.to_string(),
        },
        _ => return Response::builder().error("Not Found", 404),
    };
    Response::builder().ok(body)
}
