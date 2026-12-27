use super::*;
use crate::financial::service::{
    self, CredentialInput, EnabledInput, Error, Overview, RevisionInput, SettingsInput,
};

fn reply(result: Result<Overview, Error>) -> ApiResult {
    result
        .map(|overview| Json(json!(overview)))
        .map_err(|error| match error {
            Error::Missing => err(StatusCode::NOT_FOUND, "Unknown organization"),
            Error::Changed(reason) => err(StatusCode::CONFLICT, reason),
            Error::Invalid(reason) => bad(reason),
            Error::Storage(error) => {
                eprintln!("ERP connection storage failed: {error:#}");
                err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "ERP connection storage unavailable",
                )
            }
        })
}

pub(super) async fn overview(State(web): S, headers: HeaderMap) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(service::overview(&web.app.store, &org.id))
}

pub(super) async fn save(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<SettingsInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(service::save(&web.app.store, &org.id, input))
}

pub(super) async fn set_credential(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<CredentialInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(service::set_credential(&web.app.store, &org.id, input))
}

pub(super) async fn set_enabled(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<EnabledInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(service::set_enabled(&web.app.store, &org.id, input))
}

pub(super) async fn test(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<RevisionInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(service::test(&web.app.store, &org.id, input).await)
}

pub(super) async fn remove(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<RevisionInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(service::remove(&web.app.store, &org.id, input))
}

#[cfg(test)]
mod tests;
