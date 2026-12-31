//! Settings and history of notifications.
use super::*;
use crate::notifications::{self, Settings};

fn failed(error: anyhow::Error) -> (StatusCode, Json<Value>) {
    eprintln!("Could not read notifications: {error:#}");
    err(
        StatusCode::INTERNAL_SERVER_ERROR,
        "The notifications could not be read. See the server log",
    )
}

pub(super) async fn show(State(web): S, headers: HeaderMap) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    notifications::view(&web.app.store, &org.id)
        .map(Json)
        .map_err(failed)
}

pub(super) async fn save(
    State(web): S,
    headers: HeaderMap,
    Json(settings): Json<Settings>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    notifications::save(&web.app.store, &org.id, settings).map_err(bad)?;
    show(State(web), headers).await
}

/// Tries the entered settings before they are saved. Without a body, it tries the saved ones.
pub(super) async fn test(
    State(web): S,
    headers: HeaderMap,
    input: Option<Json<Option<Settings>>>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let entered = input.and_then(|Json(input)| input);
    notifications::test(&web.app.store, &org, entered)
        .await
        .map_err(bad)?;
    ok()
}

#[derive(Deserialize)]
pub(super) struct Again {
    id: String,
}

pub(super) async fn again(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<Again>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let store = &web.app.store;
    if !notifications::again(store, &org.id, &input.id).map_err(failed)? {
        return Err(bad("This notification does not wait any more"));
    }
    // The result is saved even if the browser disconnects.
    let delivery = notifications::deliver(store.clone(), org.id, Some(input.id), Utc::now());
    tokio::spawn(delivery)
        .await
        .map_err(|error| failed(error.into()))?;
    show(State(web), headers).await
}
