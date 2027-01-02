//! The web interface: a small JSON API plus the single-page app in `web/`.
use crate::api_auth::Credential;
use crate::model::*;
use crate::notifications::MailServer;
use crate::people::sign_ins::{Device, NewSignIn, LONGEST};
use crate::people::{devices::Code, Person, Role, SignIn};
use crate::plugin_store::package;
use crate::runner::App;
use crate::store::IntakeError;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Multipart, Path, Query, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Extension, Json, Router};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod access;
mod attention;
mod booking;
mod code;
mod devices;
mod financial;
mod keys;
mod layouts;
#[cfg(test)]
mod mcp_tests;
mod missing_totals;
mod notifications;
pub(crate) mod payment;
mod payment_files;
mod payment_reminders;
#[cfg(test)]
mod payment_tests;
mod people;
#[cfg(test)]
mod plugin_rights_tests;
mod same_invoice;
mod scheduled_backup;
mod supplier;
pub(crate) mod test_invoices;
mod vendors;

use access::Caller;

const INDEX: &str = include_str!("../web/index.html");
const APP_JS: &str = include_str!("../web/app.js");
const STYLE: &str = include_str!("../web/style.css");
const LOGO: &str = include_str!("../web/logo.svg");
/// The app icons (256 px, "touch" 180 px; larger originals in assets/icons/original). Browsers, windows and the
/// ICNS file show an icon as it is, so its corners are round. Only "touch" is square, because
/// phones cut the corners of a home screen icon themselves and fill transparent ones.
pub const ICONS: &[(&str, &[u8])] = &[
    ("green", include_bytes!("../assets/icons/green.png")),
    ("grey-dark", include_bytes!("../assets/icons/grey-dark.png")),
    (
        "grey-light",
        include_bytes!("../assets/icons/grey-light.png"),
    ),
    (
        "purple-dark",
        include_bytes!("../assets/icons/purple-dark.png"),
    ),
    (
        "purple-light",
        include_bytes!("../assets/icons/purple-light.png"),
    ),
    ("touch", include_bytes!("../assets/icons/touch.png")),
];
pub const MASK: &str = "********";

pub struct Web {
    pub app: Arc<App>,
    /// Checking a password takes much memory, so only a few run at once.
    password_checks: tokio::sync::Semaphore,
    slowdown: access::Slowdown,
    /// Requests to devices to sign in with a passkey, and to add one.
    sign_in_ceremonies: Mutex<HashMap<String, devices::Ceremony>>,
    add_ceremonies: Mutex<HashMap<String, devices::Ceremony>>,
    password: Option<String>,
    /// The server password creates another administrator although an administrator has a second step.
    password_rescue: bool,
    upload_token: Option<String>,
    /// When each credential sent its notifications of the last minute.
    notified: Mutex<HashMap<String, VecDeque<Instant>>>,
}

type S = State<Arc<Web>>;
type ApiResult = Result<Json<Value>, (StatusCode, Json<Value>)>;

fn err(code: StatusCode, msg: impl ToString) -> (StatusCode, Json<Value>) {
    (code, Json(json!({"error": msg.to_string()})))
}
fn bad(msg: impl ToString) -> (StatusCode, Json<Value>) {
    err(StatusCode::BAD_REQUEST, msg)
}
fn storage_failure(error: anyhow::Error) -> (StatusCode, Json<Value>) {
    if error.is::<crate::financial::transfer::PendingTransfer>() {
        return err(StatusCode::CONFLICT, error);
    }
    err(StatusCode::INTERNAL_SERVER_ERROR, error)
}
/// A busy collection worker is a conflict (409), so clients can retry instead of fixing input.
fn run_error(error: anyhow::Error) -> (StatusCode, Json<Value>) {
    if error.is::<crate::runner::RunBusy>() {
        err(StatusCode::CONFLICT, error)
    } else {
        bad(error)
    }
}
fn ok() -> ApiResult {
    Ok(Json(json!({"ok": true})))
}

/// The organization a request reads (header X-Org). Browser sessions fall back to the first
/// organization when the header is missing or stale (for example, an organization deleted in
/// another browser), so the web interface can recover on its next reload. Bearer requests never
/// fall back, including if their organization is deleted after authentication.
fn org_of(web: &Web, headers: &HeaderMap) -> Result<Organization, (StatusCode, Json<Value>)> {
    org_lookup(web, headers, uses_bearer(headers))
}

/// The organization a request creates data in or starts work for. An explicit but unknown
/// X-Org is rejected for every caller, so a stale browser never writes into another
/// organization; a missing header still means the first organization.
fn org_for_write(
    web: &Web,
    headers: &HeaderMap,
) -> Result<Organization, (StatusCode, Json<Value>)> {
    org_lookup(web, headers, true)
}

/// The organization whose plugins a request changes. Organizations often have a plugin with the same
/// ID, so the first one is no good guess if the request names none.
fn org_for_plugins(
    web: &Web,
    headers: &HeaderMap,
) -> Result<Organization, (StatusCode, Json<Value>)> {
    let named = headers.get("x-org").is_some_and(|id| !id.is_empty());
    if !named && web.app.store.read(|s| s.organizations.len() > 1) {
        return Err(err(StatusCode::BAD_REQUEST, "Choose an organization first"));
    }
    org_for_write(web, headers)
}

fn org_lookup(
    web: &Web,
    headers: &HeaderMap,
    strict: bool,
) -> Result<Organization, (StatusCode, Json<Value>)> {
    web.app.store.read(|s| {
        let org = match headers.get("x-org").filter(|id| !id.as_bytes().is_empty()) {
            Some(id) => s
                .organizations
                .iter()
                .find(|o| Some(o.id.as_str()) == id.to_str().ok())
                .or_else(|| (!strict).then(|| s.organizations.first()).flatten()),
            None => s.organizations.first(),
        };
        org.cloned()
            .ok_or_else(|| err(StatusCode::NOT_FOUND, "Unknown organization"))
    })
}

/// The organization of the request, if every listed invoice belongs to it. An invoice that no
/// longer exists is no error, because another window may have deleted it.
fn org_of_documents(
    web: &Web,
    headers: &HeaderMap,
    ids: &[String],
) -> Result<Organization, (StatusCode, Json<Value>)> {
    let org = org_for_write(web, headers)?;
    let foreign = web.app.store.read(|s| {
        let mut others = s.documents.iter().filter(|d| d.org_id != org.id);
        others.any(|d| ids.contains(&d.id))
    });
    if foreign {
        return Err(err(StatusCode::NOT_FOUND, "Unknown invoice"));
    }
    Ok(org)
}

/// Fails unless the person sees the organization of an integration that runs now, whichever
/// organization is selected.
fn check_running(web: &Web, caller: &Caller, id: &str) -> Result<(), (StatusCode, Json<Value>)> {
    let seen = web.app.store.read(|s| {
        let mut integrations = s.integrations.iter();
        integrations.any(|i| i.id == id && caller.sees(&i.org_id))
    });
    // Administrators can also reach one that was deleted during its run.
    if !seen && caller.role() != Role::Admin {
        return Err(err(StatusCode::NOT_FOUND, "Integration not found"));
    }
    Ok(())
}

/// Fails unless the integration belongs to the organization of the request.
fn check_integration(
    web: &Web,
    headers: &HeaderMap,
    id: &str,
) -> Result<Organization, (StatusCode, Json<Value>)> {
    let org = org_for_write(web, headers)?;
    let known = web.app.store.read(|s| {
        let mut integrations = s.integrations.iter();
        integrations.any(|i| i.id == id && i.org_id == org.id)
    });
    if !known {
        return Err(err(StatusCode::NOT_FOUND, "Integration not found"));
    }
    Ok(org)
}

/// Orange icons with a banner that replace the green ones, so that a test build is easy to tell
/// from a normal installation.
const TEST_ICON: &[u8] = include_bytes!("../assets/icons/green-test.png");
const TEST_TOUCH_ICON: &[u8] = include_bytes!("../assets/icons/touch-test.png");

/// Whether this is a build of main, or an installation for testing that runs a normal release.
fn is_test_app(version: &str, setting: Option<&str>) -> bool {
    setting == Some("1")
        || semver::Version::parse(version).is_ok_and(|version| version.pre.starts_with("dev."))
}

fn icon_bytes(name: &str, test_app: bool) -> &'static [u8] {
    let (name, bytes) = ICONS.iter().find(|(n, _)| *n == name).unwrap_or(&ICONS[0]);
    match *name {
        "green" if test_app => TEST_ICON,
        "touch" if test_app => TEST_TOUCH_ICON,
        _ => bytes,
    }
}

/// One of the app icons as PNG ("green", "grey-dark", ...); unknown names give the green one.
async fn icon(Path(name): Path<String>) -> Response {
    let test_app = is_test_app(
        env!("BILLCRAFT_VERSION"),
        std::env::var("BC_TEST_APP").ok().as_deref(),
    );
    let bytes = icon_bytes(name.trim_end_matches(".png"), test_app);
    (
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        bytes,
    )
        .into_response()
}

pub fn password_from_env() -> Option<String> {
    if let Ok(p) = std::env::var("BC_PASSWORD") {
        // An explicitly empty password disables protection, including a password file.
        return (!p.is_empty()).then_some(p);
    }
    if let Ok(f) = std::env::var("BC_PASSWORD_FILE") {
        if let Ok(p) = std::fs::read_to_string(f) {
            let p = p.trim().to_string();
            if !p.is_empty() {
                return Some(p);
            }
        }
    }
    None
}

pub fn router(app: Arc<App>) -> Router {
    router_with_rescue(
        app,
        password_from_env(),
        std::env::var("BC_PASSWORD_RESCUE")
            .is_ok_and(|value| ["1", "true"].contains(&value.trim())),
        std::env::var("BC_UPLOAD_TOKEN")
            .ok()
            .filter(|token| !token.trim().is_empty()),
    )
}

#[cfg(test)]
fn router_with_credentials(
    app: Arc<App>,
    password: Option<String>,
    upload_token: Option<String>,
) -> Router {
    router_with_rescue(app, password, false, upload_token)
}

fn router_with_rescue(
    app: Arc<App>,
    password: Option<String>,
    password_rescue: bool,
    upload_token: Option<String>,
) -> Router {
    if let Err(error) = app.store.end_server_password_sign_ins() {
        eprintln!("Could not end earlier sign-ins with the server password: {error:#}");
    }
    let web = Arc::new(Web {
        app,
        password_checks: tokio::sync::Semaphore::new(2),
        slowdown: Default::default(),
        sign_in_ceremonies: Default::default(),
        add_ceremonies: Default::default(),
        password,
        password_rescue,
        upload_token,
        notified: Default::default(),
    });
    let api = Router::new()
        .route(
            "/api/credentials",
            get(keys::everyone).post(keys::create_as_administrator),
        )
        .route("/api/credentials/{id}", delete(keys::revoke_any))
        .route("/api/account/keys", get(keys::own).post(keys::create))
        .route(
            "/api/account/keys/{id}",
            put(keys::change).delete(keys::revoke),
        )
        .route("/api/people", get(people::list).post(people::add))
        .route(
            "/api/people/{id}",
            patch(people::edit).delete(people::remove),
        )
        .route("/api/administrator", post(people::create_administrator))
        .route("/api/people/{id}/devices", delete(devices::reset))
        .route("/api/account/password", put(people::change_password))
        .route("/api/account/language", put(people::choose_language))
        .route("/api/account/guide", put(people::saw_guide))
        .route("/api/account/devices", get(devices::list))
        .route(
            "/api/account/sign-ins",
            get(people::sign_ins).delete(people::end_other_sign_ins),
        )
        .route("/api/account/sign-ins/{id}", delete(people::end_sign_in))
        .route("/api/account/passkeys/start", post(devices::add_start))
        .route("/api/account/passkeys", post(devices::add))
        .route("/api/account/passkeys/{id}/remove", post(devices::remove))
        .route("/api/account/codes/start", post(devices::codes_start))
        .route("/api/account/codes", post(devices::use_codes))
        .route("/api/account/codes/remove", post(devices::stop_codes))
        .route("/api/account/recovery-codes", post(devices::recovery_codes))
        .route("/api/state", get(state))
        .route("/api/settings", get(get_settings).put(put_settings))
        .route("/api/settings/mail-test", post(test_mail_server))
        .route("/api/settings/mcp-token", delete(forget_mcp_token))
        .route("/api/backup", get(download_backup))
        .route("/api/backup/restore", post(restore_backup))
        .route(
            "/api/backup/schedule",
            get(scheduled_backup::show).put(scheduled_backup::save),
        )
        .route("/api/backup/schedule/run", post(scheduled_backup::run))
        .route("/api/orgs", get(orgs).post(org_create))
        .route("/api/orgs/{id}", patch(org_patch).delete(org_delete))
        .route("/api/documents", get(documents))
        .route("/api/invoices", get(invoice_page).post(invoice_query))
        .route("/api/documents/upload", post(upload))
        .route("/api/documents/delete", post(docs_delete))
        .route("/api/documents/restore", post(docs_restore))
        .route("/api/documents/purge", post(docs_purge))
        .route("/api/documents/status", post(docs_status))
        .route("/api/documents/export", post(docs_export))
        .route(
            "/api/documents/export-validation",
            post(docs_export_validation),
        )
        .route("/api/documents/zip", get(docs_zip).post(docs_zip_post))
        .route("/api/documents/{id}", get(doc_get).patch(doc_patch))
        .route("/api/documents/{id}/vendor", patch(vendors::assign))
        .route("/api/documents/{id}/type", post(doc_type))
        .route(
            "/api/documents/{id}/same-invoice",
            get(same_invoice::compare).post(same_invoice::answer),
        )
        .route("/api/documents/check-types", post(docs_check_types))
        .route(
            "/api/documents/missing-totals",
            get(missing_totals::list).post(missing_totals::save),
        )
        .route("/api/documents/{id}/is-invoice", post(doc_is_invoice))
        .route("/api/documents/tags", post(docs_tags_bulk))
        .route("/api/documents/{id}/tags", post(doc_tag_add))
        .route("/api/documents/{id}/tags/{tag_id}", delete(doc_tag_remove))
        .route(
            "/api/documents/{id}/tags/{tag_id}/reset",
            post(doc_tag_reset),
        )
        .route(
            "/api/documents/{id}/tag-groups/{group_id}/reset",
            post(doc_group_reset),
        )
        .route(
            "/api/documents/{id}/tag-groups/{group_id}/clear",
            post(doc_group_clear),
        )
        .route("/api/documents/{id}/shares", post(doc_shares))
        .route("/api/saved-shares", post(saved_shares_create))
        .route(
            "/api/saved-shares/{id}",
            patch(saved_shares_patch).delete(saved_shares_delete),
        )
        .route("/api/tags", get(tags_get).post(tag_create))
        .route("/api/tags/{id}", patch(tag_patch).delete(tag_delete))
        .route(
            "/api/tag-groups",
            get(tag_groups_get).post(tag_group_create),
        )
        .route("/api/tagging-rules", get(rules_get).post(rule_create))
        .route("/api/tagging-rules/order", post(rules_order))
        .route("/api/tagging-rules/reevaluate", post(rules_reevaluate))
        .route(
            "/api/tagging-rules/{id}",
            patch(rule_patch).delete(rule_delete),
        )
        .route(
            "/api/tag-groups/{id}",
            patch(tag_group_patch).delete(tag_group_delete),
        )
        .route("/api/documents/{id}/pdf", get(doc_pdf))
        .route("/api/documents/{id}/text", get(doc_text))
        .route("/api/pdf-text", get(pdf_text_summary))
        .route("/api/payment-ocr/test", post(payment::test_settings))
        .route(
            "/api/payment-ocr",
            get(payment::get_settings).put(payment::put_settings),
        )
        .route(
            "/api/payment-ocr/key/{provider}",
            delete(payment::remove_key),
        )
        .route(
            "/api/payment-ocr/template-schema",
            post(payment::template_schema),
        )
        .route("/api/documents/{id}/payment", get(payment::get))
        .route("/api/documents/{id}/payment-code", get(code::get))
        .route(
            "/api/payment-files",
            get(payment_files::list).post(payment_files::create),
        )
        .route(
            "/api/payment-files/accounts",
            put(payment_files::save_accounts),
        )
        .route("/api/payment-files/{id}/xml", get(payment_files::xml))
        .route(
            "/api/payment-files/{id}/take-back",
            post(payment_files::take_back),
        )
        .route(
            "/api/documents/{id}/payment/analyze",
            post(payment::analyze),
        )
        .route(
            "/api/documents/{id}/payment-review",
            patch(payment::patch_review),
        )
        .route(
            "/api/documents/{id}/payment/pages/{page}",
            get(payment::source),
        )
        .route(
            "/api/documents/{id}/payment/pages/{page}/boxes",
            get(payment::boxes),
        )
        .route(
            "/api/documents/{id}/payment/pages/{page}/place",
            get(payment::place),
        )
        .route("/api/supplier-providers", get(supplier::providers))
        .route("/api/supplier-providers/{plugin}", put(supplier::configure))
        .route(
            "/api/supplier-providers/{plugin}/credential",
            put(supplier::set_credential),
        )
        .route(
            "/api/supplier-providers/{plugin}/reconcile",
            post(supplier::reconcile),
        )
        .route(
            "/api/company-search",
            post(supplier::search).layer(DefaultBodyLimit::max(8192)),
        )
        .route(
            "/api/documents/{id}/supplier-lookup",
            post(supplier::lookup).layer(DefaultBodyLimit::max(8192)),
        )
        .route(
            "/api/erp-connection",
            get(financial::overview)
                .put(financial::save)
                .delete(financial::remove),
        )
        .route(
            "/api/erp-connection/credential",
            put(financial::set_credential),
        )
        .route("/api/erp-connection/enabled", put(financial::set_enabled))
        .route(
            "/api/erp-connection/unattended",
            put(financial::set_unattended),
        )
        .route(
            "/api/erp-connection/requests",
            put(financial::allow_requests),
        )
        .route(
            "/api/erp-connection/overview",
            put(financial::configure_overview),
        )
        .route("/api/erp-connection/test", post(financial::test))
        .route("/api/erp-connection/try", post(financial::try_out))
        .route("/api/erp-connection/companies", post(financial::companies))
        .route(
            "/api/erp-mappings",
            get(financial::mappings).put(financial::save_mapping),
        )
        .route("/api/erp-connections", get(financial::connections))
        .route("/api/erp-states", get(financial::states))
        .route("/api/erp-mappings/exclusion", put(financial::exclude_tag))
        .route("/api/erp-mappings/search", post(financial::search_records))
        .route("/api/erp-mappings/check", post(financial::check_mappings))
        .route("/api/erp-preview", post(financial::preview))
        .route("/api/erp-transfers", post(financial::start_transfer))
        .route(
            "/api/erp-transfers/{id}",
            get(financial::transfer_status).post(financial::transfer_action),
        )
        .route("/api/erp-links", post(financial::attach))
        .route(
            "/api/erp-links/{id}",
            get(financial::link_status).post(financial::link_action),
        )
        .route("/api/erp-sync", get(financial::sync_overview))
        .route("/api/erp-sync/check", post(financial::check_links))
        .route(
            "/api/erp-backfill",
            post(financial::start_backfill).delete(financial::close_backfill),
        )
        .route("/api/erp-backfill/send", post(financial::send_backfill))
        .route("/api/erp-vendors", get(financial::vendor_sync))
        .route("/api/erp-vendors/start", post(financial::start_vendor_sync))
        .route("/api/erp-vendors/decide", post(financial::decide_vendor))
        .route(
            "/api/erp-vendors/unlinked",
            post(financial::unlinked_vendors),
        )
        .route("/api/erp-vendors/create", post(financial::create_vendor))
        .route("/api/erp-bank", get(financial::bank_overview))
        .route("/api/erp-bank/accounts", put(financial::save_bank_account))
        .route(
            "/api/erp-bank/accounts/search",
            post(financial::search_bank_accounts),
        )
        .route("/api/erp-bank/refresh", post(financial::refresh_bank))
        .route(
            "/api/erp-bank/confirmations",
            post(financial::confirm_bank_period).delete(financial::withdraw_bank_period),
        )
        .route("/api/erp-bank/entries", get(financial::bank_entries))
        .route("/api/v1/invoices", get(financial::records::invoices))
        .route("/api/v1/payments", get(financial::records::payments))
        .route("/api/erp-payments/{id}", get(financial::invoice_payment))
        .route("/api/credit-links/{id}", get(financial::credit_links))
        .route(
            "/api/erp-changes",
            post(financial::changes).layer(DefaultBodyLimit::max(1 << 20)),
        )
        .route("/api/vendors", get(vendors::list).post(vendors::create))
        .route(
            "/api/vendors/{id}",
            patch(vendors::edit).delete(vendors::remove),
        )
        .route("/api/vendors/{id}/auto-accept-offer", get(vendors::offer))
        .route(
            "/api/vendors/{id}/merge/{duplicate}",
            get(vendors::merge::review).post(vendors::merge::merge),
        )
        .route(
            "/api/vendors/{id}/mail-decisions/{decision}",
            axum::routing::delete(vendors::forget_decision),
        )
        .route(
            "/api/vendors/{id}/layouts/{layout}/{field}",
            axum::routing::delete(layouts::forget),
        )
        .route(
            "/api/integrations",
            get(integrations).post(integration_create),
        )
        .route(
            "/api/integrations/{id}",
            patch(integration_patch).delete(integration_delete),
        )
        .route("/api/integrations/{id}/run", post(integration_run))
        .route(
            "/api/integrations/{id}/test-sign-in",
            post(integration_test_sign_in),
        )
        .route("/api/integrations/{id}/read-again", post(read_mails_again))
        .route(
            "/api/integrations/{id}/test-invoices",
            get(test_invoices::results).delete(test_invoices::delete),
        )
        .route(
            "/api/documents/{id}/payment-reminders",
            get(payment_reminders::of_document),
        )
        .route(
            "/api/payment-reminders/{id}/choices",
            get(payment_reminders::choices),
        )
        .route(
            "/api/payment-reminders/{id}",
            post(payment_reminders::answer),
        )
        .route("/api/missed-mails", get(missed_mails))
        .route("/api/missed-mails/{id}/dismiss", post(missed_mail_dismiss))
        .route(
            "/api/integrations/{id}/forget-session",
            post(integration_forget),
        )
        .route(
            "/api/integrations/{id}/load-options",
            post(integration_load_options),
        )
        .route("/api/integrations/{id}/choose", post(integration_choose))
        .route("/api/email/test", post(email_test))
        .route("/api/plugins", get(plugins).post(plugin_save))
        .route("/api/plugins/example", get(plugin_example))
        .route("/api/plugins/catalog", get(plugin_catalog))
        .route("/api/plugins/pending", get(plugins_pending))
        .route("/api/plugins/import", post(plugin_import))
        .route("/api/plugins/install", post(plugin_install))
        .route("/api/plugins/{id}", delete(plugin_delete).put(plugin_edit))
        .route("/api/plugins/{id}/preview", get(plugin_preview))
        .route("/api/plugins/{id}/check", post(plugin_check))
        .route("/api/plugins/{id}/update", post(plugin_update))
        .route("/api/plugins/{id}/reset", post(plugin_reset))
        .route("/api/plugins/{id}/copy", post(plugin_copy))
        .route(
            "/api/plugin-sources",
            get(plugin_sources).post(plugin_source_add),
        )
        .route(
            "/api/plugin-sources/{id}",
            patch(plugin_source_update).delete(plugin_source_delete),
        )
        .route(
            "/api/destinations",
            get(destinations).post(destination_create),
        )
        .route(
            "/api/destinations/{id}",
            patch(destination_patch).delete(destination_delete),
        )
        .route("/api/destinations/test", post(destination_try))
        .route("/api/destinations/{id}/test", post(destination_test))
        .route("/api/export/preview", post(export_preview))
        .route(
            "/api/booking-exports",
            get(booking::history).post(booking::export),
        )
        .route(
            "/api/notifications",
            get(notifications::show).put(notifications::save),
        )
        .route("/api/notifications/test", post(notifications::test))
        .route("/api/notifications/again", post(notifications::again))
        .route("/api/attention", get(attention::list))
        .route("/api/attention/decisions", post(attention::decide))
        .route("/api/booking-exports/retry", post(booking::retry))
        .route("/api/booking-exports/preview", post(booking::preview))
        .route("/api/run", get(run_get).post(run_start))
        .route("/api/run/stop", post(run_stop))
        .route("/api/runs", get(runs))
        .route("/api/live/{id}/screen", get(live_screen))
        .route("/api/live/{id}/input", post(live_input))
        .route("/api/live/{id}/signed-in", post(live_signed_in))
        .route("/vnc/ws", get(vnc_ws))
        .route("/vnc/{*path}", get(vnc_file))
        .layer(middleware::from_fn_with_state(web.clone(), require_login));
    Router::new()
        .route(
            "/",
            get(|| async { ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], INDEX) }),
        )
        .route(
            "/paths.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/paths.js"),
                )
            }),
        )
        .route(
            "/guide.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/guide.js"),
                )
            }),
        )
        .route(
            "/language.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/language.js"),
                )
            }),
        )
        .route(
            "/languages/de.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/languages/de.js"),
                )
            }),
        )
        .route(
            "/languages/messages.de.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/languages/messages.de.js"),
                )
            }),
        )
        .route(
            "/app.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    APP_JS,
                )
            }),
        )
        .route(
            "/style.css",
            get(|| async { ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], STYLE) }),
        )
        .route(
            "/logo.svg",
            get(|| async { ([(header::CONTENT_TYPE, "image/svg+xml")], LOGO) }),
        )
        .route("/icon/{name}", get(icon))
        .route("/healthz", get(|| async { "ok" }))
        .route("/api/login", post(login))
        .route("/api/login/passkey/start", post(devices::sign_in_start))
        .route("/api/login/passkey", post(devices::sign_in))
        .route("/api/logout", post(logout))
        .route("/api/auth", get(auth_status))
        .merge(crate::mcp::router(web.app.clone()))
        .merge(api)
        .layer(DefaultBodyLimit::max(100 << 20))
        .with_state(web)
}

fn session_cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .find_map(|c| {
            let c = c.trim();
            c.strip_prefix("ir_session=").map(String::from)
        })
}

/// Whether the request uses the Bearer scheme (case-insensitive, RFC 7235). Other schemes,
/// such as Basic credentials forwarded by a reverse proxy, are left to cookie sign-in.
fn uses_bearer(headers: &HeaderMap) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.as_bytes().get(..7))
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case(b"bearer "))
}

/// The Bearer token, if the request sends one that is valid header text.
fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    if !uses_bearer(headers) {
        return None;
    }
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(|value| value[7..].trim_start())
}

fn has_upload_token(web: &Web, headers: &HeaderMap) -> bool {
    web.upload_token.as_ref().is_some_and(|expected| {
        bearer_token(headers)
            .is_some_and(|token| constant_eq(expected.as_bytes(), token.as_bytes()))
    })
}

/// The scopes that each permit a bearer request; empty when bearers may not call it.
fn bearer_scopes(method: &axum::http::Method, path: &str) -> &'static [&'static str] {
    use axum::http::Method;
    let parts: Vec<_> = path.split('/').collect();
    match (method, parts.as_slice()) {
        // Collectors may follow their own runs; run data is sanitised and limited to one org.
        (&Method::GET, ["", "api", "run" | "runs"]) => &["read", "collect"],
        (&Method::GET, ["", "api", "documents" | "invoices"]) => &["read"],
        (&Method::GET, ["", "api", "integrations"]) => {
            &["read", "integrations:read", "integrations:change"]
        }
        // The settings that an integration of each plugin needs.
        (&Method::GET, ["", "api", "plugins"]) => &[
            "integrations:read",
            "integrations:change",
            "plugins:read",
            "plugins:change",
        ],
        (&Method::GET, ["", "api", "plugin-sources"])
        | (&Method::GET, ["", "api", "plugins", "catalog"]) => &["plugins:read", "plugins:change"],
        // Approving what a plugin may do stays with people, see also `check_managed`.
        (&Method::GET, ["", "api", "plugins", _, "preview"])
        | (&Method::POST, ["", "api", "plugins", "install"])
        | (&Method::POST, ["", "api", "plugins", _, "check" | "update"])
        | (&Method::DELETE, ["", "api", "plugins", _]) => &["plugins:change"],
        // Passwords stay with people, see `check_integration_by_key`.
        (&Method::POST, ["", "api", "integrations"])
        | (&Method::PATCH | &Method::DELETE, ["", "api", "integrations", _]) => {
            &["integrations:change"]
        }
        // Rules name their tags by ID.
        (&Method::GET, ["", "api", "tags"]) => {
            &["read", "tags:change", "rules:read", "rules:change"]
        }
        (&Method::GET, ["", "api", "tag-groups"])
        | (&Method::POST, ["", "api", "tags" | "tag-groups" | "saved-shares"])
        | (
            &Method::PATCH | &Method::DELETE,
            ["", "api", "tags" | "tag-groups" | "saved-shares", _],
        ) => &["tags:change"],
        (&Method::GET, ["", "api", "tagging-rules"]) => &["rules:read", "rules:change"],
        (&Method::POST, ["", "api", "tagging-rules"])
        | (&Method::POST, ["", "api", "tagging-rules", "order" | "reevaluate"])
        | (&Method::PATCH | &Method::DELETE, ["", "api", "tagging-rules", _]) => &["rules:change"],
        (&Method::GET, ["", "api", "documents", "zip"]) => &["read"],
        (&Method::POST, ["", "api", "documents", "zip" | "export-validation"]) => &["read"],
        (&Method::POST, ["", "api", "invoices"]) => &["read"],
        (&Method::GET, ["", "api", "documents", _, "pdf" | "text" | "payment"]) => &["read"],
        (
            &Method::GET,
            ["", "api", "documents", _, "payment", "pages", _]
            | ["", "api", "documents", _, "payment", "pages", _, "boxes" | "place"],
        ) => &["read"],
        // Bank data has its own scope, so earlier credentials never gain access to it.
        (&Method::GET, ["", "api", "v1", "invoices" | "payments"]) => &["finance"],
        (&Method::POST, ["", "api", "documents", "upload"]) => &["upload"],
        (&Method::POST, ["", "api", "erp-changes"]) => &["notify"],
        (&Method::POST, ["", "api", "run"]) => &["collect"],
        (&Method::POST, ["", "api", "run", "stop"]) => &["collect"],
        (&Method::POST, ["", "api", "integrations", _, "run"]) => &["collect"],
        // Like the read scope, but for one document.
        (&Method::GET, ["", "api", "documents", _]) => &["read"],
        // Daily work on invoices. Settings, accounts of vendors and deleting for good stay with
        // people; some handlers refuse more, see `people_only`.
        (&Method::PATCH, ["", "api", "documents" | "vendors", _])
        | (&Method::POST, ["", "api", "documents", "status" | "tags"])
        | (&Method::POST, ["", "api", "documents", _, "type" | "shares"])
        | (&Method::GET | &Method::POST, ["", "api", "documents", _, "same-invoice"])
        | (&Method::GET | &Method::POST, ["", "api", "vendors"])
        | (&Method::GET, ["", "api", "attention"])
        | (&Method::POST, ["", "api", "attention", "decisions"]) => &["edit"],
        // Settings of the ERP. Bank details of vendors stay with people.
        (&Method::GET, ["", "api", "erp-connections" | "erp-mappings" | "erp-sync"]) => {
            &["erp", "mappings:read", "mappings:change"]
        }
        (&Method::GET, ["", "api", "erp-vendors"])
        | (&Method::POST, ["", "api", "erp-mappings", "check"]) => {
            &["mappings:read", "mappings:change"]
        }
        (&Method::PUT, ["", "api", "erp-mappings"])
        | (&Method::PUT, ["", "api", "erp-mappings", "exclusion"])
        | (&Method::POST, ["", "api", "erp-mappings", "search"])
        | (&Method::POST, ["", "api", "erp-sync", "check"])
        | (&Method::POST | &Method::DELETE, ["", "api", "erp-backfill"])
        | (&Method::POST, ["", "api", "erp-backfill", "send"])
        | (&Method::POST, ["", "api", "erp-vendors", "start" | "decide" | "unlinked" | "create"]) => {
            &["mappings:change"]
        }
        (&Method::GET, ["", "api", "orgs"]) => &["organizations:read", "organizations:change"],
        (&Method::POST, ["", "api", "orgs"]) | (&Method::PATCH, ["", "api", "orgs", _]) => {
            &["organizations:change"]
        }
        // A backup stays on the server. Downloading and restoring one is for people.
        (&Method::GET, ["", "api", "backup", "schedule"])
        | (&Method::POST, ["", "api", "backup", "schedule", "run"]) => &["backups:create"],
        (&Method::GET, ["", "api", "settings"]) => &["server:read"],
        (&Method::GET, ["", "api", "erp-states"])
        | (&Method::POST, ["", "api", "erp-preview" | "erp-transfers"])
        | (&Method::GET | &Method::POST, ["", "api", "erp-transfers", _]) => &["erp"],
        _ => &[],
    }
}

/// The answer to automation that asks for something only a person may do.
fn people_only(what: &str) -> (StatusCode, Json<Value>) {
    err(
        StatusCode::FORBIDDEN,
        format!("Only a person can change {what}, in the web interface"),
    )
}

/// Whether the sender has a right to settings. Automation never has one here.
fn has_right(caller: &Option<Extension<Caller>>, right: &str) -> bool {
    caller
        .as_ref()
        .is_some_and(|caller| caller.has_right(right))
}

/// Whether a key may read the settings of integrations. Without this it only sees their names.
fn key_reads_integrations(key: &Option<Extension<Credential>>) -> bool {
    key.as_ref()
        .is_some_and(|key| key.has("integrations:read") || key.has("integrations:change"))
}

/// Whether the sender may change everything. Automation never may.
fn is_admin(caller: &Option<Extension<Caller>>) -> bool {
    caller
        .as_ref()
        .is_some_and(|caller| caller.role() == Role::Admin)
}

async fn require_login(State(web): S, mut req: Request, next: Next) -> Response {
    // A supplied bearer is authoritative even when a session cookie or open-server access exists.
    if uses_bearer(req.headers()) {
        let token = bearer_token(req.headers());
        let Some(token) = token.filter(|t| !t.is_empty() && t.len() <= 4096) else {
            return err(StatusCode::UNAUTHORIZED, "Invalid credential").into_response();
        };
        let legacy = has_upload_token(&web, req.headers());
        let credential = if legacy {
            None
        } else {
            match web.app.store.authenticate_api(token) {
                Ok(Some(c)) => Some(c),
                Ok(None) => {
                    return err(StatusCode::UNAUTHORIZED, "Invalid credential").into_response()
                }
                Err(_) => {
                    return err(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Credential storage unavailable",
                    )
                    .into_response()
                }
            }
        };
        match credential {
            Some(key) => {
                if let Err(refused) = keys::admit(&web, key, &mut req) {
                    return refused.into_response();
                }
            }
            None if bearer_scopes(req.method(), req.uri().path()) == ["upload"] => {}
            None => return keys::not_permitted().into_response(),
        }
        // Both upload formats and the legacy credential reject unknown explicit organizations.
        if let Some(id) = req.headers().get("X-Org") {
            if !web.app.store.read(|s| {
                s.organizations
                    .iter()
                    .any(|o| Some(o.id.as_str()) == id.to_str().ok())
            }) {
                return err(StatusCode::NOT_FOUND, "Unknown organization").into_response();
            }
        }
        return next.run(req).await;
    }
    let caller = match access::caller(&web, req.headers()) {
        Ok(Some(caller)) => caller,
        Ok(None) => return err(StatusCode::UNAUTHORIZED, "Please sign in").into_response(),
        Err(error) => return error.into_response(),
    };
    if let Err(error) = access::admit(&web, &caller, &mut req) {
        return error.into_response();
    }
    req.extensions_mut().insert(caller);
    next.run(req).await
}

