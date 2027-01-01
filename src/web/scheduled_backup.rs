//! The schedule for backups. It is the same for all organizations.
use super::*;
use crate::scheduled_backup::{self, Input};

/// A folder on a network share can be slow.
async fn blocking<T: Send + 'static>(
    action: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<T> {
    tokio::task::spawn_blocking(action).await?
}

pub(super) async fn show(State(web): S, key: Option<Extension<Credential>>) -> ApiResult {
    let store = web.app.store.clone();
    let view = blocking(move || scheduled_backup::view(&store, Utc::now()))
        .await
        .map_err(storage_failure)?;
    Ok(Json(match key {
        Some(_) => for_programs(&view),
        None => view,
    }))
}

/// Without folders, also in the reason of a failure, which can name an invoice as well.
fn for_programs(view: &Value) -> Value {
    let failed = view["failed"].get("at");
    json!({
        "running": view["running"],
        "next": view["next"],
        "last": view["last"].get("at").map(|at| json!({
            "at": at,
            "name": view["last"]["name"],
            "size": view["last"]["size"],
        })),
        "failed": failed.map(|at| json!({"at": at, "attempts": view["failed"]["attempts"]})),
        "settings": {
            "every": view["settings"]["every"],
            "keep": view["settings"]["keep"],
            "paused": view["settings"]["paused"],
            "has_folder": view["settings"]["folder"] != "",
        },
    })
}

pub(super) async fn save(State(web): S, Json(input): Json<Input>) -> ApiResult {
    let store = web.app.store.clone();
    blocking(move || scheduled_backup::save(&store, input, Utc::now()))
        .await
        .map_err(bad)?;
    show(State(web), None).await
}

/// Starts a backup and does not wait for it. The page asks for its result.
pub(super) async fn run(State(web): S, key: Option<Extension<Credential>>) -> ApiResult {
    let running = scheduled_backup::by_hand(&web.app.store).map_err(bad)?;
    std::thread::spawn(move || running.write(Utc::now()));
    show(State(web), key).await
}
