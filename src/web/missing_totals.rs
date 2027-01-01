//! Accepted invoices without a total, with what their PDFs show.
use super::*;
use crate::missing_totals::{self, Checked};

/// Reading many PDF texts must not block other requests.
pub(super) async fn list(State(web): S, headers: HeaderMap) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let list = move || missing_totals::list(&web.app.store, &org.id);
    let list = tokio::task::spawn_blocking(list).await.map_err(bad)?;
    Ok(Json(json!(list.map_err(storage_failure)?)))
}

#[derive(Deserialize)]
pub(super) struct Body {
    totals: Vec<Checked>,
}

pub(super) async fn save(State(web): S, headers: HeaderMap, Json(body): Json<Body>) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let saved = missing_totals::save(&web.app.store, &org.id, body.totals).map_err(bad)?;
    Ok(Json(json!({ "saved": saved })))
}