fn credential_admin(
    web: &Web,
    headers: &HeaderMap,
    mutation: bool,
) -> Result<(), (StatusCode, Json<Value>)> {
    if !access::protected(web).map_err(|_| access::storage_unavailable())?
        || uses_bearer(headers)
        || access::caller(web, headers)?.is_none_or(|caller| caller.role() != Role::Admin)
    {
        return Err(err(
            StatusCode::UNAUTHORIZED,
            "Sign in to a password-protected server to manage who has access",
        ));
    }
    match mutation {
        true => from_this_site(headers),
        false => Ok(()),
    }
}

/// Requiring a custom header blocks form submissions of other websites; CORS is not enabled.
fn from_this_site(headers: &HeaderMap) -> Result<(), (StatusCode, Json<Value>)> {
    let sent = headers.get("X-BillCraft-Admin");
    if sent.and_then(|value| value.to_str().ok()) != Some("1") {
        return Err(err(
            StatusCode::FORBIDDEN,
            "Missing administrator request header",
        ));
    }
    Ok(())
}

async fn auth_status(State(web): S, headers: HeaderMap) -> ApiResult {
    let people = web.app.store.has_people().map_err(|error| {
        eprintln!("Could not read who has access: {error:#}");
        access::storage_unavailable()
    })?;
    let caller = access::caller(&web, &headers)?;
    Ok(Json(json!({
        "required": web.password.is_some() || people,
        "signedIn": caller.is_some(),
        "needsAdministrator": matches!(caller, Some(Caller::Setup)),
        "needsSecondStep": matches!(caller, Some(Caller::Unsecured(_))),
        "role": caller.map(|caller| caller.role()),
        "people": people,
        "serverPassword": access::server_password_works(&web).map_err(|_| access::storage_unavailable())?,
        "passkeys": web.app.store.has_passkeys().map_err(|_| access::storage_unavailable())?,
    })))
}

#[derive(Deserialize)]
struct LoginBody {
    /// Empty for the server password.
    #[serde(default)]
    name: String,
    password: String,
    /// Of the authenticator app, or a recovery code.
    #[serde(default)]
    code: Option<String>,
    #[serde(flatten)]
    browser: Browser,
}

/// What the sign-in page adds to each way of signing in.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Browser {
    /// The choice "Stay signed in".
    stay: bool,
    /// Whether it is the window of the desktop app.
    desktop_app: bool,
}

const WRONG_PASSWORD_DELAY: std::time::Duration = std::time::Duration::from_millis(800);
/// How often a long connection checks that its sender still has access.
const ACCESS_CHECK: std::time::Duration = std::time::Duration::from_secs(5);

async fn login(State(web): S, headers: HeaderMap, Json(mut b): Json<LoginBody>) -> Response {
    let browser = std::mem::take(&mut b.browser);
    let (person, second_step) = if b.name.trim().is_empty() {
        match (&web.password, access::protected(&web)) {
            (Some(p), _) if constant_eq(p.as_bytes(), b.password.as_bytes()) => {
                match access::server_password_works(&web) {
                    Ok(true) => (None, false),
                    Ok(false) => {
                        let message = "The server password no longer works here, because there is an administrator. Use your own name. If nobody can sign in any more, set BC_PASSWORD_RESCUE=1 on the server";
                        return err(StatusCode::UNAUTHORIZED, message).into_response();
                    }
                    Err(error) => {
                        eprintln!("Could not read who has access: {error:#}");
                        return access::storage_unavailable().into_response();
                    }
                }
            }
            (None, Ok(false)) => return Json(json!({"ok": true})).into_response(),
            _ => return wrong_password("Wrong password").await,
        }
    } else {
        match person_with_password(&web, b).await {
            Ok((person, second_step)) => (Some((person.id, person.stamp)), second_step),
            Err(refused) => return refused,
        }
    };
    signed_in(&web, &headers, &browser, person, second_step)
}

/// Signs in a person, or someone who entered the server password.
fn signed_in(
    web: &Web,
    headers: &HeaderMap,
    browser: &Browser,
    person: Option<(String, String)>,
    second_step: bool,
) -> Response {
    let token = format!("{}{}", new_id(), new_id());
    let user_agent = headers.get(header::USER_AGENT);
    let user_agent = user_agent.and_then(|value| value.to_str().ok());
    let new = NewSignIn {
        person: person.as_ref().map(|(id, stamp)| (&**id, &**stamp)),
        second_step,
        stay: browser.stay,
        device: Device::new(user_agent.unwrap_or_default(), browser.desktop_app),
    };
    let store = &web.app.store;
    // This one replaces an earlier one in the same browser.
    let earlier = session_cookie(headers).map_or(Ok(()), |earlier| store.sign_out(&earlier));
    if let Err(error) = earlier.and_then(|()| store.add_sign_in(&token, &new)) {
        eprintln!("Could not save a sign-in: {error:#}");
        return access::storage_unavailable().into_response();
    }
    // Without an age, the browser forgets it when it closes.
    let age = match browser.stay {
        true => format!("; Max-Age={LONGEST}"),
        false => String::new(),
    };
    let cookie = format!("ir_session={token}; HttpOnly; SameSite=Lax; Path=/{age}");
    ([(header::SET_COOKIE, cookie)], Json(json!({"ok": true}))).into_response()
}

/// The person, and whether they also entered a code.
async fn person_with_password(web: &Web, b: LoginBody) -> Result<(Person, bool), Response> {
    let failed = |error: anyhow::Error| {
        eprintln!("Could not check a sign-in: {error:#}");
        access::storage_unavailable().into_response()
    };
    // It would not cost a check, and so fill the list of names cheaply.
    if !crate::people::possible_password(&b.password) {
        return Err(wrong_password("Wrong name or password").await);
    }
    let name = crate::people::sign_in_name(&b.name);
    let slowdown = &web.slowdown;
    let started = slowdown.passwords.start(&name);
    started.map_err(IntoResponse::into_response)?;
    let slot = web.password_checks.acquire().await;
    let slot = slot.map_err(|error| failed(error.into()))?;
    let store = web.app.store.clone();
    let checked = tokio::task::spawn_blocking(move || store.sign_in(&b.name, &b.password));
    let checked = checked.await.unwrap_or_else(|error| Err(error.into()));
    drop(slot);
    let person = match checked.map_err(failed)? {
        SignIn::WrongPassword => return Err(wrong_password("Wrong name or password").await),
        SignIn::Accepted(person) => {
            slowdown.passwords.succeeded(&name);
            // They have a passkey, but no codes.
            let store = &web.app.store;
            if store.is_secured_administrator(&person.id).map_err(failed)? {
                let message = "Administrators need more than a password. Sign in with your passkey, on the address where you added it. If that is not possible, another administrator chooses Lost device under Settings, People, or you set BC_PASSWORD and BC_PASSWORD_RESCUE=1 on the server";
                return Err(err(StatusCode::UNAUTHORIZED, message).into_response());
            }
            return Ok((person, false));
        }
        SignIn::NeedsCode(person) => person,
    };
    slowdown.passwords.succeeded(&name);
    let Some(code) = b.code else {
        let asked =
            json!({"error": "Enter the code from your authenticator app", "needsCode": true});
        return Err((StatusCode::UNAUTHORIZED, Json(asked)).into_response());
    };
    let started = slowdown.codes.start(&person.id);
    started.map_err(IntoResponse::into_response)?;
    match web.app.store.use_code(&person, &code).map_err(failed)? {
        Code::Right => {
            slowdown.codes.succeeded(&person.id);
            Ok((person, true))
        }
        Code::Wrong => Err(wrong_password("Wrong code. Each code works only once").await),
        Code::Unreadable => {
            slowdown.codes.succeeded(&person.id);
            let message = "BillCraft cannot check codes from the app now, because its encryption key is missing. Use a recovery code";
            Err(err(StatusCode::UNAUTHORIZED, message).into_response())
        }
    }
}

async fn wrong_password(message: &str) -> Response {
    tokio::time::sleep(WRONG_PASSWORD_DELAY).await;
    err(StatusCode::UNAUTHORIZED, message).into_response()
}

/// Creates an administrator with codes through the server password, and returns their cookie.
#[cfg(test)]
async fn administrator(router: &Router, password: &str) -> String {
    use tower::ServiceExt;
    let send = async |cookie: &str, path: &str, body: Value| {
        let request = Request::post(path)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::COOKIE, cookie)
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        response
    };
    let login = send("", "/api/login", json!({"password": password})).await;
    let cookie = login.headers()[header::SET_COOKIE].to_str().unwrap();
    let cookie = cookie.split(';').next().unwrap();
    let own = "long enough";
    let person = json!({"name": "Administrator", "password": own});
    send(cookie, "/api/administrator", person).await;
    let codes = send(cookie, "/api/account/codes/start", json!({})).await;
    let codes = axum::body::to_bytes(codes.into_body(), 1 << 20).await;
    let codes: Value = serde_json::from_slice(&codes.unwrap()).unwrap();
    let secret = codes["secret"].as_str().unwrap();
    let code = crate::totp::now_code(secret).unwrap();
    let codes = json!({"password": own, "secret": secret, "code": code});
    send(cookie, "/api/account/codes", codes).await;
    cookie.to_owned()
}

fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn logout(State(web): S, headers: HeaderMap) -> Response {
    if let Some(s) = session_cookie(&headers) {
        if let Err(error) = web.app.store.sign_out(&s) {
            eprintln!("Could not sign out: {error:#}");
            return access::storage_unavailable().into_response();
        }
    }
    (
        [(
            header::SET_COOKIE,
            "ir_session=; Path=/; Max-Age=0".to_string(),
        )],
        Json(json!({"ok": true})),
    )
        .into_response()
}

async fn state(
    State(web): S,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> ApiResult {
    let app = &web.app;
    let org = org_of(&web, &headers)?;
    let s = app.store.read(|s| {
        let all: Vec<&Document> = s.documents.iter().filter(|d| d.org_id == org.id).collect();
        let live: Vec<&Document> = all.iter().copied().filter(|d| d.deleted_at.is_none()).collect();
        json!({
            "organization": org.name,
            "orgId": org.id,
            "organizations": s.organizations.iter().filter(|o| caller.sees(&o.id)).map(|o| json!({"id": o.id, "name": o.name})).collect::<Vec<_>>(),
            "theme": s.settings.theme,
            "appIcon": s.settings.app_icon,
            "counts": {
                "invoices": live.iter().filter(|d| d.status == DocStatus::Accepted).count(),
                "inbox": live.iter().filter(|d| d.status == DocStatus::Pending).count(),
                "deleted": all.len() - live.len(),
                "integrations": s.integrations.iter().filter(|i| i.org_id == org.id).count(),
                "plugins": s.plugins.of(&org.id).count(),
                "destinations": s.destinations.iter().filter(|d| d.org_id == org.id).count(),
            },
            "schedule": s.settings.schedule,
            "lastScheduledRun": s.last_scheduled_run,
        })
    });
    let mut s = s;
    let missing = app.store.read(|state| {
        let db = app.store.db.lock().unwrap_or_else(|e| e.into_inner());
        crate::plugin_store::missing::missing(state, &db, &org.id)
    });
    s["missingPlugins"] = json!(missing.map_err(|error| storage_failure(error.into()))?);
    let (erp, copies) = crate::financial::service::erps(&app.store, &org.id);
    s["erpConnection"] = json!(erp.is_some());
    s["erp"] = json!(erp);
    s["erpCopies"] = json!(copies);
    s["credentialStorage"] = match caller.role() {
        Role::Admin => app.store.credential_storage().map_err(storage_failure)?,
        // It names the credentials of all organizations.
        _ => Value::Null,
    };
    s["role"] = json!(caller.role());
    let rights = crate::people::RIGHTS.iter();
    s["rights"] = json!(rights
        .filter(|right| caller.has_right(right))
        .collect::<Vec<_>>());
    s["person"] = match &caller {
        Caller::Server | Caller::Setup => Value::Null,
        Caller::Person(person) | Caller::Unsecured(person) => {
            json!({"id": person.id, "name": person.name, "language": person.language, "guide": person.guide})
        }
    };
    s["running"] = json!(app.is_running());
    s["browserFound"] = json!(crate::cdp::find_chrome().is_some());
    s["pdfTools"] = json!(crate::pdf_text::Tools::from_env().complete());
    s["version"] = json!(env!("BILLCRAFT_VERSION"));
    s["newerRelease"] = json!(app.store.newer_release.get(&app.store));
    s["passwordProtected"] =
        json!(access::protected(&web).map_err(|_| access::storage_unavailable())?);
    s["vnc"] = json!(caller.role() == Role::Admin && app.vnc.get().is_some());
    s["docTypes"] = json!(DOC_TYPES);
    s["destinationKinds"] = json!(app.store.read(|state| crate::export::package::exporters(state, &org.id)
        .map(|p| json!({"type": crate::export::package::public_type(p.definition["id"].as_str().unwrap_or_default()), "name": p.name}))
        .collect::<Vec<_>>()));
    Ok(Json(s))
}

async fn download_backup(
    State(web): S,
    Query(contents): Query<crate::archive::Contents>,
) -> Result<Response, (StatusCode, Json<Value>)> {
    if !contents.settings && (!contents.documents || contents.credentials) {
        return Err(bad(
            "Choose documents or settings. Credentials require settings.",
        ));
    }
    let store = web.app.store.clone();
    let tmp = tokio::task::spawn_blocking(move || {
        crate::archive::backup_file(&store, &std::env::temp_dir(), contents)
    })
    .await
    .map_err(|error| storage_failure(error.into()))?
    .map_err(storage_failure)?;
    let len = tmp
        .as_file()
        .metadata()
        .map_err(|error| storage_failure(error.into()))?
        .len();
    // Reopen from offset zero and remove the temporary path once the stream closes.
    let file = tokio::fs::File::from_std(
        tmp.reopen()
            .map_err(|error| storage_failure(error.into()))?,
    );
    let stream = futures_util::stream::try_unfold((file, tmp), |(mut file, tmp)| async move {
        use tokio::io::AsyncReadExt;
        let mut chunk = vec![0; 64 * 1024];
        let count = file.read(&mut chunk).await?;
        chunk.truncate(count);
        Ok::<_, std::io::Error>((count > 0).then_some((chunk, (file, tmp))))
    });
    Ok((
        [
            (header::CONTENT_TYPE, "application/zip".into()),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"billcraft-backup.zip\"".into(),
            ),
            (header::CACHE_CONTROL, "no-store".into()),
            (header::CONTENT_LENGTH, len.to_string()),
        ],
        Body::from_stream(stream),
    )
        .into_response())
}

async fn restore_backup(State(web): S, req: Request) -> ApiResult {
    use futures_util::TryStreamExt;
    use tokio::io::AsyncWriteExt;

    // A browser cannot send this content type from another origin without a CORS preflight.
    if req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        != Some("application/zip")
    {
        return Err(err(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Choose a BillCraft ZIP backup",
        ));
    }
    let root = web.app.store.dir.join("restores");
    tokio::fs::create_dir_all(&root)
        .await
        .map_err(|error| storage_failure(error.into()))?;
    let tmp =
        tempfile::NamedTempFile::new_in(&root).map_err(|error| storage_failure(error.into()))?;
    let mut upload = tokio::fs::File::from_std(
        tmp.reopen()
            .map_err(|error| storage_failure(error.into()))?,
    );
    let mut body = req.into_body().into_data_stream();
    while let Some(chunk) = body.try_next().await.map_err(bad)? {
        upload
            .write_all(&chunk)
            .await
            .map_err(|error| storage_failure(error.into()))?;
    }
    upload
        .flush()
        .await
        .map_err(|error| storage_failure(error.into()))?;
    drop(upload);

    let target = root.join(new_id());
    let keys = web
        .app
        .store
        .read(|state| crate::secrets::Keys::Same(state.secrets.vault.clone()));
    let path = tokio::task::spawn_blocking(move || {
        crate::archive::restore_with(tmp.path(), &target, keys)?;
        Ok::<_, anyhow::Error>(target)
    })
    .await
    .map_err(|error| storage_failure(error.into()))?
    .map_err(bad)?;
    Ok(Json(json!({"dataDir": path})))
}

/// The mail server as the browser may see it.
fn smtp_view(state: &crate::model::State) -> Value {
    let mut smtp = serde_json::to_value(&state.settings.smtp).unwrap_or_default();
    let place = crate::secrets::smtp_place();
    if state.secrets.is_unreadable(&place) || !state.settings.smtp.password.is_empty() {
        smtp["password"] = json!(MASK);
    }
    smtp
}

/// The settings of the server as a program sees them: without passwords, tokens and folders.
fn settings_for_programs(state: &crate::model::State) -> Value {
    let settings = &state.settings;
    let mut mail = smtp_view(state);
    let saved = mail["password"] == MASK;
    if let Some(mail) = mail.as_object_mut() {
        mail.remove("password");
        mail.insert("password_saved".into(), saved.into());
    }
    let mut backup = json!(settings.backup);
    if let Some(backup) = backup.as_object_mut() {
        backup.remove("folder");
    }
    json!({
        "version": env!("BILLCRAFT_VERSION"),
        "check_for_updates": settings.check_for_updates,
        "programs_manage_settings": settings.programs_manage_settings,
        "mcp_enabled": settings.mcp_enabled,
        "schedule": settings.schedule,
        "smtp": mail,
        "backup": backup,
    })
}

async fn get_settings(
    State(web): S,
    caller: Option<Extension<Caller>>,
    credential: Option<Extension<Credential>>,
) -> Response {
    if credential.is_some() {
        let shown = web.app.store.read(settings_for_programs);
        return ([(header::CACHE_CONTROL, "no-store")], Json(shown)).into_response();
    }
    let Some(Extension(caller)) = caller else {
        return err(StatusCode::UNAUTHORIZED, "Sign in first").into_response();
    };
    if caller.role() != Role::Admin {
        // Only how the interface looks. The rest contains the MCP token, for example.
        let shown = web.app.store.read(|s| {
            let settings = &s.settings;
            json!({"theme": settings.theme, "app_icon": settings.app_icon, "show_vendor_filters": settings.show_vendor_filters, "programs_manage_settings": settings.programs_manage_settings})
        });
        return ([(header::CACHE_CONTROL, "no-store")], Json(shown)).into_response();
    }
    let mcp = web.app.mcp.lock().await;
    let (settings, smtp) = web.app.store.read(|s| (s.settings.clone(), smtp_view(s)));
    let mut s = serde_json::to_value(settings).unwrap_or_default();
    s["smtp"] = smtp;
    s["mcp"] = mcp.status();
    ([(header::CACHE_CONTROL, "no-store")], Json(s)).into_response()
}

/// Only these programs and pages change them.
const MANAGED_SETTINGS: [&str; 7] = [
    "backup",
    "plugin_sources",
    "remote_instance_url",
    "use_local_browser",
    "desktop_instances",
    "desktop_default_instance",
    "desktop_lock",
];

fn mail_changes(input: Option<Value>) -> Result<MailServer, (StatusCode, Json<Value>)> {
    let changes = input.map(serde_json::from_value).transpose().map_err(bad)?;
    Ok(changes.unwrap_or_default())
}

/// Changes only the settings in the request, so a page that was open for a while cannot undo what
/// was changed elsewhere.
async fn put_settings(State(web): S, Json(mut input): Json<Map<String, Value>>) -> ApiResult {
    // Prepare the token before saving enablement; serialize toggles and activation.
    let mut mcp = web.app.mcp.lock().await;
    let smtp = mail_changes(input.remove("smtp"))?;
    input.retain(|name, _| !MANAGED_SETTINGS.contains(&name.as_str()));
    let mcp_enabled = match input.get("mcp_enabled") {
        Some(value) => value
            .as_bool()
            .ok_or_else(|| bad("mcp_enabled must be true or false"))?,
        None => web.app.store.read(|s| s.settings.mcp_enabled),
    };
    let prepared = mcp.prepare(&web.app, mcp_enabled).map_err(bad)?;
    let saving = web.app.store.try_update(|s| {
        let place = crate::secrets::smtp_place();
        if smtp.apply(&mut s.settings.smtp, s.secrets.is_unreadable(&place))? {
            s.secrets.forget(&place);
        }
        let mut settings = serde_json::to_value(&s.settings)?;
        for (name, value) in input {
            match (&mut settings[&name], value) {
                (Value::Object(saved), Value::Object(changed)) => saved.extend(changed),
                (saved, value) => *saved = value,
            }
        }
        s.settings = serde_json::from_value(settings)?;
        Ok(())
    });
    saving.map_err(bad)?;
    let saved = web.app.store.read(|s| s.settings.mcp_enabled);
    if saved != mcp_enabled {
        return Err(err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not save MCP settings",
        ));
    }
    mcp.apply(saved, prepared);
    ok()
}

async fn forget_mcp_token(State(web): S) -> ApiResult {
    let mut mcp = web.app.mcp.lock().await;
    mcp.forget_token(&web.app).map_err(storage_failure)?;
    ok()
}

/// Signs in to the mail server with the entered settings, before they are saved.
async fn test_mail_server(State(web): S, Json(input): Json<Value>) -> ApiResult {
    let changes = mail_changes(Some(input))?;
    let (mut smtp, unreadable) = web.app.store.read(|s| {
        let unreadable = s.secrets.is_unreadable(&crate::secrets::smtp_place());
        (s.settings.smtp.clone(), unreadable)
    });
    changes.apply(&mut smtp, unreadable).map_err(bad)?;
    crate::export::host::test_mail_server(&smtp)
        .await
        .map_err(bad)?;
    ok()
}

// ---------- organizations ----------

/// An organization with the settings that the person may see.
fn organization_view(org: &Organization, caller: &Caller) -> Value {
    let mut shown = json!(org);
    if caller.role() == Role::Admin {
        return shown;
    }
    match caller.has_right("organizations:read") {
        // Without the text recognition and the export, which administrators set up.
        true => keep(
            &mut shown,
            &[
                "id",
                "name",
                "vat_number",
                "skip_before",
                "timezone",
                "overdue_after_days",
                "price_notice_percent",
                "created_at",
            ],
        ),
        false => keep(&mut shown, &["id", "name"]),
    }
    shown
}

/// Who reads or changes organizations. A key counts as an editor with only the rights of the key,
/// so it never sees or changes what its owner does as an administrator.
struct Organizer {
    caller: Caller,
    key: Option<Credential>,
}

impl<T: Send + Sync> axum::extract::FromRequestParts<T> for Organizer {
    type Rejection = (StatusCode, Json<Value>);

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _: &T,
    ) -> Result<Self, Self::Rejection> {
        let key = parts.extensions.get::<Credential>().cloned();
        let caller = match &key {
            Some(key) => parts.extensions.get::<keys::Owner>().map(|owner| {
                let mut person = owner.0.clone();
                if !key.all_organizations {
                    person.organizations = vec![key.org_id.clone()];
                }
                person.all_organizations = key.all_organizations
                    && (person.all_organizations || person.role == Role::Admin);
                person.role = Role::Editor;
                person.rights = key.scopes.clone();
                Caller::Person(person)
            }),
            None => parts.extensions.get::<Caller>().cloned(),
        };
        let caller = caller.ok_or_else(|| err(StatusCode::UNAUTHORIZED, "Sign in first"))?;
        Ok(Self { caller, key })
    }
}

async fn orgs(State(web): S, Organizer { caller, .. }: Organizer) -> Json<Value> {
    Json(web.app.store.read(|s| {
        json!(s
            .organizations
            .iter()
            .filter(|o| caller.sees(&o.id))
            .map(|o| {
                let mut v = organization_view(o, &caller);
                v["invoices"] = json!(s
                    .documents
                    .iter()
                    .filter(|d| d.org_id == o.id
                        && d.deleted_at.is_none()
                        && d.status == DocStatus::Accepted)
                    .count());
                let own = s.integrations.iter().filter(|i| i.org_id == o.id);
                v["integrations"] = json!(own.clone().count());
                // The Collect page tells administrators about sign-ins for other organizations.
                if caller.role() == Role::Admin {
                    let collectors = own.map(|i| json!({"id": i.id, "name": i.name, "needs_sign_in": i.last_run.status == "needs_sign_in"}));
                    v["collectors"] = json!(collectors.collect::<Vec<_>>());
                }
                v
            })
            .collect::<Vec<_>>())
    }))
}

