use super::*;
use crate::supplier::service::{self, AccessError, ActivationInput, CredentialInput, LookupInput};

fn access_error(error: AccessError) -> (StatusCode, Json<Value>) {
    match error {
        AccessError::Missing => err(StatusCode::NOT_FOUND, "Invoice or organization unavailable"),
        AccessError::PackageChanged => err(
            StatusCode::CONFLICT,
            "The provider package changed. Reopen the plugin settings to review the current revision.",
        ),
        AccessError::Ineligible(reason) => bad(reason),
        AccessError::Storage(error) => {
            eprintln!("Supplier operation storage failed: {error:#}");
            err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Supplier lookup storage unavailable",
            )
        }
    }
}

pub(super) async fn providers(State(web): S, headers: HeaderMap) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let providers = service::providers(&web.app.store, &org.id).map_err(access_error)?;
    Ok(Json(json!(providers)))
}

pub(super) async fn configure(
    State(web): S,
    headers: HeaderMap,
    Path(plugin): Path<String>,
    Json(input): Json<ActivationInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let settings =
        service::configure(&web.app.store, &org.id, &plugin, input).map_err(access_error)?;
    Ok(Json(json!(settings)))
}

pub(super) async fn set_credential(
    State(web): S,
    headers: HeaderMap,
    Path(plugin): Path<String>,
    Json(input): Json<CredentialInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let settings =
        service::set_credential(&web.app.store, &org.id, &plugin, input).map_err(access_error)?;
    Ok(Json(json!(settings)))
}

pub(super) async fn lookup(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<LookupInput>,
) -> Result<Response, (StatusCode, Json<Value>)> {
    run(web, headers, Some(id), input).await
}

/// Searches companies for a new vendor. It saves nothing.
pub(super) async fn search(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<LookupInput>,
) -> Result<Response, (StatusCode, Json<Value>)> {
    run(web, headers, None, input).await
}

async fn run(
    web: Arc<Web>,
    headers: HeaderMap,
    doc: Option<String>,
    input: LookupInput,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let org = org_for_write(&web, &headers)?;
    // Finish accounting even when the browser disconnects during a possible charge.
    let result = tokio::spawn(async move {
        service::lookup(&web.app.store, &org.id, doc.as_deref(), input).await
    })
    .await
    .map_err(|error| access_error(AccessError::Storage(error.into())))?
    .map_err(access_error)?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(json!(result))).into_response())
}

pub(super) async fn reconcile(
    State(web): S,
    headers: HeaderMap,
    Path(plugin): Path<String>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let settled = service::reconcile(&web.app.store, &org.id, &plugin)
        .await
        .map_err(access_error)?;
    Ok(Json(json!({ "settled": settled })))
}

#[cfg(test)]
mod search_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod vat_tests;
