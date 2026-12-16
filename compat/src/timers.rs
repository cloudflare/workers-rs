use std::cell::RefCell;
use std::panic::AssertUnwindSafe;
use std::rc::Rc;

use js_sys::{Function, Undefined};
use wasm_bindgen::JsCast;
use worker::*;

use crate::util::{note, query, sleep};
use crate::Env;

pub async fn handle(
    req: Request,
    env: Env,
    ctx: ExecutionContext,
    segments: &[&str],
) -> Result<Response> {
    match segments {
        ["scheduler-wait"] => {
            let start = js_sys::Date::now();
            scheduler.with(|s| s.wait(20.0)).await?;
            let waited = js_sys::Date::now() - start >= 10.0;
            Response::builder().ok(format!("waited={waited}"))
        }
        ["microtask"] => {
            let order = Rc::new(RefCell::new(vec!["before"]));
            let (ran, done) = futures_channel::oneshot::channel();
            let task: Function<fn() -> Undefined> = {
                let captures = AssertUnwindSafe((order.clone(), ran));
                Function::once(move || {
                    // Moved whole, so the closure captures the wrapper and not its fields.
                    let (order, ran) = { captures }.0;
                    order.borrow_mut().push("microtask");
                    let _ = ran.send(());
                    Undefined::UNDEFINED
                })
            };
            queue_microtask(task.unchecked_ref())?;
            order.borrow_mut().push("after");
            done.await
                .map_err(|_| Error::from("the microtask did not run"))?;
            let order = order.borrow();
            Response::builder().ok(order.join(","))
        }
        ["wait-until"] => {
            let id = query(&req, "id")?;
            let helper = env.helper();
            ctx.spawn(async move {
                sleep(20.0).await;
                if let Err(e) = note(&helper, &id, "done").await {
                    console_error!("{e}");
                }
            });
            Response::builder().ok("scheduled")
        }
        _ => Response::builder().error("Not Found", 404),
    }
}