fn apply_org(o: &mut Organization, v: &Value) -> Result<(), String> {
    if let Some(n) = v.get("name").and_then(|x| x.as_str()) {
        if n.trim().is_empty() {
            return Err("Enter organization name".into());
        }
        o.name = n.trim().into();
    }
    if let Some(x) = v.get("vat_number").and_then(|x| x.as_str()) {
        o.vat_number = x.trim().into();
    }
    if let Some(x) = v.get("skip_before").and_then(|x| x.as_str()) {
        if !x.is_empty() && chrono::NaiveDate::parse_from_str(x, "%Y-%m-%d").is_err() {
            return Err("Dates must look like 2025-01-31".into());
        }
        o.skip_before = x.into();
    }
    if let Some(zone) = v.get("timezone").and_then(Value::as_str) {
        let zone = zone.trim();
        if !zone.is_empty() && zone.parse::<chrono_tz::Tz>().is_err() {
            return Err("Enter a time zone such as Europe/Vienna".into());
        }
        o.timezone = zone.into();
    }
    if let Some(days) = v.get("overdue_after_days") {
        o.overdue_after_days = days
            .as_u64()
            .and_then(|days| u16::try_from(days).ok())
            .filter(|days| *days <= 365)
            .ok_or("Enter a number of days from 0 to 365")?;
    }
    if let Some(percent) = v.get("price_notice_percent") {
        o.price_notice_percent = percent
            .as_u64()
            .and_then(|percent| u16::try_from(percent).ok())
            .filter(|percent| *percent == 0 || (5..=1000).contains(percent))
            .ok_or("Enter 0 or a number from 5 to 1000 percent")?;
    }
    if let Some(p) = v.get("export_pattern") {
        o.export_pattern = serde_json::from_value(p.clone()).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The names of exported files belong to the export, which only administrators set up.
fn check_org_change(sender: &Organizer, change: &Value) -> Result<(), (StatusCode, Json<Value>)> {
    if change.get("export_pattern").is_some() && sender.caller.role() != Role::Admin {
        if sender.key.is_some() {
            return Err(people_only("the names of exported files"));
        }
        return Err(err(
            StatusCode::FORBIDDEN,
            "Only an administrator can change the names of exported files",
        ));
    }
    Ok(())
}

async fn org_create(State(web): S, sender: Organizer, Json(v): Json<Value>) -> ApiResult {
    check_org_change(&sender, &v)?;
    let Organizer { caller, key } = sender;
    if key.is_some_and(|key| !key.all_organizations) {
        return Err(err(
            StatusCode::FORBIDDEN,
            "This key works in one organization. To add others, its owner has to change it to all organizations",
        ));
    }
    let mut o = Organization {
        payment_ocr: Default::default(),
        ocr_page_usage: Default::default(),
        id: new_id(),
        name: String::new(),
        vat_number: String::new(),
        skip_before: String::new(),
        timezone: String::new(),
        overdue_after_days: 0,
        price_notice_percent: crate::price_notice::PERCENT,
        export_pattern: ExportPattern::default(),
        payment_accounts: Vec::new(),
        created_at: Utc::now(),
    };
    if v.get("name")
        .and_then(|x| x.as_str())
        .map(|n| n.trim().is_empty())
        .unwrap_or(true)
    {
        return Err(bad("Enter organization name"));
    }
    apply_org(&mut o, &v).map_err(bad)?;
    web.app
        .store
        .read(|s| validate_org_pattern(s, &o.id, &o.export_pattern))
        .map_err(bad)?;
    let out = organization_view(&o, &caller);
    if let Caller::Person(person) = &caller {
        // Administrators see every organization anyway.
        if person.role != Role::Admin && !person.all_organizations {
            let store = &web.app.store;
            store
                .show_organization(&person.id, &o.id)
                .map_err(people::refused)?;
        }
    }
    web.app.store.update(|s| s.organizations.push(o));
    Ok(Json(out))
}

fn validate_org_pattern(
    s: &crate::model::State,
    org: &str,
    p: &ExportPattern,
) -> Result<(), String> {
    let groups: Vec<_> = s
        .tag_groups
        .iter()
        .filter(|g| g.org_id == org)
        .map(|g| g.id.as_str())
        .collect();
    crate::template::validate_group_ids(p, &groups)
        .and_then(|()| crate::template::reject_booking_vars(p))
        .map_err(|e| e.to_string())
}

async fn org_patch(
    State(web): S,
    sender: Organizer,
    Path(id): Path<String>,
    Json(v): Json<Value>,
) -> ApiResult {
    if !sender.caller.sees(&id) {
        return Err(bad("Not found"));
    }
    check_org_change(&sender, &v)?;
    let caller = sender.caller;
    let saved = web
        .app
        .store
        .update(|s| {
            let index = s
                .organizations
                .iter()
                .position(|o| o.id == id)
                .ok_or("Not found")?;
            let mut org = s.organizations[index].clone();
            apply_org(&mut org, &v)?;
            // Only a changed pattern is checked, so unrelated edits never fail on an old one.
            if org.export_pattern != s.organizations[index].export_pattern {
                validate_org_pattern(s, &id, &org.export_pattern)?;
            }
            s.organizations[index] = org.clone();
            Ok::<_, String>(organization_view(&org, &caller))
        })
        .map_err(bad)?;
    // Auto Accept can wait because of the price.
    web.app.store.rules_wanted.notify_one();
    Ok(Json(saved))
}

/// Remove an organization with everything in it (not the last one).
async fn org_delete(State(web): S, Path(id): Path<String>) -> ApiResult {
    if web.app.is_running() {
        return Err(bad("Wait until collecting has finished"));
    }
    let (files, profiles) = web
        .app
        .store
        .update_documents(|s| {
            if s.organizations.len() <= 1 || !s.organizations.iter().any(|o| o.id == id) {
                return Err("The last organization can't be removed".to_string());
            }
            let files: Vec<String> = s
                .documents
                .iter()
                .filter(|d| d.org_id == id)
                .map(|d| d.pdf_file.clone())
                .collect();
            let profiles: Vec<String> = s
                .integrations
                .iter()
                .filter(|i| i.org_id == id)
                .map(|i| i.id.clone())
                .collect();
            s.organizations.retain(|o| o.id != id);
            s.documents.retain(|d| d.org_id != id);
            s.vendors.retain(|v| v.org_id != id);
            s.integrations.retain(|i| i.org_id != id);
            s.missed_mails.retain(|mail| mail.org_id != id);
            s.payment_files.retain(|file| file.org_id != id);
            s.mail_reminders.retain(|mail| mail.org_id != id);
            s.plugins.remove_organization(&id);
            s.destinations.retain(|d| d.org_id != id);
            s.tags.retain(|t| t.org_id != id);
            s.tag_groups.retain(|g| g.org_id != id);
            s.tagging_rules.retain(|r| r.org_id != id);
            s.saved_shares.retain(|r| r.org_id != id);
            s.notifications.remove(&id);
            Ok((files, profiles))
        })
        .map_err(storage_failure)?
        .map_err(bad)?;
    web.app.store.supplier_results.forget_organization(&id);
    for f in files {
        web.app.store.remove_files(&f);
    }
    for p in profiles {
        let _ = web.app.store.remove_profile(&p).await;
    }
    ok()
}

// ---------- documents ----------

async fn documents(
    State(web): S,
    headers: HeaderMap,
    credential: Option<Extension<Credential>>,
) -> ApiResult {
    let org = org_of(&web, &headers)?;
    let today = org.date(Utc::now());
    Ok(Json(web.app.store.read(|s| {
        let catalog = crate::tags::Catalog::of(s);
        // Programs that only read get the values. Whoever accepts also sees what BillCraft noticed.
        let prices = match &credential {
            Some(credential) if !credential.has("edit") => Default::default(),
            _ => crate::price_notice::notices(s, &org, |doc| {
                doc.status == DocStatus::Pending || crate::price_notice::recent(doc, today)
            }),
        };
        json!(s
            .documents
            .iter()
            .filter(|d| d.org_id == org.id)
            .map(|d| {
                let mut v = if credential.is_some() {
                    safe_document(d)
                } else {
                    json!(d)
                };
                if let Some(object) = v.as_object_mut() {
                    object.remove("payment_review");
                    object.remove("invoice_details");
                    if let Some(metadata) =
                        object.get_mut("metadata").and_then(Value::as_object_mut)
                    {
                        metadata.remove(crate::payment::invoice::FIELD_SOURCES);
                    }
                }
                catalog.annotate(&mut v);
                v["shares"] = json!(crate::shares::describe(catalog, d));
                v["missing"] = json!(crate::required::missing(d));
                if let Some(price) = prices.get(&d.id) {
                    v["price_notice"] = json!(price);
                }
                v
            })
            .collect::<Vec<_>>())
    })))
}

async fn invoice_page(
    State(web): S,
    headers: HeaderMap,
    Query(query): Query<crate::database::InvoiceQuery>,
    credential: Option<Extension<Credential>>,
) -> ApiResult {
    invoice_list(web, headers, query, credential).await
}

/// The same as `GET /api/invoices`, for filters too long for a URL such as many invoice ids.
async fn invoice_query(
    State(web): S,
    headers: HeaderMap,
    credential: Option<Extension<Credential>>,
    Json(query): Json<crate::database::InvoiceQuery>,
) -> ApiResult {
    invoice_list(web, headers, query, credential).await
}

/// One page of the organization's invoices. Tag filters are resolved on the in-memory state,
/// where rules and manual overrides combine into the effective tags, and then narrow the
/// database query so search, sorting and paging stay the same.
async fn invoice_list(
    web: Arc<Web>,
    headers: HeaderMap,
    mut query: crate::database::InvoiceQuery,
    credential: Option<Extension<Credential>>,
) -> ApiResult {
    let org = org_of(&web, &headers)?;
    let organization = org.clone();
    let store = web.app.store.clone();
    // Both steps walk many invoices, so they run off the async workers. The state lock is
    // released before the database lock is taken.
    let mut page = tokio::task::spawn_blocking(move || {
        let filter = query.tag_filter();
        query.restrict = store.read(|s| filter.matching(s, &org.id)).map_err(bad)?;
        store.invoices(&org.id, &query).map_err(storage_failure)
    })
    .await
    .map_err(|error| storage_failure(error.into()))??;
    if let Some(docs) = page.get_mut("docs").and_then(Value::as_array_mut) {
        if credential.is_some() {
            for doc in docs.iter_mut() {
                let typed: Document = serde_json::from_value(doc.take())
                    .map_err(|error| storage_failure(error.into()))?;
                *doc = safe_document(&typed);
            }
        }
        web.app.store.read(|s| {
            let catalog = crate::tags::Catalog::of(s);
            let prices = match credential {
                Some(_) => Default::default(),
                None => {
                    let ids: std::collections::HashSet<_> =
                        docs.iter().filter_map(|d| d["id"].as_str()).collect();
                    let today = organization.date(Utc::now());
                    crate::price_notice::notices(s, &organization, |doc| {
                        ids.contains(doc.id.as_str()) && crate::price_notice::recent(doc, today)
                    })
                }
            };
            docs.iter_mut().for_each(|d| {
                // The database has the same document, with the amounts.
                let id = d["id"].as_str().unwrap_or_default();
                let divided = ["shares", "automatic_shares"]
                    .iter()
                    .any(|layer| !d["tags"][layer].is_null());
                let typed = divided
                    .then(|| s.documents.iter().find(|doc| doc.id == id))
                    .flatten();
                let shares = typed.and_then(|doc| crate::shares::describe(catalog, doc));
                if let Some(object) = d.as_object_mut() {
                    object.remove("payment_review");
                    object.remove("invoice_details");
                    if let Some(metadata) =
                        object.get_mut("metadata").and_then(Value::as_object_mut)
                    {
                        metadata.remove(crate::payment::invoice::FIELD_SOURCES);
                    }
                }
                catalog.annotate(d);
                d["shares"] = json!(shares);
                if let Some(price) = d["id"].as_str().and_then(|id| prices.get(id)) {
                    d["price_notice"] = json!(price);
                }
            });
        });
    }
    Ok(Json(page))
}

/// Automation receives invoice data and its tags, never exporter responses or arbitrary
/// provider fields. Callers add `effective_tags` / `missing_groups` with `Catalog::annotate`.
fn safe_document(doc: &Document) -> Value {
    let period = doc.invoice_details.service_period().ok().flatten();
    let dates = |(from, through)| json!({"from": from, "through": through});
    let period = period.map(dates);
    let items: Vec<_> = doc
        .invoice_details
        .item_periods()
        .into_iter()
        .map(dates)
        .collect();
    json!({"id": doc.id, "org_id": doc.org_id, "type": doc.doc_type, "date": doc.date,
        "vendor": doc.vendor, "vendor_id": doc.vendor_id, "invoice_id": doc.invoice_id,
        "amount": doc.amount, "currency": doc.currency, "note": doc.note,
        "service_period": period, "item_service_periods": items, "integration_id": doc.integration_id, "status": doc.status, "created_at": doc.created_at,
        "deleted_at": doc.deleted_at, "exported_at": doc.exported_at, "run_id": doc.run_id,
        "not_invoice": doc.email.as_ref().and_then(|email| email.check.as_ref()).is_some_and(|check| check.verdict == crate::mail_check::Verdict::NotInvoice),
        "type_question": crate::type_check::open(doc) == Some(crate::type_check::Open::Question),
        "same_invoice": crate::same_invoice::others(doc).unwrap_or_default(),
        "tags": doc.tags, "test": doc.provider == crate::test_invoices::KIND && crate::test_invoices::expected(doc).is_some()})
}

/// Whether a document shows another IBAN than those saved for its vendor.
fn compare_iban(web: &Web, doc: &Document) -> crate::iban_check::Comparison {
    let profile = web.app.store.read(|s| {
        let mut vendors = s.vendors.iter();
        let vendor = vendors.find(|vendor| doc.vendor_id.as_ref() == Some(&vendor.id));
        vendor.map(|vendor| vendor.profile.clone())
    });
    let Some(profile) = profile.filter(|profile| profile.ibans().next().is_some()) else {
        return crate::iban_check::Comparison::Fine;
    };
    let found = crate::iban_check::of_document(&web.app.store, doc);
    crate::iban_check::compare(&profile, found.as_deref())
}

/// One document as automation sees it, with its questions. Whoever may accept it also gets the
/// warnings that a person sees in the Inbox.
async fn doc_get(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    credential: Option<Extension<Credential>>,
) -> ApiResult {
    let doc = payment::document(&web, &headers, &id)?;
    let org = org_for_write(&web, &headers)?;
    let mut value = safe_document(&doc);
    let price = web.app.store.read(|s| {
        let catalog = crate::tags::Catalog::of(s);
        catalog.annotate(&mut value);
        value["shares"] = json!(crate::shares::describe(catalog, &doc));
        crate::price_notice::notices(s, &org, |other| other.id == doc.id).remove(&doc.id)
    });
    value["source"] = json!(doc.provider);
    value["missing"] = json!(crate::required::missing(&doc));
    if credential.is_none_or(|credential| credential.has("edit")) {
        value["price_notice"] = json!(price);
        value["other_iban"] =
            json!(compare_iban(&web, &doc) == crate::iban_check::Comparison::Differs);
    }
    Ok(Json(value))
}

/// A changed IBAN is a common fraud, so a program cannot accept such an invoice.
fn check_automatic_accept(web: &Web, docs: &[Document]) -> Result<(), (StatusCode, Json<Value>)> {
    use crate::iban_check::Comparison;
    for doc in docs {
        match compare_iban(web, doc) {
            Comparison::Fine => {}
            Comparison::Differs => {
                return Err(err(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("{} shows another IBAN than those saved for its vendor. Only a person can do this, in the web interface", doc.id),
                ))
            }
            Comparison::Unknown => {
                return Err(err(
                    StatusCode::CONFLICT,
                    format!("The text of {} is not read yet, so its IBAN is not checked. Try again later", doc.id),
                ))
            }
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct Ids {
    ids: Vec<String>,
}

async fn docs_delete(State(web): S, headers: HeaderMap, Json(b): Json<Ids>) -> ApiResult {
    org_of_documents(&web, &headers, &b.ids)?;
    web.app
        .store
        .update_documents(|s| {
            for d in s.documents.iter_mut().filter(|d| b.ids.contains(&d.id)) {
                d.deleted_at = Some(Utc::now());
            }
        })
        .map_err(storage_failure)?;
    ok()
}

async fn docs_restore(State(web): S, headers: HeaderMap, Json(b): Json<Ids>) -> ApiResult {
    org_of_documents(&web, &headers, &b.ids)?;
    web.app
        .store
        .update_documents(|s| {
            for d in s.documents.iter_mut().filter(|d| b.ids.contains(&d.id)) {
                d.deleted_at = None;
            }
        })
        .map_err(storage_failure)?;
    // The text may have been read in the trash.
    web.app.store.rules_wanted.notify_one();
    web.app.store.payment_wanted.notify_one();
    ok()
}

async fn docs_purge(State(web): S, headers: HeaderMap, Json(b): Json<Ids>) -> ApiResult {
    org_of_documents(&web, &headers, &b.ids)?;
    let files: Vec<String> = web
        .app
        .store
        .update_documents(|s| {
            let files = s
                .documents
                .iter()
                .filter(|d| b.ids.contains(&d.id))
                .map(|d| d.pdf_file.clone())
                .collect();
            s.documents.retain(|d| !b.ids.contains(&d.id));
            files
        })
        .map_err(storage_failure)?;
    for f in files {
        web.app.store.remove_files(&f);
    }
    ok()
}

#[derive(Deserialize)]
struct StatusBody {
    ids: Vec<String>,
    status: DocStatus,
    /// Accepts invoices although values are missing.
    #[serde(default)]
    incomplete: bool,
}

/// Nothing is accepted before every required value is set. What is accepted already stays so.
fn check_required(web: &Web, ids: &[String]) -> Result<(), (StatusCode, Json<Value>)> {
    let found = web.app.store.read(|s| {
        let mut docs = s.documents.iter().filter(|doc| ids.contains(&doc.id));
        docs.find_map(|doc| {
            let missing = crate::required::missing(doc);
            let open = doc.status != DocStatus::Accepted && !missing.is_empty();
            open.then(|| (doc.id.clone(), missing.join(", ")))
        })
    });
    match found {
        None => Ok(()),
        Some((id, missing)) => Err(err(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("{id} cannot be accepted yet. Missing: {missing}"),
        )),
    }
}

/// Accept or ignore Inbox documents.
async fn docs_status(
    State(web): S,
    headers: HeaderMap,
    credential: Option<Extension<Credential>>,
    Json(b): Json<StatusBody>,
) -> ApiResult {
    org_of_documents(&web, &headers, &b.ids)?;
    let reminder = b.status == DocStatus::Accepted
        && web.app.store.read(|s| {
            let mut docs = s.documents.iter().filter(|doc| b.ids.contains(&doc.id));
            docs.any(crate::payment_reminder::refuses_accept)
        });
    if reminder {
        return Err(err(
            StatusCode::UNPROCESSABLE_ENTITY,
            "This is a payment reminder. If it is an invoice, choose “It is an invoice” first",
        ));
    }
    if b.status == DocStatus::Accepted && !b.incomplete {
        check_required(&web, &b.ids)?;
    }
    if credential.is_some() && b.status == DocStatus::Accepted {
        let docs: Vec<Document> = web.app.store.read(|s| {
            let docs = s.documents.iter().filter(|doc| b.ids.contains(&doc.id));
            docs.cloned().collect()
        });
        check_automatic_accept(&web, &docs)?;
    }
    let pending: Vec<String> = web.app.store.read(|s| {
        let docs = s.documents.iter().filter(|d| {
            credential.is_none()
                && b.status == DocStatus::Accepted
                && d.status == DocStatus::Pending
                && b.ids.contains(&d.id)
        });
        docs.map(|d| d.id.clone()).collect()
    });
    web.app
        .store
        .update_documents(|s| {
            for d in s.documents.iter_mut().filter(|d| b.ids.contains(&d.id)) {
                // A person compares the documents first, and nothing hides the question.
                if b.status == DocStatus::Accepted && crate::same_invoice::open(d) {
                    continue;
                }
                let by_person = credential.is_none()
                    || (d.status == DocStatus::Accepted && d.accepted_by_person);
                d.status = b.status.clone();
                d.accepted_by_person = by_person && b.status == DocStatus::Accepted;
                d.auto_accepted = false;
                crate::mail_check::stop_auto_accept(d);
                crate::same_invoice::stop_accept(d);
            }
        })
        .map_err(storage_failure)?;
    // Accepting a document can also lead to the question.
    let asked: Vec<String> = web.app.store.read(|s| {
        let docs = s.documents.iter().filter(|d| {
            b.status == DocStatus::Accepted
                && b.ids.contains(&d.id)
                && d.status == DocStatus::Pending
        });
        docs.map(|d| d.id.clone()).collect()
    });
    if !pending.is_empty() {
        layouts::remember(&web, pending).await;
    }
    if b.status == DocStatus::Accepted {
        for id in b.ids.into_iter().filter(|id| !asked.contains(id)) {
            web.app.auto_export(id);
        }
    }
    // An invoice that returns to the Inbox may still need its check.
    web.app.store.rules_wanted.notify_one();
    Ok(Json(json!({"ok": true, "asked": asked})))
}

/// A person moves an email attachment to the invoices of the Inbox.
async fn doc_is_invoice(State(web): S, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    use crate::mail_check::remembered::{remember, Traits};
    let org = org_for_write(&web, &headers)?;
    let open = |d: &Document| d.id == id && d.org_id == org.id && d.deleted_at.is_none();
    let store = &web.app.store;
    let doc = store.read(|s| s.documents.iter().find(|d| open(d)).cloned());
    // Without its text, the file name is still something to recognize the next one by.
    let kind = doc.as_ref().and_then(|doc| {
        use crate::pdf_text::PdfText;
        let text = match store.pdf_text(doc) {
            Ok(PdfText::Read(text)) => Some(text),
            Ok(PdfText::Pending) | Err(_) => None,
        };
        let subject = &doc.email.as_ref()?.subject;
        Some(Traits::read(text.as_ref(), doc.file_name(), subject))
    });
    let remembered = store
        .update_documents(|s| {
            let doc = s.documents.iter_mut().find(|d| open(d))?;
            if !crate::mail_check::confirm_invoice(doc) {
                return None;
            }
            let mut vendors = s.vendors.iter_mut();
            let vendor = vendors.find(|vendor| doc.vendor_id.as_ref() == Some(&vendor.id));
            Some(vendor.zip(kind).is_some_and(|(vendor, kind)| {
                remember(&mut vendor.mail_decisions, kind, doc.file_name())
            }))
        })
        .map_err(storage_failure)?
        .ok_or_else(|| {
            err(
                StatusCode::NOT_FOUND,
                "No email attachment in the Inbox with this ID",
            )
        })?;
    Ok(Json(json!({"ok": true, "remembered": remembered})))
}

#[derive(Deserialize)]
struct TypeBody {
    #[serde(rename = "type")]
    doc_type: String,
}

/// A person answers whether the document is an invoice or a credit note.
async fn doc_type(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<TypeBody>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    if !DOC_TYPES.contains(&body.doc_type.as_str()) {
        return Err(bad("Unknown document type"));
    }
    let waited = web
        .app
        .store
        .update_documents(|s| {
            let mut docs = s.documents.iter_mut();
            let doc = docs.find(|d| d.id == id && d.org_id == org.id && d.deleted_at.is_none())?;
            let dests = &s.destinations;
            Some(crate::type_check::answer(doc, &body.doc_type, dests))
        })
        .map_err(storage_failure)?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "Not found"))?;
    continue_export(&web.app, id, waited);
    ok()
}

/// Sends a document on after a person chose its type.
fn continue_export(app: &App, id: String, waited: bool) {
    if waited {
        app.auto_export(id);
    } else {
        requeue_document(app, &id);
    }
}

/// Check the accepted documents from before the check for credit notes.
async fn docs_check_types(State(web): S, headers: HeaderMap) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let store = web.app.store.clone();
    let done = tokio::task::spawn_blocking(move || crate::type_check::check_older(&store, &org.id))
        .await
        .map_err(|error| storage_failure(error.into()))?
        .map_err(storage_failure)?;
    Ok(Json(json!(done)))
}

#[derive(Clone, Default, Deserialize)]
struct ExportBody {
    ids: Vec<String>,
    #[serde(default)]
    destination_id: Option<String>,
    #[serde(default)]
    for_zip: bool,
    /// Leave out partial deliveries instead of asking to confirm them.
    #[serde(default)]
    skip_partial: bool,
    /// Acknowledges exactly the current validation result, never bypasses blockers.
    #[serde(default)]
    confirmation: Option<String>,
}

struct ExportSelection {
    report: Value,
    docs: Vec<Document>,
    contexts: std::collections::HashMap<String, crate::classification::ExportContext>,
    partial: Vec<crate::runner::PartialDelivery>,
}

fn export_selection(
    web: &Web,
    org: &str,
    b: &ExportBody,
) -> Result<ExportSelection, (StatusCode, Json<Value>)> {
    use sha2::{Digest, Sha256};
    web.app.store.read(|s| {
        let ids: HashSet<_> = b.ids.iter().collect();
        if ids.iter().any(|id| !s.documents.iter().any(|d| &d.id == *id && d.org_id == org)) {
            return Err(err(StatusCode::NOT_FOUND, "Unknown invoice"));
        }
        let dests: Vec<_> = s.destinations.iter().filter(|d| d.org_id == org && d.enabled
            // A monthly package has its own export.
            && d.booking.is_none()
            && b.destination_id.as_ref().is_none_or(|id| &d.id == id)).collect();
        if !b.for_zip && dests.is_empty() {
            return Err(bad("Add and turn on an export destination first"));
        }
        let mut blocked = vec![];
        let mut warnings = vec![];
        // Deliveries that may duplicate a record, and invoices that can be sent without them.
        let mut partial = vec![];
        let mut partial_report = vec![];
        let mut without_partial = vec![];
        let mut docs = vec![];
        let mut contexts = std::collections::HashMap::new();
        for d in s.documents.iter().filter(|d| ids.contains(&d.id)) {
            if !b.for_zip && d.deleted_at.is_none() && crate::test_invoices::held(d) {
                blocked.push(json!({
                    "id": d.id, "vendor": d.vendor, "invoice_id": d.invoice_id, "date": d.date,
                    "groups": [], "group_ids": [], "reason": crate::test_invoices::HELD,
                }));
                continue;
            }
            let targets: Vec<_> = dests.iter().filter(|dest| !b.for_zip && crate::export::applies(d, dest, true)).collect();
            let repeats: Vec<_> = targets.iter()
                .filter_map(|dest| d.exports.get(&dest.id).filter(|e| e.is_partial()).map(|e| (dest, e))).collect();
            let sendable = targets.len() > repeats.len();
            let eligible = if b.for_zip { d.status == DocStatus::Accepted && d.deleted_at.is_none() }
                else { sendable || (!b.skip_partial && !repeats.is_empty()) };
            if !eligible { continue; }
            let ctx = crate::classification::ExportContext::of(s, d);
            let c = &ctx.classification;
            let entry = |groups: Vec<&crate::classification::MissingGroup>| json!({
                "id": d.id, "vendor": d.vendor, "invoice_id": d.invoice_id, "date": d.date,
                "groups": groups.iter().map(|g| &g.name).collect::<Vec<_>>(),
                "group_ids": groups.iter().map(|g| &g.id).collect::<Vec<_>>(),
            });
            let errors: Vec<_> = c.missing_groups.iter().filter(|g| g.requirement == Requirement::Error).collect();
            let warns: Vec<_> = c.missing_groups.iter().filter(|g| g.requirement == Requirement::Warning).collect();
            if !warns.is_empty() { warnings.push(entry(warns)); }
            let open = crate::type_check::open(d).map(crate::type_check::Open::reason);
            let open = open.or(crate::same_invoice::hold(d));
            if !errors.is_empty() || open.is_some() {
                let mut entry = entry(errors);
                entry["reason"] = json!(open);
                blocked.push(entry);
            }
            else {
                docs.push(d.clone());
                if sendable { without_partial.push(&d.id); }
                for (dest, e) in &repeats {
                    // The job also needs to know which ones to leave out.
                    partial.push(crate::runner::PartialDelivery::of(d, &dest.id, e));
                    if b.skip_partial { continue; }
                    partial_report.push(json!({
                        "id": d.id, "vendor": d.vendor, "invoice_id": d.invoice_id, "date": d.date,
                        "destination_id": dest.id, "references": e.existing.as_deref().unwrap_or_default(), "error": e.error,
                        "timestamp": e.timestamp,
                    }));
                }
            }
            contexts.insert(d.id.clone(), ctx);
        }
        let eligible_ids: Vec<_> = docs.iter().map(|d| &d.id).collect();
        let mut report = json!({"ok":true, "blocked":blocked, "warnings":warnings, "eligible_ids":eligible_ids, "queued":false,
            "partial":partial_report, "eligible_without_partial":without_partial});
        // Stable across hash-map ordering; include classification and destination changes.
        // The token only acknowledges this exact report: it is an unkeyed hash of data the
        // client already has, not an authorization. Blocked invoices are never in `docs`.
        let snapshots: BTreeMap<_,_> = contexts.iter().map(|(id,c)| (id, json!({"classification":c.classification,"pattern":c.org.export_pattern}))).collect();
        let token = crate::store::hex(&Sha256::digest(serde_json::to_vec(&json!({"report":report,"snapshots":snapshots,"destinations":dests,"zip":b.for_zip})).unwrap()));
        report["validation_required"] = json!((!blocked.is_empty() || !warnings.is_empty() || (!b.skip_partial && !partial.is_empty())) && b.confirmation.as_deref() != Some(token.as_str()));
        report["validation_token"] = json!(token);
        // Nothing can be sent there now, which the saved export status does not always show.
        let unavailable: Vec<_> = dests.iter()
            .filter(|dest| !b.for_zip && docs.iter().any(|d| crate::export::applies(d, dest, true)
                && !(b.skip_partial && d.exports.get(&dest.id).is_some_and(|e| e.is_partial()))))
            .filter_map(|dest| Some(json!({"id": dest.id, "name": dest.name,
                "error": crate::plugin_store::missing::exporter_missing(s, dest)?})))
            .collect();
        report["unavailable_destinations"] = json!(unavailable);
        Ok(ExportSelection { report, docs, contexts, partial })
    })
}

async fn docs_export_validation(
    State(web): S,
    headers: HeaderMap,
    credential: Option<Extension<Credential>>,
    Json(b): Json<ExportBody>,
) -> ApiResult {
    if credential.is_some() && !b.for_zip {
        return Err(err(
            StatusCode::FORBIDDEN,
            "Only ZIP validation is available to read credentials",
        ));
    }
    let org = org_of(&web, &headers)?;
    Ok(Json(export_selection(&web, &org.id, &b)?.report))
}

async fn docs_export(
    State(web): S,
    headers: HeaderMap,
    Json(mut b): Json<ExportBody>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    b.for_zip = false;
    let mut selection = export_selection(&web, &org.id, &b)?;
    if selection.report["validation_required"] != true && !selection.docs.is_empty() {
        web.app.manual_export(
            selection.docs.iter().map(|d| d.id.clone()).collect(),
            b.destination_id,
            std::mem::take(&mut selection.partial),
            !b.skip_partial,
        );
        selection.report["queued"] = json!(true);
    }
    Ok(Json(selection.report))
}

#[derive(Deserialize)]
struct ZipQuery {
    ids: String,
    confirmation: Option<String>,
}

async fn docs_zip(State(web): S, headers: HeaderMap, Query(q): Query<ZipQuery>) -> Response {
    let org = match org_of(&web, &headers) {
        Ok(o) => o,
        Err(e) => return e.into_response(),
    };
    invoice_zip(
        &web,
        &org.id,
        ExportBody {
            ids: q.ids.split(',').map(String::from).collect(),
            confirmation: q.confirmation,
            for_zip: true,
            ..Default::default()
        },
    )
}

async fn docs_zip_post(
    State(web): S,
    headers: HeaderMap,
    Json(mut body): Json<ExportBody>,
) -> Response {
    let org = match org_of(&web, &headers) {
        Ok(o) => o,
        Err(e) => return e.into_response(),
    };
    body.for_zip = true;
    invoice_zip(&web, &org.id, body)
}

fn invoice_zip(web: &Web, org: &str, b: ExportBody) -> Response {
    let selection = match export_selection(web, org, &b) {
        Ok(s) => s,
        Err(e) => return e.into_response(),
    };
    if selection.report["validation_required"] == true || selection.docs.is_empty() {
        return (StatusCode::CONFLICT, Json(selection.report)).into_response();
    }
    // Unreadable PDFs are left out and listed in a header, as before validation existed.
    let mut skipped: Vec<String> = vec![];
    let result = (|| -> anyhow::Result<Vec<u8>> {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default();
            let mut used = HashSet::new();
            for d in &selection.docs {
                let Ok(pdf) = web.app.store.read_pdf(d) else {
                    skipped.push(d.id.clone());
                    continue;
                };
                let ctx = &selection.contexts[&d.id];
                let name =
                    crate::template::export_path(d, &ctx.org.export_pattern, &ctx.classification)?;
                zip.start_file(crate::export::unique_name(&mut used, name, &d.id), opts)?;
                zip.write_all(&pdf)?;
            }
            zip.finish()?;
        }
        Ok(buf.into_inner())
    })();
    if skipped.len() == selection.docs.len() {
        return bad("None of the selected invoice PDFs could be read").into_response();
    }
    match result {
        Ok(bytes) => (
            [
                (header::CONTENT_TYPE, "application/zip".to_string()),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"invoices.zip\"".to_string(),
                ),
                (
                    header::HeaderName::from_static("x-billcraft-skipped"),
                    skipped.join(","),
                ),
            ],
            bytes,
        )
            .into_response(),
        Err(e) => bad(e).into_response(),
    }
}

/// Whether the PDF tools are installed and how many invoices have each text status. Kept out
/// of the polled `/api/state`: counting reads every invoice of the organization.
async fn pdf_text_summary(State(web): S, headers: HeaderMap) -> ApiResult {
    let org = org_of(&web, &headers)?;
    let counts = web
        .app
        .store
        .text_counts(&org.id)
        .map_err(storage_failure)?;
    Ok(Json(json!({
        "tools": crate::pdf_text::Tools::from_env().complete(),
        "counts": counts,
    })))
}

/// Links to a PDF name no organization, so the invoice decides.
fn may_open(
    caller: &Option<Extension<Caller>>,
    credential: &Option<Extension<Credential>>,
    doc: &Document,
) -> bool {
    match (caller, credential) {
        (Some(caller), _) => caller.sees(&doc.org_id),
        (None, Some(credential)) => doc.org_id == credential.org_id,
        // BC_UPLOAD_TOKEN reads nothing.
        (None, None) => false,
    }
}

/// The text read from an invoice's PDF for tagging rules, or `{"status": "pending"}`.
async fn doc_text(
    State(web): S,
    caller: Option<Extension<Caller>>,
    credential: Option<Extension<Credential>>,
    Path(id): Path<String>,
) -> ApiResult {
    let doc = web
        .app
        .store
        .read(|s| {
            s.documents
                .iter()
                .find(|d| d.id == id && may_open(&caller, &credential, d))
                .cloned()
        })
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "Unknown invoice"))?;
    match web.app.store.pdf_text(&doc).map_err(storage_failure)? {
        crate::pdf_text::PdfText::Pending => Ok(Json(json!({"status": "pending"}))),
        crate::pdf_text::PdfText::Read(read) => Ok(Json(json!(read))),
    }
}

async fn doc_pdf(
    State(web): S,
    caller: Option<Extension<Caller>>,
    credential: Option<Extension<Credential>>,
    Path(id): Path<String>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Response {
    let Some(doc) = web.app.store.read(|s| {
        s.documents
            .iter()
            .find(|d| d.id == id && may_open(&caller, &credential, d))
            .cloned()
    }) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match web.app.store.read_pdf(&doc) {
        Ok(bytes) => {
            let name = crate::export::file_name(
                &doc,
                &web.app
                    .store
                    .read(|s| crate::classification::ExportContext::of(s, &doc)),
            )
            .replace('"', "");
            let disp = if q.contains_key("download") {
                "attachment"
            } else {
                "inline"
            };
            (
                [
                    (header::CONTENT_TYPE, "application/pdf".to_string()),
                    (
                        header::CONTENT_DISPOSITION,
                        format!("{disp}; filename=\"{name}\""),
                    ),
                ],
                Body::from(bytes),
            )
                .into_response()
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// What automation may correct. The rest records what a person saw in the review.
const CORRECTIONS: &[&str] = &[
    "date",
    "vendor",
    "vendor_id",
    "invoice_id",
    "amount",
    "currency",
    "note",
    "invoice_details",
];

async fn doc_patch(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    credential: Option<Extension<Credential>>,
    Json(v): Json<Value>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    if credential.is_some() {
        let fields = v.as_object().into_iter().flatten().map(|(key, _)| key);
        if let Some(other) = fields
            .into_iter()
            .find(|key| !CORRECTIONS.contains(&key.as_str()))
        {
            return Err(bad(format!("This API cannot change {other}")));
        }
        if v["invoice_details"].get("accounts").is_some() {
            return Err(people_only("bank details"));
        }
    }
    use crate::invoice_details::{Details, Field};
    use crate::payment::invoice::{field_values, record_field_sources, FieldSource};
    let field_sources: BTreeMap<String, Option<FieldSource>> = v
        .get("invoice_field_sources")
        .map(|sources| serde_json::from_value(sources.clone()))
        .transpose()
        .map_err(bad)?
        .unwrap_or_default();
    let given_sources = field_sources.clone();
    let invoice_details = v
        .get("invoice_details")
        .map(Details::parse_patch)
        .transpose()
        .map_err(bad)?;
    let exact_total = invoice_details
        .as_ref()
        .and_then(|details| details.fields.get(&Field::Total));
    let numeric_total =
        exact_total.map(|total| total.as_deref().and_then(|value| value.parse::<f64>().ok()));

    if let Some(d) = v.get("date").and_then(|d| d.as_str()) {
        if chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").is_err() {
            return Err(bad("The date must look like 2025-01-31"));
        }
    }
    if let Some(c) = v.get("currency").and_then(|d| d.as_str()) {
        if !c.is_empty() && !(c.len() == 3 && c.chars().all(|x| x.is_ascii_uppercase())) {
            return Err(bad(
                "Currency code must be a valid ISO currency code (3 uppercase letters)",
            ));
        }
    }
    let vendor_name = v
        .get("vendor")
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_string());
    let current = web
        .app
        .store
        .read(|s| {
            s.documents
                .iter()
                .find(|doc| doc.id == id && doc.org_id == org.id)
                .cloned()
        })
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "Not found"))?;
    // Before anything else is saved, such as a new vendor.
    if let Some(details) = &invoice_details {
        let mut merged = current.invoice_details.clone();
        merged.apply(details.clone());
        if details.changes_period() {
            merged.service_period().map_err(bad)?;
        }
    }
    let evidence = if field_sources
        .values()
        .flatten()
        .any(|source| source.page().is_some() || *source == FieldSource::Vendor)
    {
        payment::review_data(&web.app.store, &current).map_err(storage_failure)?
    } else {
        Value::Null
    };
    let fields = v["invoice_ocr_reviewed"].as_array();
    let reviewed = |field: &str| {
        fields.is_some_and(|fields| fields.iter().any(|value| value.as_str() == Some(field)))
    };
    let vendor = vendor_name
        .as_ref()
        .filter(|name| {
            !name.is_empty()
                && !(current.vendor_id.is_some() && current.vendor.eq_ignore_ascii_case(name))
        })
        .map(|name| {
            web.app
                .store
                .vendor_for(&org.id, name, None)
                .ok_or_else(|| {
                    err(
                        StatusCode::CONFLICT,
                        "Multiple vendors have that name. Enter a unique vendor name.",
                    )
                })
        })
        .transpose()?;
    // An ID also names a vendor whose name is not unique.
    let vendor = match v.get("vendor_id").and_then(Value::as_str) {
        Some(wanted) => Some(
            web.app
                .store
                .read(|s| {
                    let mut vendors = s.vendors.iter();
                    let known = vendors.find(|known| known.id == wanted && known.org_id == org.id);
                    known.cloned()
                })
                .ok_or_else(|| err(StatusCode::NOT_FOUND, "Vendor not found"))?,
        ),
        None => vendor,
    };
    // Otherwise a program could accept the invoice first and name the vendor later.
    if let Some(vendor) = &vendor {
        if credential.is_some()
            && current.status == DocStatus::Accepted
            && current.vendor_id.as_ref() != Some(&vendor.id)
        {
            let mut changed = current.clone();
            changed.vendor_id = Some(vendor.id.clone());
            check_automatic_accept(&web, &[changed])?;
        }
    }
    let mut answered = None;
    web
        .app
        .store
        .update_documents(|s| {
            let Some(index) = s
                .documents
                .iter()
                .position(|d| d.id == id && d.org_id == org.id)
            else {
                return Err(err(StatusCode::NOT_FOUND, "Not found"));
            };
            let mut draft = s.documents[index].clone();
            let d = &mut draft;
            let previous_fields = field_values(d);
            crate::payment::invoice::record_review(&mut d.metadata, &v["invoice_ocr_reviewed"]);
            crate::payment::invoice::record_vendor_details(
                &mut d.metadata,
                &v["invoice_vendor_details"],
            );
            if let Some(x) = v.get("type").and_then(|x| x.as_str()) {
                let confirmed = reviewed("type") && crate::type_check::undecided(d);
                if DOC_TYPES.contains(&x) && (d.doc_type != x || confirmed) {
                    answered = Some(crate::type_check::answer(d, x, &s.destinations));
                }
            }
            if let Some(x) = v.get("date").and_then(|x| x.as_str()) {
                d.date = x.into();
            } else if reviewed("date") && v.get("date").is_some_and(Value::is_null) {
                d.date.clear();
            }
            if let Some(x) = v.get("invoice_id").and_then(|x| x.as_str()) {
                d.invoice_id = x.trim().into();
            }
            if let Some(x) = v.get("note").and_then(|x| x.as_str()) {
                d.note = x.into();
            }
            if let Some(total) = numeric_total {
                d.amount = total;
            } else if let Some(x) = v.get("amount") {
                d.invoice_details.fields.remove(&Field::Total);
                d.amount = x.as_f64().or_else(|| {
                    x.as_str()
                        .and_then(|t| crate::template::parse_amount(t).map(|a| a.0))
                });
            }
            let chooses_payment = invoice_details
                .as_ref()
                .is_some_and(|details| details.fields.contains_key(&Field::PaymentMethod));
            if let Some(details) = invoice_details {
                let changed = details.changes_period();
                d.invoice_details.apply(details);
                if changed {
                    d.invoice_details.service_period().map_err(bad)?;
                }
            }
            if let Some(x) = v.get("currency").and_then(|x| x.as_str()) {
                d.currency = if x.is_empty() { None } else { Some(x.into()) };
            }
            let mut vendor_changed = false;
            if let Some(vd) = &vendor {
                d.vendor = vd.name.clone();
                vendor_changed = d.vendor_id.as_deref() != Some(vd.id.as_str());
                d.vendor_id = Some(vd.id.clone());
            } else if reviewed("vendor") && vendor_name.as_deref() == Some("") {
                d.vendor.clear();
                vendor_changed = d.vendor_id.take().is_some();
            }
            record_field_sources(d, &previous_fields, field_sources, &evidence).map_err(|field| {
                let field = if field == "invoice_id" { "Invoice ID".into() } else { field.replace('_', " ") };
                err(
                    StatusCode::CONFLICT,
                    format!("The extraction source for {field} changed. Refresh evidence and choose a current suggestion, or edit the field to save it as Manual."),
                )
            })?;
            if v["invoice_details"].is_object()
                && !evidence.is_null()
                && crate::auto_accept::removed_rows(&s.documents[index], &draft, &evidence)
            {
                let key = crate::auto_accept::ROWS_REMOVED.to_owned();
                draft.metadata.insert(key, true.into());
            }
            layouts::keep_picks(&mut draft, &v["invoice_picks"], &given_sources);
            s.documents[index] = draft;
            crate::mail_check::keep_for_person(&mut s.documents[index]);
            if vendor_changed && !chooses_payment {
                crate::payment::invoice::forget_usual_payment(&mut s.documents[index]);
            }
            if vendor_changed {
                crate::mail_check::stop_auto_accept(&mut s.documents[index]);
                if credential.is_some() {
                    // Accepting it again checks the IBAN of this vendor.
                    crate::same_invoice::stop_accept(&mut s.documents[index]);
                }
                crate::mail_check::remembered::check_again(&mut s.documents[index]);
                let doc = s.documents[index].clone();
                crate::rules::refresh(s, index, &|| pdf_text_for_rules(&web.app.store, &doc));
            }
            Ok(())
        })
        .map_err(storage_failure)??;
    if let Some(waited) = answered {
        continue_export(&web.app, id.clone(), waited);
    }
    // A correction after the invoice was accepted teaches the same.
    if credential.is_none() && layouts::teaches(&given_sources) {
        layouts::remember(&web, vec![id]).await;
    }
    web.app.store.rules_wanted.notify_one();
    if vendor.is_some() {
        requeue_unblocked(&web.app);
    }
    ok()
}

// ---------- tags ----------

/// An invoice's PDF text for tagging rules; a storage error counts as not read yet.
fn pdf_text_for_rules(store: &crate::store::Store, doc: &Document) -> crate::pdf_text::PdfText {
    store.pdf_text(doc).unwrap_or_else(|error| {
        eprintln!("Could not read PDF text for tagging rules: {error:#}");
        crate::pdf_text::PdfText::Pending
    })
}

/// Send automatic exports that waited for a tag or an exporter once nothing blocks them any more.
/// Returns how many were queued. PDFs that waited for a text recognition plugin continue as well.
pub fn requeue_unblocked(app: &App) -> usize {
    app.store.payment_wanted.notify_one();
    requeue(app, |_| true)
}

