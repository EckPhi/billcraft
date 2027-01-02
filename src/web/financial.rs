pub(super) mod records;

use super::*;
use crate::financial::bank;
use crate::financial::credits;
use crate::financial::link;
use crate::financial::live;
use crate::financial::mapping::{self, CheckInput, ExclusionInput, MappingInput, SearchInput};
use crate::financial::notify::{self, Changes};
use crate::financial::overview;
use crate::financial::preview::{self, PreviewInput};
use crate::financial::service::{
    self, CompaniesInput, CredentialInput, EnabledInput, Error, RevisionInput, SettingsInput,
    TrialInput,
};
use crate::financial::sync;
use crate::financial::vendors::{self, Viewer};

fn reply<T: serde::Serialize>(result: Result<T, Error>) -> ApiResult {
    result.map(|value| Json(json!(value))).map_err(refused)
}

pub(super) fn refused(error: Error) -> (StatusCode, Json<Value>) {
    match error {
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
    }
}

/// Who asks for vendors of the ERP.
fn viewer(credential: &Option<Extension<Credential>>) -> Viewer {
    match credential {
        Some(_) => Viewer::Program,
        None => Viewer::Person,
    }
}

/// An answer about the vendor sync, without bank details for programs.
fn reply_to<T: serde::Serialize>(
    credential: &Option<Extension<Credential>>,
    result: Result<T, Error>,
) -> ApiResult {
    let Json(value) = reply(result)?;
    Ok(Json(viewer(credential).sees(value)))
}

/// An answer about invoices in the ERP. Keys for transfers compare all values of an invoice, as in a
/// preview. Those for mappings do not need its bank details.
fn reply_about_invoices<T: serde::Serialize>(
    credential: &Option<Extension<Credential>>,
    result: Result<T, Error>,
) -> ApiResult {
    match credential {
        Some(key) if key.has("erp") => reply(result),
        _ => reply_to(credential, result),
    }
}

/// Which ERP a page is about. Without one, it is the main ERP.
#[derive(serde::Deserialize)]
pub(super) struct Which {
    connection: Option<String>,
}

