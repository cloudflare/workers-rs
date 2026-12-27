// A `#[event(scheduled)]` handler may return nothing or a `Result`.
use worker::{event, Env, Result, ScheduleContext, ScheduledEvent};

mod returns_nothing {
    use super::*;

    #[event(scheduled)]
    async fn scheduled(_event: ScheduledEvent, _env: Env, _ctx: ScheduleContext) {}
}

mod returns_unit {
    use super::*;

    #[event(scheduled)]
    async fn scheduled(_event: ScheduledEvent, _env: Env, _ctx: ScheduleContext) -> () {}
}

mod returns_result {
    use super::*;

    #[event(scheduled)]
    async fn scheduled(_event: ScheduledEvent, _env: Env, _ctx: ScheduleContext) -> Result<()> {
        Ok(())
    }
}

fn main() {}