/// The same for one invoice.
pub fn requeue_document(app: &App, id: &str) -> usize {
    requeue(app, |d| d.id == id)
}

fn requeue(app: &App, wanted: impl Fn(&Document) -> bool) -> usize {
    let ready: Vec<(String, String)> = app.store.read(|s| {
        let catalog = crate::tags::Catalog::of(s);
        let dests: HashSet<&str> = s
            .destinations
            .iter()
            .filter(|dest| {
                dest.enabled && crate::plugin_store::missing::exporter_missing(s, dest).is_none()
            })
            .map(|dest| dest.id.as_str())
            .collect();
        s.documents
            .iter()
            .filter(|d| wanted(d))
            .filter(|d| {
                let mut exports = d.exports.values();
                exports.any(|e| e.status == crate::runner::BLOCKED)
            })
            .filter(|d| catalog.blocking(d).is_empty() && !d.tags.awaiting_text)
            .filter(|d| {
                crate::type_check::open(d).is_none() && crate::same_invoice::hold(d).is_none()
            })
            .flat_map(|d| {
                let waiting = d.exports.iter().filter(|(dest, e)| {
                    e.status == crate::runner::BLOCKED && dests.contains(dest.as_str())
                });
                waiting.map(|(dest, _)| (d.id.clone(), dest.clone()))
            })
            .collect()
    });
    let count = ready.len();
    for (doc, dest) in ready {
        app.resume_export(doc, dest);
    }
    count
}

/// The organization's tag groups and tags, with how many invoices use each tag.
async fn tags_get(State(web): S, headers: HeaderMap) -> ApiResult {
    let org = org_of(&web, &headers)?;
    Ok(Json(web.app.store.read(|s| {
        let usage = crate::tags::usage(s, &org.id);
        let tags: Vec<Value> = s
            .tags
            .iter()
            .filter(|t| t.org_id == org.id)
            .map(|t| {
                let mut v = json!(t);
                v["invoices"] = json!(usage.get(&t.id).copied().unwrap_or(0));
                v
            })
            .collect();
        let groups: Vec<&TagGroup> = s.tag_groups.iter().filter(|g| g.org_id == org.id).collect();
        let shares = s.saved_shares.iter().filter(|saved| saved.org_id == org.id);
        let shares: Vec<_> = shares.collect();
        json!({"groups": groups, "tags": tags, "shares": shares})
    })))
}

/// The organization's tag groups with how many listed invoices still miss their tag. Kept out of
/// the polled `/api/state`: counting reads every invoice of the organization.
async fn tag_groups_get(State(web): S, headers: HeaderMap) -> ApiResult {
    let org = org_of(&web, &headers)?;
    Ok(Json(web.app.store.read(|s| {
        let counts = crate::tags::missing_counts(s, &org.id);
        let groups: Vec<Value> = s
            .tag_groups
            .iter()
            .filter(|g| g.org_id == org.id)
            .map(|g| {
                let mut v = json!(g);
                v["missing"] = json!(counts.get(&g.id).copied().unwrap_or(0));
                v
            })
            .collect();
        json!({ "groups": groups })
    })))
}

#[derive(Deserialize)]
struct GroupBody {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    requirement: Option<Requirement>,
}

async fn tag_group_create(
    State(web): S,
    headers: HeaderMap,
    Json(b): Json<GroupBody>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    web.app
        .store
        .update(|s| {
            crate::tags::create_group(
                s,
                &org.id,
                b.name.as_deref().unwrap_or_default(),
                b.requirement.unwrap_or_default(),
            )
        })
        .map(|g| Json(json!(g)))
        .map_err(bad)
}

async fn tag_group_patch(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(b): Json<GroupBody>,
) -> ApiResult {
    check_tag_group(&web, &headers, &id)?;
    web.app
        .store
        .update(|s| crate::tags::update_group(s, &id, b.name.as_deref(), b.requirement))
        .map(|g| Json(json!(g)))
        .map_err(bad)
        .inspect(|_| {
            requeue_unblocked(&web.app);
        })
}

fn check_tag_group(
    web: &Web,
    headers: &HeaderMap,
    id: &str,
) -> Result<(), (StatusCode, Json<Value>)> {
    let org = org_for_write(web, headers)?;
    let known = web.app.store.read(|s| {
        let mut groups = s.tag_groups.iter();
        groups.any(|g| g.id == id && g.org_id == org.id)
    });
    known.then_some(()).ok_or_else(|| bad("Not found"))
}

fn check_tag(web: &Web, headers: &HeaderMap, id: &str) -> Result<(), (StatusCode, Json<Value>)> {
    let org = org_for_write(web, headers)?;
    let known = web.app.store.read(|s| {
        let mut tags = s.tags.iter();
        tags.any(|t| t.id == id && t.org_id == org.id)
    });
    known.then_some(()).ok_or_else(|| bad("Not found"))
}

/// Remove a group; its tags become ungrouped.
async fn tag_group_delete(State(web): S, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    check_tag_group(&web, &headers, &id)?;
    web.app
        .store
        .update_documents(|s| crate::tags::delete_group(s, &id))
        .map_err(storage_failure)?
        .map_err(bad)?;
    requeue_unblocked(&web.app);
    ok()
}

async fn tag_create(State(web): S, headers: HeaderMap, Json(v): Json<Value>) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let name = v["name"].as_str().unwrap_or_default();
    let group = v["group_id"].as_str().filter(|g| !g.is_empty());
    web.app
        .store
        .update(|s| crate::tags::create_tag(s, &org.id, name, group))
        .map(|t| Json(json!(t)))
        .map_err(bad)
}

/// Rename a tag: `{"name": …}`. A tag's group is chosen when it is created and can't change,
/// so that invoices keep the overrides people made in that group.
async fn tag_patch(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(v): Json<Value>,
) -> ApiResult {
    check_tag(&web, &headers, &id)?;
    if v.get("group_id").is_some() {
        return Err(bad(
            "A tag's group can't be changed. Create a tag in the other group instead.",
        ));
    }
    let name = v
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("Nothing to change"))?;
    web.app
        .store
        .update(|s| crate::tags::rename_tag(s, &id, name))
        .map(|t| Json(json!(t)))
        .map_err(bad)
}

/// Remove a tag and take it off every invoice and rule. `disabled_rules` names the rules left
/// without tags, which are disabled.
async fn tag_delete(State(web): S, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    check_tag(&web, &headers, &id)?;
    let disabled = web
        .app
        .store
        .update_documents(|s| crate::tags::delete_tag(s, &id))
        .map_err(storage_failure)?
        .map_err(bad)?;
    web.app.store.rules_wanted.notify_one();
    Ok(Json(json!({"ok": true, "disabled_rules": disabled})))
}

#[derive(Deserialize)]
struct TagBody {
    tag_id: String,
}

/// Change one invoice of the request's organization with `op` and return it annotated.
fn change_doc_tags(
    web: &Web,
    headers: &HeaderMap,
    id: &str,
    op: impl FnOnce(&crate::tags::Catalog, &mut Document) -> Result<(), String>,
) -> ApiResult {
    let org = org_for_write(web, headers)?;
    let out = web
        .app
        .store
        .update_documents(|s| {
            let catalog = crate::tags::Catalog {
                tags: &s.tags,
                groups: &s.tag_groups,
            };
            let Some(d) = s
                .documents
                .iter_mut()
                .find(|d| d.id == id && d.org_id == org.id)
            else {
                return Err(err(StatusCode::NOT_FOUND, "Not found"));
            };
            op(&catalog, d).map_err(bad)?;
            crate::mail_check::keep_for_person(d);
            let mut v = json!(d);
            catalog.annotate(&mut v);
            v["shares"] = json!(crate::shares::describe(catalog, d));
            Ok(Json(v))
        })
        .map_err(storage_failure)??;
    requeue_unblocked(&web.app);
    Ok(out)
}

/// Give an invoice a tag; a tag from a group replaces the group's current tag. The tag stays
/// (as a manual choice) even when it was already the rules' result and they change later.
async fn doc_tag_add(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(b): Json<TagBody>,
) -> ApiResult {
    change_doc_tags(&web, &headers, &id, |c, d| c.assign(d, &b.tag_id))
}

async fn doc_tag_remove(
    State(web): S,
    headers: HeaderMap,
    Path((id, tag)): Path<(String, String)>,
) -> ApiResult {
    change_doc_tags(&web, &headers, &id, |c, d| c.unassign(d, &tag))
}

/// Let the rules decide a tag again (for a grouped tag: its whole group).
async fn doc_tag_reset(
    State(web): S,
    headers: HeaderMap,
    Path((id, tag)): Path<(String, String)>,
) -> ApiResult {
    change_doc_tags(&web, &headers, &id, |c, d| c.reset_tag(d, &tag))
}

/// Drop a group's manual override so the current rule result shows again.
async fn doc_group_reset(
    State(web): S,
    headers: HeaderMap,
    Path((id, group)): Path<(String, String)>,
) -> ApiResult {
    change_doc_tags(&web, &headers, &id, |c, d| c.reset_group(d, &group))
}

/// Leave a group empty on purpose; rules don't fill it until it is reset.
async fn doc_group_clear(
    State(web): S,
    headers: HeaderMap,
    Path((id, group)): Path<(String, String)>,
) -> ApiResult {
    change_doc_tags(&web, &headers, &id, |c, d| c.clear_group(d, &group))
}

/// Divide an invoice among tags of a group: `{"basis": "percent" | "amount", "parts": [{"tag",
/// "share"}]}`, or `{"saved": ID}`. With `dry_run`, only return what each part would be.
async fn doc_shares(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<crate::shares::Input>,
) -> ApiResult {
    if input.dry_run {
        let doc = payment::document(&web, &headers, &id)?;
        let shown = web.app.store.read(|s| {
            let catalog = crate::tags::Catalog::of(s);
            crate::shares::apply(catalog, &s.saved_shares, &mut doc.clone(), input)
        });
        return shown.map(Json).map_err(bad);
    }
    let org = org_for_write(&web, &headers)?;
    let saved: Vec<_> = web.app.store.read(|s| {
        let saved = s.saved_shares.iter().filter(|saved| saved.org_id == org.id);
        saved.cloned().collect()
    });
    change_doc_tags(&web, &headers, &id, |c, d| {
        crate::shares::apply(*c, &saved, d, input).map(|_| ())
    })
}

async fn saved_shares_create(
    State(web): S,
    headers: HeaderMap,
    Json(input): Json<crate::shares::SavedInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let store = &web.app.store;
    let saved = store.update(|s| crate::shares::save(s, &org.id, None, input));
    saved.map(|saved| Json(json!(saved))).map_err(bad)
}

/// Change saved shares. Invoices keep the shares that they have.
async fn saved_shares_patch(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<crate::shares::SavedInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let store = &web.app.store;
    let saved = store.update(|s| crate::shares::save(s, &org.id, Some(&id), input));
    saved.map(|saved| Json(json!(saved))).map_err(bad)
}

async fn saved_shares_delete(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let store = &web.app.store;
    store
        .update(|s| crate::shares::delete(s, &org.id, &id))
        .map_err(bad)?;
    ok()
}

// ---------- tagging rules ----------

/// The organization's tagging rules in priority order (first wins a group).
async fn rules_get(State(web): S, headers: HeaderMap) -> ApiResult {
    let org = org_of(&web, &headers)?;
    Ok(Json(web.app.store.read(|s| {
        json!(s
            .tagging_rules
            .iter()
            .filter(|r| r.org_id == org.id)
            .collect::<Vec<_>>())
    })))
}

/// Changing rules only affects new invoices (and those still waiting for their PDF text);
/// older ones change through `rules_reevaluate`.
fn rules_changed(web: &Web) {
    web.app.store.rules_wanted.notify_one();
}

/// Add a rule with the lowest priority:
/// `{"name", "enabled"?, "conditions": [{"field": "vendor", "vendor_id"} |
/// {"field": "subject_contains" | "pdf_contains", "text"}], "tags": [...]}`.
async fn rule_create(
    State(web): S,
    headers: HeaderMap,
    Json(b): Json<crate::rules::RuleInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let rule = web
        .app
        .store
        .update(|s| crate::rules::create_rule(s, &org.id, b))
        .map_err(bad)?;
    rules_changed(&web);
    Ok(Json(json!(rule)))
}

async fn rule_patch(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(b): Json<crate::rules::RuleInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let rule = web
        .app
        .store
        .update(|s| crate::rules::update_rule(s, &org.id, &id, b))
        .map_err(|e| {
            if e == "Not found" {
                err(StatusCode::NOT_FOUND, e)
            } else {
                bad(e)
            }
        })?;
    rules_changed(&web);
    Ok(Json(json!(rule)))
}

async fn rule_delete(State(web): S, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    web.app
        .store
        .update(|s| crate::rules::delete_rule(s, &org.id, &id))
        .map_err(|e| err(StatusCode::NOT_FOUND, e))?;
    rules_changed(&web);
    ok()
}

#[derive(Deserialize)]
struct RuleOrder {
    ids: Vec<String>,
}

/// Set the priority of the organization's rules: `{"ids": [...]}` lists every rule once.
async fn rules_order(State(web): S, headers: HeaderMap, Json(b): Json<RuleOrder>) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    web.app
        .store
        .update(|s| crate::rules::reorder(s, &org.id, &b.ids))
        .map_err(bad)?;
    rules_changed(&web);
    ok()
}

#[derive(Deserialize)]
struct Reevaluate {
    #[serde(flatten)]
    scope: crate::rules::Scope,
    /// Only report what would change; the report's `token` names that result.
    #[serde(default)]
    dry_run: bool,
    /// The token of the preview being applied.
    #[serde(default)]
    token: Option<String>,
}

/// Re-evaluate invoice tags: run all current enabled rules again for every invoice of the
/// organization in scope (`since`, an inclusive invoice date, and `include_undated`), also
/// for invoices that already have tags. The automatic layer is rebuilt; manual overrides stay.
/// A `dry_run` previews; applying needs the preview's `token` and fails with 409 when the
/// result would differ from that preview.
async fn rules_reevaluate(
    State(web): S,
    headers: HeaderMap,
    Json(mut b): Json<Reevaluate>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    b.scope.check().map_err(bad)?;
    let store = &web.app.store;
    let text = |d: &Document| pdf_text_for_rules(store, d);
    if b.dry_run {
        let plan = store.read(|s| crate::rules::plan_reevaluation(s, &org.id, &b.scope, &text));
        return Ok(Json(plan.report));
    }
    let token = b
        .token
        .filter(|t| !t.is_empty())
        .ok_or_else(|| bad("Preview the re-evaluation before applying it"))?;
    let report = store
        .update_documents(|s| {
            let plan = crate::rules::plan_reevaluation(s, &org.id, &b.scope, &text);
            if plan.token != token {
                return Err(err(
                    StatusCode::CONFLICT,
                    "Invoices, tags or rules changed since the preview. Preview again before applying.",
                ));
            }
            Ok(plan.apply(s))
        })
        .map_err(storage_failure)??;
    requeue_unblocked(&web.app);
    Ok(Json(report))
}

#[derive(Deserialize)]
struct BulkTags {
    ids: Vec<String>,
    #[serde(flatten)]
    change: crate::tags::BulkChange,
    /// Only report what would change.
    #[serde(default)]
    dry_run: bool,
}

/// Add, remove, reset or empty tags on many invoices of the organization at once. With
/// `dry_run` nothing is saved; the report counts, per added tag, the invoices that get it, that
/// already have it and the tags it replaces in its group.
async fn docs_tags_bulk(State(web): S, headers: HeaderMap, Json(b): Json<BulkTags>) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let report = if b.dry_run {
        web.app
            .store
            .read(|s| crate::tags::plan_bulk(s, &org.id, &b.ids, &b.change))
            .map_err(bad)?
            .report
    } else {
        let report = web
            .app
            .store
            .update_documents(|s| {
                crate::tags::plan_bulk(s, &org.id, &b.ids, &b.change).map(|plan| plan.apply(s))
            })
            .map_err(storage_failure)?
            .map_err(bad)?;
        requeue_unblocked(&web.app);
        report
    };
    Ok(Json(report))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum UploadMode {
    #[default]
    Import,
    Scan,
}

#[derive(Deserialize)]
struct UploadQuery {
    #[serde(default)]
    mode: UploadMode,
    #[serde(default)]
    auto_export: bool,
}

async fn upload(
    State(web): S,
    headers: HeaderMap,
    Query(query): Query<UploadQuery>,
    credential: Option<Extension<Credential>>,
    mut mp: Multipart,
) -> ApiResult {
    // Both modes reject an explicit unknown X-Org: upload_scan itself, and org_for_write below.
    if matches!(query.mode, UploadMode::Scan) {
        return upload_scan(&web, &headers, credential.as_deref(), mp, query.auto_export).await;
    }
    if query.auto_export {
        return Err(bad("auto_export is available in scan mode"));
    }
    let org = org_for_write(&web, &headers)?;
    let mut added = 0;
    let mut skipped = 0;
    let mut duplicates = Vec::new();
    let mut failed = Vec::new();
    // Upload-only senders must not learn what is stored.
    let may_read = match credential.as_deref() {
        Some(credential) => credential.scopes.iter().any(|scope| scope == "read"),
        None => !has_upload_token(&web, &headers),
    };
    // The connection broke off, so later files may be missing.
    let mut incomplete = false;
    let mut files = Vec::new();
    loop {
        let field = match mp.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(_) => {
                incomplete = true;
                break;
            }
        };
        let name = field.file_name().unwrap_or("document.pdf").to_string();
        let Ok(bytes) = field.bytes().await else {
            failed.push(name);
            incomplete = true;
            break;
        };
        files.push((name, bytes.to_vec()));
    }
    let received = files.len();
    let (documents, problems) =
        tokio::task::spawn_blocking(|| crate::einvoice::intake(files, false))
            .await
            .map_err(|_| bad("Could not read the files"))?;
    let used = documents
        .iter()
        .map(|file| 1 + usize::from(file.xml.is_some()))
        .sum::<usize>();
    skipped += received - used - problems.len();
    let unreadable: Vec<_> = problems
        .into_iter()
        .map(|(file, error)| json!({"file": file, "error": error}))
        .collect();
    for crate::einvoice::Intake { name, pdf, xml } in documents {
        let doc = Document {
            id: new_id(),
            org_id: org.id.clone(),
            doc_type: "invoice".into(),
            date: Utc::now().format("%Y-%m-%d").to_string(),
            vendor: String::new(),
            vendor_id: None,
            invoice_id: String::new(),
            amount: None,
            currency: None,
            note: String::new(),
            provider: "local".into(),
            integration_id: None,
            status: DocStatus::Accepted,
            created_at: Utc::now(),
            deleted_at: None,
            exported_at: None,
            pdf_file: String::new(),
            pdf_sha256: String::new(),
            invoice_details: Default::default(),
            payment_review: None,
            email: None,
            metadata: file_metadata(&name),
            exports: Default::default(),
            run_id: None,
            tags: Default::default(),
            type_check: None,
            same_invoice: None,
            accepted_by_person: false,
            auto_accepted: false,
        };
        match web.app.store.store_with_xml(doc, &pdf, xml.as_deref()) {
            Ok(_) => added += 1,
            Err(IntakeError::Duplicate { id, deleted, .. }) => {
                skipped += 1;
                if !may_read {
                    continue;
                }
                let prior = web.app.store.read(|state| {
                    let prior = state.documents.iter().find(|doc| doc.id == id);
                    prior.map(|doc| doc.label().to_owned())
                });
                duplicates.push(json!({
                    "file": name, "id": id, "name": prior, "deleted": deleted,
                }));
            }
            Err(IntakeError::Storage(error)) => {
                eprintln!("Could not store an uploaded PDF: {error}");
                failed.push(name);
            }
        }
    }
    if added == 0 && skipped == 0 && incomplete {
        return Err(bad("The upload broke off. Upload the files again."));
    }
    if added == 0 && skipped == 0 && !failed.is_empty() {
        return Err(err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not store the uploaded PDFs",
        ));
    }
    Ok(Json(
        json!({"added": added, "skipped": skipped, "duplicates": duplicates, "failed": failed, "unreadable": unreadable, "incomplete": incomplete}),
    ))
}

async fn upload_scan(
    web: &Web,
    headers: &HeaderMap,
    credential: Option<&Credential>,
    mut mp: Multipart,
    auto_export: bool,
) -> ApiResult {
    if auto_export
        && !has_upload_token(web, headers)
        // require_login already authenticated the bearer and checked its upload scope.
        && credential.is_none_or(|c| !c.scopes.iter().any(|s| s == "upload"))
        && !(access::protected(web).map_err(|_| access::storage_unavailable())?
            && access::caller(web, headers)?.is_some())
    {
        return Err(err(
            StatusCode::FORBIDDEN,
            "Automatic export requires an upload token or signed-in session",
        ));
    }
    let org = if let Some(header) = headers.get("x-org") {
        let id = header.to_str().map_err(bad)?;
        web.app
            .store
            .read(|state| state.organizations.iter().find(|org| org.id == id).cloned())
            .ok_or_else(|| err(StatusCode::NOT_FOUND, "Unknown organization"))?
    } else {
        org_of(web, headers)?
    };
    let mut pdf = None;
    let mut metadata = None;
    while let Some(mut field) = mp.next_field().await.map_err(|e| err(e.status(), e))? {
        match field.name() {
            Some("file") if pdf.is_none() => {
                let mut bytes = Vec::new();
                while let Some(chunk) = field.chunk().await.map_err(|e| err(e.status(), e))? {
                    if bytes.len() + chunk.len() > 20 << 20 {
                        return Err(err(
                            StatusCode::PAYLOAD_TOO_LARGE,
                            "Scans may be up to 20 MiB",
                        ));
                    }
                    bytes.extend_from_slice(&chunk);
                }
                pdf = Some(if bytes.starts_with(b"%PDF-") {
                    bytes
                } else if !auto_export && crate::einvoice::claims(&bytes) {
                    let name = field.file_name().unwrap_or("e-invoice.xml").to_owned();
                    let (mut documents, problems) = tokio::task::spawn_blocking(|| {
                        crate::einvoice::intake(vec![(name, bytes)], false)
                    })
                    .await
                    .map_err(|_| bad("Could not read the e-invoice"))?;
                    if let Some((_, error)) = problems.into_iter().next() {
                        return Err(err(
                            StatusCode::UNSUPPORTED_MEDIA_TYPE,
                            format!("Could not read the e-invoice: {error}"),
                        ));
                    }
                    documents
                        .pop()
                        .ok_or_else(|| bad("Could not read the e-invoice"))?
                        .pdf
                } else {
                    if auto_export
                        || !matches!(
                            image::guess_format(&bytes),
                            Ok(image::ImageFormat::Png | image::ImageFormat::Jpeg)
                        )
                    {
                        return Err(err(
                            StatusCode::UNSUPPORTED_MEDIA_TYPE,
                            "Send a PDF, or a PNG/JPEG or an XML e-invoice for Inbox review",
                        ));
                    }
                    static IMAGE_SLOTS: tokio::sync::Semaphore =
                        tokio::sync::Semaphore::const_new(2);
                    let slot = IMAGE_SLOTS.try_acquire().map_err(|_| {
                        err(
                            StatusCode::TOO_MANY_REQUESTS,
                            "Image conversion busy; retry shortly",
                        )
                    })?;
                    tokio::task::spawn_blocking(move || {
                        let _slot = slot;
                        crate::scan::image_to_pdf(&bytes)
                    })
                    .await
                    .map_err(|_| bad("Could not convert scan"))?
                    .map_err(bad)?
                });
            }
            Some("metadata") if metadata.is_none() => {
                let mut bytes = Vec::new();
                while let Some(chunk) = field.chunk().await.map_err(|e| err(e.status(), e))? {
                    if bytes.len() + chunk.len() > 16 << 10 {
                        return Err(err(
                            StatusCode::PAYLOAD_TOO_LARGE,
                            "Scan metadata may be up to 16 KiB",
                        ));
                    }
                    bytes.extend_from_slice(&chunk);
                }
                metadata =
                    Some(serde_json::from_slice::<crate::scan::Metadata>(&bytes).map_err(bad)?);
            }
            _ => return Err(bad("Send one file field and at most one metadata field")),
        }
    }
    let pdf = pdf.ok_or_else(|| bad("Send a scan in the file field"))?;
    let mut metadata = metadata.unwrap_or_default();
    metadata.validate().map_err(bad)?;
    let accepted = auto_export && metadata.complete();
    if !metadata.complete() {
        if let Some(text) = crate::scan::recognize(&pdf).await {
            metadata.fill_missing(&text);
        }
    }
    let mut doc = crate::scan::document(&web.app.store, &org.id, metadata);
    let accepted = accepted && !doc.metadata.contains_key("vendor_match_ambiguous");
    if accepted {
        doc.status = DocStatus::Accepted;
    }
    let mut same_invoice = false;
    let (id, status, duplicate, deleted, export_queued, awaiting_text) =
        match web.app.store.store_document(doc, &pdf) {
            Ok(saved) => {
                // A scan held back by a required tag group waits for its tag (status
                // "blocked"); one whose tagging rules need its PDF text waits for that first, and
                // every other one until its text was checked for signs of a credit note.
                let held = web
                    .app
                    .store
                    .read(|s| !crate::tags::Catalog::of(s).blocking(&saved).is_empty());
                let awaiting =
                    saved.tags.awaiting_text || !held && crate::type_check::open(&saved).is_some();
                same_invoice = crate::same_invoice::open(&saved);
                if accepted && !same_invoice {
                    web.app.auto_export(saved.id.clone());
                }
                (
                    saved.id,
                    saved.status,
                    false,
                    false,
                    accepted && !held && !awaiting && !same_invoice,
                    awaiting,
                )
            }
            Err(IntakeError::Duplicate {
                id,
                status,
                deleted,
            }) => (id, status, true, deleted, false, false),
            Err(IntakeError::Storage(error)) => {
                eprintln!("Could not store scan: {error}");
                return Err(err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not store the scanned PDF",
                ));
            }
        };
    // Export stays opt-in: only an explicit auto_export with complete metadata is sent on.
    let export = if !auto_export {
        "not_requested"
    } else if export_queued {
        "queued"
    } else if accepted && same_invoice {
        "held_for_same_invoice"
    } else if accepted && awaiting_text {
        "held_for_text"
    } else if accepted && !duplicate {
        "held_for_tag"
    } else {
        "not_eligible"
    };
    Ok(Json(json!({
        "added": usize::from(!duplicate), "skipped": usize::from(duplicate),
        "id": id, "status": status, "duplicate": duplicate, "deleted": deleted, "export_queued": export_queued,
        "export": export,
    })))
}

// ---------- integrations ----------

const INTEGRATION_SECRETS: [&str; 3] = [
    "/credentials/password",
    "/credentials/otp_secret",
    "/email/password",
];

/// Removes unreadable passwords that the request replaces or clears.
fn forget_replaced(state: &mut crate::model::State, org: &str, id: &str, request: &Value) {
    use crate::secrets::{config_place, integration_place};
    for pointer in INTEGRATION_SECRETS {
        let value = request.pointer(pointer).and_then(Value::as_str);
        if value.is_some_and(|value| value != MASK) {
            let place = integration_place(org, id, pointer);
            state.secrets.forget(&place);
        }
    }
    for (key, value) in request["config"].as_object().into_iter().flatten() {
        if value != MASK {
            state.secrets.forget(&config_place(org, id, key));
        }
    }
}

/// Removes everything but the listed fields.
fn keep(value: &mut Value, fields: &[&str]) {
    if let Some(object) = value.as_object_mut() {
        object.retain(|field, _| fields.contains(&field.as_str()));
    }
}

fn mask_integration(state: &crate::model::State, i: &Integration) -> Value {
    use crate::secrets::{blank, config_place, integration_place, password_config};
    let mut v = serde_json::to_value(i).unwrap_or_default();
    let secrets = &state.secrets;
    let plugin = state.plugins.get(&i.org_id, &i.plugin_id);
    let schema = plugin.map(|p| &p.definition["configSchema"]);
    for (key, value) in v["config"].as_object_mut().into_iter().flatten() {
        let place = config_place(&i.org_id, &i.id, key);
        let secret = password_config(schema, key) || i.secret_config.contains(key);
        if secret && !blank(value) || secrets.is_unreadable(&place) {
            *value = json!(MASK);
        }
    }
    for pointer in INTEGRATION_SECRETS {
        let unreadable = secrets.is_unreadable(&integration_place(&i.org_id, &i.id, pointer));
        if let Some(value) = v.pointer_mut(pointer) {
            if unreadable || !blank(value) {
                *value = json!(MASK);
            }
        }
    }
    if let Some(o) = v.as_object_mut() {
        let n = i.processed.len();
        o.remove("processed");
        o.remove("secret_config");
        o.insert("processedCount".into(), json!(n));
    }
    v
}

/// An integration as a key sees it. The reason of a run stays with people, because it can repeat what
/// a website or a mail server said.
fn integration_by_key(state: &crate::model::State, i: &Integration) -> Value {
    let mut shown = mask_integration(state, i);
    if let Some(run) = shown["last_run"].as_object_mut() {
        run.remove("message");
    }
    shown
}

async fn integrations(
    State(web): S,
    headers: HeaderMap,
    caller: Option<Extension<Caller>>,
    credential: Option<Extension<Credential>>,
) -> ApiResult {
    let org = org_of(&web, &headers)?;
    let list = web.app.store.read(|s| {
        s.integrations
            .iter()
            .filter(|i| i.org_id == org.id)
            .map(|i| {
                if key_reads_integrations(&credential) {
                    integration_by_key(s, i)
                } else if credential.is_some() {
                    json!({"id": i.id, "name": i.name, "kind": i.kind, "org_id": i.org_id})
                } else {
                    let mut listed = mask_integration(s, i);
                    if !has_right(&caller, "integrations:read") {
                        // The account and the settings need a right.
                        keep(
                            &mut listed,
                            &[
                                "id",
                                "org_id",
                                "name",
                                "kind",
                                "plugin_id",
                                "in_run_all",
                                "last_run",
                                "created_at",
                            ],
                        );
                    }
                    listed
                }
            })
            .collect::<Vec<_>>()
    });
    Ok(Json(json!(list)))
}

/// Refuses what only a person may do with an integration: passwords, and settings that can decide
/// where a saved password is sent. It also checks the values, because a key has no form.
fn check_integration_by_key(
    state: &crate::model::State,
    i: &Integration,
    change: &mut Value,
) -> Result<(), (StatusCode, Json<Value>)> {
    // Unreadable passwords are masked as well.
    let saved = mask_integration(state, i);
    for pointer in INTEGRATION_SECRETS {
        let entered = change.pointer(pointer).filter(|value| *value != MASK);
        if entered.is_some_and(|new| {
            !crate::secrets::blank(new) || saved.pointer(pointer) == Some(&json!(MASK))
        }) {
            return Err(people_only("the passwords of integrations"));
        }
    }
    let plugin = state.plugins.get(&i.org_id, &i.plugin_id);
    let schema = plugin.map(|p| &p.definition["configSchema"]);
    let config = saved["config"].as_object().into_iter().flatten();
    let has_password = INTEGRATION_SECRETS
        .iter()
        .filter_map(|pointer| saved.pointer(pointer))
        .chain(config.map(|(_, value)| value))
        .any(|value| value == MASK);
    let keeps_password = |what: &str| {
        err(
            StatusCode::FORBIDDEN,
            format!("{what} can decide where the saved password is sent. Only a person can change it, in the web interface"),
        )
    };
    if let Some(mail) = change.get_mut("email").filter(|mail| mail.is_object()) {
        mail["password"] = json!(MASK);
        let new: EmailSettings = serde_json::from_value(mail.clone()).map_err(bad)?;
        if has_password && !i.email.as_ref().is_some_and(|old| same_mailbox(old, &new)) {
            return Err(keeps_password("The mail server"));
        }
    }
    if change["fresh_session"]
        .as_bool()
        .is_some_and(|fresh| fresh != i.fresh_session)
    {
        return Err(people_only("whether a saved sign-in is kept"));
    }
    let own = (i.kind == crate::test_invoices::KIND).then(crate::test_invoices::schema);
    let schema = own.as_ref().or(schema);
    for (key, value) in change["config"].as_object().into_iter().flatten() {
        let old = saved["config"].get(key);
        if Some(value) == old {
            continue;
        }
        let setting = schema.map(|schema| &schema[key]);
        let Some(setting) = setting.filter(|setting| setting.is_object()) else {
            return Err(bad(format!("There is no setting {key}")));
        };
        if setting["hidden"] == true {
            return Err(people_only(&format!("the setting {key}")));
        }
        if setting["type"] == "password" || old.is_some_and(|old| old == MASK) || value == MASK {
            return Err(people_only("the passwords of integrations"));
        }
        let found = i.config_options.get(key).into_iter().flatten();
        let options = setting["options"].as_array();
        let mut choices = options.into_iter().flatten();
        let choice = found
            .map(|option| &option.value)
            .any(|known| value == known)
            || choices.any(|option| option["value"] == *value);
        let fits = match setting["type"].as_str() {
            _ if choice => true,
            _ if options.is_some() => false,
            Some("boolean") => value.is_boolean(),
            Some("number") => value.is_number(),
            _ => value.is_string(),
        };
        if !fits {
            return Err(bad(format!("The setting {key} does not accept this value")));
        }
        if has_password && !choice && value.is_string() {
            return Err(keeps_password(&format!("The setting {key}")));
        }
    }
    Ok(())
}

/// A saved mail password that cannot be read now is `unreadable`.
fn apply_integration(i: &mut Integration, v: &Value, unreadable: bool) -> Result<(), String> {
    if let Some(n) = v.get("name").and_then(|n| n.as_str()) {
        if n.trim().is_empty() {
            return Err("Enter a name".into());
        }
        i.name = n.trim().into();
    }
    if let Some(b) = v.get("in_run_all").and_then(|b| b.as_bool()) {
        i.in_run_all = b;
    }
    if let Some(b) = v.get("fresh_session").and_then(|b| b.as_bool()) {
        i.fresh_session = b;
    }
    if let Some(c) = v.get("config").and_then(|c| c.as_object()) {
        // Settings that the form does not show are not in the request and stay as they are.
        for (key, value) in c.iter().filter(|(_, value)| *value != MASK) {
            i.config.insert(key.clone(), value.clone());
            // A new value is a password only if the plugin says so.
            i.secret_config.remove(key);
        }
    }
    if let Some(c) = v.get("credentials") {
        if let Some(u) = c.get("username").and_then(|x| x.as_str()) {
            i.credentials.username = u.into();
        }
        if let Some(p) = c.get("password").and_then(|x| x.as_str()) {
            if p != MASK {
                i.credentials.password = p.into();
            }
        }
        if let Some(p) = c.get("otp_secret").and_then(|x| x.as_str()) {
            if p != MASK {
                let clean: String = p.chars().filter(|c| !c.is_whitespace()).collect();
                if !clean.is_empty()
                    && (clean.len() <= 8 && clean.chars().all(|c| c.is_ascii_digit()))
                {
                    return Err(
                        "Enter the secret key from your password manager, not the 6-digit code"
                            .into(),
                    );
                }
                if !clean.is_empty() && crate::totp::now_code(&clean).is_none() {
                    return Err(
                        "That one-time code secret is not valid (it should be a long base32 key)"
                            .into(),
                    );
                }
                i.credentials.otp_secret = clean;
            }
        }
    }
    if let Some(e) = v.get("email").filter(|e| e.is_object()) {
        let mut e = e.clone();
        let kept = e["password"] == json!(MASK);
        if kept {
            e["password"] = json!(i
                .email
                .as_ref()
                .map(|x| x.password.clone())
                .unwrap_or_default());
        }
        let mut s: EmailSettings = serde_json::from_value(e).map_err(|x| x.to_string())?;
        s.mailboxes.retain(|m| !m.trim().is_empty());
        if s.mailboxes.is_empty() {
            s.mailboxes = vec!["INBOX".into()];
        }
        if s.imap_port == 0 {
            s.imap_port = if s.tls { 993 } else { 143 };
        }
        let old = i.email.as_ref();
        if kept
            && old.is_some_and(|old| {
                (unreadable || !old.password.is_empty()) && !same_mailbox(old, &s)
            })
        {
            return Err("The mail server changed, so enter its password again".into());
        }
        i.email = Some(s);
    }
    if i.kind == crate::test_invoices::KIND {
        crate::test_invoices::Settings::read(&i.config).map_err(|error| error.to_string())?;
    }
    Ok(())
}

