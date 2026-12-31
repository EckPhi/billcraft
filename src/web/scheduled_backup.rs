//! The schedule for backups. It is the same for all organizations.
use super::*;
use crate::scheduled_backup::{self, Input};

/// A folder on a network share can be slow.
async fn blocking<T: Send + 'static>(
    action: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<T> {
    tokio::task::spawn_blocking(action).await?
}

pub(super) async fn show(State(web): S) -> ApiResult {
    let store = web.app.store.clone();
    blocking(move || scheduled_backup::view(&store, Utc::now()))
        .await
        .map(Json)
        .map_err(storage_failure)
}

pub(super) async fn save(State(web): S, Json(input): Json<Input>) -> ApiResult {
    let store = web.app.store.clone();
    blocking(move || scheduled_backup::save(&store, input, Utc::now()))
        .await
        .map_err(bad)?;
    show(State(web)).await
}

/// Starts a backup and does not wait for it. The page asks for its result.
pub(super) async fn run(State(web): S) -> ApiResult {
    let running = scheduled_backup::by_hand(&web.app.store).map_err(bad)?;
    std::thread::spawn(move || running.write(Utc::now()));
    show(State(web)).await
}
