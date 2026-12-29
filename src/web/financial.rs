use super::*;
use crate::financial::bank;
use crate::financial::link;
use crate::financial::mapping::{self, CheckInput, ExclusionInput, MappingInput, SearchInput};
use crate::financial::preview::{self, PreviewInput};
use crate::financial::service::{
    self, CredentialInput, EnabledInput, Error, RevisionInput, SettingsInput,
};
use crate::financial::sync;

fn reply<T: serde::Serialize>(result: Result<T, Error>) -> ApiResult {
    result
        .map(|value| Json(json!(value)))
        .map_err(|error| match error {
            Error::Missing => err(StatusCode::NOT_FOUND, "Unknown organization"),
            Error::NotFound(reason) => err(StatusCode::NOT_FOUND, reason),
            Error::Changed(reason) => err(StatusCode::CONFLICT, reason),
            Error::Invalid(reason) => bad(reason),
            // The outcome lets the page name the cause in the same words as a connection test.
            Error::Erp(outcome, http_status) => erp_failure(outcome, http_status),
            Error::RateLimited(_) => erp_failure(service::Outcome::RateLimited, Some(429)),
            Error::Storage(error) => {
                eprintln!("ERP connection storage failed: {error:#}");
                err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "ERP connection storage unavailable",
                )
            }
        })
}

fn erp_failure(outcome: service::Outcome, http_status: Option<u16>) -> (StatusCode, Json<Value>) {
    (
        StatusCode::BAD_GATEWAY,
        Json(json!({
            "error": "The ERP did not give a usable answer. Test the connection under Settings → ERP Connection.",
            "outcome": outcome, "http_status": http_status,
        })),
    )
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

pub(super) async fn mappings(State(web): S, headers: HeaderMap) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(mapping::list(&web.app.store, &org.id))
}

pub(super) async fn save_mapping(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<MappingInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(mapping::save(&web.app.store, &org.id, input).await)
}

pub(super) async fn exclude_tag(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<ExclusionInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(mapping::exclude(&web.app.store, &org.id, input))
}

pub(super) async fn search_records(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<SearchInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(mapping::search(&web.app.store, &org.id, input).await)
}

pub(super) async fn check_mappings(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<CheckInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(mapping::check(&web.app.store, &org.id, input).await)
}

pub(super) async fn preview(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<PreviewInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(preview::run(&web.app.store, &org.id, input).await)
}

pub(super) async fn start_transfer(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<crate::financial::transfer::Start>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(crate::financial::transfer::start(
        &web.app.store,
        &org.id,
        input,
    ))
}

pub(super) async fn transfer_status(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(crate::financial::transfer::status(
        &web.app.store,
        &org.id,
        &id,
    ))
}

pub(super) async fn transfer_action(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(action): Json<crate::financial::transfer::ActionInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(crate::financial::transfer::act(
        &web.app.store,
        &org.id,
        &id,
        action,
    ))
}

pub(super) async fn set_unattended(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<service::UnattendedInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(service::set_unattended(&web.app.store, &org.id, input))
}

pub(super) async fn attach(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<link::AttachInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(link::attach(&web.app.store, &org.id, input).await)
}

pub(super) async fn link_status(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(link::status(&web.app.store, &org.id, &id))
}

pub(super) async fn link_action(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<link::ActionInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(link::act(&web.app.store, &org.id, &id, input))
}

pub(super) async fn sync_overview(State(web): S, headers: HeaderMap) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(sync::overview(&web.app.store, &org.id))
}

pub(super) async fn check_links(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<RevisionInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(sync::check_all(&web.app.store, &org.id, input))
}

pub(super) async fn start_backfill(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<sync::BackfillInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(sync::start_backfill(&web.app.store, &org.id, input))
}

pub(super) async fn send_backfill(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<sync::SendInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(sync::send_backfill(&web.app.store, &org.id, input))
}

pub(super) async fn close_backfill(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<sync::CloseInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(sync::close_backfill(&web.app.store, &org.id, input))
}

pub(super) async fn bank_overview(State(web): S, headers: HeaderMap) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(bank::overview(&web.app.store, &org.id))
}

pub(super) async fn search_bank_accounts(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<bank::SearchInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(bank::search(&web.app.store, &org.id, input).await)
}

pub(super) async fn save_bank_account(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<bank::AccountInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(bank::save_account(&web.app.store, &org.id, input).await)
}

pub(super) async fn refresh_bank(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<RevisionInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(bank::refresh(&web.app.store, &org.id, input))
}

pub(super) async fn confirm_bank_period(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<bank::ConfirmInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(bank::confirm(&web.app.store, &org.id, input))
}

pub(super) async fn withdraw_bank_period(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<bank::WithdrawInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(bank::withdraw(&web.app.store, &org.id, input))
}

pub(super) async fn bank_entries(
    State(web): S,
    headers: HeaderMap,
    Query(query): Query<bank::EntriesQuery>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(bank::entries(&web.app.store, &org.id, query))
}

pub(super) async fn review_bank_entry(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<bank::ReviewInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(bank::review(&web.app.store, &org.id, input))
}

pub(super) async fn invoice_payment(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(bank::payment(&web.app.store, &org.id, &id))
}

#[cfg(test)]
mod tests;