async fn integration_create(
    State(web): S,
    headers: HeaderMap,
    credential: Option<Extension<Credential>>,
    Json(mut v): Json<Value>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let kind = v["kind"].as_str().unwrap_or("plugin").to_string();
    let plugin_id = v["plugin_id"].as_str().unwrap_or("").to_string();
    let plugin_name = web.app.store.read(|s| {
        s.plugins
            .get(&org.id, &plugin_id)
            .filter(|p| package::is_collector(&p.definition))
            .map(|p| p.name.clone())
    });
    if kind == "plugin" && plugin_name.is_none() {
        return Err(bad("Choose a plugin"));
    }
    let mut i = Integration {
        id: new_id(),
        org_id: org.id.clone(),
        name: plugin_name.unwrap_or_else(|| {
            let test = kind == crate::test_invoices::KIND;
            if test { "Test invoices" } else { "Email" }.into()
        }),
        kind: kind.clone(),
        plugin_id,
        config: Default::default(),
        secret_config: Default::default(),
        config_options: Default::default(),
        config_options_at: None,
        credentials: Default::default(),
        email: if kind == "email" {
            Some(EmailSettings {
                imap_port: 993,
                tls: true,
                mailboxes: vec!["INBOX".into()],
                ..Default::default()
            })
        } else {
            None
        },
        // Test invoices are only made when a person wants some.
        in_run_all: kind != crate::test_invoices::KIND,
        fresh_session: false,
        last_run: Default::default(),
        processed: vec![],
        read_again: None,
        created_at: Utc::now(),
    };
    let store = &web.app.store;
    if credential.is_some() {
        if !["plugin", "email", crate::test_invoices::KIND].contains(&kind.as_str()) {
            return Err(bad("Choose the kind plugin, email or test"));
        }
        store.read(|s| check_integration_by_key(s, &i, &mut v))?;
    }
    apply_integration(&mut i, &v, false).map_err(bad)?;
    let saved = store.try_update(|s| {
        if i.kind == "plugin"
            && !s
                .plugins
                .get(&i.org_id, &i.plugin_id)
                .is_some_and(|p| package::is_collector(&p.definition))
        {
            anyhow::bail!("Choose a plugin");
        }
        let out = mask_integration(s, &i);
        s.integrations.push(i);
        Ok(Json(out))
    });
    saved.map_err(bad)
}

async fn integration_patch(
    State(web): S,
    headers: HeaderMap,
    credential: Option<Extension<Credential>>,
    Path(id): Path<String>,
    Json(mut v): Json<Value>,
) -> ApiResult {
    check_integration(&web, &headers, &id)?;
    let mut refused = None;
    let saved = web.app.store.try_update(|s| {
        let index = s.integrations.iter().position(|i| i.id == id);
        let index = index.ok_or_else(|| anyhow::anyhow!("Not found"))?;
        if credential.is_some() {
            // Together with the change, so that nobody saves a password in between.
            let checked = check_integration_by_key(s, &s.integrations[index], &mut v);
            if let Err(refusal) = checked {
                refused = Some(refusal);
                anyhow::bail!("Refused");
            }
        }
        let org = s.integrations[index].org_id.clone();
        let place = crate::secrets::integration_place(&org, &id, "/email/password");
        let unreadable = s.secrets.is_unreadable(&place);
        apply_integration(&mut s.integrations[index], &v, unreadable)
            .map_err(anyhow::Error::msg)?;
        forget_replaced(s, &org, &id, &v);
        let saved = &s.integrations[index];
        Ok(Json(match credential {
            Some(_) => integration_by_key(s, saved),
            None => mask_integration(s, saved),
        }))
    });
    if let Some(refused) = refused {
        return Err(refused);
    }
    let saved = saved.map_err(bad)?;
    if saved["kind"] == crate::test_invoices::KIND {
        web.app
            .store
            .update_documents(|s| crate::test_invoices::apply_permission(s, &id))
            .map_err(storage_failure)?;
    }
    Ok(saved)
}

async fn integration_delete(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    check_integration(&web, &headers, &id)?;
    web.app
        .store
        .update_documents(|s| {
            s.integrations.retain(|i| i.id != id);
            s.missed_mails.retain(|mail| mail.integration_id != id);
            crate::test_invoices::apply_permission(s, &id);
        })
        .map_err(storage_failure)?;
    let _ = web.app.store.remove_profile(&id).await;
    ok()
}

async fn integration_forget(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    check_integration(&web, &headers, &id)?;
    if web.app.live.lock().unwrap().contains_key(&id) {
        return Err(bad("Wait until this integration has finished running"));
    }
    web.app
        .store
        .remove_profile(&id)
        .await
        .map_err(|error| bad(format!("Could not remove the saved sign-in: {error}")))?;
    web.app.store.update(|s| {
        if let Some(i) = s.integrations.iter_mut().find(|i| i.id == id) {
            i.processed.clear();
        }
    });
    ok()
}

#[derive(Deserialize)]
struct ReadAgain {
    /// Empty: all emails since the start date of the integration.
    #[serde(default)]
    since: String,
}

/// The next run reads emails again that BillCraft has already seen.
async fn read_mails_again(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<ReadAgain>,
) -> ApiResult {
    check_integration(&web, &headers, &id)?;
    if web.app.live.lock().unwrap().contains_key(&id) {
        return Err(bad("Wait until this integration has finished running"));
    }
    let since = body.since.trim();
    if !since.is_empty() && chrono::NaiveDate::parse_from_str(since, "%Y-%m-%d").is_err() {
        return Err(bad("The date must look like 2025-01-31"));
    }
    web.app.store.update(|s| {
        let mut integrations = s.integrations.iter_mut();
        let integration = integrations
            .find(|i| i.id == id && i.kind == "email")
            .ok_or_else(|| err(StatusCode::NOT_FOUND, "Integration not found"))?;
        let mut orgs = s.organizations.iter();
        let first = orgs
            .find(|org| org.id == integration.org_id)
            .map_or("", |org| &org.skip_before);
        if !since.is_empty() && since < first {
            return Err(bad(format!(
                "This organization skips documents from before {first}"
            )));
        }
        if since.is_empty() {
            integration.processed.clear();
        }
        integration.read_again = (!since.is_empty()).then(|| crate::email::ReadAgain {
            since: since.into(),
            ..Default::default()
        });
        Ok(())
    })?;
    ok()
}

/// Emails that point to an invoice, but brought no file. The newest is first.
async fn missed_mails(State(web): S, headers: HeaderMap) -> ApiResult {
    let org = org_of(&web, &headers)?;
    let mut mails = web.app.store.read(|s| {
        let mails = s.missed_mails.iter();
        mails
            .filter(|mail| mail.org_id == org.id && !mail.dismissed)
            .filter(|mail| !crate::payment_reminder::tells(s, mail))
            .cloned()
            .collect::<Vec<_>>()
    });
    mails.sort_by(|a, b| b.date.cmp(&a.date));
    Ok(Json(json!(mails)))
}

async fn missed_mail_dismiss(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let known = web.app.store.update(|s| {
        let mut mails = s.missed_mails.iter_mut();
        let mail = mails.find(|mail| mail.id == id && mail.org_id == org.id);
        mail.map(|mail| mail.dismissed = true).is_some()
    });
    if !known {
        return Err(err(StatusCode::NOT_FOUND, "Not found"));
    }
    ok()
}

async fn integration_run(
    State(web): S,
    headers: HeaderMap,
    caller: Option<Extension<Caller>>,
    Path(id): Path<String>,
) -> ApiResult {
    let org = check_integration(&web, &headers, &id)?;
    let run = web
        .app
        .start_run(
            "force",
            "manual",
            Some(vec![id]),
            has_right(&caller, "integrations:change"),
            Some(org.id),
        )
        .map_err(run_error)?;
    Ok(Json(json!({"run": run})))
}

/// "Test sign-in": open the site, sign in (with the saved sign-in or by hand in the live view) and
/// stop there, without collecting.
async fn integration_test_sign_in(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    let org = check_integration(&web, &headers, &id)?;
    let run = web
        .app
        .start_run("sign-in", "manual", Some(vec![id]), true, Some(org.id))
        .map_err(run_error)?;
    Ok(Json(json!({"run": run})))
}

/// "Load choices": sign in and run the plugin's "getConfigOptions" steps, without collecting.
async fn integration_load_options(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    let org = check_integration(&web, &headers, &id)?;
    let problem = web.app.store.read(|s| {
        let Some(i) = s.integrations.iter().find(|i| i.id == id) else {
            return Some(err(StatusCode::NOT_FOUND, "Integration not found"));
        };
        if i.kind != "plugin" {
            return Some(bad("Only website integrations have choices to load"));
        }
        let has_steps = s.plugins.get(&i.org_id, &i.plugin_id).is_some_and(|p| {
            package::is_collector(&p.definition)
                && p.definition["getConfigOptions"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty())
        });
        (!has_steps).then(|| bad("This plugin has no choices to load"))
    });
    if let Some(problem) = problem {
        return Err(problem);
    }
    let run = web
        .app
        .start_run("options", "manual", Some(vec![id]), true, Some(org.id))
        .map_err(run_error)?;
    Ok(Json(json!({"run": run})))
}

#[derive(Deserialize)]
struct ChooseBody {
    prompt: String,
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    cancel: bool,
}

/// The person answered a running plugin's question (promptOptionSelection): a value, or cancel.
async fn integration_choose(
    State(web): S,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    Json(b): Json<ChooseBody>,
) -> ApiResult {
    check_running(&web, &caller, &id)?;
    let value = if b.cancel {
        None
    } else {
        Some(b.value.ok_or_else(|| bad("Choose a value"))?)
    };
    web.app
        .answer_choice(&id, &b.prompt, value)
        .map_err(|e| err(StatusCode::CONFLICT, e))?;
    ok()
}

/// Another server must not get the saved password.
fn same_mailbox(old: &EmailSettings, new: &EmailSettings) -> bool {
    (&old.imap_server, old.imap_port, old.tls) == (&new.imap_server, new.imap_port, new.tls)
}

/// Signs in with the entered settings, before they are saved. A saved password stays hidden, so the
/// request then names its integration.
async fn email_test(State(web): S, headers: HeaderMap, Json(v): Json<Value>) -> ApiResult {
    let id = v["integration"].as_str().map(str::to_owned);
    let mut s: EmailSettings = serde_json::from_value(v).map_err(bad)?;
    if s.password == MASK {
        let org = org_for_write(&web, &headers)?;
        let saved = web.app.store.read(|state| {
            let mut integrations = state.integrations.iter();
            let found = integrations.find(|i| i.org_id == org.id && Some(&i.id) == id.as_ref());
            found.and_then(|i| i.email.clone())
        });
        s.password = saved
            .filter(|old| same_mailbox(old, &s) && !old.password.is_empty())
            .map(|old| old.password)
            .ok_or_else(|| bad("Enter the password again to test the connection"))?;
    }
    match crate::email::test(&s).await {
        Ok(boxes) => Ok(Json(json!({"ok": true, "mailboxes": boxes}))),
        Err(e) => Err(bad(format!("{e:#}"))),
    }
}

// ---------- plugins ----------

/// What the sender may know about plugins.
struct PluginViewer {
    admin: bool,
    /// Versions, sources by name, and what the plugin may reach.
    plugins: bool,
    /// The settings that an integration of each collector needs.
    integrations: bool,
}

impl PluginViewer {
    fn new(caller: &Option<Extension<Caller>>, credential: &Option<Extension<Credential>>) -> Self {
        let key = |scopes: &[&str]| {
            let key = credential.as_ref();
            key.is_some_and(|key| scopes.iter().any(|scope| key.has(scope)))
        };
        Self {
            admin: is_admin(caller),
            plugins: has_right(caller, "plugins:read") || key(&["plugins:read", "plugins:change"]),
            integrations: has_right(caller, "integrations:read")
                || key_reads_integrations(credential),
        }
    }

    fn sees(&self, plugin: &PluginEntry, included: bool, managed: bool) -> Value {
        let mut p = plugin.clone();
        let conflict = (!included)
            .then(|| crate::plugin_store::included::conflict(&p))
            .flatten();
        p.original_definition = None;
        // The config fields "getConfigOptions" offers choices for, so the settings form
        // doesn't repeat the walk.
        let collector = package::is_collector(&p.definition);
        p.wasm_module = Default::default();
        let mut v = json!(p);
        v["collector"] = json!(collector);
        v["included"] = json!(included);
        v["replaced"] = json!(!included && crate::plugin_store::included::replaces(&p.definition));
        if let Some(conflict) = conflict {
            v["conflict"] = json!(conflict);
        }
        v["kind"] = json!(package::catalog_kind(&p.definition, false));
        // Whether people with the right, and keys, may update and delete it.
        v["managed"] = json!(managed);
        if collector && self.integrations {
            v["option_keys"] = json!(crate::plugin::option_keys(
                &p.definition["getConfigOptions"]
            ));
        }
        if self.admin {
            return v;
        }
        // Enough for names and pictures, without where a plugin comes from or how it works.
        let mut fields = vec![
            "id",
            "name",
            "homepage",
            "definition",
            "collector",
            "included",
            "replaced",
            "kind",
            "option_keys",
        ];
        if self.plugins {
            fields.extend([
                "description",
                "version",
                "latest_version",
                "is_modified",
                "source_category",
                "source_file",
                "conflict",
                "managed",
            ]);
        }
        keep(&mut v, &fields);
        // The manifest of other plugins says what they may reach. That of a collector is its code.
        if collector || !self.plugins {
            // The form of an integration also needs the settings of its plugin.
            let form = (self.integrations && collector).then_some("configSchema");
            let shown = ["id", "name", "kind", "translations"];
            let shown: Vec<_> = shown.into_iter().chain(form).collect();
            keep(&mut v["definition"], &shown);
        }
        v
    }

    /// The answer to a change of a plugin.
    fn changed(&self, web: &Web, plugin: PluginEntry) -> Value {
        if self.admin {
            return plugin_response(plugin);
        }
        let managed = web
            .app
            .store
            .read(|s| crate::plugin_store::managed(&s.settings, &plugin));
        self.sees(&plugin, false, managed)
    }
}

async fn plugins(
    State(web): S,
    headers: HeaderMap,
    caller: Option<Extension<Caller>>,
    credential: Option<Extension<Credential>>,
) -> ApiResult {
    let org = org_of(&web, &headers)?;
    let viewer = PluginViewer::new(&caller, &credential);
    let mut plugins = web.app.store.read(|s| {
        let included = s.included_plugins.iter();
        let included = included.map(|p| viewer.sees(p, true, false));
        let installed = s.plugins.of(&org.id);
        let installed =
            installed.map(|p| viewer.sees(p, false, crate::plugin_store::managed(&s.settings, p)));
        included.chain(installed).collect::<Vec<_>>()
    });
    for plugin in &mut plugins {
        if viewer.plugins && plugin["kind"] == "financial-integration" {
            // Only an administrator can delete an ERP plugin with a connection.
            let id = plugin["id"].as_str().unwrap_or_default();
            plugin["connected"] = json!(financial::connects(&web, &org.id, id)?);
        }
    }
    Ok(Json(json!(plugins)))
}

/// People with the right to change plugins, and keys, work with the sources that an administrator
/// chose. What somebody wrote, edited or added by its address stays with administrators, because no
/// source has it.
fn check_managed(
    web: &Web,
    caller: &Option<Extension<Caller>>,
    org: &str,
    id: &str,
) -> Result<(), (StatusCode, Json<Value>)> {
    let managed = |s: &crate::model::State| {
        let plugin = s.plugins.get(org, id);
        plugin.is_none_or(|plugin| crate::plugin_store::managed(&s.settings, plugin))
    };
    if is_admin(caller) || web.app.store.read(managed) {
        return Ok(());
    }
    Err(err(
        StatusCode::FORBIDDEN,
        "Somebody wrote, edited or added this plugin without a source, so only an administrator can change it",
    ))
}

async fn plugin_example() -> Json<Value> {
    Json(crate::plugin::example_plugin())
}

async fn plugin_sources(State(web): S, caller: Option<Extension<Caller>>) -> Json<Value> {
    let sources = web
        .app
        .store
        .read(|s| crate::plugin_store::sources(&s.settings));
    let mut sources = json!(sources);
    if !is_admin(&caller) {
        // An address can be a folder of the server.
        for source in sources.as_array_mut().into_iter().flatten() {
            keep(source, &["id", "name", "source_type"]);
        }
    }
    Json(sources)
}

async fn plugin_source_add(
    State(web): S,
    Json(input): Json<crate::plugin_store::SourceInput>,
) -> ApiResult {
    let source = crate::plugin_store::add_source(&web.app.store, input).map_err(bad)?;
    Ok(Json(json!(source)))
}

async fn plugin_source_delete(State(web): S, Path(id): Path<String>) -> ApiResult {
    crate::plugin_store::remove_source(&web.app.store, &id).map_err(bad)?;
    ok()
}

async fn plugin_source_update(
    State(web): S,
    Path(id): Path<String>,
    Json(input): Json<crate::plugin_store::SourceInput>,
) -> ApiResult {
    let source = crate::plugin_store::update_source(&web.app.store, &id, input).map_err(bad)?;
    Ok(Json(json!(source)))
}

async fn plugin_catalog(
    State(web): S,
    headers: HeaderMap,
    caller: Option<Extension<Caller>>,
    Query(query): Query<CatalogQuery>,
) -> ApiResult {
    let org = org_of(&web, &headers)?;
    let (store, refresh) = (&web.app.store, query.refresh);
    let source = query.source.as_deref().unwrap_or("official");
    let found = crate::plugin_store::catalog_response(store, &org.id, source, refresh).await;
    if is_admin(&caller) || source == crate::export::package::SOURCE {
        return found.map(Json).map_err(bad);
    }
    // Only administrators see where their sources are. The log has the reason.
    let mut found = found.map_err(|_| bad("BillCraft could not read this plugin source"))?;
    for plugin in found["plugins"].as_array_mut().into_iter().flatten() {
        if let Some(plugin) = plugin.as_object_mut() {
            plugin.remove("location");
        }
    }
    Ok(Json(found))
}

#[derive(Deserialize)]
struct CatalogQuery {
    source: Option<String>,
    #[serde(default)]
    refresh: bool,
}

#[derive(Deserialize)]
struct PendingQuery {
    /// Asks for a newer catalog first, which can take long.
    #[serde(default)]
    fetch: bool,
}

/// Updates of the installed plugins, and the approvals that earlier updates wait for, in every
/// organization that the person sees.
async fn plugins_pending(
    State(web): S,
    Extension(caller): Extension<Caller>,
    Query(query): Query<PendingQuery>,
) -> ApiResult {
    // Only the official catalog is read from the internet here. Other sources count when a person
    // checks for updates.
    let allowed = web.app.store.read(|s| s.settings.check_for_updates);
    let fetch = query.fetch && allowed;
    let pending =
        crate::plugin_store::pending::pending(&web.app.store, |org| caller.sees(org), fetch).await;
    let mut pending = pending.map_err(storage_failure)?;
    if caller.role() != Role::Admin {
        // The others are for administrators, see `check_managed`.
        web.app.store.read(|s| {
            pending.updates.retain(|update| {
                let plugin = s.plugins.get(&update.organization.id, &update.id);
                plugin.is_some_and(|plugin| crate::plugin_store::managed(&s.settings, plugin))
            })
        });
    }
    Ok(Json(json!(pending)))
}

fn plugin_response(mut plugin: PluginEntry) -> Value {
    plugin.wasm_module = Default::default();
    json!(plugin)
}

/// What people see if a source fails. Only administrators know where it is.
fn source_error(
    caller: &Option<Extension<Caller>>,
    error: anyhow::Error,
) -> (StatusCode, Json<Value>) {
    if !is_admin(caller) && error.is::<crate::plugin_store::GitFailed>() {
        return bad("BillCraft could not read this plugin source");
    }
    install_error(error)
}

/// Unconfirmed terms are a conflict (409) that carries what to review and confirm.
fn install_error(error: anyhow::Error) -> (StatusCode, Json<Value>) {
    match error.downcast_ref::<crate::plugin_store::TermsReview>() {
        Some(review) => (
            StatusCode::CONFLICT,
            Json(json!({"error": review.to_string(), "terms_review": review})),
        ),
        None => bad(error),
    }
}

async fn plugin_install(
    State(web): S,
    headers: HeaderMap,
    caller: Option<Extension<Caller>>,
    credential: Option<Extension<Credential>>,
    Json(body): Json<crate::plugin_store::InstallRequest>,
) -> ApiResult {
    let org = org_for_plugins(&web, &headers)?;
    let terms = || {
        err(
            StatusCode::FORBIDDEN,
            "This plugin has terms that only a person can accept, in the web interface",
        )
    };
    if credential.is_some() && body.confirmation.accept_terms {
        return Err(terms());
    }
    let plugin = crate::plugin_store::install_selected(&web.app.store, &org.id, body)
        .await
        .map_err(|error| match credential {
            Some(_) if error.is::<crate::plugin_store::TermsReview>() => terms(),
            _ => source_error(&caller, error),
        })?;
    requeue_unblocked(&web.app);
    let viewer = PluginViewer::new(&caller, &credential);
    Ok(Json(viewer.changed(&web, plugin)))
}

#[derive(Deserialize)]
struct ImportBody {
    url: String,
    #[serde(flatten)]
    confirmation: crate::plugin_store::TermsConfirmation,
}

async fn plugin_import(
    State(web): S,
    headers: HeaderMap,
    Json(body): Json<ImportBody>,
) -> ApiResult {
    let org = org_for_plugins(&web, &headers)?;
    let plugin =
        crate::plugin_store::import(&web.app.store, &org.id, &body.url, &body.confirmation)
            .await
            .map_err(install_error)?;
    requeue_unblocked(&web.app);
    Ok(Json(plugin_response(plugin)))
}

#[derive(Deserialize)]
struct PluginBody {
    definition: Value,
}

async fn plugin_save(State(web): S, headers: HeaderMap, Json(body): Json<PluginBody>) -> ApiResult {
    let org = org_for_plugins(&web, &headers)?;
    let plugin =
        crate::plugin_store::save(&web.app.store, &org.id, None, body.definition).map_err(bad)?;
    Ok(Json(plugin_response(plugin)))
}

async fn plugin_edit(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<PluginBody>,
) -> ApiResult {
    let org = org_for_plugins(&web, &headers)?;
    let plugin = crate::plugin_store::save(&web.app.store, &org.id, Some(&id), body.definition)
        .map_err(bad)?;
    Ok(Json(plugin_response(plugin)))
}

#[derive(Deserialize)]
struct PluginPreviewQuery {
    operation: String,
    version: Option<String>,
    sha256: Option<String>,
}

async fn plugin_preview(
    State(web): S,
    headers: HeaderMap,
    caller: Option<Extension<Caller>>,
    Path(id): Path<String>,
    Query(query): Query<PluginPreviewQuery>,
) -> ApiResult {
    let org = org_of(&web, &headers)?;
    check_managed(&web, &caller, &org.id, &id)?;
    let update = match query.operation.as_str() {
        "update" => true,
        "reset" => false,
        _ => return Err(bad("Choose update or reset")),
    };
    let preview = crate::plugin_store::preview_selected(
        &web.app.store,
        &org.id,
        &id,
        update,
        query.version.as_deref(),
        query.sha256.as_deref(),
    )
    .await
    .map_err(|error| source_error(&caller, error))?;
    let mut preview = json!(preview);
    let collector = web.app.store.read(|s| {
        let plugin = s.plugins.get(&org.id, &id);
        plugin.is_none_or(|plugin| package::is_collector(&plugin.definition))
    });
    if collector && !is_admin(&caller) {
        // The manifest of a collector is its code.
        preview.as_object_mut().expect("an object").remove("diff");
    }
    Ok(Json(preview))
}

#[derive(Deserialize)]
struct ResetQuery {
    token: Option<String>,
}

async fn plugin_reset(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<ResetQuery>,
) -> ApiResult {
    let org = org_for_plugins(&web, &headers)?;
    let plugin = crate::plugin_store::reset(&web.app.store, &org.id, &id, query.token.as_deref())
        .map_err(bad)?;
    Ok(Json(plugin_response(plugin)))
}

async fn plugin_check(
    State(web): S,
    headers: HeaderMap,
    caller: Option<Extension<Caller>>,
    credential: Option<Extension<Credential>>,
    Path(id): Path<String>,
) -> ApiResult {
    let org = org_for_plugins(&web, &headers)?;
    check_managed(&web, &caller, &org.id, &id)?;
    let checked = crate::plugin_store::check_for_updates(&web.app.store, &org.id, &id)
        .await
        .map_err(|error| source_error(&caller, error))?;
    let viewer = PluginViewer::new(&caller, &credential);
    let mut response = viewer.changed(&web, checked.plugin);
    if let Some(warning) = checked.catalog_warning {
        response["catalog_warning"] = json!(warning);
    }
    if let Some(blocked) = checked.blocked_update {
        response["blocked_update"] = json!(blocked);
    }
    Ok(Json(response))
}

#[derive(Deserialize)]
struct UpdateBody {
    version: String,
    token: Option<String>,
}

async fn plugin_update(
    State(web): S,
    headers: HeaderMap,
    caller: Option<Extension<Caller>>,
    credential: Option<Extension<Credential>>,
    Path(id): Path<String>,
    Json(body): Json<UpdateBody>,
) -> ApiResult {
    let org = org_for_plugins(&web, &headers)?;
    check_managed(&web, &caller, &org.id, &id)?;
    let approves = is_admin(&caller) || has_right(&caller, "plugins:approve");
    let plugin = crate::plugin_store::update(
        &web.app.store,
        &org.id,
        &id,
        &body.version,
        body.token.as_deref(),
        approves && credential.is_none(),
    )
    .await
    .map_err(|error| source_error(&caller, error))?;
    let viewer = PluginViewer::new(&caller, &credential);
    Ok(Json(viewer.changed(&web, plugin)))
}

#[derive(Deserialize)]
struct CopyBody {
    organization: String,
    /// Confirms the differences to the plugin that the copy replaces.
    token: Option<String>,
}

async fn plugin_copy(
    State(web): S,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<CopyBody>,
) -> ApiResult {
    let org = org_for_plugins(&web, &headers)?;
    if !caller.sees(&body.organization) {
        return Err(err(StatusCode::NOT_FOUND, "Unknown organization"));
    }
    let (store, to) = (&web.app.store, &body.organization);
    let copied = crate::plugin_store::copy(store, &org.id, &id, to, body.token.as_deref());
    Ok(Json(json!(copied.map_err(bad)?)))
}

async fn plugin_delete(
    State(web): S,
    headers: HeaderMap,
    caller: Option<Extension<Caller>>,
    Path(id): Path<String>,
) -> ApiResult {
    let org = org_for_plugins(&web, &headers)?;
    check_managed(&web, &caller, &org.id, &id)?;
    if !is_admin(&caller) && financial::connects(&web, &org.id, &id)? {
        return Err(err(
            StatusCode::FORBIDDEN,
            "This plugin has an ERP connection, so only an administrator can delete it",
        ));
    }
    crate::plugin_store::delete(&web.app.store, &org.id, &id).map_err(bad)?;
    ok()
}

// ---------- destinations ----------

fn mask_destination(state: &crate::model::State, d: &Destination) -> Value {
    use crate::export::package as exporter;
    let mut v = serde_json::to_value(d).unwrap_or_default();
    v["exporter_id"] = json!(exporter::legacy_id(&d.kind));
    if let Some(fields) = v.as_object_mut() {
        fields.remove("secret_fields");
        fields.remove("exporter_grant");
    }
    let Ok((_, manifest)) = exporter::resolve(state, d) else {
        v["fields"] = json!({});
        v["exporter_error"] = json!("The exporter for this destination is not installed");
        return v;
    };
    if let Some(fields) = v["fields"].as_object_mut() {
        fields.retain(|key, _| {
            manifest.fields.iter().any(|field| field.key == *key)
                || (matches!(manifest.host_capability, exporter::Access::Folder { .. })
                    && matches!(
                        key.as_str(),
                        "patternMode" | "subPathPattern" | "filePattern"
                    ))
        });
        for (key, value) in fields {
            let empty = value.is_null()
                || value.as_str().is_some_and(str::is_empty)
                || value.as_object().is_some_and(serde_json::Map::is_empty);
            let place = crate::secrets::destination_place(&d.org_id, &d.id, key);
            if state.secrets.is_unreadable(&place) {
                *value = json!(MASK);
                continue;
            }
            if empty {
                continue;
            }
            let mut fields = manifest.fields.iter();
            if d.secret_fields.contains(key)
                || fields.any(|field| field.key == *key && field.kind.secret())
                || crate::secrets::credential_url(value)
            {
                *value = json!(MASK);
            }
        }
    }
    if exporter::approved(&manifest, d).is_err() {
        v["exporter_error"] =
            json!("Exporter access changed. Review and save the destination settings");
    }
    v
}

async fn destinations(
    State(web): S,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> ApiResult {
    let org = org_of(&web, &headers)?;
    Ok(Json(json!(web.app.store.read(|s| {
        let mut failed = std::collections::HashMap::<&str, usize>::new();
        for doc in &s.documents {
            if doc.org_id == org.id && doc.deleted_at.is_none() {
                for (id, export) in &doc.exports {
                    if export.status == "failed" {
                        *failed.entry(id).or_default() += 1;
                    }
                }
            }
        }
        s.destinations
            .iter()
            .filter(|d| d.org_id == org.id)
            .map(|d| {
                let mut listed = mask_destination(s, d);
                if caller.role() != Role::Admin {
                    // How a destination is set up is for administrators.
                    keep(
                        &mut listed,
                        &[
                            "id",
                            "org_id",
                            "type",
                            "exporter_id",
                            "name",
                            "enabled",
                            "manual_only",
                            "start_date",
                            "document_types",
                            "booking",
                            "exporter_error",
                        ],
                    );
                }
                listed["failed_exports"] = json!(failed.get(d.id.as_str()).unwrap_or(&0));
                listed
            })
            .collect::<Vec<_>>()
    }))))
}

fn apply_destination(d: &mut Destination, v: &Value) -> anyhow::Result<()> {
    if let Some(n) = v.get("name").and_then(Value::as_str) {
        d.name = n.trim().into();
    }
    if let Some(b) = v.get("enabled").and_then(Value::as_bool) {
        d.enabled = b;
    }
    if let Some(b) = v.get("manual_only").and_then(Value::as_bool) {
        d.manual_only = b;
    }
    if let Some(s) = v.get("start_date").and_then(Value::as_str) {
        anyhow::ensure!(
            s.is_empty() || chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok(),
            "The start date must look like 2025-01-31"
        );
        d.start_date = s.into();
    }
    if let Some(t) = v.get("document_types").and_then(Value::as_array) {
        d.document_types = t
            .iter()
            .filter_map(|x| x.as_str().map(String::from))
            .collect();
    }
    Ok(())
}

async fn configure_destination(
    store: &crate::store::Store,
    dest: &mut Destination,
    manifest: crate::export::package::Manifest,
    fields: &Value,
) -> anyhow::Result<()> {
    use crate::export::package::Access;
    let before = dest.fields.clone();
    if let Some(fields) = fields.as_object() {
        for (key, value) in fields {
            let field = manifest.fields.iter().find(|field| field.key == *key);
            anyhow::ensure!(
                field.is_some()
                    || (matches!(manifest.host_capability, Access::Folder { .. })
                        && matches!(
                            key.as_str(),
                            "patternMode" | "subPathPattern" | "filePattern"
                        )),
                "Unknown exporter setting {key}"
            );
            if value != &json!(MASK) {
                dest.fields.insert(key.clone(), value.clone());
            }
        }
    }
    if sends_elsewhere(&manifest.host_capability, &before, &dest.fields) {
        for field in manifest.fields.iter().filter(|field| field.kind.secret()) {
            let value = before.get(&field.key).filter(|value| !is_empty(value));
            anyhow::ensure!(
                value.is_none() || !kept(fields, &field.key),
                "The address changed, so enter {} again or clear it",
                field.label
            );
        }
    }
    for field in &manifest.fields {
        if field.kind.secret() {
            dest.secret_fields.insert(field.key.clone());
        }
        if field.required && !field.kind.secret() {
            anyhow::ensure!(
                dest.fields
                    .get(&field.key)
                    .is_some_and(|value| !value.is_null()
                        && value.as_str().is_none_or(|value| !value.trim().is_empty())),
                "Enter {}",
                field.label
            );
        }
    }
    dest.exporter_grant = Some(manifest.grant(dest));
    crate::export::dispatch(
        store,
        dest,
        manifest,
        crate::export::runtime::Operation::Validate,
        &[],
        &Default::default(),
    )
    .await?;
    Ok(())
}

fn new_destination(org: &Organization, v: &Value) -> Destination {
    Destination {
        id: new_id(),
        org_id: org.id.clone(),
        kind: v["type"].as_str().unwrap_or("").into(),
        name: String::new(),
        enabled: true,
        manual_only: false,
        start_date: String::new(),
        document_types: vec![],
        fields: Default::default(),
        secret_fields: Default::default(),
        exporter_grant: None,
        booking: None,
        created_at: Utc::now(),
    }
}

async fn destination_create(State(web): S, headers: HeaderMap, Json(v): Json<Value>) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let mut dest = new_destination(&org, &v);
    let store = &web.app.store;
    let (entry, manifest) = crate::export::plan(store, &dest).map_err(bad)?;
    check_exporter_version(&v, &entry, false)?;
    dest.name = manifest.name.clone();
    apply_destination(&mut dest, &v).map_err(bad)?;
    configure_booking(store, &mut dest, &v).map_err(bad)?;
    configure_destination(store, &mut dest, manifest, &v["fields"])
        .await
        .map_err(bad)?;
    store
        .try_update(|s| {
            check_destination_update(s, &dest, &entry, None)?;
            let value = mask_destination(s, &dest);
            s.destinations.push(dest);
            Ok(Json(value))
        })
        .map_err(bad)
}

fn configure_booking(
    store: &crate::store::Store,
    dest: &mut Destination,
    v: &Value,
) -> anyhow::Result<()> {
    if let Some(booking) = v.get("booking") {
        store.read(|s| crate::export::booking::configure(s, dest, booking, Utc::now()))?;
    }
    if dest.booking.is_some() {
        // It receives whole months, not single invoices.
        dest.manual_only = true;
    }
    Ok(())
}

