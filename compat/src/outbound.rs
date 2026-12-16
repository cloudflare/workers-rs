use std::cell::RefCell;
use std::panic::AssertUnwindSafe;
use std::rc::Rc;

use js_sys::{Function, Undefined};
use worker::*;

use crate::util::{message, query};
use crate::Env;

pub async fn handle(req: Request, env: Env, segments: &[&str]) -> Result<Response> {
    let body = match segments {
        ["cache-mode"] => {
            let init = RequestInit::<RequestInitCfProperties>::builder_typed()
                .method("POST")
                .body_with_str("ping")
                .cache(RequestInitCache::NoStore)
                .build();
            fetch_with_str_and_init("http://helper/echo", &init)
                .await?
                .text()
                .await?
        }
        ["timeout"] => {
            let signal = AbortSignal::timeout(50.0)?;
            let init = RequestInit::builder().signal(&signal).build();
            let url = format!("http://helper/slow?id={}", query(&req, "id")?);
            match env.helper().fetch_with_str_and_init(url, &init).await {
                Err(e) => message(&e),
                Ok(_) => "no error".to_owned(),
            }
        }
        ["abort-listener"] => {
            let controller = AbortController::new();
            let signal = controller.signal();
            let seen = Rc::new(RefCell::new("none".to_owned()));
            let listener: Function<fn(Event) -> Undefined> = {
                let seen = AssertUnwindSafe(seen.clone());
                Function::from_fn(move |event: Event| {
                    *seen.borrow_mut() = event.type_();
                    Undefined::UNDEFINED
                })
            };
            signal.add_event_listener("abort", &listener)?;
            controller.abort()?;
            let seen = seen.borrow();
            format!("event={seen} aborted={}", signal.aborted())
        }
        _ => return Response::builder().error("Not Found", 404),
    };
    Response::builder().ok(body)
}
