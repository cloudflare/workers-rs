use std::cell::RefCell;

use futures_util::future::{join_all, try_join_all};
use worker::*;

use crate::util::{query, sleep};
use crate::Env;

const TASKS: usize = 3;

pub async fn handle(req: Request, env: Env, segments: &[&str]) -> Result<Response> {
    match segments {
        ["sleep"] => {
            let events = RefCell::new(Vec::new());
            join_all((0..TASKS).map(|_| async {
                events.borrow_mut().push("start");
                sleep(100.0).await;
                events.borrow_mut().push("end");
            }))
            .await;
            let events = events.into_inner();
            let overlapped =
                events.len() == 2 * TASKS && events[..TASKS].iter().all(|e| *e == "start");
            Response::builder().ok(format!("tasks={TASKS} overlapped={overlapped}"))
        }
        ["fetch"] => {
            let id = query(&req, "id")?;
            let helper = env.helper();
            let replies = try_join_all((0..TASKS).map(|i| {
                let url = format!("http://helper/delay?id={id}&ms=200&reply={i}");
                let helper = &helper;
                async move { helper.fetch_with_str(url).await?.text().await }
            }))
            .await?;
            Response::builder().ok(replies.join(","))
        }
        _ => Response::builder().error("Not Found", 404),
    }
}
