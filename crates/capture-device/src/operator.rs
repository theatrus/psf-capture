//! Caller identity travels with a direct request and is copied into
//! the owner's queue at admission. Background tasks start as automation.
use capture_types::CommandActor;

tokio::task_local! {
    static ACTOR: CommandActor;
}

pub fn current() -> CommandActor {
    ACTOR.try_with(Clone::clone).unwrap_or_default()
}

pub async fn run<T>(actor: CommandActor, task: impl Future<Output = T>) -> T {
    ACTOR.scope(actor, task).await
}