fn check_exporter_version(
    body: &Value,
    entry: &PluginEntry,
    approval_required: bool,
) -> Result<(), (StatusCode, Json<Value>)> {
    let version = body.get("exporter_version").and_then(Value::as_str);
    if (version.is_some() || approval_required) && version != Some(entry.version.as_str()) {
        return Err(err(
            StatusCode::CONFLICT,
            "Review the installed exporter and reopen destination settings",
        ));
    }
    Ok(())
}

fn check_destination_update(
    state: &crate::model::State,
    dest: &Destination,
    entry: &PluginEntry,
    previous: Option<&Destination>,
) -> anyhow::Result<()> {
    let (current, manifest) = crate::export::package::resolve(state, dest)?;
    anyhow::ensure!(
        current.definition == entry.definition,
        "The exporter changed. Reopen destination settings"
    );
    let org = state
        .organizations
        .iter()
        .find(|org| org.id == dest.org_id)
        .ok_or_else(|| anyhow::anyhow!("Unknown organization"))?;
    if dest.booking.is_some() {
        crate::export::booking::validate(state, dest, &manifest.host_capability)?;
    } else if matches!(
        manifest.host_capability,
        crate::export::package::Access::Folder { .. }
    ) {
        let pattern = crate::export::pattern_for(dest, org);
        if previous.is_none_or(|old| {
            old.booking.is_some() || pattern != crate::export::pattern_for(old, org)
        }) {
            validate_org_pattern(state, &org.id, &pattern)
                .map_err(|error| anyhow::anyhow!("{error}"))?;
        }
    }
    Ok(())
}

/// Whether the request leaves a saved setting as it is.
fn kept(request: &Value, key: &str) -> bool {
    request.get(key).is_none_or(|value| value == MASK)
}

fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Object(entries) => entries.is_empty(),
        _ => false,
    }
}

/// Whether the exporter now sends to another server than with the earlier settings.
fn sends_elsewhere(
    access: &crate::export::package::Access,
    before: &BTreeMap<String, Value>,
    after: &BTreeMap<String, Value>,
) -> bool {
    let crate::export::package::Access::Http { endpoints } = access else {
        return false;
    };
    let origin = |fields: &BTreeMap<String, Value>, key: &str| {
        let url = fields.get(key).and_then(Value::as_str)?;
        Some(reqwest::Url::parse(url.trim()).ok()?.origin())
    };
    let mut fields = endpoints.values().filter_map(|e| e.url_field.as_deref());
    fields.any(|key| origin(before, key) != origin(after, key))
}

/// Saved settings that cannot be read and that the request does not replace.
fn unreadable_fields(
    store: &crate::store::Store,
    dest: &Destination,
    request: &Value,
) -> Vec<String> {
    store.read(|state| {
        let keys = dest.fields.keys().filter(|key| kept(request, key));
        keys.filter(|key| is_unreadable_field(state, dest, key))
            .cloned()
            .collect()
    })
}

fn unreadable_error(fields: &[String]) -> (StatusCode, Json<Value>) {
    bad(format!(
        "BillCraft cannot read these saved settings: {}. Enter them again, or provide their encryption key and restart BillCraft",
        fields.join(", ")
    ))
}

fn is_unreadable_field(state: &crate::model::State, dest: &Destination, key: &str) -> bool {
    let place = crate::secrets::destination_place(&dest.org_id, &dest.id, key);
    state.secrets.is_unreadable(&place)
}

fn changes_fields(store: &crate::store::Store, dest: &Destination, request: &Value) -> bool {
    let mut fields = request.as_object().into_iter().flatten();
    store.read(|state| {
        fields.any(|(key, value)| {
            let changed = dest.fields.get(key) != Some(value);
            value != MASK && (changed || is_unreadable_field(state, dest, key))
        })
    })
}

async fn destination_patch(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(v): Json<Value>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let store = &web.app.store;
    let previous = saved_destination(store, &org, &id)?;
    let mut dest = previous.clone();
    apply_destination(&mut dest, &v).map_err(bad)?;
    configure_booking(store, &mut dest, &v).map_err(bad)?;
    let unreadable = unreadable_fields(store, &previous, &v["fields"]);
    let changed =
        dest.booking != previous.booking || changes_fields(store, &previous, &v["fields"]);
    if changed && !unreadable.is_empty() {
        return Err(unreadable_error(&unreadable));
    }
    // Without all settings, the exporter cannot check them. Other changes are still possible.
    let configure = unreadable.is_empty() && v.get("fields").is_some();
    let entry = if configure || dest.booking != previous.booking {
        let (entry, manifest) = crate::export::plan(store, &dest).map_err(bad)?;
        check_exporter_version(
            &v,
            &entry,
            crate::export::package::approved(&manifest, &previous).is_err(),
        )?;
        configure_destination(store, &mut dest, manifest, &v["fields"])
            .await
            .map_err(bad)?;
        Some(entry)
    } else {
        None
    };
    let saved = store
        .try_update(|s| {
            let index = s
                .destinations
                .iter()
                .position(|d| d == &previous)
                .ok_or_else(|| anyhow::anyhow!("The destination changed. Reopen its settings"))?;
            if let Some(entry) = &entry {
                check_destination_update(s, &dest, entry, Some(&previous))?;
            }
            for (key, value) in v["fields"].as_object().into_iter().flatten() {
                if value != MASK {
                    let place = crate::secrets::destination_place(&org.id, &id, key);
                    s.secrets.forget(&place);
                }
            }
            let value = mask_destination(s, &dest);
            s.destinations[index] = dest;
            Ok(Json(value))
        })
        .map_err(bad)?;
    // An exporter that was installed while the destination was off skipped its invoices.
    requeue_unblocked(&web.app);
    Ok(saved)
}

async fn destination_delete(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let removed = web
        .app
        .store
        .try_update(|s| {
            let count = s.destinations.len();
            s.destinations
                .retain(|d| !(d.id == id && d.org_id == org.id));
            Ok(s.destinations.len() < count)
        })
        .map_err(bad)?;
    if !removed {
        return Err(err(StatusCode::NOT_FOUND, "Destination not found"));
    }
    let db = web.app.store.db.lock().unwrap_or_else(|e| e.into_inner());
    crate::export::booking::storage::remove_destination(&db, &org.id, &id)
        .map_err(|error| storage_failure(error.into()))?;
    drop(db);
    ok()
}

fn saved_destination(
    store: &crate::store::Store,
    org: &Organization,
    id: &str,
) -> Result<Destination, (StatusCode, Json<Value>)> {
    let saved = store.read(|s| {
        let mut destinations = s.destinations.iter();
        destinations
            .find(|d| d.id == id && d.org_id == org.id)
            .cloned()
    });
    saved.ok_or_else(|| err(StatusCode::NOT_FOUND, "Destination not found"))
}

async fn destination_test(State(web): S, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let store = &web.app.store;
    let dest = saved_destination(store, &org, &id)?;
    let (_, manifest) = crate::export::plan(store, &dest).map_err(bad)?;
    run_destination_test(store, &dest, manifest).await
}

/// Tries the entered settings of a new or a saved destination, and saves nothing.
async fn destination_try(State(web): S, headers: HeaderMap, Json(v): Json<Value>) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let store = &web.app.store;
    let mut dest = match v["id"].as_str() {
        Some(id) => saved_destination(store, &org, id)?,
        None => new_destination(&org, &v),
    };
    let unreadable = unreadable_fields(store, &dest, &v["fields"]);
    if !unreadable.is_empty() {
        return Err(unreadable_error(&unreadable));
    }
    let (entry, manifest) = crate::export::plan(store, &dest).map_err(bad)?;
    // The person sees what this version of the exporter may access.
    check_exporter_version(&v, &entry, true)?;
    configure_destination(store, &mut dest, manifest.clone(), &v["fields"])
        .await
        .map_err(bad)?;
    run_destination_test(store, &dest, manifest).await
}

async fn run_destination_test(
    store: &crate::store::Store,
    dest: &Destination,
    manifest: crate::export::package::Manifest,
) -> ApiResult {
    let message = crate::export::dispatch(
        store,
        dest,
        manifest,
        crate::export::runtime::Operation::Test,
        &[],
        &Default::default(),
    )
    .await
    .and_then(crate::export::runtime::Report::shared)
    .map_err(bad)?;
    Ok(Json(json!({"ok": true, "message": message})))
}

#[derive(Deserialize)]
struct PatternPreview {
    #[serde(flatten)]
    pattern: ExportPattern,
    /// The pattern is for the export by bank booking month.
    #[serde(default)]
    booking: bool,
}

async fn export_preview(
    State(web): S,
    headers: HeaderMap,
    Json(body): Json<PatternPreview>,
) -> ApiResult {
    let p = body.pattern;
    let org = org_of(&web, &headers)?;
    let sample = web.app.store.read(|s| {
        s.documents
            .iter()
            .rev()
            .find(|d| d.deleted_at.is_none() && d.org_id == org.id)
            .cloned()
    });
    let sample_invoice = sample.is_some();
    let doc = sample.unwrap_or_else(|| Document {
        id: "a1b2c3".into(),
        org_id: org.id.clone(),
        doc_type: "invoice".into(),
        date: Utc::now().format("%Y-%m-%d").to_string(),
        vendor: "Acme Hosting".into(),
        vendor_id: None,
        invoice_id: "INV-2026-0042".into(),
        amount: Some(19.99),
        currency: Some("EUR".into()),
        note: String::new(),
        provider: "local".into(),
        integration_id: None,
        status: DocStatus::Accepted,
        created_at: Utc::now(),
        deleted_at: None,
        exported_at: None,
        pdf_file: String::new(),
        pdf_sha256: String::new(),
        invoice_details: Default::default(),
        payment_review: None,
        email: None,
        metadata: Default::default(),
        exports: Default::default(),
        run_id: None,
        tags: Default::default(),
        type_check: None,
        same_invoice: None,
        accepted_by_person: false,
        auto_accepted: false,
    });
    let classification = web
        .app
        .store
        .read(|s| crate::classification::Classification::of(crate::tags::Catalog::of(s), &doc));
    let path = if body.booking {
        // An example only: the real date and amount come from the bank.
        let date = doc.date.parse().unwrap_or_else(|_| Utc::now().date_naive());
        let paid = format!("{:.2}", doc.amount.unwrap_or(19.99));
        crate::template::booking_path(&doc, date, &paid, &p, &classification)
            .map(|path| format!("{}/{path}", date.format("%Y-%m")))
    } else {
        crate::template::reject_booking_vars(&p)
            .and_then(|()| crate::template::export_path(&doc, &p, &classification))
    }
    .map_err(bad)?;
    Ok(Json(
        json!({"path": path, "sample_invoice": sample_invoice}),
    ))
}

// ---------- runs ----------

async fn run_get(
    State(web): S,
    headers: HeaderMap,
    caller: Option<Extension<Caller>>,
) -> ApiResult {
    // Everyone but administrators sees the runs of one organization, and their logs only with a
    // right.
    if !is_admin(&caller) {
        let org = org_of(&web, &headers)?;
        let latest = if caller.is_some() {
            let current = web.app.current.lock().unwrap().clone();
            web.app.store.read(|s| {
                let own = |run: &RunRecord| run_of_org(run, &s.integrations, &org.id);
                let current = current.as_ref().and_then(own).map(|run| (run, true));
                current.or_else(|| s.runs.iter().find_map(own).map(|run| (run, false)))
            })
        } else {
            web.app.latest_run_for_org(&org.id)
        };
        return Ok(Json(match latest {
            Some((r, running)) => {
                let live: Vec<String> = match has_right(&caller, "integrations:change") {
                    true => {
                        let live = web.app.live.lock().unwrap();
                        let own = r.items.iter().map(|item| &item.integration_id);
                        own.filter(|id| live.contains_key(*id)).cloned().collect()
                    }
                    false => vec![],
                };
                json!({"run": run_view(&r, &caller), "running": running, "live": live})
            }
            None => json!({"run": null, "running": false}),
        }));
    }
    Ok(Json(match web.app.latest_run() {
        Some((r, running)) => {
            let live: Vec<String> = web.app.live.lock().unwrap().keys().cloned().collect();
            json!({"run": r, "running": running, "live": live})
        }
        None => json!({"run": null, "running": false, "live": []}),
    }))
}

#[derive(Deserialize)]
struct RunBody {
    #[serde(default = "smart")]
    mode: String,
    #[serde(default)]
    only: Option<Vec<String>>,
}
fn smart() -> String {
    "smart".into()
}

async fn run_start(
    State(web): S,
    headers: HeaderMap,
    caller: Option<Extension<Caller>>,
    Json(b): Json<RunBody>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let mode = if ["smart", "ready", "force"].contains(&b.mode.as_str()) {
        b.mode
    } else {
        "smart".into()
    };
    if !is_admin(&caller)
        && b.only.as_ref().is_some_and(|ids| {
            !web.app.store.read(|s| {
                ids.iter().all(|id| {
                    s.integrations
                        .iter()
                        .any(|i| i.id == *id && i.org_id == org.id)
                })
            })
        })
    {
        return Err(err(StatusCode::NOT_FOUND, "Integration not found"));
    }
    // Others do not see the live browser window to sign in there.
    let interactive = has_right(&caller, "integrations:change") && mode != "ready";
    let id = web
        .app
        .start_run(&mode, "manual", b.only, interactive, Some(org.id))
        .map_err(run_error)?;
    Ok(Json(json!({"run": id})))
}

async fn run_stop(
    State(web): S,
    headers: HeaderMap,
    caller: Option<Extension<Caller>>,
) -> ApiResult {
    if !is_admin(&caller) {
        let org = org_for_write(&web, &headers)?;
        if !web.app.request_stop_for_org(&org.id) {
            return Err(err(
                StatusCode::NOT_FOUND,
                "No collection for this organization",
            ));
        }
    } else {
        web.app.request_stop();
    }
    ok()
}

/// The part of a run that belongs to an organization. A scheduled run covers all of them.
fn run_of_org(run: &RunRecord, integrations: &[Integration], org: &str) -> Option<RunRecord> {
    if run.org_id == org {
        return Some(run.clone());
    }
    let mut run = run.clone();
    run.items.retain(|item| {
        let mut own = integrations.iter().filter(|i| i.org_id == org);
        own.any(|i| i.id == item.integration_id)
    });
    run.new_documents = run.items.iter().map(|item| item.new).sum();
    (run.org_id.is_empty() && !run.items.is_empty()).then_some(run)
}
/// A run of one organization as the sender may see it.
fn run_view(run: &RunRecord, caller: &Option<Extension<Caller>>) -> Value {
    match has_right(caller, "integrations:read") {
        true => json!(run),
        false => safe_run(run, caller.is_some()),
    }
}

/// A run without its logs. People also see why something needs attention.
fn safe_run(r: &RunRecord, reasons: bool) -> Value {
    let mut run = json!({"id": r.id, "org_id": r.org_id, "started_at": r.started_at, "finished_at": r.finished_at, "mode": r.mode, "new_documents": r.new_documents,
        "items": r.items.iter().map(|i| json!({"integration_id": i.integration_id, "name": i.name, "status": i.status, "found": i.found, "new": i.new})).collect::<Vec<_>>()});
    if reasons {
        for (shown, item) in run["items"]
            .as_array_mut()
            .into_iter()
            .flatten()
            .zip(&r.items)
        {
            shown["reason"] = json!(item.reason);
        }
    }
    run
}
async fn runs(State(web): S, headers: HeaderMap, caller: Option<Extension<Caller>>) -> ApiResult {
    if is_admin(&caller) {
        return Ok(Json(web.app.store.read(|s| json!(s.runs))));
    }
    let org = org_of(&web, &headers)?;
    Ok(Json(web.app.store.read(|s| {
        let runs = s.runs.iter().filter_map(|run| match caller {
            Some(_) => run_of_org(run, &s.integrations, &org.id),
            None => (run.org_id == org.id).then(|| run.clone()),
        });
        json!(runs.map(|run| run_view(&run, &caller)).collect::<Vec<_>>())
    })))
}

// ---------- live browser (sign in from the web interface) ----------

