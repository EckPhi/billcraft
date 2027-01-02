//! The ERP connection of an organization: settings, approval, credential and connection test.
use super::contract::{
    Company, Data, HealthState, Operation, ProviderError, Reply, Request, Scope,
};
use super::storage::{self, Expiry, Record};
use super::transport::{self, EndpointGrant, Failure, Observations, Observed, Scheme};
use super::{Connection, ConnectionSettings, Cursor, HostError};
use crate::model::{new_id, PluginEntry, State};
use crate::plugin_store::package;
use crate::store::Store;
use chrono::{DateTime, Utc};
use reqwest::{header::HeaderValue, Url};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub enum Error {
    /// The organization does not exist.
    Missing,
    /// Something changed since the person or the test looked at it.
    Changed(&'static str),
    Invalid(&'static str),
    /// Something in the request does not exist in this organization.
    NotFound(&'static str),
    /// The ERP or its adapter did not give a usable answer.
    Erp(Outcome, Option<u16>),
    RateLimited(std::time::Duration),
    Storage(anyhow::Error),
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Self::Storage(error.into())
    }
}

pub(super) const SETTINGS_CHANGED: Error =
    Error::Changed("The ERP connection changed. Reload the page and try again.");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsInput {
    /// The revision that the person saw of this plugin's connection, or `null` if it had none.
    #[serde(deserialize_with = "Option::deserialize")]
    pub revision: Option<String>,
    pub package: String,
    pub origin: String,
    pub company: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialInput {
    pub revision: String,
    /// `null` removes the saved credential. A missing field is an error.
    #[serde(deserialize_with = "Option::deserialize")]
    pub credential: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnabledInput {
    pub enabled: bool,
    pub revision: String,
    /// Enabling approves the endpoints of this package revision.
    pub package_revision: Option<String>,
    /// The current connection, if it is on or collects invoices for the unattended sync, and the person
    /// agreed to turn it off for this one.
    pub turns_off: Option<String>,
    /// Use it next to the current connection, for copies of the invoices.
    #[serde(default)]
    pub copies: bool,
}

/// Names the connection that the person saw, so an outdated page cannot act on another one.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionInput {
    pub revision: String,
}

#[derive(Serialize)]
pub struct Overview {
    /// The main ERP.
    connection: Option<View>,
    /// The saved connections of other ERP plugins. They are off, except for one that gets copies.
    parked: Vec<View>,
    adapters: Vec<Adapter>,
}

#[derive(Serialize)]
struct Adapter {
    id: String,
    name: String,
    version: String,
    package_revision: String,
    authorization: Scheme,
    endpoints: Vec<EndpointGrant>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Enabled,
    Disabled,
    /// The adapter changed after it was approved. The connection is unusable until then.
    ApprovalRequired,
    AdapterMissing,
}

#[derive(Serialize)]
struct View {
    id: String,
    revision: String,
    package: String,
    origin: String,
    company: String,
    status: Status,
    /// Gets copies next to the main ERP.
    copies: bool,
    unattended: bool,
    /// The adapter can update drafts and read them back.
    can_sync_unattended: bool,
    credential_saved: bool,
    last_test: Option<TestResult>,
    credential_expires_at: Option<DateTime<Utc>>,
    /// `null` if the adapter cannot wait for changes in the ERP.
    live: Option<super::live::View>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Connected,
    /// The adapter answered without a successful request, so nothing proves the credential.
    NotVerified,
    CredentialRejected,
    /// The ERP knows the account, but it cannot use this company.
    CompanyRefused,
    /// HTTP 403 without a reason: a missing right, or an older ERP module that refuses the company.
    NotAllowed,
    Unreachable,
    TimedOut,
    RateLimited,
    ErpError,
    EndpointMissing,
    UnexpectedResponse,
    AdapterError,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Health {
    state: HealthState,
    provider_version: String,
    #[serde(default)]
    credential_expires_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct TestResult {
    tested_at: DateTime<Utc>,
    /// The tested adapter. A result says nothing about another one.
    package_revision: String,
    outcome: Outcome,
    /// The HTTP status behind a failure.
    http_status: Option<u16>,
    /// Unknown if the adapter did not list them.
    operations: Option<Vec<Operation>>,
    /// Missing if the check failed or the adapter does not support it.
    health: Option<Health>,
}

/// The installed adapter with this manifest ID.
pub(super) fn adapter<'a>(state: &'a State, org: &str, id: &str) -> Option<&'a PluginEntry> {
    state.plugins.of(org).find(|entry| {
        entry.definition["kind"] == package::FINANCIAL_INTEGRATION
            && entry.definition["id"] == id
            && package::validate(&entry.definition, true).is_ok()
    })
}

/// The name of an ERP plugin, or its ID if it is not installed.
pub fn plugin_name(state: &State, org: &str, package: &str) -> String {
    adapter(state, org, package).map_or_else(|| package.to_owned(), |entry| entry.name.clone())
}

/// Identifies one installation. Reinstalling the same package also needs a new approval.
fn package_revision(entry: &PluginEntry) -> String {
    let content = (&entry.id, entry.updated_at, &entry.definition);
    let encoded = serde_json::to_vec(&content).expect("package is JSON");
    crate::store::hex(&Sha256::digest(encoded))
}

pub(super) fn scheme(entry: &PluginEntry) -> Result<Scheme, Error> {
    Scheme::declared(&entry.definition).map_err(Error::Storage)
}

fn overview_in(
    board: &super::live::Board,
    state: &State,
    db: &rusqlite::Connection,
    org: &str,
) -> Result<Overview, Error> {
    let adapters = state
        .plugins
        .of(org)
        .filter(|entry| {
            entry.definition["id"]
                .as_str()
                .is_some_and(|id| adapter(state, org, id).is_some_and(|found| found.id == entry.id))
        })
        .map(|entry| {
            Ok(Adapter {
                id: entry.definition["id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                name: entry.name.clone(),
                version: entry.version.clone(),
                package_revision: package_revision(entry),
                authorization: scheme(entry)?,
                endpoints: transport::declared(&entry.definition).map_err(Error::Storage)?,
            })
        })
        .collect::<Result<_, Error>>()?;
    let view = |record: Record| {
        let current = adapter(state, org, &record.package).map(package_revision);
        let status = match (&current, &record.approval) {
            (None, _) => Status::AdapterMissing,
            (_, None) => Status::Disabled,
            (Some(current), Some(approved)) if current == approved => Status::Enabled,
            _ => Status::ApprovalRequired,
        };
        let live = adapter(state, org, &record.package)
            .filter(|entry| !record.copies && super::live::supported(&entry.definition))
            .map(|entry| {
                let enabled = status == Status::Enabled;
                super::live::view(board, db, org, &record, &entry.definition, enabled)
            })
            .transpose()?;
        Ok::<_, Error>(View {
            status,
            live,
            copies: record.copies,
            unattended: record.unattended,
            can_sync_unattended: super::transfer::context(state, db, org, &record.revision)
                .is_ok_and(|context| context.can_update),
            credential_saved: storage::has_credential(db, &state.secrets.vault, &record.id)?,
            credential_expires_at: storage::expiry(db, &record.id)?
                .and_then(|expiry| expiry.expires_at),
            last_test: record
                .last_test
                .as_deref()
                .and_then(|text| serde_json::from_str::<TestResult>(text).ok())
                .filter(|test| Some(&test.package_revision) == current.as_ref()),
            id: record.id,
            revision: record.revision,
            package: record.package,
            origin: record.origin,
            company: record.company,
        })
    };
    let parked = storage::parked(db, org)?;
    Ok(Overview {
        connection: storage::connection(db, org)?.map(view).transpose()?,
        parked: parked.into_iter().map(view).collect::<Result<_, _>>()?,
        adapters,
    })
}

/// Runs with the state and database locked, so checks and changes cannot interleave.
pub(super) fn with_org<T>(
    store: &Store,
    org: &str,
    action: impl FnOnce(&State, &mut rusqlite::Connection) -> Result<T, Error>,
) -> Result<T, Error> {
    store.read(|state| {
        if !state.organizations.iter().any(|entry| entry.id == org) {
            return Err(Error::Missing);
        }
        let mut db = store.db.lock().unwrap_or_else(|e| e.into_inner());
        action(state, &mut db)
    })
}

#[derive(Serialize)]
pub struct InUse {
    id: String,
    /// The name of the ERP plugin.
    erp: String,
    company: String,
    /// Gets copies next to the main ERP.
    copies: bool,
    unattended: bool,
}

/// The connections that invoices go to, the main one first.
pub fn in_use(store: &Store, org: &str) -> Result<Vec<InUse>, Error> {
    with_org(store, org, |state, db| {
        let used = storage::used(db, org)?.into_iter().map(|record| InUse {
            erp: plugin_name(state, org, &record.package),
            id: record.id,
            company: record.company,
            copies: record.copies,
            unattended: record.unattended,
        });
        Ok(used.collect())
    })
}

/// The current connection, if it is still the one that the person saw.
pub(super) fn seen(db: &rusqlite::Connection, org: &str, revision: &str) -> Result<Record, Error> {
    storage::connection(db, org)?
        .filter(|record| record.revision == revision)
        .ok_or(SETTINGS_CHANGED)
}

/// Like [`seen`], but also a connection that gets copies.
pub(super) fn seen_used(
    db: &rusqlite::Connection,
    org: &str,
    revision: &str,
) -> Result<Record, Error> {
    let mut used = storage::used(db, org)?.into_iter();
    used.find(|record| record.revision == revision)
        .ok_or(SETTINGS_CHANGED)
}

/// Like [`seen`], but for the setup, which also covers the connections of other ERP plugins.
fn seen_any(db: &rusqlite::Connection, org: &str, revision: &str) -> Result<Record, Error> {
    let mut all = storage::connections(db, org)?.into_iter();
    all.find(|record| record.revision == revision)
        .ok_or(SETTINGS_CHANGED)
}

fn of_package(
    db: &rusqlite::Connection,
    org: &str,
    package: &str,
) -> Result<Option<Record>, Error> {
    let mut all = storage::connections(db, org)?.into_iter();
    Ok(all.find(|record| record.package == package))
}

pub fn overview(store: &Store, org: &str) -> Result<Overview, Error> {
    with_org(store, org, |state, db| {
        overview_in(&store.erp_live, state, db, org)
    })
}

#[derive(Default, Serialize)]
pub struct Erp {
    id: String,
    name: String,
}

/// The main ERP, enabled or not, and those that get copies.
pub fn erps(store: &Store, org: &str) -> (Option<Erp>, Vec<Erp>) {
    with_org(store, org, |state, db| {
        let mut erps = (None, Vec::new());
        for record in storage::used(db, org)? {
            let erp = Erp {
                name: plugin_name(state, org, &record.package),
                id: record.id,
            };
            match record.copies {
                true => erps.1.push(erp),
                false => erps.0 = Some(erp),
            }
        }
        Ok(erps)
    })
    .unwrap_or_default()
}

fn entered_origin(origin: &str) -> Result<Url, Error> {
    let origin = Url::parse(origin.trim()).ok();
    origin.filter(transport::is_origin).ok_or(Error::Invalid(
        "Enter the ERP address as https:// and a host name, without a path",
    ))
}

fn entered_company(company: &str) -> Result<String, Error> {
    let company = company.trim();
    if !super::valid_id(company) {
        return Err(Error::Invalid("Enter the company as the ERP identifies it"));
    }
    Ok(company.to_owned())
}

pub fn save(store: &Store, org: &str, input: SettingsInput) -> Result<Overview, Error> {
    let origin = entered_origin(&input.origin)?.to_string();
    let company = entered_company(&input.company)?;
    with_org(store, org, |state, db| {
        let current = of_package(db, org, &input.package)?;
        if current.as_ref().map(|record| &record.revision) != input.revision.as_ref() {
            return Err(SETTINGS_CHANGED);
        }
        let before = current.as_ref().map(|record| record.id.clone());
        let copies = current.as_ref().is_some_and(|record| record.copies);
        // Another address can be another ERP, where existing record IDs and the credential must not
        // be used.
        let same_erp = current.filter(|record| record.origin == origin);
        if !same_erp
            .as_ref()
            .is_some_and(|record| record.company == company)
        {
            if adapter(state, org, &input.package).is_none() {
                return Err(Error::Invalid("Install the ERP adapter first"));
            }
            let record = Record {
                id: same_erp.map_or_else(new_id, |record| record.id),
                package: input.package,
                origin,
                company,
                approval: None,
                revision: new_id(),
                last_test: None,
                unattended: false,
                copies,
            };
            let tx = db.transaction()?;
            if let Some(before) = before {
                leave(&tx, &before)?;
                super::live::revoke(&tx, &before)?;
            }
            storage::save(&tx, org, &record)?;
            tx.commit()?;
        }
        overview_in(&store.erp_live, state, db, org)
    })
}

/// Ends the work for the ERP company that the connection leaves.
fn leave(tx: &rusqlite::Connection, connection: &str) -> Result<(), Error> {
    super::transfer::storage::guard_connection(tx, connection).map_err(connection_change_error)?;
    Ok(super::link::storage::clear_work(tx, connection)?)
}

pub fn set_credential(store: &Store, org: &str, input: CredentialInput) -> Result<Overview, Error> {
    with_org(store, org, |state, db| {
        let mut record = seen_any(db, org, &input.revision)?;
        let secret = input.credential.as_deref().map(str::trim);
        if let Some(secret) = secret {
            let entry = adapter(state, org, &record.package)
                .ok_or(Error::Invalid("Install the ERP adapter first"))?;
            scheme(entry)?
                .header(secret)
                .map_err(|_| Error::Invalid("Enter a valid credential"))?;
        } else {
            record.approval = None;
        }
        record.revision = new_id();
        record.last_test = None;
        storage::save_credential(db, &record, &state.secrets.vault, secret)
            .map_err(Error::Storage)?;
        overview_in(&store.erp_live, state, db, org)
    })
}

/// Ends the role of an ERP that gets copies. While a transfer is open, only a person or the ERP can
/// say how it ended, so the connection stays paused until then.
fn stop_copies(tx: &rusqlite::Connection, org: &str, record: &mut Record) -> Result<(), Error> {
    super::link::storage::clear_queue(tx, &record.id)?;
    super::transfer::stop_unattended(tx, org, &record.id)?;
    record.unattended = false;
    if super::transfer::storage::guard_connection(tx, &record.id).is_ok() {
        super::link::storage::clear_work(tx, &record.id)?;
        record.copies = false;
    }
    Ok(())
}

/// Whether the plugin has a connection, also one that is off.
pub fn connects(store: &Store, org: &str, plugin: &str) -> Result<bool, Error> {
    with_org(store, org, |state, db| {
        let entry = state.plugins.get(org, plugin);
        let package = entry.and_then(|entry| entry.definition["id"].as_str());
        Ok(match package {
            Some(package) => of_package(db, org, package)?.is_some(),
            None => false,
        })
    })
}

/// Whether this only approves the plugin of a connection that is on, without changing its role.
/// The revision stands for all of that, so it still holds when `set_enabled` checks it again.
pub fn only_approves(store: &Store, org: &str, input: &EnabledInput) -> Result<bool, Error> {
    with_org(store, org, |_, db| {
        let record = seen_any(db, org, &input.revision)?;
        let same = input.copies == record.copies && input.turns_off.is_none();
        Ok(input.enabled && record.approval.is_some() && same)
    })
}

pub fn set_enabled(store: &Store, org: &str, input: EnabledInput) -> Result<Overview, Error> {
    let overview = with_org(store, org, |state, db| {
        let mut record = seen_any(db, org, &input.revision)?;
        let copies = input.enabled && input.copies;
        let other = storage::connection(db, org)?.filter(|current| current.id != record.id);
        record.approval = if input.enabled {
            let current = adapter(state, org, &record.package)
                .map(package_revision)
                .ok_or(Error::Invalid("Install the ERP adapter first"))?;
            if input.package_revision.as_ref() != Some(&current) {
                return Err(Error::Changed(
                    "The ERP adapter changed. Reload the page and review its endpoints again.",
                ));
            }
            if !storage::has_credential(db, &state.secrets.vault, &record.id)? {
                return Err(Error::Invalid("Save the credential first"));
            }
            if copies && other.is_none() {
                return Err(Error::Invalid(
                    "Copies need another ERP as the main one. Turn this one on instead.",
                ));
            }
            // Even while it is off, unattended sync collects invoices, which the switch forgets.
            // Without a usable plugin, the page does not show a connection as on.
            let used = other.as_ref().filter(|other| {
                other.unattended
                    || other.approval.is_some() && adapter(state, org, &other.package).is_some()
            });
            if !copies && used.is_some_and(|used| input.turns_off.as_ref() != Some(&used.id)) {
                return Err(Error::Changed(
                    "This organization uses another ERP connection. Reload the page and try again.",
                ));
            }
            Some(current)
        } else {
            None
        };
        record.revision = new_id();
        let tx = db.transaction()?;
        if !input.enabled {
            // Nobody needs a warning about a connection that a person turned off.
            storage::forget_expiry(&tx, &record.id)?;
        }
        if input.enabled {
            // A former main ERP sends nothing by itself until a person asks for it again.
            record.unattended &= !copies || record.copies;
            record.copies = copies;
        } else if record.copies {
            stop_copies(&tx, org, &mut record)?;
        }
        match other {
            Some(other) if input.enabled && !copies => {
                leave(&tx, &other.id)?;
                super::live::pause(&tx, &other.id)?;
                storage::forget_expiry(&tx, &other.id)?;
                storage::switch(&tx, org, &record)?;
            }
            _ => storage::save(&tx, org, &record)?,
        }
        tx.commit()?;
        overview_in(&store.erp_live, state, db, org)
    })?;
    // Changes from the time while it was off are waiting.
    store.erp_wanted.notify_one();
    Ok(overview)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnattendedInput {
    pub revision: String,
    pub unattended: bool,
}

/// Turns the unattended sync on or off. It covers linked drafts and invoices accepted from now on.
pub fn set_unattended(store: &Store, org: &str, input: UnattendedInput) -> Result<Overview, Error> {
    let overview = with_org(store, org, |state, db| {
        let tx = db.transaction()?;
        let record = seen_any(&tx, org, &input.revision)?;
        if input.unattended {
            if !super::transfer::context(state, &tx, org, &input.revision)?.can_update {
                return Err(Error::Invalid(
                    "The ERP adapter cannot update drafts and read them back",
                ));
            }
        } else {
            super::link::storage::clear_queue(&tx, &record.id)?;
            super::transfer::stop_unattended(&tx, org, &record.id)?;
        }
        storage::set_unattended(&tx, &record.id, input.unattended)?;
        let overview = overview_in(&store.erp_live, state, &tx, org)?;
        tx.commit()?;
        Ok(overview)
    })?;
    store.erp_wanted.notify_one();
    Ok(overview)
}

pub fn remove(store: &Store, org: &str, input: RevisionInput) -> Result<Overview, Error> {
    with_org(store, org, |state, db| {
        let record = seen_any(db, org, &input.revision)?;
        let tx = db.transaction()?;
        leave(&tx, &record.id)?;
        storage::remove_connection(&tx, org, &record.id)?;
        // Copies need a main ERP. With only one connection left, it is also clear which one that is.
        let parked = storage::parked(&tx, org)?;
        let next = parked.iter().find(|left| left.copies);
        let next = next.or((parked.len() == 1).then(|| &parked[0]));
        if let (None, Some(left)) = (storage::connection(&tx, org)?, next) {
            // The main ERP reads more than one that gets copies, so a person has to turn it on.
            let left = Record {
                approval: None,
                revision: new_id(),
                ..left.clone()
            };
            storage::switch(&tx, org, &left)?;
        }
        tx.commit()?;
        overview_in(&store.erp_live, state, db, org)
    })
}

fn connection_change_error(error: anyhow::Error) -> Error {
    if error.is::<super::transfer::PendingTransfer>() {
        Error::Changed("Resolve the pending ERP transfer before changing its destination.")
    } else {
        Error::Storage(error)
    }
}

pub(crate) fn pause_unauthorized(store: &Store, org: &str, revision: &str) -> Result<(), Error> {
    with_org(store, org, |_, db| {
        // The rejected request may have used a credential that has since been replaced.
        for table in storage::TABLES {
            db.execute(
                &format!(
                    "UPDATE {table} SET approval=NULL, revision=?3, last_test=NULL
                     WHERE org_id=?1 AND revision=?2 AND approval IS NOT NULL"
                ),
                rusqlite::params![org, revision, new_id()],
            )?;
        }
        Ok(())
    })
}

/// The adapter of a connection, only while it is enabled and its package approved.
fn approved<'a>(state: &'a State, org: &str, record: &Record) -> Option<&'a PluginEntry> {
    adapter(state, org, &record.package)
        .filter(|entry| record.approval.as_ref() == Some(&package_revision(entry)))
}

/// The plugins of the connections that are on, and whether their current version is approved.
pub fn approvals<'a>(
    state: &'a State,
    db: &rusqlite::Connection,
    org: &str,
) -> rusqlite::Result<Vec<(&'a PluginEntry, bool)>> {
    let used = storage::used(db, org)?.into_iter();
    let on = used.filter(|record| record.approval.is_some());
    Ok(on
        .filter_map(|record| {
            let entry = adapter(state, org, &record.package)?;
            Some((entry, approved(state, org, &record).is_some()))
        })
        .collect())
}

/// The main connection and its adapter, only while it is enabled and its package approved.
pub(super) fn usable<'a>(
    state: &'a State,
    db: &rusqlite::Connection,
    org: &str,
) -> Result<Option<(Record, &'a PluginEntry)>, Error> {
    Ok(storage::connection(db, org)?
        .and_then(|record| approved(state, org, &record).map(|entry| (record, entry))))
}

/// Like [`usable`], for every connection that sends invoices.
pub(super) fn sending<'a>(
    state: &'a State,
    db: &rusqlite::Connection,
    org: &str,
) -> Result<Vec<(Record, &'a PluginEntry)>, Error> {
    let used = storage::used(db, org)?.into_iter();
    Ok(used
        .filter_map(|record| approved(state, org, &record).map(|entry| (record, entry)))
        .collect())
}