fn erp_failure(outcome: service::Outcome, http_status: Option<u16>) -> (StatusCode, Json<Value>) {
    (
        StatusCode::BAD_GATEWAY,
        Json(json!({
            "error": "The ERP did not give a usable answer. Test the connection under Settings → Plugins.",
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

/// Whether the plugin has a connection to an ERP.
pub(super) fn connects(
    web: &Web,
    org: &str,
    plugin: &str,
) -> Result<bool, (StatusCode, Json<Value>)> {
    service::connects(&web.app.store, org, plugin).map_err(refused)
}

/// The connection belongs to administrators. Whoever may approve plugins can only approve the one
/// that an update paused.
pub(super) async fn set_enabled(
    State(web): S,
    headers: HeaderMap,
    caller: Option<Extension<Caller>>,
    Json(input): Json<EnabledInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    if !is_admin(&caller)
        && !service::only_approves(&web.app.store, &org.id, &input).map_err(refused)?
    {
        return Err(err(
            StatusCode::FORBIDDEN,
            "Only an administrator can change the ERP connection",
        ));
    }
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

/// Tries an address and a credential before they are saved.
pub(super) async fn try_out(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<TrialInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(service::try_out(&web.app.store, &org.id, input).await)
}

/// Lists the companies to choose from, before anything is saved.
pub(super) async fn companies(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<CompaniesInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(service::companies(&web.app.store, &org.id, input).await)
}

pub(super) async fn remove(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<RevisionInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(service::remove(&web.app.store, &org.id, input))
}

pub(super) async fn mappings(
    State(web): S,
    headers: HeaderMap,
    Query(erp): Query<Which>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(mapping::list(
        &web.app.store,
        &org.id,
        erp.connection.as_deref(),
    ))
}

/// The ERPs that get invoices, without their settings.
pub(super) async fn connections(State(web): S, headers: HeaderMap) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(service::in_use(&web.app.store, &org.id))
}

#[derive(serde::Deserialize)]
pub(super) struct Chosen {
    /// A comma-separated list. All accepted invoices without it.
    ids: Option<String>,
}

/// Where invoices stand in each ERP. Bank data needs its own scope.
pub(super) async fn states(
    State(web): S,
    headers: HeaderMap,
    Query(chosen): Query<Chosen>,
    credential: Option<Extension<Credential>>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let bank = credential.is_none_or(|credential| credential.has("finance"));
    let ids = chosen
        .ids
        .map(|ids| ids.split(',').map(str::to_owned).collect());
    // This can walk all invoices, so it runs off the async workers.
    let store = web.app.store.clone();
    let states = tokio::task::spawn_blocking(move || {
        crate::financial::states::of(&store, &org.id, ids.as_ref(), bank)
    });
    reply(
        states
            .await
            .map_err(|error| storage_failure(error.into()))?,
    )
}

pub(super) async fn save_mapping(
    State(web): S,
    headers: HeaderMap,
    credential: Option<Extension<Credential>>,
    Json(input): Json<MappingInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let store = &web.app.store;
    if credential.is_some()
        && input.subject == crate::financial::storage::Subject::Vendor
        && vendors::bank_undecided(store, &org.id, &input.revision, &input.id).map_err(refused)?
    {
        return Err(err(
            StatusCode::CONFLICT,
            "The linked ERP vendor has other bank details, so only a person can change this link. In the web interface, they can correct a wrong link under ERP Mappings, or decide about the bank details under ERP Vendors",
        ));
    }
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
    Query(erp): Query<Which>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(crate::financial::transfer::status(
        &web.app.store,
        &org.id,
        &id,
        erp.connection.as_deref(),
    ))
}

pub(super) async fn transfer_action(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(erp): Query<Which>,
    credential: Option<Extension<Credential>>,
    Json(action): Json<crate::financial::transfer::ActionInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    if credential.is_some() && !action.safe() {
        return Err(people_only("a transfer after a look into the ERP"));
    }
    reply(crate::financial::transfer::act(
        &web.app.store,
        &org.id,
        &id,
        erp.connection.as_deref(),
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

pub(super) async fn allow_requests(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<live::RequestsInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(live::allow(&web.app.store, &org.id, &input))
}

pub(super) async fn configure_overview(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<overview::Input>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(overview::configure(&web.app.store, &org.id, &input))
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
    Query(erp): Query<Which>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(link::status(
        &web.app.store,
        &org.id,
        &id,
        erp.connection.as_deref(),
    ))
}

pub(super) async fn link_action(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(erp): Query<Which>,
    Json(input): Json<link::ActionInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(link::act(
        &web.app.store,
        &org.id,
        &id,
        erp.connection.as_deref(),
        input,
    ))
}

pub(super) async fn sync_overview(
    State(web): S,
    headers: HeaderMap,
    credential: Option<Extension<Credential>>,
    Query(erp): Query<Which>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply_about_invoices(
        &credential,
        sync::overview(&web.app.store, &org.id, erp.connection.as_deref()),
    )
}

pub(super) async fn check_links(
    State(web): S,
    headers: HeaderMap,
    credential: Option<Extension<Credential>>,
    Json(input): Json<RevisionInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply_about_invoices(&credential, sync::check_all(&web.app.store, &org.id, input))
}

pub(super) async fn start_backfill(
    State(web): S,
    headers: HeaderMap,
    credential: Option<Extension<Credential>>,
    Json(input): Json<sync::BackfillInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply_about_invoices(
        &credential,
        sync::start_backfill(&web.app.store, &org.id, input),
    )
}

pub(super) async fn send_backfill(
    State(web): S,
    headers: HeaderMap,
    credential: Option<Extension<Credential>>,
    Json(input): Json<sync::SendInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply_about_invoices(
        &credential,
        sync::send_backfill(&web.app.store, &org.id, input),
    )
}

pub(super) async fn close_backfill(
    State(web): S,
    headers: HeaderMap,
    credential: Option<Extension<Credential>>,
    Json(input): Json<sync::CloseInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply_about_invoices(
        &credential,
        sync::close_backfill(&web.app.store, &org.id, input),
    )
}

pub(super) async fn vendor_sync(
    State(web): S,
    headers: HeaderMap,
    credential: Option<Extension<Credential>>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply_to(&credential, vendors::overview(&web.app.store, &org.id))
}

pub(super) async fn start_vendor_sync(
    State(web): S,
    headers: HeaderMap,
    credential: Option<Extension<Credential>>,
    Json(input): Json<vendors::StartInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let started = vendors::start(&web.app.store, &org.id, &input, viewer(&credential));
    reply_to(&credential, started)
}

pub(super) async fn decide_vendor(
    State(web): S,
    headers: HeaderMap,
    credential: Option<Extension<Credential>>,
    Json(input): Json<vendors::DecideInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    if credential.is_some() && input.decision.field.is_bank() {
        return Err(people_only("bank details of a vendor"));
    }
    let decided = vendors::decide(&web.app.store, &org.id, &input);
    reply_to(&credential, decided)
}

pub(super) async fn unlinked_vendors(
    State(web): S,
    headers: HeaderMap,
    credential: Option<Extension<Credential>>,
    Json(input): Json<RevisionInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let found = vendors::unlinked(&web.app.store, &org.id, &input.revision).await;
    reply_to(&credential, found)
}

pub(super) async fn create_vendor(
    State(web): S,
    headers: HeaderMap,
    credential: Option<Extension<Credential>>,
    Json(input): Json<vendors::NewInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let created = vendors::create(&web.app.store, &org.id, &input, viewer(&credential)).await;
    reply_to(&credential, created)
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

pub(super) async fn invoice_payment(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(bank::payment(&web.app.store, &org.id, &id))
}

pub(super) async fn credit_links(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    reply(credits::links(&web.app.store, &org.id, &id))
}

/// Requests of one credential within a minute. The ERP modules combine changes before they send.
const NOTIFICATIONS: usize = 60;
const MINUTE: Duration = Duration::from_secs(60);

/// How long a credential has to wait, if it sent too many notifications.
fn throttle(web: &Web, credential: &str) -> Option<Duration> {
    let now = Instant::now();
    let mut all = web.notified.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|_, sent| {
        while sent.front().is_some_and(|at| now - *at >= MINUTE) {
            sent.pop_front();
        }
        !sent.is_empty()
    });
    let sent = all.entry(credential.to_owned()).or_default();
    if sent.len() >= NOTIFICATIONS {
        return sent.front().map(|at| MINUTE - (now - *at));
    }
    sent.push_back(now);
    None
}

/// The ERP says that something changed. Every valid request gets the same reply, so it does not
/// reveal which companies, accounts and invoices BillCraft follows.
pub(super) async fn changes(
    State(web): S,
    credential: Option<Extension<Credential>>,
    body: axum::body::Bytes,
) -> Response {
    let Some(Extension(credential)) = credential else {
        return err(StatusCode::UNAUTHORIZED, "Send a credential").into_response();
    };
    if let Some(wait) = throttle(&web, &credential.id) {
        let wait = (wait.as_secs() + 1).to_string();
        let error = err(StatusCode::TOO_MANY_REQUESTS, "Too many notifications");
        return ([(header::RETRY_AFTER, wait)], error).into_response();
    }
    let Ok(changes) = serde_json::from_slice::<Changes>(&body) else {
        return bad("Send company, bank_periods and invoices, and nothing else").into_response();
    };
    match reply(notify::receive(
        &web.app.store,
        &credential.org_id,
        &changes,
    )) {
        Ok(_) => (StatusCode::ACCEPTED, Json(json!({"accepted": true}))).into_response(),
        Err(error) => error.into_response(),
    }
}

#[cfg(test)]
mod tests;