async fn live_screen(
    State(web): S,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> Response {
    if let Err(refused) = check_running(&web, &caller, &id) {
        return refused.into_response();
    }
    let b = web.app.live.lock().unwrap().get(&id).cloned();
    let Some(b) = b else {
        return StatusCode::NOT_FOUND.into_response();
    };
    web.app.touch_viewer(&id);
    match b.screenshot_jpeg().await {
        Ok(img) => (
            [
                (header::CONTENT_TYPE, "image/jpeg"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            img,
        )
            .into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

#[derive(Deserialize)]
struct InputBody {
    kind: String,
    #[serde(default)]
    x: f64,
    #[serde(default)]
    y: f64,
    #[serde(default)]
    text: String,
}

async fn live_input(
    State(web): S,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    Json(b): Json<InputBody>,
) -> ApiResult {
    check_running(&web, &caller, &id)?;
    // Any address would include files of the server and other services in its network.
    if b.kind == "navigate" && caller.role() != Role::Admin {
        return Err(err(
            StatusCode::FORBIDDEN,
            "Only an administrator can open another address in the browser of the server",
        ));
    }
    let browser = web.app.live.lock().unwrap().get(&id).cloned();
    let Some(browser) = browser else {
        return Err(bad("This integration isn't running"));
    };
    web.app.touch_viewer(&id);
    let r = match b.kind.as_str() {
        "click" => browser.mouse_click(b.x, b.y).await,
        "text" => browser.insert_text(&b.text).await,
        "key" => browser.press_key(&b.text).await,
        "navigate" => browser.navigate(&b.text).await,
        "reload" => browser.reload().await,
        "clear-cookies" => browser.clear_site_data().await,
        "scroll" => browser
            .call("Input.dispatchMouseEvent", json!({"type": "mouseWheel", "x": b.x, "y": b.y, "deltaX": 0, "deltaY": b.text.parse::<f64>().unwrap_or(300.0)}))
            .await
            .map(|_| ()),
        _ => return Err(bad("Unknown input")),
    };
    r.map_err(bad)?;
    ok()
}

/// noVNC's connection to the live browser screen (signed-in users only).
async fn vnc_ws(
    State(web): S,
    headers: HeaderMap,
    ws: axum::extract::ws::WebSocketUpgrade,
) -> Response {
    let Some(port) = web.app.vnc.get().map(|v| v.port) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    ws.protocols(["binary"])
        .on_upgrade(move |socket| async move {
            // The window stays open for long, so it has to notice when the access ends.
            tokio::select! {
                _ = crate::vnc::bridge(socket, port) => {}
                _ = administrator_left(&web, &headers) => {}
            }
        })
}

/// Waits until the sender of the request is no longer signed in as an administrator.
async fn administrator_left(web: &Web, headers: &HeaderMap) {
    let stays = || {
        let caller = access::caller(web, headers);
        caller.is_ok_and(|caller| caller.is_some_and(|caller| caller.role() == Role::Admin))
    };
    while stays() {
        tokio::time::sleep(ACCESS_CHECK).await;
    }
}

/// noVNC's own web files.
async fn vnc_file(State(web): S, Path(path): Path<String>) -> Response {
    let Some(v) = web.app.vnc.get() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match crate::vnc::read_web_file(v, &path) {
        Some((bytes, mime)) => ([(header::CONTENT_TYPE, mime)], bytes).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn live_signed_in(
    State(web): S,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> ApiResult {
    check_running(&web, &caller, &id)?;
    web.app.hint_signed_in(&id);
    ok()
}

#[cfg(test)]
mod credential_tests {
    use super::*;
    use axum::http::Request;
    use tower::ServiceExt;

    #[tokio::test]
    async fn passwords_in_plugin_settings_are_masked_and_kept() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        store.update(|state| {
            let plugin = json!({
                "id": "shop", "name": "Shop", "kind": "plugin", "updated_at": Utc::now(),
                "definition": {"id": "shop", "configSchema": {"pin": {"type": "password"}}},
            });
            state.install_everywhere(serde_json::from_value(plugin).unwrap());
        });
        let (app, _) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, None);
        let send = |method: &str, path: String, body: Value| {
            let request = Request::builder()
                .method(method)
                .uri(path)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            let router = router.clone();
            async move {
                let response = router.oneshot(request).await.unwrap();
                assert_eq!(response.status(), StatusCode::OK);
                let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await;
                serde_json::from_slice::<Value>(&bytes.unwrap()).unwrap()
            }
        };
        let settings = json!({"plugin_id": "shop", "config": {"pin": "1234", "region": "Linz"}});
        let created = send("POST", "/api/integrations".into(), settings).await;
        assert_eq!(created["config"], json!({"pin": MASK, "region": "Linz"}));
        let path = format!("/api/integrations/{}", created["id"].as_str().unwrap());
        let changed = json!({"config": {"pin": MASK, "region": "Wien"}});
        let changed = send("PATCH", path, changed).await;
        assert_eq!(changed["config"], json!({"pin": MASK, "region": "Wien"}));
        store.read(|state| assert_eq!(state.integrations[0].config["pin"], "1234"));
        let listed = send("GET", "/api/integrations".into(), Value::Null).await;
        assert_eq!(listed[0]["config"]["pin"], MASK);
        // Values that the update ignores do not change it.
        let path = format!("/api/integrations/{}", created["id"].as_str().unwrap());
        let ignored = json!({"credentials": {"password": "secret"}});
        send("PATCH", path.clone(), ignored).await;
        let ignored = json!({"credentials": {"password": null, "otp_secret": 1}});
        let ignored = send("PATCH", path, ignored).await;
        assert_eq!(ignored["credentials"]["password"], MASK);
        assert_eq!(ignored.get("secret_config"), None);
        // A plugin update does not reveal it, and numbers are masked as well.
        store.update(|state| {
            state.plugins[0].definition["configSchema"]["pin"] = json!({"type": "string"});
        });
        let listed = send("GET", "/api/integrations".into(), Value::Null).await;
        assert_eq!(listed[0]["config"]["pin"], MASK);
        store.update(|state| {
            state.plugins[0].definition["configSchema"]["code"] = json!({"type": "password"});
        });
        let path = format!("/api/integrations/{}", created["id"].as_str().unwrap());
        let changed = json!({"config": {"code": 1234}});
        let changed = send("PATCH", path, changed).await;
        let expected = json!({"pin": MASK, "region": "Wien", "code": MASK});
        assert_eq!(changed["config"], expected);
        store.read(|state| assert_eq!(state.integrations[0].config["pin"], "1234"));
        let state = send("GET", "/api/state".into(), Value::Null).await;
        assert_eq!(state["credentialStorage"]["status"], "unencrypted");
        Ok(())
    }
}

#[cfg(test)]
mod backup_tests {
    use super::*;
    use axum::http::Request;
    use tower::ServiceExt;

    #[tokio::test]
    async fn backup_routes_require_login_and_restore_to_separate_storage() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        let (app, _) = App::new(store.clone(), true);
        let router = router_with_credentials(app, Some("test-password".into()), None);
        let backup_url = "/api/backup?documents=true&settings=true&credentials=false";

        let unauthorized = router
            .clone()
            .oneshot(Request::builder().uri(backup_url).body(Body::empty())?)
            .await?;
        assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
        let cookie = administrator(&router, "test-password").await;
        let cookie = cookie.as_str();
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(backup_url)
                    .header(header::COOKIE, cookie)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let zip = axum::body::to_bytes(response.into_body(), 1 << 20).await?;
        assert!(zip.starts_with(b"PK"));

        let upload = |body| {
            Request::post("/api/backup/restore")
                .header(header::CONTENT_TYPE, "application/zip")
                .header(header::COOKIE, cookie)
                .body(body)
        };
        let invalid = router
            .clone()
            .oneshot(upload(Body::from("invalid zip"))?)
            .await?;
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            std::fs::read_dir(directory.path().join("restores"))?.count(),
            0
        );

        let response = router.oneshot(upload(Body::from(zip))?).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let result: Value =
            serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 4096).await?)?;
        let path = std::path::Path::new(result["dataDir"].as_str().unwrap());
        assert!(path.starts_with(directory.path().join("restores")));
        assert_eq!(
            crate::store::Store::open(path)?.org("").id,
            store.org("").id
        );
        Ok(())
    }
}

#[cfg(test)]
mod config_option_tests {
    use super::*;
    use axum::http::Request;
    use tower::ServiceExt;

    async fn call(router: &Router, path: &str, body: Value) -> anyhow::Result<(StatusCode, Value)> {
        let response = router
            .clone()
            .oneshot(
                Request::post(path)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string()))?,
            )
            .await?;
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await?;
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    #[tokio::test]
    async fn load_options_needs_a_plugin_with_get_config_options() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        let (app, _) = App::new(store, true);
        let router = router_with_credentials(app.clone(), None, None);
        let mut def = crate::plugin::example_plugin();
        def["id"] = json!("plain");
        assert_eq!(
            call(&router, "/api/plugins", json!({"definition": def}))
                .await?
                .0,
            StatusCode::OK
        );
        def["id"] = json!("teams");
        def["configSchema"] = json!({"teamId": {"type": "string"}});
        def["getConfigOptions"] =
            json!([{"action": "exposeOption", "config": "teamId", "option": "t1"}]);
        assert_eq!(
            call(&router, "/api/plugins", json!({"definition": def}))
                .await?
                .0,
            StatusCode::OK
        );

        let response = router
            .clone()
            .oneshot(Request::get("/api/plugins").body(Body::empty())?)
            .await?;
        let list: Value =
            serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 1 << 20).await?)?;
        let keys = |id: &str| {
            list.as_array()
                .unwrap()
                .iter()
                .find(|p| p["id"] == id)
                .unwrap()["option_keys"]
                .clone()
        };
        assert_eq!(keys("teams"), json!(["teamId"]));
        assert_eq!(keys("plain"), json!([]));

        let create = |body: Value| call(&router, "/api/integrations", body);
        let plain = create(json!({"kind": "plugin", "plugin_id": "plain"}))
            .await?
            .1["id"]
            .clone();
        let email = create(json!({"kind": "email"})).await?.1["id"].clone();
        let teams = create(json!({"kind": "plugin", "plugin_id": "teams"}))
            .await?
            .1["id"]
            .clone();
        let load = |id: &Value| format!("/api/integrations/{}/load-options", id.as_str().unwrap());
        assert_eq!(
            call(&router, "/api/integrations/missing/load-options", json!({}))
                .await?
                .0,
            StatusCode::NOT_FOUND
        );
        let (status, body) = call(&router, &load(&plain), json!({})).await?;
        assert_eq!(
            (status, body["error"].as_str()),
            (
                StatusCode::BAD_REQUEST,
                Some("This plugin has no choices to load")
            )
        );
        let (status, body) = call(&router, &load(&email), json!({})).await?;
        assert_eq!(
            (status, body["error"].as_str()),
            (
                StatusCode::BAD_REQUEST,
                Some("Only website integrations have choices to load")
            )
        );
        let (status, body) = call(&router, &load(&teams), json!({})).await?;
        assert_eq!(status, StatusCode::OK);
        let run = app.current.lock().unwrap().clone().unwrap();
        assert_eq!(
            (run.id.as_str(), run.mode.as_str()),
            (body["run"].as_str().unwrap(), "options")
        );
        app.request_stop();
        Ok(())
    }

    #[tokio::test]
    async fn choose_answers_only_the_waiting_question() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        let (app, _) = App::new(store, true);
        let router = router_with_credentials(app.clone(), None, None);
        let path = "/api/integrations/i1/choose";
        assert_eq!(
            call(&router, path, json!({"prompt": "p1", "value": "a"}))
                .await?
                .0,
            StatusCode::CONFLICT
        );
        *app.current.lock().unwrap() = Some(serde_json::from_value(json!({
            "id": "run", "started_at": "2026-12-03T00:00:00Z", "finished_at": null,
            "mode": "options", "trigger": "manual", "new_documents": 0,
            "items": [{"integration_id": "i1", "name": "Portal", "status": "options",
                       "found": 0, "new": 0}]
        }))?);
        let prompt = OptionPrompt {
            id: "p1".into(),
            config: "teamId".into(),
            title: "Team".into(),
            options: vec![ConfigOption {
                value: "a".into(),
                label: "A".into(),
            }],
        };
        let rx = app.ask_choice("i1", prompt.clone());
        assert_eq!(
            call(&router, path, json!({"prompt": "p1"})).await?.0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            call(&router, path, json!({"prompt": "p1", "value": "zzz"}))
                .await?
                .0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            call(&router, path, json!({"prompt": "old", "value": "a"}))
                .await?
                .0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            call(&router, path, json!({"prompt": "p1", "value": "a"}))
                .await?
                .0,
            StatusCode::OK
        );
        assert_eq!(rx.await?, Some("a".to_string()));
        app.end_choice("i1");

        let rx = app.ask_choice("i1", prompt);
        assert_eq!(
            call(&router, path, json!({"prompt": "p1", "cancel": true}))
                .await?
                .0,
            StatusCode::OK
        );
        assert_eq!(rx.await?, None);
        Ok(())
    }

    #[tokio::test]
    async fn bearer_tokens_cannot_load_or_choose() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        let org = store.org("").id;
        let scopes = ["read", "upload", "collect"].map(String::from).to_vec();
        let (_, secret) = store.create_api_credential("all", &org, scopes)?;
        let (app, _) = App::new(store, true);
        let router = router_with_credentials(app, None, Some("legacy-upload".into()));
        for token in [secret.expose(), "legacy-upload"] {
            for path in [
                "/api/integrations/i1/load-options",
                "/api/integrations/i1/choose",
            ] {
                let response = router
                    .clone()
                    .oneshot(
                        Request::post(path)
                            .header(header::AUTHORIZATION, format!("Bearer {token}"))
                            .header(header::CONTENT_TYPE, "application/json")
                            .body(Body::from(r#"{"prompt":"p1","cancel":true}"#))?,
                    )
                    .await?;
                assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tag_tests {
    use super::*;
    use axum::http::Request;
    use tower::ServiceExt;

    async fn call(
        router: &Router,
        method: &str,
        uri: &str,
        org: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("x-org", org)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    #[tokio::test]
    async fn a_destination_with_unreadable_settings_can_be_renamed() -> anyhow::Result<()> {
        use crate::secrets::{Keys, Vault};
        let key = |digit: &str| Keys::Same(Arc::new(Vault::from_lines(&digit.repeat(64)).unwrap()));
        let directory = tempfile::tempdir()?;
        let fields = json!({"url": "https://example.test/?token=url", "headers": {"X-Key": "a"}});
        let store = crate::store::Store::open_with(directory.path(), key("1"))?;
        let org = store.org("").id;
        let destination = json!({
            "id": "hook", "org_id": org, "type": "billcraft-webhook", "name": "Hook",
            "enabled": true, "fields": fields, "secret_fields": ["headers"],
            "created_at": Utc::now(),
        });
        store.update(|state| {
            let destination = serde_json::from_value(destination).unwrap();
            state.destinations.push(destination);
        });
        drop(store);

        let store = Arc::new(crate::store::Store::open_with(directory.path(), key("2"))?);
        let (app, _) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, None);
        let masked = json!({"url": MASK, "headers": MASK});
        let path = "/api/destinations/hook";
        let rename = json!({"name": "Renamed", "fields": {"url": MASK}});
        let (status, renamed) = call(&router, "PATCH", path, &org, rename).await;
        assert_eq!(status, StatusCode::OK, "{renamed}");
        assert_eq!(renamed["name"], "Renamed");
        assert_eq!(renamed["fields"], masked);

        // The exporter cannot check a new address without the other settings.
        let url = "https://example.test/new";
        let partial = json!({"fields": {"url": url}});
        let (status, error) = call(&router, "PATCH", path, &org, partial).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(error.to_string().contains("headers"), "{error}");
        let version = store.read(|state| {
            let mut exporters = state.included_plugins.iter();
            let webhook = exporters.find(|entry| entry.definition["id"] == "billcraft-webhook");
            webhook.map(|entry| entry.version.clone())
        });
        for value in [json!(false), json!("")] {
            let explicit = json!({"fields": {"other": value}});
            let (status, error) = call(&router, "PATCH", path, &org, explicit).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(error.to_string().contains("headers, url"), "{error}");
        }
        let complete = json!({"exporter_version": version, "fields": {"url": url, "headers": {}}});
        let (status, saved) = call(&router, "PATCH", path, &org, complete).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["fields"], json!({"url": url, "headers": {}}));
        Ok(())
    }

    #[tokio::test]
    async fn exporter_credentials_and_actions_are_scoped_to_the_destination_org(
    ) -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        store.update(|s| {
            crate::export::package::install_test_fixture(
                s,
                &s.organizations[0].id.clone(),
                "billcraft-paperless",
            )
        });
        let (app, _) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, None);
        let org = store.org("").id;
        let (_, other) = call(&router, "POST", "/api/orgs", &org, json!({"name":"Other"})).await;
        let other = other["id"].as_str().unwrap();
        let fields = json!({
            "url":"https://example.test/export?token=private-url",
            "headers":{"Authorization":"Bearer private-header"}
        });
        let (status, created) = call(
            &router,
            "POST",
            "/api/destinations",
            &org,
            json!({"type":"billcraft-webhook","fields": fields}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{created}");
        assert_eq!(created["fields"], json!({"url":MASK,"headers":MASK}));
        let id = created["id"].as_str().unwrap();
        let path = format!("/api/destinations/{id}");
        let (status, _) = call(&router, "POST", &format!("{path}/test"), other, Value::Null).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = call(&router, "DELETE", &path, other, Value::Null).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = call(&router, "PATCH", &path, other, json!({"name":"Wrong org"})).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (_, listed) = call(&router, "GET", "/api/destinations", other, Value::Null).await;
        assert_eq!(listed, json!([]));
        let (status, saved) = call(
            &router,
            "PATCH",
            &path,
            &org,
            json!({"fields":{"headers":MASK,"url":MASK}}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(store.read(|s| json!(s.destinations[0].fields)), fields);

        // Nothing is saved for a cleared secret, so it must not look saved.
        let (status, blank) = call(
            &router,
            "POST",
            "/api/destinations",
            &org,
            json!({"type":"billcraft-paperless","fields":{"url":"https://example.test","apiToken":""}}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{blank}");
        assert_eq!(blank["fields"]["apiToken"], "");
        let (_, blank) = call(
            &router,
            "POST",
            "/api/destinations",
            &org,
            json!({"type":"billcraft-webhook","fields":{"url":"https://example.test","headers":{}}}),
        )
        .await;
        assert_eq!(blank["fields"]["headers"], json!({}));

        store.update(|s| {
            let plugin = s
                .included_plugins
                .iter_mut()
                .find(|p| p.definition["id"] == "billcraft-webhook")
                .unwrap();
            plugin.definition["hostCapability"]["endpoints"]["send"]["suffix"] = json!("/new");
            plugin.definition["version"] = json!("2.0.0");
            plugin.version = "2.0.0".into();
        });
        let (_, pending) = call(&router, "GET", "/api/plugins/pending", other, Value::Null).await;
        let step = &pending["steps"][0];
        assert_eq!(step["kind"], "exporter", "{pending}");
        assert_eq!(step["version"], "2.0.0");
        assert_eq!(step["organization"]["id"], org);
        assert_eq!(step["destination"]["id"], saved["id"]);
        let (status, error) =
            call(&router, "POST", &format!("{path}/test"), &org, Value::Null).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(error["error"]
            .as_str()
            .unwrap()
            .contains("Exporter access changed"));
        let (status, _) = call(
            &router,
            "PATCH",
            &path,
            &org,
            json!({"fields":{},"exporter_version":"1.0.0"}),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        let (status, updated) = call(
            &router,
            "PATCH",
            &path,
            &org,
            json!({"fields":{},"exporter_version":"2.0.0"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{updated}");
        assert!(updated.get("exporter_error").is_none());

        store.update(|s| {
            let mut copy = s.included_plugins[0].clone();
            copy.id = "copy".into();
            copy.org_id.clone_from(&org);
            s.plugins.push(copy.clone());
            // The included plugin with this ID is not an exporter, so it replaces nothing.
            copy.id = "other-kind".into();
            copy.definition["id"] = json!("billcraft-local-ocr");
            s.plugins.push(copy);
        });
        let (_, plugins) = call(&router, "GET", "/api/plugins", &org, Value::Null).await;
        let plugins = plugins.as_array().unwrap();
        let included: Vec<_> = plugins.iter().filter(|p| p["included"] == true).collect();
        assert_eq!(included.len(), 4);
        assert!(included
            .iter()
            .all(|p| p["file_path"] == "Included with BillCraft" && p["conflict"].is_null()));
        let copy = plugins.iter().find(|p| p["id"] == "copy").unwrap();
        assert!(copy["conflict"].as_str().unwrap().contains("is reserved"));
        assert_eq!(copy["replaced"], true);
        let other = plugins.iter().find(|p| p["id"] == "other-kind").unwrap();
        assert!(other["conflict"]
            .as_str()
            .unwrap()
            .contains("keeps working"));
        assert_eq!(other["replaced"], false);
        let found = |id: &str| {
            store.read(|s| crate::export::package::find(s, &s.organizations[0].id, id).is_ok())
        };
        assert!(found("billcraft-local-ocr"));
        let path = "/api/plugins/included%3Abillcraft-email";
        let (status, _) = call(&router, "DELETE", path, &org, Value::Null).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        Ok(())
    }

    #[tokio::test]
    async fn a_destination_is_tested_before_it_is_saved() -> anyhow::Result<()> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let service = Router::new().fallback(move |headers: HeaderMap| async move {
            let token = headers.get(header::AUTHORIZATION);
            let token = token.map(|token| token.to_str().unwrap().to_owned());
            log.lock().unwrap().push(token.unwrap_or_default());
            Json(json!({}))
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });

        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        store.update(|s| {
            crate::export::package::install_test_fixture(
                s,
                &s.organizations[0].id.clone(),
                "billcraft-paperless",
            )
        });
        let (app, _) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, None);
        let org = store.org("").id;
        let kind = json!("billcraft-paperless");
        let version = store.read(|s| {
            let found =
                crate::export::package::find(s, &s.organizations[0].id, "billcraft-paperless")
                    .unwrap();
            found.version.clone()
        });
        let body = |id: Value, token: &str| {
            json!({"id": id, "type": kind, "exporter_version": version,
                "fields": {"url": url, "apiToken": token}})
        };
        let path = "/api/destinations/test";
        let (status, reply) = call(&router, "POST", path, &org, body(Value::Null, "first")).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert!(store.read(|s| s.destinations.is_empty()));

        let (_, created) = call(
            &router,
            "POST",
            "/api/destinations",
            &org,
            body(Value::Null, "saved"),
        )
        .await;
        let id = created["id"].clone();
        for token in ["other", MASK] {
            let (status, _) = call(&router, "POST", path, &org, body(id.clone(), token)).await;
            assert_eq!(status, StatusCode::OK);
        }
        let used = seen.lock().unwrap().clone();
        for (request, token) in used.iter().zip(["first", "other", "saved"]) {
            assert!(request.ends_with(token), "{used:?}");
        }
        assert_eq!(used.len(), 3);
        assert_eq!(
            store.read(|s| s.destinations[0].fields["apiToken"].clone()),
            "saved"
        );

        let (_, other) = call(&router, "POST", "/api/orgs", &org, json!({"name": "Other"})).await;
        let other = other["id"].as_str().unwrap();
        let (status, _) = call(&router, "POST", path, other, body(id.clone(), MASK)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // The saved token is for the saved server, also when saving.
        let mut moved = body(id.clone(), MASK);
        moved["fields"]["url"] = json!("http://127.0.0.1:9");
        let saved = format!("/api/destinations/{}", id.as_str().unwrap());
        for (method, path) in [("POST", path), ("PATCH", &saved)] {
            let (status, reply) = call(&router, method, path, &org, moved.clone()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(reply.to_string().contains("address changed"), "{reply}");
        }
        let mut outdated = body(id, MASK);
        outdated["exporter_version"] = json!("0.0.1");
        let (status, _) = call(&router, "POST", path, &org, outdated).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(seen.lock().unwrap().len(), 3);
        Ok(())
    }

    #[tokio::test]
    async fn mail_servers_are_tested_with_the_saved_password() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        let (app, _) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, None);
        let org = store.org("").id;
        let (port, _message, _server) = crate::export::tests::smtp_sink().await?;
        let path = "/api/settings/mail-test";
        let server = json!({"host": "127.0.0.1", "port": port, "security": "none", "from": "me@example.com"});
        let (status, reply) = call(&router, "POST", path, "", server).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert_eq!(store.read(|s| s.settings.smtp.host.clone()), "");
        for wrong in [
            json!({}),
            json!({"host": "127.0.0.1", "port": 9, "security": "none", "from": "me@example.com"}),
            json!({"host": "127.0.0.1:25", "from": "me@example.com"}),
        ] {
            let (status, _) = call(&router, "POST", path, "", wrong).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }

        // The saved password is for the saved server only.
        store.update(|state| {
            state.settings.smtp.host = "smtp.example.com".into();
            state.settings.smtp.username = "me".into();
            state.settings.smtp.password = "marker-secret".into();
        });
        for (server, answer) in [
            (json!({"host": "127.0.0.1"}), "again"),
            (json!({"port": 9}), "again"),
            (json!({"security": "none"}), "again"),
        ] {
            let (_, reply) = call(&router, "POST", path, "", server).await;
            assert!(reply.to_string().contains(answer), "{reply}");
        }

        // A password that cannot be read now could come back with its key.
        let saved = SmtpSettings {
            host: "smtp.example.com".into(),
            ..Default::default()
        };
        for unreadable in [true, false] {
            let moved: MailServer = serde_json::from_value(json!({"host": "other.example.com"}))?;
            let applied = moved.apply(&mut saved.clone(), unreadable);
            assert_eq!(applied.is_err(), unreadable);
        }

        let mailbox = json!({"imap_server": "127.0.0.1", "imap_port": 9, "tls": false, "username": "me",
            "password": "marker-secret", "mailboxes": ["INBOX"]});
        let new = json!({"kind": "email", "name": "Email", "email": mailbox});
        let (status, created) = call(&router, "POST", "/api/integrations", &org, new).await;
        assert_eq!(status, StatusCode::OK, "{created}");
        let mut masked = mailbox;
        masked["password"] = json!(MASK);
        let (_, reply) = call(&router, "POST", "/api/email/test", &org, masked.clone()).await;
        assert!(
            reply.to_string().contains("Enter the password again"),
            "{reply}"
        );
        masked["integration"] = created["id"].clone();
        let (_, reply) = call(&router, "POST", "/api/email/test", &org, masked.clone()).await;
        assert!(reply.to_string().contains("Could not reach"), "{reply}");
        for (name, value) in [
            ("imap_server", json!("localhost")),
            ("imap_port", json!(10)),
            ("tls", json!(true)),
        ] {
            let mut other = masked.clone();
            other[name] = value;
            let (_, reply) = call(&router, "POST", "/api/email/test", &org, other).await;
            assert!(reply.to_string().contains("again"), "{reply}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn vendors_inbox_assignment_and_creation_are_scoped() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        let (app, _events) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, None);
        let org = store.org("").id;
        let (_, other) = call(&router, "POST", "/api/orgs", "", json!({"name": "Other"})).await;
        let other = other["id"].as_str().unwrap();
        let (status, vendor) = call(
            &router,
            "POST",
            "/api/vendors",
            &org,
            json!({
                "name": "Vendor", "contact_email": "contact@example.com",
                "website": "https://example.com", "postal_address": "Linz, Austria",
                "vat_id": "ATU12345678", "tax_id": "123", "iban": "AT61 1904 3002 3457 3201",
                "sender_addresses": ["Bills@Example.com", "bills@example.com"],
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{vendor}");
        assert_eq!(vendor["iban"], "AT611904300234573201");
        let path = format!("/api/vendors/{}", vendor["id"].as_str().unwrap());
        let accounts = |ibans: &[&str]| {
            let accounts = ibans.iter().map(|iban| json!({"iban": iban, "bic": ""}));
            json!({"other_accounts": accounts.collect::<Vec<_>>()})
        };
        let (status, wrong) = call(&router, "PATCH", &path, &org, accounts(&["AT00"])).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{wrong}");
        let more = [
            "DE89 3704 0044 0532 0130 00",
            "de89370400440532013000",
            "AT611904300234573201",
        ];
        let (status, _) = call(&router, "PATCH", &path, &org, accounts(&more)).await;
        assert_eq!(status, StatusCode::OK);
        let saved = store.read(|state| state.vendors[0].profile.other_accounts.clone());
        assert_eq!(
            saved.len(),
            1,
            "each account once, and the main one not again"
        );
        assert_eq!(saved[0].iban, "DE89370400440532013000");
        assert_eq!(vendor["sender_addresses"], json!(["bills@example.com"]));
        assert_eq!(vendor["acceptance"], "manual_review");
        let (status, _) = call(
            &router,
            "POST",
            "/api/vendors",
            &org,
            json!({
                "name": "Duplicate rule", "sender_addresses": ["bills@example.com"]
            }),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        let (status, other_vendor) = call(
            &router,
            "POST",
            "/api/vendors",
            other,
            json!({
                "name": "Other vendor", "sender_addresses": ["bills@example.com"]
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let vendor_path = format!("/api/vendors/{}", vendor["id"].as_str().unwrap());
        for method in ["PATCH", "DELETE"] {
            let (status, _) = call(
                &router,
                method,
                &vendor_path,
                other,
                json!({"name": "Wrong org"}),
            )
            .await;
            assert_eq!(status, StatusCode::NOT_FOUND);
        }
        let (status, _) = call(
            &router,
            "PATCH",
            &vendor_path,
            &org,
            json!({
                "acceptance": "auto_accepted", "website": "https://billing.example.com"
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let doc = serde_json::from_value(json!({
            "id": "inbox-invoice", "org_id": org, "type": "invoice", "date": "2026-12-01",
            "provider": "scan", "pdf_file": "", "status": "pending", "created_at": "2026-12-01T00:00:00Z"
        }))?;
        assert!(store.add_document(doc, b"%PDF pending invoice").is_some());
        let path = "/api/documents/inbox-invoice/vendor";
        for (request_org, requested_vendor) in [(org.as_str(), &other_vendor), (other, &vendor)] {
            let (status, _) = call(
                &router,
                "PATCH",
                path,
                request_org,
                json!({
                    "action": "select", "vendor_id": requested_vendor["id"]
                }),
            )
            .await;
            assert_eq!(status, StatusCode::NOT_FOUND);
        }
        let (status, _) = call(
            &router,
            "PATCH",
            path,
            &org,
            json!({
                "action": "select", "vendor_id": vendor["id"]
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        store.read(|state| {
            assert_eq!(state.documents[0].status, DocStatus::Pending);
            assert!(state.documents[0].exports.is_empty());
            assert_eq!(state.documents[0].vendor, "Vendor");
            assert_eq!(state.vendors[0].acceptance, Acceptance::AutoAccepted);
            assert_eq!(
                state.vendors[0].profile.contact_email,
                "contact@example.com"
            );
        });
        let create = json!({
            "action": "create", "previous_vendor_id": vendor["id"],
            "vendor": {"name": "Detected seller", "postal_address": "Linz"}
        });
        let (status, assigned) = call(&router, "PATCH", path, &org, create.clone()).await;
        assert_eq!(status, StatusCode::OK, "{assigned}");
        assert_eq!(assigned["vendor"]["name"], "Detected seller");
        assert_eq!(assigned["vendor"]["acceptance"], "manual_review");
        let (status, _) = call(&router, "PATCH", path, &org, create).await;
        assert_eq!(status, StatusCode::CONFLICT);
        store.read(|state| {
            assert_eq!(state.vendors.len(), 3);
            assert_eq!(
                state.documents[0].vendor_id.as_deref(),
                assigned["vendor"]["id"].as_str()
            );
            assert_eq!(state.documents[0].status, DocStatus::Pending);
        });
        let (status, _) = call(
            &router,
            "PATCH",
            path,
            &org,
            json!({
                "action": "clear", "previous_vendor_id": assigned["vendor"]["id"]
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(store.read(|state| state.documents[0].vendor_id.is_none()));

        // The window to edit an accepted invoice has the same list of vendors.
        for (status, expected) in [
            (DocStatus::Accepted, StatusCode::OK),
            (DocStatus::Ignored, StatusCode::CONFLICT),
        ] {
            store.update_documents(|state| {
                state.documents[0].status = status.clone();
                state.documents[0].vendor_id = None;
            })?;
            let select =
                json!({"action": "select", "previous_vendor_id": null, "vendor_id": vendor["id"]});
            let (answer, _) = call(&router, "PATCH", path, &org, select).await;
            assert_eq!(answer, expected, "{status:?}");
            assert!(store.read(|state| state.documents[0].status == status));
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_invoice_is_only_accepted_once_nothing_is_missing() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        let (app, _events) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, None);
        let org = store.org("").id;
        for id in ["open", "ready"] {
            let method = (id == "ready").then_some("direct_debit");
            let doc = serde_json::from_value(json!({
                "id": id, "org_id": org, "type": "invoice", "date": "2026-12-01", "vendor": "Acme",
                "vendor_id": "acme", "invoice_id": id, "amount": 5.0, "currency": "EUR",
                "invoice_details": {"fields": {"payment_method": method}}, "provider": "scan",
                "pdf_file": "", "status": "pending", "created_at": "2026-12-01T00:00:00Z"
            }))?;
            assert!(store.add_document(doc, id.as_bytes()).is_some());
        }
        let (_, docs) = call(&router, "GET", "/api/documents", &org, Value::Null).await;
        for doc in docs.as_array().unwrap() {
            let missing = match doc["id"] == "open" {
                true => json!(["payment"]),
                false => json!([]),
            };
            assert_eq!(doc["missing"], missing);
        }
        let status = |id: &str| {
            store.read(|state| {
                let mut docs = state.documents.iter();
                docs.find(|doc| doc.id == id).unwrap().status.clone()
            })
        };
        let path = "/api/documents/status";
        let both = json!({"ids": ["open", "ready"], "status": "accepted"});
        let (code, answer) = call(&router, "POST", path, &org, both.clone()).await;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(
            answer["error"].as_str().unwrap().contains("payment"),
            "{answer}"
        );
        assert_eq!(status("ready"), DocStatus::Pending, "All or nothing");

        let ready = json!({"ids": ["ready"], "status": "accepted"});
        assert_eq!(
            call(&router, "POST", path, &org, ready).await.0,
            StatusCode::OK
        );
        let ignore = json!({"ids": ["open"], "status": "ignored"});
        assert_eq!(
            call(&router, "POST", path, &org, ignore).await.0,
            StatusCode::OK
        );
        let mut anyway = both;
        anyway["incomplete"] = json!(true);
        assert_eq!(
            call(&router, "POST", path, &org, anyway).await.0,
            StatusCode::OK
        );
        assert_eq!(status("open"), DocStatus::Accepted);
        // What is accepted already stays so, for example when a program repeats its request.
        let again = json!({"ids": ["open"], "status": "accepted"});
        assert_eq!(
            call(&router, "POST", path, &org, again).await.0,
            StatusCode::OK
        );
        Ok(())
    }

    #[tokio::test]
    async fn pdf_text_summary_is_separate_from_the_polled_state() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        let (app, _rx) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, None);
        let org = store.org("").id;
        let doc: Document = serde_json::from_value(json!({
            "id": "inv", "org_id": org, "type": "invoice", "date": "2026-12-01",
            "provider": "local", "pdf_file": "", "type_check": {"state": "answered"}, "created_at": "2026-12-01T00:00:00Z"
        }))?;
        store.store_document(doc, b"%PDF").ok().unwrap();

        let (status, summary) = call(&router, "GET", "/api/pdf-text", &org, Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(summary["counts"], json!({"pending": 1}));
        assert!(summary["tools"].is_boolean());

        // The polled state neither counts nor depends on the text table.
        store
            .db
            .lock()
            .unwrap()
            .execute_batch("DROP TABLE document_text")?;
        let (status, state) = call(&router, "GET", "/api/state", &org, Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        assert!(state.get("pdfText").is_none());
        Ok(())
    }

    #[tokio::test]
    async fn ambiguous_scan_vendor_waits_for_review_and_unique_domain_wins() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        let org = store.org("").id;
        let (app, _events) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, Some("scanner".into()));
        let mut vendor_ids = Vec::new();
        for domain in ["first.example", "second.example"] {
            let (status, vendor) = call(
                &router,
                "POST",
                "/api/vendors",
                &org,
                json!({"name": "Acme", "domains": [domain]}),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            vendor_ids.push(vendor["id"].as_str().unwrap().to_string());
        }
        let resolved = store
            .vendor_for(&org, "ACME", Some("SECOND.EXAMPLE"))
            .unwrap();
        assert_eq!(resolved.id, vendor_ids[1]);
        assert!(store
            .vendor_for(&org, "acme", Some("unknown.example"))
            .is_none());

        let multipart = concat!(
            "--boundary\r\nContent-Disposition: form-data; name=\"file\"; filename=\"scan.pdf\"\r\nContent-Type: application/pdf\r\n\r\n%PDF-1.7\nminimal\r\n",
            "--boundary\r\nContent-Disposition: form-data; name=\"metadata\"\r\n\r\n{\"vendor\":\"acme\",\"invoice_id\":\"I-1\",\"date\":\"2026-12-01\",\"amount\":12,\"currency\":\"EUR\"}\r\n--boundary--\r\n"
        );
        let response = router
            .clone()
            .oneshot(
                Request::post("/api/documents/upload?mode=scan&auto_export=true")
                    .header(header::AUTHORIZATION, "Bearer scanner")
                    .header("x-org", &org)
                    .header(
                        header::CONTENT_TYPE,
                        "multipart/form-data; boundary=boundary",
                    )
                    .body(Body::from(multipart))?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let response: Value =
            serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 1 << 20).await?)?;
        assert_eq!(response["status"], "pending");
        assert_eq!(response["export_queued"], false);
        store.read(|state| {
            assert_eq!(state.vendors.len(), 2);
            assert!(state.documents[0].vendor_id.is_none());
            assert_eq!(state.documents[0].metadata["vendor_match_ambiguous"], true);
        });
        Ok(())
    }

    #[tokio::test]
    async fn uploads_with_the_same_name_are_different_invoices() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        let (app, _events) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, None);
        let part = |name: &str, content: &str| {
            format!("--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n\r\n{content}\r\n")
        };
        let body = part("invoice.pdf", "%PDF-1.7 one")
            + &part("invoice.pdf", "%PDF-1.7 two")
            + &part("copy.pdf", "%PDF-1.7 one")
            + &part("note.txt", "text")
            + "--b--\r\n";
        let request = Request::post("/api/documents/upload")
            .header(header::CONTENT_TYPE, "multipart/form-data; boundary=b")
            .body(Body::from(body))?;
        let reply = router.oneshot(request).await?;
        assert_eq!(reply.status(), StatusCode::OK);
        let reply: Value =
            serde_json::from_slice(&axum::body::to_bytes(reply.into_body(), 1 << 20).await?)?;
        assert_eq!((&reply["added"], &reply["skipped"]), (&json!(2), &json!(2)));
        let first = store.read(|state| {
            for doc in &state.documents {
                assert_eq!(doc.invoice_id, "");
                assert_eq!(doc.metadata["file_name"], "invoice.pdf");
            }
            state.documents[0].id.clone()
        });
        assert_eq!(
            reply["duplicates"],
            json!([{"file": "copy.pdf", "id": first, "name": "invoice.pdf", "deleted": false}])
        );
        Ok(())
    }

    #[tokio::test]
    async fn uploads_take_e_invoices_and_removal_takes_their_files() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        let (app, _events) = App::new(store.clone(), true);
        let router = router(app);
        let xml = std::fs::read_to_string("tests/fixtures/einvoice/ubl-invoice.xml")?;
        let part = |name: &str, content: &str| {
            format!("--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n\r\n{content}\r\n")
        };
        let body = part("a.xml", &xml)
            + &part("a.pdf", "%PDF-1.7 one")
            + &part("other.xml", &xml)
            + &part("broken.xml", &xml[..xml.len() / 2])
            + &part("note.txt", "text")
            + "--b--\r\n";
        let request = Request::post("/api/documents/upload")
            .header(header::CONTENT_TYPE, "multipart/form-data; boundary=b")
            .body(Body::from(body))?;
        let reply = router.clone().oneshot(request).await?;
        let reply: Value =
            serde_json::from_slice(&axum::body::to_bytes(reply.into_body(), 1 << 20).await?)?;
        assert_eq!((&reply["added"], &reply["skipped"]), (&json!(2), &json!(1)));
        assert_eq!(reply["unreadable"][0]["file"], "broken.xml");

        let scan = part("scan.xml", &xml.replace("INV-77", "INV-78")) + "--b--\r\n";
        let request = Request::post("/api/documents/upload?mode=scan")
            .header(header::CONTENT_TYPE, "multipart/form-data; boundary=b")
            .body(Body::from(scan))?;
        assert_eq!(
            router.clone().oneshot(request).await?.status(),
            StatusCode::OK
        );

        let files = || {
            std::fs::read_dir(directory.path().join("documents"))
                .unwrap()
                .count()
        };
        assert_eq!(files(), 4);
        let ids: Vec<_> = store.read(|s| s.documents.iter().map(|d| d.id.clone()).collect());
        let request = Request::post("/api/documents/purge")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({"ids": ids}).to_string()))?;
        assert_eq!(router.oneshot(request).await?.status(), StatusCode::OK);
        assert_eq!(files(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn uploads_name_saved_invoices_only_to_readers_and_report_failures() -> anyhow::Result<()>
    {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        let org = store.org("").id;
        let (app, _events) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, Some("legacy".into()));
        let credential = |scopes: &[&str]| {
            let scopes = scopes.iter().map(|s| s.to_string()).collect();
            let created = store.create_api_credential("test", &org, scopes);
            created.map(|(_, secret)| secret.expose().to_owned())
        };
        let (writer, reader) = (credential(&["upload"])?, credential(&["upload", "read"])?);
        let send = |token: String, content: &'static [&'static str]| {
            let mut body = String::new();
            for text in content {
                body += &format!("--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{text}.pdf\"\r\n\r\n%PDF-1.7 {text}\r\n");
            }
            let request = Request::post("/api/documents/upload")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-org", &org)
                .header(header::CONTENT_TYPE, "multipart/form-data; boundary=b")
                .body(Body::from(body + "--b--\r\n"))
                .unwrap();
            let router = router.clone();
            async move {
                let reply = router.oneshot(request).await.unwrap();
                let status = reply.status();
                let bytes = axum::body::to_bytes(reply.into_body(), 1 << 20).await;
                let value: Value = serde_json::from_slice(&bytes.unwrap()).unwrap();
                (status, value)
            }
        };
        assert_eq!(send(writer.clone(), &["one"]).await.1["added"], 1);
        for token in [writer, "legacy".into()] {
            let (_, reply) = send(token, &["one"]).await;
            assert_eq!(reply["skipped"], 1);
            assert_eq!(reply["duplicates"], json!([]));
        }
        let (_, reply) = send(reader.clone(), &["one"]).await;
        assert_eq!(reply["duplicates"][0]["name"], "one.pdf");

        std::fs::remove_dir_all(directory.path().join("documents"))?;
        let (status, reply) = send(reader.clone(), &["one", "two"]).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(reply["skipped"], 1);
        assert_eq!(reply["failed"], json!(["two.pdf"]));
        let (status, _) = send(reader, &["two"]).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        Ok(())
    }

    #[tokio::test]
    async fn an_upload_that_breaks_off_names_the_lost_file() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        let (app, _events) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, None);
        let head = |name: &str| {
            format!("--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n\r\n%PDF-1.7 {name}")
        };
        let first = head("first.pdf") + "\r\n";
        for (body, status, added, failed) in [
            (
                first.clone() + &head("second.pdf"),
                200,
                json!(1),
                json!(["second.pdf"]),
            ),
            // The name of the next file did not arrive.
            (
                head("third.pdf") + "\r\n--b\r\nContent-Dis",
                200,
                json!(1),
                json!([]),
            ),
            (head("fourth.pdf"), 400, json!(null), json!(null)),
        ] {
            let request = Request::post("/api/documents/upload")
                .header(header::CONTENT_TYPE, "multipart/form-data; boundary=b")
                .body(Body::from(body))?;
            let reply = router.clone().oneshot(request).await?;
            assert_eq!(reply.status().as_u16(), status);
            let reply: Value =
                serde_json::from_slice(&axum::body::to_bytes(reply.into_body(), 1 << 20).await?)?;
            assert_eq!((&reply["added"], &reply["failed"]), (&added, &failed));
            if status == 200 {
                assert_eq!(reply["incomplete"], true);
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_known_scan_tells_where_the_invoice_is() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        let org = store.org("").id;
        let (app, _events) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, Some("scanner".into()));
        let send = || async {
            let body = "--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.pdf\"\r\n\r\n%PDF-1.7\nknown\r\n--b--\r\n";
            let request = Request::post("/api/documents/upload?mode=scan")
                .header(header::AUTHORIZATION, "Bearer scanner")
                .header("x-org", &org)
                .header(header::CONTENT_TYPE, "multipart/form-data; boundary=b")
                .body(Body::from(body))
                .unwrap();
            let reply = router.clone().oneshot(request).await.unwrap();
            assert_eq!(reply.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(reply.into_body(), 1 << 20).await;
            serde_json::from_slice::<Value>(&bytes.unwrap()).unwrap()
        };
        let first = send().await;
        assert_eq!(
            (&first["duplicate"], &first["deleted"]),
            (&json!(false), &json!(false))
        );
        for (status, deleted) in [
            (DocStatus::Pending, false),
            (DocStatus::Accepted, false),
            (DocStatus::Ignored, false),
            (DocStatus::Accepted, true),
            (DocStatus::Ignored, true),
        ] {
            store.update_documents(|state| {
                state.documents[0].status = status.clone();
                state.documents[0].deleted_at = deleted.then(Utc::now);
            })?;
            let again = send().await;
            assert_eq!(again["id"], first["id"]);
            assert_eq!(again["duplicate"], true);
            assert_eq!(again["status"], json!(status));
            assert_eq!(again["deleted"], deleted);
            store.read(|state| {
                assert_eq!(state.documents.len(), 1);
                assert_eq!(state.documents[0].deleted_at.is_some(), deleted);
            });
        }
        Ok(())
    }

    #[tokio::test]
    async fn scan_vendor_rules_apply_at_intake_and_on_reevaluation() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        let org = store.org("").id;
        let (app, _rx) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, Some("scanner".into()));
        let (_, other) = call(&router, "POST", "/api/orgs", "", json!({"name": "Other"})).await;
        assert!(store
            .vendor_for(other["id"].as_str().unwrap(), "Acme", None)
            .is_some());
        let vendor = store.vendor_for(&org, "Acme", None).unwrap();
        let first = store.update(|s| crate::tags::create_tag(s, &org, "First", None).unwrap());
        let second = store.update(|s| crate::tags::create_tag(s, &org, "Second", None).unwrap());
        let (status, rule) = call(
            &router,
            "POST",
            "/api/tagging-rules",
            &org,
            json!({
                "name": "Acme", "tags": [first.id],
                "conditions": [{"field": "vendor", "vendor_id": vendor.id}],
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let multipart = concat!(
            "--boundary\r\nContent-Disposition: form-data; name=\"file\"; filename=\"scan.pdf\"\r\nContent-Type: application/pdf\r\n\r\n%PDF-1.7\nminimal\r\n",
            "--boundary\r\nContent-Disposition: form-data; name=\"metadata\"\r\n\r\n{\"vendor\":\"acme\",\"invoice_id\":\"I-1\",\"date\":\"2026-12-01\",\"amount\":12,\"currency\":\"EUR\"}\r\n--boundary--\r\n"
        );
        let response = router
            .clone()
            .oneshot(
                Request::post("/api/documents/upload?mode=scan&auto_export=true")
                    .header(header::AUTHORIZATION, "Bearer scanner")
                    .header("x-org", &org)
                    .header(
                        header::CONTENT_TYPE,
                        "multipart/form-data; boundary=boundary",
                    )
                    .body(Body::from(multipart))?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let (_, docs) = call(&router, "GET", "/api/documents", &org, Value::Null).await;
        assert_eq!(docs[0]["vendor_id"], vendor.id);
        assert_eq!(docs[0]["effective_tags"], json!([first.id]));

        // Editing the rule leaves the scan alone until explicit re-evaluation.
        let (status, _) = call(
            &router,
            "PATCH",
            &format!("/api/tagging-rules/{}", rule["id"].as_str().unwrap()),
            &org,
            json!({"tags": [second.id]}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (_, preview) = call(
            &router,
            "POST",
            "/api/tagging-rules/reevaluate",
            &org,
            json!({"dry_run": true}),
        )
        .await;
        assert_eq!(preview["affected"], 1);
        let (status, _) = call(
            &router,
            "POST",
            "/api/tagging-rules/reevaluate",
            &org,
            json!({"token": preview["token"]}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (_, docs) = call(&router, "GET", "/api/documents", &org, Value::Null).await;
        assert_eq!(docs[0]["effective_tags"], json!([second.id]));
        Ok(())
    }

    #[tokio::test]
    async fn vendor_change_requeues_export_unblocked_by_a_rule() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        let org = store.org("").id;
        store.update(|s| {
            let group =
                crate::tags::create_group(s, &org, "Cost center", Requirement::Error).unwrap();
            let tag = crate::tags::create_tag(s, &org, "Hosting", Some(&group.id)).unwrap();
            crate::export::package::add_test_destination(
                s,
                json!({
                    "id": "folder", "org_id": org, "type": "filesystem", "enabled": true,
                    "fields": {"directoryPath": directory.path().join("out")},
                    "created_at": "2026-12-01T00:00:00Z"
                }),
            );
            tag
        });
        let vendor = store.vendor_for(&org, "Acme", None).unwrap();
        store.update(|s| {
            crate::rules::create_rule(
                s,
                &org,
                serde_json::from_value(json!({
                    "name": "Acme", "tags": [s.tags[0].id],
                    "conditions": [{"field": "vendor", "vendor_id": vendor.id}]
                }))
                .unwrap(),
            )
            .unwrap()
        });
        let doc = serde_json::from_value(json!({
            "id": "inv", "org_id": org, "type": "invoice", "date": "2026-12-01",
            "provider": "local", "pdf_file": "", "type_check": {"state": "answered"}, "created_at": "2026-12-01T00:00:00Z"
        }))?;
        store.store_document(doc, b"%PDF").ok().unwrap();
        store.update_documents(|s| {
            s.documents[0].exports.insert("folder".into(), serde_json::from_value(json!({
                "status": "blocked", "error": "Missing tag: Cost center", "timestamp": "2026-12-01T00:00:00Z"
            })).unwrap());
        })?;
        let (app, mut rx) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, None);
        let (status, _) = call(
            &router,
            "PATCH",
            "/api/documents/inv",
            &org,
            json!({"vendor": "Acme"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            matches!(rx.try_recv(), Ok(crate::runner::ExportJob::Auto { doc_id, .. }) if doc_id == "inv")
        );

        // A destination that is turned on again sends what waited for it.
        for enabled in [false, true] {
            let body = json!({"enabled": enabled});
            let (status, _) = call(&router, "PATCH", "/api/destinations/folder", &org, body).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(rx.try_recv().is_ok(), enabled);
        }
        Ok(())
    }

    #[tokio::test]
    async fn tagging_rules_are_scoped_and_reevaluated_explicitly() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        let (app, _rx) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, None);
        let org = store.org("").id;
        let (_, other) = call(&router, "POST", "/api/orgs", "", json!({"name": "Other"})).await;
        let other = other["id"].as_str().unwrap().to_string();
        let (_, acme) = call(
            &router,
            "POST",
            "/api/vendors",
            &org,
            json!({"name": "Acme"}),
        )
        .await;
        let acme = acme["id"].as_str().unwrap().to_string();
        let (_, beta) = call(
            &router,
            "POST",
            "/api/vendors",
            &org,
            json!({"name": "Beta"}),
        )
        .await;
        let beta = beta["id"].as_str().unwrap().to_string();
        let (_, hosting) = call(
            &router,
            "POST",
            "/api/tags",
            &org,
            json!({"name": "Hosting"}),
        )
        .await;
        let hosting = hosting["id"].as_str().unwrap().to_string();
        let add = |id: &str, vendor: &str, subject: &str| {
            let doc: Document = serde_json::from_value(json!({
                "id": id, "org_id": org, "type": "invoice", "date": "2026-12-01",
                "vendor": "Acme", "vendor_id": vendor, "provider": "email", "pdf_file": "",
                "email": {"from_name": "", "from_address": "", "to": "", "subject": subject,
                          "message_id": id},
                "created_at": "2026-12-01T00:00:00Z"
            }))
            .unwrap();
            store.store_document(doc, id.as_bytes()).ok().unwrap()
        };
        // Collected before the rule existed.
        add("old", &acme, "Your hosting invoice");

        let rule = json!({
            "name": "Acme hosting", "tags": [hosting],
            "conditions": [{"field": "vendor", "vendor_id": acme},
                           {"field": "subject_contains", "text": "HOSTING"}],
        });
        // Vendors and tags must belong to the rule's organization.
        let (status, _) = call(&router, "POST", "/api/tagging-rules", &other, rule.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, created) = call(&router, "POST", "/api/tagging-rules", &org, rule).await;
        assert_eq!(status, StatusCode::OK);
        let id = created["id"].as_str().unwrap().to_string();
        let (_, listed) = call(&router, "GET", "/api/tagging-rules", &other, Value::Null).await;
        assert_eq!(listed, json!([]));
        let uri = format!("/api/tagging-rules/{id}");
        let (status, _) = call(&router, "PATCH", &uri, &other, json!({"enabled": false})).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = call(&router, "DELETE", &uri, &other, Value::Null).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // New invoices get the rule's tags; the older one keeps its tags until re-evaluated.
        let new = add("new", &acme, "Hosting for December");
        assert_eq!(new.tags.automatic, vec![hosting.clone()]);
        assert_eq!(new.tags.automatic_sources[&hosting], id);
        let unchanged = add("beta", &beta, "Hosting");
        assert!(unchanged.tags.is_empty());
        assert!(store.read(|s| s.documents[0].tags.is_empty()));

        let reevaluate = "/api/tagging-rules/reevaluate";
        let (status, preview) =
            call(&router, "POST", reevaluate, &org, json!({"dry_run": true})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(preview["invoices"], 3);
        assert_eq!(preview["affected"], 1);
        assert_eq!(preview["listed"][0]["id"], "old");
        assert!(store.read(|s| s.documents[0].tags.is_empty()));
        let (status, _) = call(&router, "POST", reevaluate, &org, json!({})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "applying needs a preview");

        // Changing an invoice's vendor runs the rules for it. The preview's result is the
        // same, so it can still be applied.
        let stale = preview["token"].clone();
        let (status, _) = call(
            &router,
            "PATCH",
            "/api/documents/new",
            &org,
            json!({"vendor": "Beta"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(store.read(|s| s.documents[1].tags.automatic.is_empty()));
        let (_, same) = call(&router, "POST", reevaluate, &org, json!({"dry_run": true})).await;
        assert_eq!(same["token"], stale);
        // A new rule changes the result: the old preview can't be applied.
        let beta_rule = json!({
            "name": "Beta", "tags": [hosting],
            "conditions": [{"field": "vendor", "vendor_id": beta}],
        });
        let (status, _) = call(&router, "POST", "/api/tagging-rules", &org, beta_rule).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(&router, "POST", reevaluate, &org, json!({"token": stale})).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(store.read(|s| s.documents[0].tags.is_empty()));
        let (_, preview) = call(&router, "POST", reevaluate, &org, json!({"dry_run": true})).await;
        let (status, applied) = call(
            &router,
            "POST",
            reevaluate,
            &org,
            json!({"token": preview["token"]}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(applied["applied"], true);
        assert_eq!(applied["affected"], 3);
        store.read(|s| {
            for d in &s.documents {
                assert_eq!(d.tags.automatic, vec![hosting.clone()], "{}", d.id);
            }
        });
        // Running again changes nothing.
        let (_, again) = call(&router, "POST", reevaluate, &org, json!({"dry_run": true})).await;
        assert_eq!(again["changed"], 0);
        // A scope with a later start date leaves older invoices out.
        let (_, later) = call(
            &router,
            "POST",
            reevaluate,
            &org,
            json!({"dry_run": true, "since": "2027-01-01", "include_undated": false}),
        )
        .await;
        assert_eq!(later["invoices"], 0);

        // Deleting the vendor disables the rule instead of widening it.
        let (status, deleted) = call(
            &router,
            "DELETE",
            &format!("/api/vendors/{acme}"),
            &org,
            Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(deleted["disabled_rules"], json!(["Acme hosting"]));
        let (_, listed) = call(&router, "GET", "/api/tagging-rules", &org, Value::Null).await;
        assert_eq!(listed[0]["enabled"], false);
        Ok(())
    }

    #[tokio::test]
    async fn organization_creation_rejects_foreign_or_missing_pattern_groups() -> anyhow::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(dir.path())?);
        let org = store.org("").id;
        let group = store.update(|s| {
            crate::tags::create_group(s, &org, "Foreign", Requirement::Optional)
                .unwrap()
                .id
        });
        let (app, _rx) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, None);
        for id in [group.as_str(), "nonexistent"] {
            let (status, _) = call(&router, "POST", "/api/orgs", &org, json!({
                "name":"New organization", "export_pattern":{"sub_path_pattern":format!("{{{{groups.{id}}}}}"),"file_pattern":"{{invoiceId}}"}
            })).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(store.read(|s| s.organizations.len()), 1);
        }
        let (status, _) = call(
            &router,
            "POST",
            "/api/orgs",
            &org,
            json!({"name":"New organization"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        Ok(())
    }

    #[tokio::test]
    async fn export_patterns_reject_foreign_groups_on_save_and_preview() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(dir.path())?);
        let org = store.org("").id;
        let (app, _rx) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, None);
        let pattern =
            json!({"sub_path_pattern":"{{groups.foreign}}", "file_pattern":"{{invoiceId}}"});
        let (status, _) = call(
            &router,
            "PATCH",
            &format!("/api/orgs/{org}"),
            &org,
            json!({"export_pattern":pattern}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            store.org(&org).export_pattern.sub_path_pattern,
            "{{vendor}}"
        );
        let (status, _) = call(&router, "POST", "/api/export/preview", &org, pattern).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = call(&router, "POST", "/api/destinations", &org, json!({"type":"filesystem", "fields":{"patternMode":"custom", "subPathPattern":"{{groups.foreign}}"}})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(store.read(|s| s.destinations.is_empty()));
        Ok(())
    }

    #[tokio::test]
    async fn zip_leaves_out_unreadable_pdfs_and_reports_them() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(dir.path())?);
        let org = store.org("").id;
        for id in ["kept", "lost"] {
            let doc: Document = serde_json::from_value(json!({
                "id":id, "org_id":org, "type":"invoice", "date":"2026-12-01", "status":"accepted",
                "vendor":"Acme", "invoice_id":id, "provider":"local", "pdf_file":"", "type_check": {"state": "answered"}, "created_at":"2026-12-01T00:00:00Z"
            }))?;
            store
                .store_document(doc, format!("%PDF-1.7\n{id}").as_bytes())
                .ok()
                .unwrap();
        }
        store.update_documents(|s| {
            for d in &mut s.documents {
                d.status = DocStatus::Accepted;
            }
            s.documents[1].pdf_file = "missing.pdf".into();
        })?;
        let (app, _rx) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, None);
        let zip_request = |ids: Value| {
            Request::builder()
                .method("POST")
                .uri("/api/documents/zip")
                .header("x-org", org.as_str())
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "ids": ids }).to_string()))
                .unwrap()
        };
        let response = router
            .clone()
            .oneshot(zip_request(json!(["kept", "lost"])))
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["x-billcraft-skipped"], "lost");
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await?;
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes.to_vec()))?;
        assert_eq!(zip.len(), 1);
        assert!(zip.by_index(0)?.name().ends_with("kept.pdf"));
        let response = router.clone().oneshot(zip_request(json!(["lost"]))).await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        Ok(())
    }

    #[tokio::test]
    async fn referenced_groups_cannot_be_deleted_and_stale_patterns_do_not_lock_settings(
    ) -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(dir.path())?);
        let org = store.org("").id;
        let (app, _rx) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, None);
        let (_, g) = call(
            &router,
            "POST",
            "/api/tag-groups",
            &org,
            json!({"name":"Cost center"}),
        )
        .await;
        let gid = g["id"].as_str().unwrap().to_string();
        let pattern = json!({"sub_path_pattern": format!("{{{{groups.{gid}}}}}"), "file_pattern":"{{invoiceId}}"});
        let (status, _) = call(
            &router,
            "PATCH",
            &format!("/api/orgs/{org}"),
            &org,
            json!({"export_pattern":pattern}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, r) = call(
            &router,
            "DELETE",
            &format!("/api/tag-groups/{gid}"),
            &org,
            Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(
            r["error"]
                .as_str()
                .unwrap()
                .contains("organization export pattern"),
            "{r}"
        );
        assert!(store.read(|s| s.tag_groups.iter().any(|g| g.id == gid)));
        // A folder destination with its own pattern is named in the refusal too.
        store.update(|s| {
            s.organizations[0].export_pattern.sub_path_pattern = "{{vendor}}".into();
            s.destinations.push(serde_json::from_value(json!({
                "id":"folder", "org_id":org, "type":"filesystem", "name":"Archive", "enabled":true,
                "fields":{"patternMode":"custom","subPathPattern":format!("{{{{groups.{gid}}}}}")},
                "created_at":"2026-12-01T00:00:00Z"
            })).unwrap());
        });
        let (status, r) = call(
            &router,
            "DELETE",
            &format!("/api/tag-groups/{gid}"),
            &org,
            Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(r["error"].as_str().unwrap().contains("Archive"), "{r}");
        // Patterns made stale some other way (an old backup, a hand edit) don't block unrelated edits.
        store.update(|s| {
            s.organizations[0].export_pattern.sub_path_pattern = "{{groups.gone}}".into();
            s.destinations[0]
                .fields
                .insert("subPathPattern".into(), json!("{{groups.gone}}"));
        });
        let (status, _) = call(
            &router,
            "PATCH",
            &format!("/api/orgs/{org}"),
            &org,
            json!({"name":"Renamed"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(
            &router,
            "PATCH",
            "/api/destinations/folder",
            &org,
            json!({"enabled":false}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        // Saving the stale pattern itself is still rejected.
        let (status, _) = call(
            &router,
            "PATCH",
            &format!("/api/orgs/{org}"),
            &org,
            json!({"export_pattern":{"sub_path_pattern":"{{groups.other}}","file_pattern":""}}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        Ok(())
    }

    #[tokio::test]
    async fn partial_deliveries_need_a_confirmation_of_their_current_state() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(dir.path())?);
        let org = store.org("").id;
        for id in ["partial", "clean"] {
            let doc: Document = serde_json::from_value(json!({
                "id":id, "org_id":org, "type":"invoice", "date":"2026-12-01",
                "vendor":"Acme", "provider":"local", "pdf_file":"", "type_check": {"state": "answered"}, "created_at":"2026-12-01T00:00:00Z"
            }))?;
            store
                .store_document(doc, format!("%PDF-1.7\n{id}").as_bytes())
                .ok()
                .unwrap();
        }
        let record = |time: &str| -> crate::model::ExportRecord {
            serde_json::from_value(json!({
                "status":"failed", "code":"partial_delivery", "existing":["voucher-42"],
                "error":"Upload failed", "timestamp":time
            }))
            .unwrap()
        };
        store.update_documents(|s| {
            for id in ["one", "two"] {
                s.destinations.push(
                    serde_json::from_value(json!({
                        "id":id, "org_id":org, "type":"filesystem", "enabled":true,
                        "created_at":"2026-12-01T00:00:00Z"
                    }))
                    .unwrap(),
                );
            }
            s.documents[0]
                .exports
                .insert("one".into(), record("2026-12-01T00:00:00Z"));
        })?;
        let (app, mut rx) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, None);
        let export = |body: Value| call(&router, "POST", "/api/documents/export", &org, body);

        let (_, listed) = call(&router, "GET", "/api/destinations", &org, Value::Null).await;
        assert_eq!(listed[0]["failed_exports"], 1);
        assert_eq!(listed[1]["failed_exports"], 0);
        store.update_documents(|s| s.documents[0].deleted_at = Some(Utc::now()))?;
        let (_, listed) = call(&router, "GET", "/api/destinations", &org, Value::Null).await;
        assert_eq!(listed[0]["failed_exports"], 0);
        store.update_documents(|s| s.documents[0].deleted_at = None)?;

        let body = json!({"ids":["partial","clean"], "destination_id":"one"});
        let (_, report) = export(body.clone()).await;
        assert_eq!(report["validation_required"], true);
        assert_eq!(report["queued"], false);
        assert_eq!(report["partial"].as_array().unwrap().len(), 1);
        assert_eq!(report["partial"][0]["references"], json!(["voucher-42"]));
        assert_eq!(report["partial"][0]["destination_id"], "one");
        assert_eq!(report["eligible_without_partial"], json!(["clean"]));
        assert!(rx.try_recv().is_err());

        // Another attempt since then makes the confirmation stale.
        let mut confirmed = body.clone();
        confirmed["confirmation"] = report["validation_token"].clone();
        store.update_documents(|s| {
            s.documents[0]
                .exports
                .insert("one".into(), record("2026-12-02T00:00:00Z"));
        })?;
        let (_, stale) = export(confirmed.clone()).await;
        assert_eq!(stale["queued"], false);
        confirmed["confirmation"] = stale["validation_token"].clone();
        let (_, sent) = export(confirmed).await;
        assert_eq!(sent["queued"], true);
        let crate::runner::ExportJob::Manual {
            partial,
            send_partial,
            ..
        } = rx.try_recv()?
        else {
            panic!("expected manual job")
        };
        assert!(send_partial);
        assert_eq!(partial.len(), 1);
        assert_eq!(partial[0].doc_id, "partial");
        assert_eq!(
            partial[0].timestamp,
            record("2026-12-02T00:00:00Z").timestamp
        );

        // Skipping needs no confirmation. The other destination can still get the invoice.
        // The job names the delivery to leave out, in case an earlier job completes it.
        for (destination, ids, left_out) in [
            (Some("one"), vec!["clean"], 0),
            (None, vec!["partial", "clean"], 1),
        ] {
            let (_, sent) = export(json!({
                "ids":["partial","clean"], "destination_id":destination, "skip_partial":true
            }))
            .await;
            assert_eq!(sent["queued"], true, "{sent}");
            assert_eq!(sent["partial"], json!([]));
            let crate::runner::ExportJob::Manual {
                doc_ids,
                partial,
                send_partial,
                ..
            } = rx.try_recv()?
            else {
                panic!("expected manual job")
            };
            assert_eq!(doc_ids, ids);
            assert!(!send_partial);
            assert_eq!(partial.len(), left_out);
        }
        let only = json!({"ids":["partial"], "destination_id":"one", "skip_partial":true});
        assert_eq!(export(only).await.1["queued"], false);

        // The answer names destinations whose exporter is missing. The others still get the invoice.
        store.update(|s| {
            s.destinations[0].kind = "gone".into();
            s.destinations[0].name = "Archive".into();
        });
        let (_, sent) = export(json!({"ids":["clean"]})).await;
        assert_eq!(sent["queued"], true);
        let expected =
            json!([{"id":"one", "name":"Archive", "error":"The exporter gone is not installed"}]);
        assert_eq!(sent["unavailable_destinations"], expected);
        // Nothing was asked of that destination here.
        let (_, sent) = export(json!({"ids":["partial"], "skip_partial":true})).await;
        assert_eq!(sent["queued"], true);
        assert_eq!(sent["unavailable_destinations"], json!([]));

        // A ZIP download delivers nothing.
        let zip = json!({"ids":["partial"], "for_zip":true});
        let (_, report) = call(
            &router,
            "POST",
            "/api/documents/export-validation",
            &org,
            zip,
        )
        .await;
        assert_eq!(report["validation_required"], false);
        assert_eq!(report["partial"], json!([]));
        Ok(())
    }

    #[tokio::test]
    async fn manual_exports_wait_for_confirmation_and_revalidate() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(dir.path())?);
        let org = store.org("").id;
        for id in ["blocked", "warned", "clean"] {
            let doc: Document = serde_json::from_value(json!({
                "id":id, "org_id":org, "type":"invoice", "date":"2026-12-01",
                "vendor":"Acme", "provider":"local", "pdf_file":"", "type_check": {"state": "answered"}, "created_at":"2026-12-01T00:00:00Z"
            }))?;
            store
                .store_document(doc, format!("%PDF-1.7\n{id}").as_bytes())
                .ok()
                .unwrap();
        }
        store.update_documents(|s| {
            let e = crate::tags::create_group(s, &org, "Cost center", Requirement::Error).unwrap();
            let w = crate::tags::create_group(s, &org, "Project", Requirement::Warning).unwrap();
            let t = crate::tags::create_tag(s, &org, "CC", Some(&e.id)).unwrap();
            let p = crate::tags::create_tag(s, &org, "P", Some(&w.id)).unwrap();
            s.documents[1].tags.manual.push(t.id.clone());
            s.documents[2].tags.manual = vec![t.id, p.id];
            s.destinations.push(
                serde_json::from_value(json!({
                    "id":"folder", "org_id":org, "type":"filesystem", "enabled":true,
                    "created_at":"2026-12-01T00:00:00Z"
                }))
                .unwrap(),
            );
        })?;
        let (app, mut rx) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, None);
        let body = json!({"ids":["blocked","warned","clean"], "destination_id":"folder"});
        let (_, r) = call(&router, "POST", "/api/documents/export", &org, body.clone()).await;
        assert_eq!(r["validation_required"], true);
        assert_eq!(r["queued"], false);
        assert!(rx.try_recv().is_err());
        assert_eq!(r["blocked"][0]["groups"], json!(["Cost center"]));
        assert_eq!(r["warnings"].as_array().unwrap().len(), 2);
        let (_, preview) = call(
            &router,
            "POST",
            "/api/documents/export-validation",
            &org,
            body.clone(),
        )
        .await;
        assert_eq!(preview["validation_token"], r["validation_token"]);
        assert!(rx.try_recv().is_err());
        let mut confirmed = body.clone();
        confirmed["confirmation"] = r["validation_token"].clone();
        let (_, sent) = call(
            &router,
            "POST",
            "/api/documents/export",
            &org,
            confirmed.clone(),
        )
        .await;
        assert_eq!(sent["queued"], true);
        match rx.try_recv().unwrap() {
            crate::runner::ExportJob::Manual { doc_ids, .. } => {
                assert_eq!(doc_ids, vec!["warned", "clean"])
            }
            _ => panic!("expected manual job"),
        }
        store.update_documents(|s| s.documents[2].tags.manual.clear())?;
        let (_, changed) = call(&router, "POST", "/api/documents/export", &org, confirmed).await;
        assert_eq!(changed["validation_required"], true);
        assert!(rx.try_recv().is_err());
        let (status, r) = call(
            &router,
            "POST",
            "/api/documents/zip",
            &org,
            json!({"ids":["blocked"]}),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(r["eligible_ids"], json!([]));
        let (status, _) = call(
            &router,
            "GET",
            "/api/documents/zip?ids=blocked",
            &org,
            Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        let (_, warning) = call(
            &router,
            "POST",
            "/api/documents/export",
            &org,
            json!({"ids":["warned"]}),
        )
        .await;
        assert_eq!(warning["validation_required"], true);
        assert!(rx.try_recv().is_err());
        Ok(())
    }

    #[tokio::test]
    async fn tags_are_managed_assigned_and_checked_before_export() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        let (app, _rx) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, None);
        let org = store.org("").id;
        let (_, other) = call(&router, "POST", "/api/orgs", "", json!({"name": "Other"})).await;
        let other = other["id"].as_str().unwrap().to_string();
        let doc: Document = serde_json::from_value(json!({
            "id": "inv", "org_id": org, "type": "invoice", "date": "2026-12-01",
            "vendor": "Acme", "provider": "local", "pdf_file": "", "type_check": {"state": "answered"},
            "created_at": "2026-12-01T00:00:00Z"
        }))?;
        store.store_document(doc, b"%PDF").ok().unwrap();

        let (status, group) = call(
            &router,
            "POST",
            "/api/tag-groups",
            &org,
            json!({"name": "Cost center", "requirement": "error"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let group = group["id"].as_str().unwrap().to_string();
        let mut ids = vec![];
        for name in ["CC-1", "CC-2"] {
            let (_, tag) = call(
                &router,
                "POST",
                "/api/tags",
                &org,
                json!({"name": name, "group_id": group}),
            )
            .await;
            ids.push(tag["id"].as_str().unwrap().to_string());
        }
        let (status, _) = call(&router, "POST", "/api/tags", &org, json!({"name": "cc-1"})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (_, foreign) = call(
            &router,
            "POST",
            "/api/tags",
            &other,
            json!({"name": "Foreign"}),
        )
        .await;

        call(
            &router,
            "POST",
            "/api/destinations",
            &org,
            json!({"type": "filesystem", "name": "Folder", "enabled": true}),
        )
        .await;
        let (_, report) = call(
            &router,
            "POST",
            "/api/documents/export",
            &org,
            json!({"ids": ["inv"]}),
        )
        .await;
        assert_eq!(report["blocked"][0]["groups"], json!(["Cost center"]));
        assert_eq!(report["blocked"][0]["group_ids"], json!([group]));

        let (status, doc) = call(
            &router,
            "POST",
            "/api/documents/inv/tags",
            &org,
            json!({"tag_id": ids[0]}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(doc["missing_groups"], json!([]));
        let (_, doc) = call(
            &router,
            "POST",
            "/api/documents/inv/tags",
            &org,
            json!({"tag_id": ids[1]}),
        )
        .await;
        assert_eq!(doc["effective_tags"], json!([ids[1]]));
        let (status, _) = call(
            &router,
            "POST",
            "/api/documents/inv/tags",
            &org,
            json!({"tag_id": foreign["id"]}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let (_, page) = call(&router, "GET", "/api/invoices", &org, Value::Null).await;
        assert_eq!(page["docs"][0]["effective_tags"], json!([ids[1]]));
        let (_, tags) = call(&router, "GET", "/api/tags", &org, Value::Null).await;
        assert_eq!(tags["tags"][1]["invoices"], 1);
        let (_, report) = call(
            &router,
            "POST",
            "/api/documents/export",
            &org,
            json!({"ids": ["inv"]}),
        )
        .await;
        assert_eq!(report["blocked"], json!([]));

        let (_, renamed) = call(
            &router,
            "PATCH",
            &format!("/api/tags/{}", ids[1]),
            &org,
            json!({"name": "CC-200"}),
        )
        .await;
        assert_eq!(renamed["name"], "CC-200");
        // A tag's group can't change, also not together with a rename.
        let (_, travel) = call(
            &router,
            "POST",
            "/api/tags",
            &org,
            json!({"name": "Travel"}),
        )
        .await;
        let travel = travel["id"].as_str().unwrap().to_string();
        let (status, _) = call(
            &router,
            "PATCH",
            &format!("/api/tags/{travel}"),
            &org,
            json!({"name": "Trip", "group_id": group}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (_, tags) = call(&router, "GET", "/api/tags", &org, Value::Null).await;
        assert_eq!(tags["tags"][2]["name"], "Travel");
        assert_eq!(tags["tags"][2]["group_id"], Value::Null);
        call(
            &router,
            "DELETE",
            &format!("/api/tags/{travel}"),
            &org,
            Value::Null,
        )
        .await;
        let (_, doc) = call(
            &router,
            "DELETE",
            &format!("/api/documents/inv/tags/{}", ids[1]),
            &org,
            Value::Null,
        )
        .await;
        assert_eq!(doc["missing_groups"][0]["name"], "Cost center");
        let (status, _) = call(
            &router,
            "DELETE",
            &format!("/api/tag-groups/{group}"),
            &org,
            Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (_, tags) = call(&router, "GET", "/api/tags", &org, Value::Null).await;
        assert_eq!(tags["groups"], json!([]));
        assert_eq!(tags["tags"][0]["group_id"], Value::Null);
        Ok(())
    }

    #[tokio::test]
    async fn overrides_can_be_reset_cleared_and_changed_in_bulk() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        let (app, _rx) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, None);
        let org = store.org("").id;
        let (_, other) = call(&router, "POST", "/api/orgs", "", json!({"name": "Other"})).await;
        let other = other["id"].as_str().unwrap().to_string();
        for (id, pdf) in [("a", b"%PDF-a"), ("b", b"%PDF-b")] {
            let doc: Document = serde_json::from_value(json!({
                "id": id, "org_id": org, "type": "invoice", "date": "2026-12-01",
                "vendor": "Acme", "invoice_id": id, "provider": "local", "pdf_file": "", "type_check": {"state": "answered"},
                "created_at": "2026-12-01T00:00:00Z"
            }))?;
            store.store_document(doc, pdf).ok().unwrap();
        }
        let (_, group) = call(
            &router,
            "POST",
            "/api/tag-groups",
            &org,
            json!({"name": "Cost center", "requirement": "warning"}),
        )
        .await;
        let group = group["id"].as_str().unwrap().to_string();
        let mut ids = vec![];
        for name in ["CC-1", "CC-2"] {
            let (_, tag) = call(
                &router,
                "POST",
                "/api/tags",
                &org,
                json!({"name": name, "group_id": group}),
            )
            .await;
            ids.push(tag["id"].as_str().unwrap().to_string());
        }
        // A rule chose CC-1 for invoice a.
        store.update_documents(|s| {
            let catalog = crate::tags::Catalog {
                tags: &s.tags,
                groups: &s.tag_groups,
            };
            let d = s.documents.iter_mut().find(|d| d.id == "a").unwrap();
            catalog.set_automatic(d, std::slice::from_ref(&ids[0]));
        })?;

        let (_, doc) = call(
            &router,
            "POST",
            "/api/documents/a/tags",
            &org,
            json!({"tag_id": ids[1]}),
        )
        .await;
        assert_eq!(doc["effective_tags"], json!([ids[1]]));
        assert_eq!(doc["tag_details"]["groups"][0]["source"], "manual");
        assert_eq!(
            doc["tag_details"]["groups"][0]["automatic_tag_id"],
            json!(ids[0])
        );
        let reset = format!("/api/documents/a/tag-groups/{group}/reset");
        let (_, doc) = call(&router, "POST", &reset, &org, Value::Null).await;
        assert_eq!(doc["effective_tags"], json!([ids[0]]));
        assert_eq!(doc["tag_details"]["groups"][0]["source"], "automatic");
        let clear = format!("/api/documents/a/tag-groups/{group}/clear");
        let (_, doc) = call(&router, "POST", &clear, &org, Value::Null).await;
        assert_eq!(doc["effective_tags"], json!([]));
        assert_eq!(doc["tag_details"]["groups"][0]["source"], "cleared");
        assert_eq!(doc["missing_groups"][0]["name"], "Cost center");
        let (_, doc) = call(
            &router,
            "POST",
            &format!("/api/documents/a/tags/{}/reset", ids[1]),
            &org,
            Value::Null,
        )
        .await;
        assert_eq!(doc["effective_tags"], json!([ids[0]]));
        // Invoices of another organization can't be changed through it.
        let (status, _) = call(&router, "POST", &reset, &other, Value::Null).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let body = |dry_run: bool| json!({"ids": ["a", "b"], "add": [ids[1]], "dry_run": dry_run});
        let (status, report) = call(&router, "POST", "/api/documents/tags", &org, body(true)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(report["changed"], 2);
        assert_eq!(
            report["added"][0]["replaced"],
            json!([{"tag_id": ids[0], "from_rule": true, "invoices": 1}])
        );
        let (_, page) = call(&router, "GET", "/api/invoices", &org, Value::Null).await;
        let effective = |page: &Value, id: &str| {
            page["docs"]
                .as_array()
                .unwrap()
                .iter()
                .find(|d| d["id"] == id)
                .unwrap()["effective_tags"]
                .clone()
        };
        assert_eq!(effective(&page, "b"), json!([]));
        let (_, report) = call(&router, "POST", "/api/documents/tags", &org, body(false)).await;
        assert_eq!(report["added"][0]["added"], 2);
        let (_, page) = call(&router, "GET", "/api/invoices", &org, Value::Null).await;
        assert_eq!(effective(&page, "a"), json!([ids[1]]));
        assert_eq!(effective(&page, "b"), json!([ids[1]]));
        // A stale organization header never falls back to another organization's invoices.
        let (status, _) = call(&router, "POST", "/api/documents/tags", "gone", body(true)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = call(&router, "POST", &reset, "gone", Value::Null).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // Another organization can't use this organization's tags.
        let (status, _) = call(&router, "POST", "/api/documents/tags", &other, body(true)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = call(
            &router,
            "POST",
            "/api/documents/tags",
            &org,
            json!({"ids": ["a"], "add": ids}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        Ok(())
    }

    #[tokio::test]
    async fn invoices_filter_by_tags_and_missing_groups_across_pages() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        let (app, _rx) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, None);
        let org = store.org("").id;
        let (_, other) = call(&router, "POST", "/api/orgs", "", json!({"name": "Other"})).await;
        let other = other["id"].as_str().unwrap().to_string();
        // 150 invoices: every third one is "Acme" and the rest "Globex", over two months.
        for i in 0..150 {
            let doc: Document = serde_json::from_value(json!({
                "id": format!("d{i:03}"), "org_id": org, "type": "invoice",
                "date": format!("2026-{:02}-01", 10 + i % 2),
                "vendor": if i % 3 == 0 { "Acme" } else { "Globex" },
                "invoice_id": format!("n{i}"), "provider": "local", "pdf_file": "", "type_check": {"state": "answered"},
                "created_at": "2026-12-01T00:00:00Z"
            }))?;
            store
                .store_document(doc, format!("%PDF-{i}").as_bytes())
                .ok()
                .unwrap();
        }
        let (_, group) = call(
            &router,
            "POST",
            "/api/tag-groups",
            &org,
            json!({"name": "Cost center", "requirement": "warning"}),
        )
        .await;
        let group = group["id"].as_str().unwrap().to_string();
        let (_, cc) = call(
            &router,
            "POST",
            "/api/tags",
            &org,
            json!({"name": "CC-1", "group_id": group}),
        )
        .await;
        let cc = cc["id"].as_str().unwrap().to_string();
        let (_, travel) = call(
            &router,
            "POST",
            "/api/tags",
            &org,
            json!({"name": "Travel"}),
        )
        .await;
        let travel = travel["id"].as_str().unwrap().to_string();
        // A rule put CC-1 on the first 120 invoices; a person left the group empty on d000.
        store.update_documents(|s| {
            let catalog = crate::tags::Catalog {
                tags: &s.tags,
                groups: &s.tag_groups,
            };
            for d in s.documents.iter_mut().filter(|d| d.id.as_str() < "d120") {
                catalog.set_automatic(d, std::slice::from_ref(&cc));
            }
            let d = s.documents.iter_mut().find(|d| d.id == "d000").unwrap();
            catalog.clear_group(d, &group).unwrap();
        })?;
        call(
            &router,
            "POST",
            "/api/documents/d001/tags",
            &org,
            json!({"tag_id": travel}),
        )
        .await;

        let get = |query: String| {
            let router = router.clone();
            let org = org.clone();
            async move {
                call(
                    &router,
                    "GET",
                    &format!("/api/invoices?{query}"),
                    &org,
                    Value::Null,
                )
                .await
            }
        };
        let (status, page) = get(format!("tags={cc}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(page["total"], 119);
        assert_eq!(page["docs"].as_array().unwrap().len(), 100);
        let (_, page) = get(format!("tags={cc}&offset=100")).await;
        assert_eq!(page["docs"].as_array().unwrap().len(), 19);
        let (_, page) = get(format!("tags={cc},{travel}")).await;
        assert_eq!(page["total"], 1);
        let (_, page) = get(format!("tags={cc},{travel}&tag_mode=any")).await;
        assert_eq!(page["total"], 119);
        // Missing: the empty override plus the invoices no rule reached, warning or not.
        let (_, page) = get(format!("missing={group}")).await;
        assert_eq!(page["total"], 31);
        let (_, page) = get("untagged=true".into()).await;
        assert_eq!(page["total"], 31);
        // Filters combine with search, period and "select all".
        let (_, page) = get(format!("missing={group}&search=acme&period=2026-10")).await;
        let docs = page["docs"].as_array().unwrap();
        assert!(docs
            .iter()
            .all(|d| d["vendor"] == "Acme" && d["date"] == "2026-10-01"));
        assert_eq!(page["total"], 6);
        let (_, ids) = get(format!("missing={group}&ids_only=true")).await;
        assert_eq!(ids.as_array().unwrap().len(), 31);
        // Classifying an invoice takes it out of the missing result.
        call(
            &router,
            "POST",
            "/api/documents/d149/tags",
            &org,
            json!({"tag_id": cc}),
        )
        .await;
        let (_, page) = get(format!("missing={group}")).await;
        assert_eq!(page["total"], 30);
        // An invoice scope as a JSON body, as the export report sends it.
        let (status, page) = call(
            &router,
            "POST",
            "/api/invoices",
            &org,
            json!({"ids": ["d000", "d001", "d149"], "missing": group}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(page["docs"][0]["id"], "d000");
        assert_eq!(page["total"], 1);
        // Another organization can't filter by this organization's tags or see its invoices.
        let (status, _) = call(
            &router,
            "GET",
            &format!("/api/invoices?tags={cc}"),
            &other,
            Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (_, page) = call(
            &router,
            "POST",
            "/api/invoices",
            &other,
            json!({"ids": ["d000"]}),
        )
        .await;
        assert_eq!(page["total"], 0);
        Ok(())
    }

    /// The sidebar shortcuts read these counts: the invoice list's population per group, kept out
    /// of the polled state.
    #[tokio::test]
    async fn tag_group_counts_match_the_invoice_list() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        let (app, _rx) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, None);
        let org = store.org("").id;
        let (_, other) = call(&router, "POST", "/api/orgs", "", json!({"name": "Other"})).await;
        let other = other["id"].as_str().unwrap().to_string();
        for i in 0..4 {
            let doc: Document = serde_json::from_value(json!({
                "id": format!("d{i:02}"), "org_id": org, "type": "invoice",
                "date": "2026-10-01", "vendor": "Acme", "invoice_id": format!("n{i}"),
                "provider": "local", "pdf_file": "", "type_check": {"state": "answered"}, "created_at": "2026-12-01T00:00:00Z"
            }))?;
            store
                .store_document(doc, format!("%PDF-{i}").as_bytes())
                .ok()
                .unwrap();
        }
        let (_, group) = call(
            &router,
            "POST",
            "/api/tag-groups",
            &org,
            json!({"name": "Cost center", "requirement": "error"}),
        )
        .await;
        let required = group["id"].as_str().unwrap().to_string();
        let (_, group) = call(
            &router,
            "POST",
            "/api/tag-groups",
            &org,
            json!({"name": "Project", "requirement": "optional"}),
        )
        .await;
        let optional = group["id"].as_str().unwrap().to_string();
        let (_, tag) = call(
            &router,
            "POST",
            "/api/tags",
            &org,
            json!({"name": "CC-1", "group_id": required}),
        )
        .await;
        let cc = tag["id"].as_str().unwrap().to_string();

        let counts = |org: String| {
            let router = router.clone();
            async move {
                let (status, body) =
                    call(&router, "GET", "/api/tag-groups", &org, Value::Null).await;
                assert_eq!(status, StatusCode::OK);
                body["groups"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|g| {
                        (
                            g["id"].as_str().unwrap().to_string(),
                            g["missing"].as_u64().unwrap(),
                        )
                    })
                    .collect::<Vec<_>>()
            }
        };
        // Every listed invoice misses both groups; optional groups are counted too.
        assert_eq!(
            counts(org.clone()).await,
            vec![(required.clone(), 4), (optional.clone(), 4)]
        );
        // Classifying an invoice lowers its group's count, and only that one.
        call(
            &router,
            "POST",
            "/api/documents/d00/tags",
            &org,
            json!({"tag_id": cc}),
        )
        .await;
        assert_eq!(
            counts(org.clone()).await,
            vec![(required.clone(), 3), (optional.clone(), 4)]
        );
        // Another organization sees only its own groups.
        assert!(counts(other).await.is_empty());
        Ok(())
    }
}

#[cfg(test)]
mod access_tests;
#[cfg(test)]
mod auth_tests;
#[cfg(test)]
mod devices_tests;
#[cfg(test)]
mod keys_tests;

#[cfg(test)]
mod plugin_source_tests;

#[cfg(test)]
mod icon_tests {
    use super::*;

    #[test]
    fn only_test_apps_have_the_banner() {
        for (version, setting, expected) in [
            ("2.15.0-dev.480", None, true),
            ("2.15.0", Some("1"), true),
            ("2.15.0", None, false),
            ("2.15.0", Some("0"), false),
            ("2.15.0-rc.1", None, false),
        ] {
            assert_eq!(is_test_app(version, setting), expected, "{version}");
        }
        assert_eq!(icon_bytes("green", true), TEST_ICON);
        assert_eq!(icon_bytes("green", false), ICONS[0].1);
        assert_eq!(icon_bytes("touch", true), TEST_TOUCH_ICON);
        assert_ne!(icon_bytes("touch", false), TEST_TOUCH_ICON);
        // An unknown name gives the default icon.
        assert_eq!(icon_bytes("missing", true), TEST_ICON);
        assert_eq!(
            icon_bytes("purple-dark", true),
            icon_bytes("purple-dark", false)
        );
    }
}
