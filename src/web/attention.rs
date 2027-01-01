//! The overview of open issues. It shows bank data, so an API credential without the finance scope
//! gets it without the payments.
use super::*;
use crate::attention::{self, Input, Overview, Refused};

type Reply = Result<Overview, Refused>;

fn visible(credential: Option<Extension<Credential>>, overview: Overview) -> Overview {
    match credential {
        Some(credential) if !credential.has("finance") => overview.without_payments(),
        _ => overview,
    }
}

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

pub(super) async fn list(
    State(web): S,
    headers: HeaderMap,
    credential: Option<Extension<Credential>>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    blocking(move || {
        attention::overview(&web.app.store, &org.id, Utc::now())
            .map(|overview| visible(credential, overview))
            .map_err(Refused::Failed)
    })
    .await
}

pub(super) async fn decide(
    State(web): S,
    headers: HeaderMap,
    credential: Option<Extension<Credential>>,
    Json(input): Json<Input>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let hidden = credential
        .as_ref()
        .is_some_and(|credential| !credential.has("finance"));
    if hidden && input.about_payment() {
        return Err(err(
            StatusCode::FORBIDDEN,
            "Payment issues need the finance scope",
        ));
    }
    blocking(move || {
        attention::decide(&web.app.store, &org.id, &input, Utc::now())
            .map(|overview| visible(credential, overview))
    })
    .await
}
