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
    Json(mut input): Json<Value>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    // Only what a person changed, because all organizations use the same server.
    let smtp = input.as_object_mut().and_then(|input| input.remove("smtp"));
    let smtp = smtp.map(serde_json::from_value).transpose().map_err(bad)?;
    let settings: Settings = serde_json::from_value(input).map_err(bad)?;
    notifications::save(&web.app.store, &org.id, settings, smtp.unwrap_or_default())
        .map_err(bad)?;
    let smtp = web.app.store.read(smtp_view);
    let Json(mut view) = show(State(web), headers).await?;
    view["smtp"] = smtp;
    Ok(Json(view))
}

pub(super) async fn test(State(web): S, headers: HeaderMap) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    notifications::test(&web.app.store, &org)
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