/// The settings of the connection that the person saw, if it may call the ERP.
pub(super) fn prepare(
    state: &State,
    db: &rusqlite::Connection,
    org: &str,
    revision: &str,
) -> Result<(Record, String, ConnectionSettings), Error> {
    let record = seen_used(db, org, revision)?;
    let entry = approved(state, org, &record).ok_or(Error::Invalid(
        "Approve and enable the ERP connection first",
    ))?;
    let settings = ConnectionSettings {
        enabled: true,
        scope: scope(org, &record),
        origin: Url::parse(&record.origin).map_err(|error| Error::Storage(error.into()))?,
        accounts: super::bank::storage::accounts(db, &scope(org, &record))?
            .into_iter()
            .map(|account| account.id)
            .collect(),
        package: entry.id.clone(),
    };
    Ok((record, package_revision(entry), settings))
}

pub(super) fn scope(org: &str, record: &Record) -> Scope {
    Scope {
        organization: org.to_owned(),
        connection: record.id.clone(),
        company: record.company.clone(),
    }
}

/// Reads the credential if the connection is still usable and has the same revision.
fn authorize(store: &Store, org: &str, revision: &str) -> Option<HeaderValue> {
    with_org(store, org, |state, db| {
        let mut sending = sending(state, db, org)?.into_iter();
        let Some((record, entry)) = sending.find(|(record, _)| record.revision == revision) else {
            return Ok(None);
        };
        storage::credential(db, &state.secrets.vault, &record.id)?
            .map(|secret| scheme(entry)?.header(&secret).map_err(Error::Storage))
            .transpose()
    })
    .ok()
    .flatten()
}

