use worker::{event, Env, Result, ScheduleContext, ScheduledEvent};

/// A run with this cron expression makes the handler return `Err`.
const FAILING_CRON: &str = "0 0 1 1 *";

#[event(scheduled)]
pub async fn scheduled(event: ScheduledEvent, _env: Env, _ctx: ScheduleContext) -> Result<()> {
    if event.cron() == FAILING_CRON {
        return Err("the scheduled run failed".into());
    }
    Ok(())
}
