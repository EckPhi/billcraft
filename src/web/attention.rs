//! The overview of open issues. API credentials have no access, because it shows bank data.
use super::*;
use crate::attention::{self, Input, Overview, Refused};

type Reply = Result<Overview, Refused>;

/// Reading every invoice must not block other requests.
async fn blocking(action: impl FnOnce() -> Reply + Send + 'static) -> ApiResult {
    let done = tokio::task::spawn_blocking(action)
        .await
        .unwrap_or_else(|error| Err(Refused::Failed(error.into())));
    match done {
        Ok(overview) => Ok(Json(json!(overview))),
        Err(Refused::Invalid(reason)) => Err(bad(reason)),
        Err(Refused::Changed) => Err(err(
            StatusCode::CONFLICT,
            "This changed since you opened the page. Check it again.",
        )),
        Err(Refused::Failed(error)) => {
            eprintln!("Could not collect open issues: {error:#}");
            Err(err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The issues could not be read. See the server log",
            ))
        }
    }
}

pub(super) async fn list(State(web): S, headers: HeaderMap) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    blocking(move || {
        attention::overview(&web.app.store, &org.id, Utc::now()).map_err(Refused::Failed)
    })
    .await
}

pub(super) async fn decide(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<Input>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    blocking(move || attention::decide(&web.app.store, &org.id, &input, Utc::now())).await
}
