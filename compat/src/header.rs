use std::cell::RefCell;
use std::panic::AssertUnwindSafe;
use std::rc::Rc;

use js_sys::{Function, JsString, Undefined};
use worker::*;

use crate::util::query;

const PREFIX: &str = "x-t-";

pub fn handle(req: Request, segments: &[&str]) -> Result<Response> {
    let headers = req.headers();
    let body = match segments {
        ["get"] => {
            let name = query(&req, "name")?;
            let value = headers.get(&name)?.unwrap_or_else(|| "null".to_owned());
            format!("{name}={value}")
        }
        ["for-each"] => {
            let seen = Rc::new(RefCell::new(Vec::new()));
            let each = {
                let seen = AssertUnwindSafe(seen.clone());
                Function::from_fn(move |value: JsString, name: JsString, _: Headers| {
                    let name = String::from(name);
                    if name.starts_with(PREFIX) {
                        seen.borrow_mut().push(format!("{name}={value}"));
                    }
                    Undefined::UNDEFINED
                })
            };
            headers.for_each(&each)?;
            let seen = seen.borrow();
            seen.join(",")
        }
        ["keys"] => headers
            .keys()
            .into_iter()
            .map(String::from)
            .filter(|name| name.starts_with(PREFIX))
            .collect::<Vec<_>>()
            .join(","),
        ["entries"] => headers
            .entries()
            .into_iter()
            .map(|entry| {
                let (name, value) = entry.into_tuple();
                (String::from(name), value)
            })
            .filter(|(name, _)| name.starts_with(PREFIX))
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join(","),
        _ => return Response::builder().error("Not Found", 404),
    };
    Response::builder().ok(body)
}