pub async fn test(store: &Arc<Store>, org: &str, input: RevisionInput) -> Result<Overview, Error> {
    let (record, package_revision, settings) = with_org(store, org, |state, db| {
        prepare(state, db, org, &input.revision)
    })?;
    let observations = Observations::default();
    let authorize = saved_credential(store, org, &record.revision);
    let probe = probe(store, authorize, settings, &observations).await;
    let observed = *observations.lock().unwrap_or_else(|e| e.into_inner());
    with_org(store, org, |state, db| {
        let (current, _) = sending(state, db, org)?
            .into_iter()
            .find(|(current, _)| {
                current.revision == record.revision
                    && current.approval.as_ref() == Some(&package_revision)
            })
            .ok_or(Error::Changed(
                "The connection changed during the test. Test it again.",
            ))?;
        let secret = storage::credential(db, &state.secrets.vault, &current.id)?;
        let secret = secret.unwrap_or_default();
        let result = test_result(probe, observed, package_revision, &secret);
        if let (Outcome::Connected, Some(health)) = (result.outcome, &result.health) {
            let expiry = Expiry {
                expires_at: health.credential_expires_at,
                checked_at: result.tested_at,
            };
            storage::set_expiry(db, &current.id, &expiry)?;
        }
        let result =
            serde_json::to_string(&result).map_err(|error| Error::Storage(error.into()))?;
        storage::set_last_test(db, &current.id, &result)?;
        overview_in(&store.erp_live, state, db, org)
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrialInput {
    pub package: String,
    /// The package whose requests the person saw.
    pub package_revision: String,
    pub origin: String,
    pub company: String,
    /// Without one, the saved credential of the same ERP is used.
    pub credential: Option<String>,
}

const ADAPTER_CHANGED: Error =
    Error::Changed("The ERP adapter changed. Reload the page and review its endpoints again.");

/// Settings that are not saved yet, for the harmless questions of the setup.
struct Trial {
    settings: ConnectionSettings,
    secret: String,
    authorize: transport::Authorize,
    /// An update of the adapter must not get the credential, because nobody reviewed its endpoints.
    reviewed: Box<dyn Fn() -> bool + Send + Sync>,
}

/// Uses the entered credential, or the saved one of the same ERP. Pressing the button allows only
/// these questions, and only this time.
fn trial(
    store: &Arc<Store>,
    org: &str,
    package: String,
    package_revision: String,
    (origin, company): (Url, String),
    credential: Option<&str>,
) -> Result<Trial, Error> {
    let (settings, secret, header) = with_org(store, org, |state, db| {
        let entry =
            adapter(state, org, &package).ok_or(Error::Invalid("Install the ERP adapter first"))?;
        if self::package_revision(entry) != package_revision {
            return Err(ADAPTER_CHANGED);
        }
        let entered = credential.map(str::trim);
        let secret = match entered.filter(|secret| !secret.is_empty()) {
            Some(secret) => secret.to_owned(),
            None => {
                let same_erp = of_package(db, org, &package)?
                    .filter(|record| record.origin == origin.as_str());
                let saved = same_erp
                    .map(|record| storage::credential(db, &state.secrets.vault, &record.id))
                    .transpose()?;
                saved
                    .flatten()
                    .ok_or(Error::Invalid("Enter the credential first"))?
            }
        };
        let header = scheme(entry)?
            .header(&secret)
            .map_err(|_| Error::Invalid("Enter a valid credential"))?;
        let settings = ConnectionSettings {
            enabled: true,
            scope: Scope {
                organization: org.to_owned(),
                connection: new_id(),
                company,
            },
            origin,
            accounts: Default::default(),
            package: entry.id.clone(),
        };
        Ok((settings, secret, header))
    })?;
    let reviewed = {
        let (store, org) = (store.clone(), org.to_owned());
        move || {
            store.read(|state| {
                adapter(state, &org, &package)
                    .is_some_and(|entry| self::package_revision(entry) == package_revision)
            })
        }
    };
    let allowed = reviewed.clone();
    Ok(Trial {
        settings,
        secret,
        authorize: Box::new(move || allowed().then(|| header.clone())),
        reviewed: Box::new(reviewed),
    })
}

/// Tests settings that are not saved yet. It saves nothing.
pub async fn try_out(store: &Arc<Store>, org: &str, input: TrialInput) -> Result<Value, Error> {
    let place = (
        entered_origin(&input.origin)?,
        entered_company(&input.company)?,
    );
    let revision = input.package_revision.clone();
    let credential = input.credential.as_deref();
    let trial = trial(store, org, input.package, revision, place, credential)?;
    let observations = Observations::default();
    let probe = probe(store, trial.authorize, trial.settings, &observations).await;
    if !(trial.reviewed)() {
        return Err(ADAPTER_CHANGED);
    }
    let observed = *observations.lock().unwrap_or_else(|e| e.into_inner());
    let result = test_result(probe, observed, input.package_revision, &trial.secret);
    serde_json::to_value(result).map_err(|error| Error::Storage(error.into()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompaniesInput {
    pub package: String,
    pub package_revision: String,
    pub origin: String,
    /// Without one, the saved credential of the same ERP is used.
    pub credential: Option<String>,
}

/// The companies that the account can use, so that nobody has to know their IDs. It saves nothing.
pub async fn companies(
    store: &Arc<Store>,
    org: &str,
    input: CompaniesInput,
) -> Result<Vec<Company>, Error> {
    // The question needs no company, but every scope has one.
    let place = (entered_origin(&input.origin)?, "-".to_owned());
    let revision = input.package_revision;
    let credential = input.credential.as_deref();
    let trial = trial(store, org, input.package, revision, place, credential)?;
    let observations = Observations::default();
    let failed = |error| {
        let observed = *observations.lock().unwrap_or_else(|e| e.into_inner());
        let (outcome, status) = outcome(Some(error), observed);
        Error::Erp(outcome, status)
    };
    let connection = open(
        store,
        trial.authorize,
        trial.settings,
        &observations,
        None,
        None,
    )
    .await
    .map_err(|error| failed(ProbeError::Host(error)))?;
    let answer = connection.invoke(store, Request::ListCompanies, None).await;
    if !(trial.reviewed)() {
        return Err(ADAPTER_CHANGED);
    }
    let found = match answer {
        Ok((Reply::Ok(Data::ListCompanies(found)), _)) => found,
        Ok((Reply::Error(error), _)) => return Err(failed(ProbeError::Provider(error))),
        Ok(_) => return Err(failed(ProbeError::Host(HostError::InvalidResponse))),
        Err(error) => return Err(failed(ProbeError::Host(error))),
    };
    let text = serde_json::to_string(&found).map_err(|error| Error::Storage(error.into()))?;
    if reveals_in_text(&text, &trial.secret) {
        return Err(Error::Erp(Outcome::AdapterError, None));
    }
    let observed = *observations.lock().unwrap_or_else(|e| e.into_inner());
    if !observed.succeeded || observed.last_failure.is_some() {
        return Err(Error::Erp(Outcome::UnexpectedResponse, None));
    }
    Ok(found)
}

fn test_result(
    probe: Probe,
    observed: Observed,
    package_revision: String,
    secret: &str,
) -> TestResult {
    let (outcome, http_status) = outcome(probe.error, observed);
    let mut result = TestResult {
        tested_at: Utc::now(),
        package_revision,
        outcome,
        http_status,
        operations: probe.operations,
        health: probe.health,
    };
    // The version is the only text from the ERP, which could repeat what it received.
    let version = result
        .health
        .as_ref()
        .map(|health| &health.provider_version);
    if version.is_some_and(|version| !secret.is_empty() && reveals(version, secret)) {
        result.health = None;
        result.outcome = Outcome::AdapterError;
    }
    result
}

/// Whether the text contains the credential, or either half of a `key:secret` pair.
fn reveals(text: &str, credential: &str) -> bool {
    text.contains(credential)
        || credential
            .split(':')
            .any(|part| !part.is_empty() && text.contains(part))
}

#[derive(Default)]
struct Probe {
    operations: Option<Vec<Operation>>,
    health: Option<Health>,
    /// Set if one of the two questions was not answered.
    error: Option<ProbeError>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ProbeError {
    Provider(ProviderError),
    Host(HostError),
}

/// Reads the credential right before each request.
fn saved_credential(store: &Arc<Store>, org: &str, revision: &str) -> transport::Authorize {
    let (store, org, revision) = (store.clone(), org.to_owned(), revision.to_owned());
    Box::new(move || authorize(&store, &org, &revision))
}

async fn open(
    store: &Arc<Store>,
    authorize: transport::Authorize,
    settings: ConnectionSettings,
    observations: &Observations,
    checkpoint: Option<transport::WriteCheckpoint>,
    live: Option<(transport::Lifeline, transport::Received)>,
) -> Result<Connection, HostError> {
    let (store, observations) = (store.clone(), observations.clone());
    // Compiling the adapter takes a moment.
    tokio::task::spawn_blocking(move || {
        Connection::open_https_with_checkpoint(
            &store,
            settings,
            authorize,
            observations,
            checkpoint,
            live,
        )
    })
    .await
    .unwrap_or(Err(HostError::PackageUnavailable))
}

/// An open connection for lookups on behalf of a person.
pub(super) struct Session<'a> {
    store: &'a Arc<Store>,
    org: &'a str,
    revision: &'a str,
    connection: Connection,
    observations: Observations,
    received: transport::Received,
}

impl<'a> Session<'a> {
    pub async fn open(
        store: &'a Arc<Store>,
        org: &'a str,
        revision: &'a str,
    ) -> Result<Self, Error> {
        Self::open_checkpoint(store, org, revision, None).await
    }

    pub(super) async fn open_checkpoint(
        store: &'a Arc<Store>,
        org: &'a str,
        revision: &'a str,
        checkpoint: Option<transport::WriteCheckpoint>,
    ) -> Result<Self, Error> {
        Self::open_with(store, org, revision, checkpoint, None).await
    }

    /// A session whose requests end as soon as the lifeline's sender is dropped.
    pub(super) async fn open_live(
        store: &'a Arc<Store>,
        org: &'a str,
        revision: &'a str,
        lifeline: transport::Lifeline,
    ) -> Result<Self, Error> {
        Self::open_with(store, org, revision, None, Some(lifeline)).await
    }

    async fn open_with(
        store: &'a Arc<Store>,
        org: &'a str,
        revision: &'a str,
        checkpoint: Option<transport::WriteCheckpoint>,
        lifeline: Option<transport::Lifeline>,
    ) -> Result<Self, Error> {
        let received = transport::Received::default();
        let live = lifeline.map(|lifeline| (lifeline, received.clone()));
        let (_, _, settings) = with_org(store, org, |state, db| prepare(state, db, org, revision))?;
        let observations = Observations::default();
        let authorize = saved_credential(store, org, revision);
        let connection = open(store, authorize, settings, &observations, checkpoint, live)
            .await
            .map_err(|_| Error::Erp(Outcome::AdapterError, None))?;
        Ok(Self {
            store,
            org,
            revision,
            connection,
            observations,
            received,
        })
    }

    /// The file of the last `read_upload`.
    pub(super) fn take_received(&self) -> Option<Vec<u8>> {
        let mut received = self.received.lock().unwrap_or_else(|e| e.into_inner());
        received.take()
    }

    /// The answer to a lookup, or `None` if the adapter does not support it.
    pub async fn ask(
        &self,
        request: Request,
        cursor: Option<&Cursor>,
    ) -> Result<Option<(Data, Option<Cursor>)>, Error> {
        debug_assert!(!request.operation().is_write());
        *self.observations.lock().unwrap_or_else(|e| e.into_inner()) = Observed::default();
        let operation = request.operation();
        let answer = self.connection.invoke(self.store, request, cursor).await;
        let observed = *self.observations.lock().unwrap_or_else(|e| e.into_inner());
        // An answer for a connection that was changed or disabled meanwhile is worthless.
        let credential = with_org(self.store, self.org, |state, db| {
            let (record, _, _) =
                prepare(state, db, self.org, self.revision).map_err(|_| SETTINGS_CHANGED)?;
            Ok(storage::credential(db, &state.secrets.vault, &record.id)?.unwrap_or_default())
        })?;
        match observed.last_failure {
            Some(Failure::Status(401)) => {
                return Err(Error::Erp(Outcome::CredentialRejected, Some(401)))
            }
            Some(Failure::Status(429)) => {
                return Err(observed.retry_after.map_or(
                    Error::Erp(Outcome::RateLimited, Some(429)),
                    Error::RateLimited,
                ))
            }
            _ => {}
        }
        let error = match answer {
            // An adapter could mistake a failure for an empty result. Only a 404 can mean that a
            // record does not exist.
            Ok((Reply::Ok(_), _))
                if !matches!(observed.last_failure, None | Some(Failure::Status(404))) =>
            {
                ProbeError::Host(HostError::InvalidResponse)
            }
            Ok((Reply::Ok(data), cursor)) => {
                // Nothing but the ERP itself can say that something does not exist.
                if matches!(
                    operation,
                    Operation::FindInvoices
                        | Operation::ReadInvoice
                        | Operation::BookedTransactions
                        | Operation::ConfirmedAllocations
                        | Operation::Coverage
                        | Operation::ReadChanges
                        | Operation::ReadUpload
                        | Operation::AnswerRequests
                        | Operation::SendOverview
                        | Operation::ReadVendors
                        | Operation::ListVendors
                        | Operation::UpdateVendor
                ) && (!observed.succeeded || observed.last_failure.is_some())
                {
                    return Err(Error::Erp(Outcome::UnexpectedResponse, None));
                }
                let text =
                    serde_json::to_string(&data).map_err(|error| Error::Storage(error.into()))?;
                if reveals_in_text(&text, &credential) {
                    return Err(Error::Erp(Outcome::AdapterError, None));
                }
                return Ok(Some((data, cursor)));
            }
            Ok((Reply::Unsupported, _)) if observed.last_failure.is_none() => return Ok(None),
            Ok((Reply::Unsupported, _)) => ProbeError::Host(HostError::InvalidResponse),
            Ok((Reply::Error(error), _)) => ProbeError::Provider(error),
            // The vendor, tag or invoice in the request changed or was deleted.
            Err(HostError::OutOfScope | HostError::InvalidRequest) => {
                return Err(Error::Changed(
                    "Something changed in the meantime. Try again.",
                ));
            }
            Err(error) => ProbeError::Host(error),
        };
        let (outcome, status) = outcome(Some(error), observed);
        Err(Error::Erp(outcome, status))
    }

    /// Execute a transfer step and keep the transport evidence separate from the adapter's reply.
    pub(super) async fn transfer(&self, request: Request) -> (Result<Reply, HostError>, Observed) {
        *self.observations.lock().unwrap_or_else(|e| e.into_inner()) = Observed::default();
        let operation = request.operation();
        let answer = self
            .connection
            .invoke(self.store, request, None)
            .await
            .map(|(reply, _)| reply);
        let mut observed = *self.observations.lock().unwrap_or_else(|e| e.into_inner());
        if let Ok(Reply::Ok(data)) = &answer {
            if !(observed.succeeded
                || operation == Operation::ReadInvoice
                    && observed.last_failure == Some(Failure::Status(404)))
            {
                return (Err(HostError::InvalidResponse), observed);
            }
            let credential = with_org(self.store, self.org, |state, db| {
                let (record, _, _) = prepare(state, db, self.org, self.revision)?;
                Ok(storage::credential(db, &state.secrets.vault, &record.id)?.unwrap_or_default())
            });
            match credential {
                Ok(credential)
                    if !reveals_in_text(
                        &serde_json::to_string(data).unwrap_or_default(),
                        &credential,
                    ) => {}
                Ok(_) => return (Err(HostError::InvalidResponse), observed),
                Err(_) => {
                    observed.last_failure = Some(Failure::Revoked);
                    return (Err(HostError::Disabled), observed);
                }
            }
        }
        (answer, observed)
    }
}

/// Like [`reveals`], but ignores short parts, which can occur in ordinary labels.
fn reveals_in_text(text: &str, credential: &str) -> bool {
    credential
        .split(':')
        .any(|part| part.len() >= 8 && text.contains(part))
}

async fn probe(
    store: &Arc<Store>,
    authorize: transport::Authorize,
    settings: ConnectionSettings,
    observations: &Observations,
) -> Probe {
    let mut probe = Probe::default();
    let connection = match open(store, authorize, settings, observations, None, None).await {
        Ok(connection) => connection,
        Err(error) => {
            probe.error = Some(ProbeError::Host(error));
            return probe;
        }
    };
    for request in [Request::Capabilities, Request::Health] {
        // An error is only explained by the requests of the same operation.
        let earlier = std::mem::take(&mut *observations.lock().unwrap_or_else(|e| e.into_inner()));
        match connection.invoke(store, request, None).await {
            Ok((Reply::Ok(Data::Capabilities(operations)), _)) => {
                probe.operations = Some(operations);
            }
            Ok((Reply::Ok(Data::Health(health)), _)) => {
                probe.health = Some(Health {
                    state: health.state,
                    provider_version: health.provider_version,
                    credential_expires_at: health.credential_expires_at,
                });
            }
            Ok((Reply::Error(error), _)) => probe.error = Some(ProbeError::Provider(error)),
            Ok(_) => {}
            Err(error) => probe.error = Some(ProbeError::Host(error)),
        }
        // A rejected credential or an outage would only fail again.
        if probe.error.is_some() {
            break;
        }
        let mut observed = observations.lock().unwrap_or_else(|e| e.into_inner());
        observed.succeeded |= earlier.succeeded;
        observed.last_failure = observed.last_failure.or(earlier.last_failure);
    }
    probe
}

/// Prefers what the host saw to what the adapter reports.
fn outcome(error: Option<ProbeError>, observed: Observed) -> (Outcome, Option<u16>) {
    let failure = observed
        .last_failure
        .filter(|_| error.is_some() || !observed.succeeded);
    if let Some(failure) = failure {
        return match failure {
            Failure::Status(status) => {
                let outcome = match status {
                    401 => Outcome::CredentialRejected,
                    403 if observed.company_refused => Outcome::CompanyRefused,
                    403 => Outcome::NotAllowed,
                    404 | 405 => Outcome::EndpointMissing,
                    429 => Outcome::RateLimited,
                    408 | 500.. => Outcome::ErpError,
                    _ => Outcome::UnexpectedResponse,
                };
                (outcome, Some(status))
            }
            Failure::TimedOut => (Outcome::TimedOut, None),
            Failure::Unreachable => (Outcome::Unreachable, None),
            Failure::UnreadableBody => (Outcome::UnexpectedResponse, None),
            // The result is discarded, because the connection changed.
            Failure::Revoked
            | Failure::WriteChanged
            | Failure::Withheld(_)
            | Failure::CheckpointUnavailable => (Outcome::AdapterError, None),
        };
    }
    let outcome = match error {
        None if observed.succeeded => Outcome::Connected,
        None => Outcome::NotVerified,
        // An ERP can report these inside a successful HTTP response.
        Some(ProbeError::Provider(ProviderError::Unauthorized)) if observed.succeeded => {
            Outcome::CredentialRejected
        }
        Some(ProbeError::Provider(ProviderError::RateLimited)) if observed.succeeded => {
            Outcome::RateLimited
        }
        Some(_) => Outcome::AdapterError,
    };
    (outcome, None)
}
