//! The export by bank booking month. API credentials have no access, because it shows bank data.
use super::*;
use crate::export::booking::{self, schedule, ExportInput, Failure, Input};

fn failure(error: Failure) -> (StatusCode, Json<Value>) {
    match error {
        Failure::NotFound(reason) => err(StatusCode::NOT_FOUND, reason),
        Failure::Invalid(reason) => bad(reason),
        Failure::Changed(preview) => (
            StatusCode::CONFLICT,
            Json(json!({
                "error": "Something changed since the preview. Check it again.",
                "preview": preview,
            })),
        ),
        Failure::Storage(error) => {
            eprintln!("Export by booking month failed: {error:#}");
            err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The export failed. See the server log",
            )
        }
    }
}

/// Reading and hashing the PDFs of a month must not block other requests.
async fn blocking<T: Send + 'static>(
    action: impl FnOnce() -> Result<T, Failure> + Send + 'static,
) -> Result<T, (StatusCode, Json<Value>)> {
    tokio::task::spawn_blocking(action)
        .await
        .unwrap_or_else(|error| Err(Failure::Storage(error.into())))
        .map_err(failure)
}

pub(super) async fn preview(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<Input>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    blocking(move || booking::preview(&web.app.store, &org.id, &input))
        .await
        .map(Json)
}

pub(super) async fn export(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<ExportInput>,
) -> Response {
    let org = match org_for_write(&web, &headers) {
        Ok(org) => org,
        Err(error) => return error.into_response(),
    };
    let name = format!("attachment; filename=\"{}.zip\"", input.month);
    let done = blocking(move || booking::export(&web.app.store, &org.id, input)).await;
    match done {
        Err(error) => error.into_response(),
        Ok(done) => match done.zip {
            None => Json(json!({"run": done.run})).into_response(),
            // The month was valid, so the name is a safe header.
            Some(bytes) => (
                [
                    (header::CONTENT_TYPE, "application/zip".to_string()),
                    (header::CONTENT_DISPOSITION, name),
                ],
                bytes,
            )
                .into_response(),
        },
    }
}

#[derive(Deserialize)]
pub(super) struct HistoryQuery {
    destination_id: String,
}

pub(super) async fn history(
    State(web): S,
    headers: HeaderMap,
    Query(query): Query<HistoryQuery>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    blocking(move || schedule::history(&web.app.store, &org.id, &query.destination_id, Utc::now()))
        .await
        .map(Json)
}

/// Tries a scheduled month again now.
pub(super) async fn retry(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<Input>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    blocking(move || {
        let store = &web.app.store;
        schedule::retry(store, &org.id, &input, Utc::now())?;
        schedule::history(store, &org.id, &input.destination_id, Utc::now())
    })
    .await
    .map(Json)
}
