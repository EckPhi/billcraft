//! ERP transfers. Each one writes a single draft, and the database is the source of truth for that
//! write and its recovery.
pub(crate) mod storage;
mod worker;

pub use worker::run;
pub(super) use worker::StepFailure;

use super::contract::{
    InvoiceDraft, InvoiceSnapshot, Operation, RecordId, RecordKind, RecordVersion, Request, Scope,
};
use super::link;
use super::preview;
use super::service::{self, with_org, Error};
use super::{storage::Record, ConnectionSettings};
use crate::model::State;
use crate::store::Store;
use chrono::Utc;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug)]
pub(crate) struct PendingTransfer;

impl std::fmt::Display for PendingTransfer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(
            "Resolve the pending ERP transfer before removing this invoice or its ERP connection.",
        )
    }
}

impl std::error::Error for PendingTransfer {}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Candidate {
    pub draft: InvoiceDraft,
    pub stamp: String,
    /// Number-only matches that the person saw in the preview.
    pub similar: Vec<String>,
    pub file: String,
    pub release: String,
    pub revision: String,
    /// The deleted ERP record that this draft replaces.
    #[serde(default)]
    pub replaces: Option<String>,
    /// Changes the ERP record named by the draft's `expected` version.
    #[serde(default)]
    pub update: bool,
}

/// Who started a transfer. Work that a person waits for goes first.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Origin {
    #[default]
    Manual,
    Unattended,
    Backfill,
}

pub(super) struct Context {
    pub record: Record,
    pub release: String,
    pub settings: ConnectionSettings,
    pub can_send: bool,
    pub can_read: bool,
    /// Updates also need to notice edits in the ERP.
    pub can_update: bool,
}

/// What an adapter needs to create drafts. Credit notes also need their own write.
const REQUIRED: [Operation; 4] = [
    Operation::UpsertInvoice,
    Operation::LookupInvoiceWrite,
    Operation::AttachOriginal,
    Operation::FindInvoices,
];

/// What an adapter declares besides plain invoices.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Able {
    pub credit_notes: bool,
    /// Invoices that are divided among several tags.
    pub shares: bool,
}

pub(super) fn able(state: &State, org: &str, record: &Record) -> Able {
    let grants = service::adapter(state, org, &record.package)
        .and_then(|entry| super::transport::declared(&entry.definition).ok())
        .unwrap_or_default();
    let declares = |operation| grants.iter().any(|grant| grant.operation == operation);
    Able {
        credit_notes: declares(Operation::UpsertCreditNote),
        shares: declares(Operation::UpsertDividedInvoice),
    }
}

pub(super) fn context(
    state: &State,
    db: &Connection,
    org: &str,
    revision: &str,
) -> Result<Context, Error> {
    let (record, release, settings) = service::prepare(state, db, org, revision)?;
    let entry = service::adapter(state, org, &record.package).ok_or(service::SETTINGS_CHANGED)?;
    let grants = super::transport::declared(&entry.definition).map_err(Error::Storage)?;
    let supports = |operation| grants.iter().any(|grant| grant.operation == operation);
    let can_send = REQUIRED.into_iter().all(supports);
    let can_read = supports(Operation::ReadInvoice);
    Ok(Context {
        record,
        release,
        settings,
        can_send,
        can_read,
        can_update: can_send && can_read,
    })
}

pub(super) fn record_id(scope: &Scope, kind: RecordKind, id: &str) -> RecordId {
    RecordId {
        scope: scope.clone(),
        account: None,
        kind,
        id: id.into(),
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Draft,
    Original,
    ReviewDraft,
    ReviewOriginal,
    Complete,
    FinishedWithoutOriginal,
    Stopped,
}

impl Phase {
    fn active(self) -> bool {
        !matches!(
            self,
            Self::Complete | Self::FinishedWithoutOriginal | Self::Stopped
        )
    }

    fn step(self) -> &'static str {
        match self {
            Self::Original | Self::ReviewOriginal => "original",
            _ => "draft",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Job {
    id: String,
    pub candidate: Candidate,
    phase: Phase,
    uncertain: bool,
    pub version: Option<RecordVersion>,
    original: Option<Request>,
    attachment: Option<RecordId>,
    pub url: Option<String>,
    pub error: Option<String>,
    attempts: u32,
    due: Option<i64>,
    #[serde(default)]
    not_before: Option<i64>,
    #[serde(default)]
    pub origin: Origin,
    /// Comes from a backup. The original installation may have continued without it.
    #[serde(default)]
    restored: bool,
    #[serde(default)]
    cancelled: bool,
    /// Stopped by BillCraft before anything was sent, so the unattended sync may start over.
    #[serde(skip)]
    pub withdrawn: bool,
    /// The ERP record as this step read it.
    #[serde(skip)]
    pub snapshot: Option<InvoiceSnapshot>,
}

impl Job {
    pub fn new(mut candidate: Candidate, origin: Origin) -> Self {
        let id = uuid::Uuid::new_v4().to_string();
        candidate.draft.idempotency_key = id.clone();
        Self {
            id,
            candidate,
            phase: Phase::Draft,
            uncertain: false,
            version: None,
            original: None,
            attachment: None,
            url: None,
            error: None,
            attempts: 0,
            due: Some(now()),
            not_before: None,
            origin,
            restored: false,
            cancelled: false,
            withdrawn: false,
            snapshot: None,
        }
    }

    pub fn stopped(&self) -> bool {
        self.phase == Phase::Stopped
    }

    /// Whether a person should look at a transfer that has no ERP record to show.
    pub fn attention(&self) -> bool {
        match self.phase {
            Phase::ReviewDraft | Phase::ReviewOriginal => true,
            Phase::Stopped => !self.candidate.update && !self.cancelled,
            _ => false,
        }
    }

    pub fn scope(&self) -> &Scope {
        &self.candidate.draft.vendor.scope
    }

    pub fn document(&self) -> &str {
        &self.candidate.draft.document
    }

    fn advance(&mut self, phase: Phase) {
        self.phase = phase;
        self.uncertain = false;
        self.error = None;
        self.attempts = 0;
        self.not_before = None;
        self.due = phase.active().then(now);
    }

    fn protects_removal(&self) -> bool {
        self.phase.active() && (self.phase != Phase::ReviewOriginal || self.uncertain)
    }

    fn can_cancel(&self, db: &Connection) -> Result<bool, Error> {
        Ok(self.phase == Phase::Draft
            && !self.uncertain
            && !storage::has_draft_request(db, &self.id)?)
    }

    pub fn view(&self, state: &State, db: &Connection, available: bool) -> Result<View, Error> {
        let pending = self.phase.active();
        Ok(View {
            id: self.id.clone(),
            update: self.candidate.update,
            working: pending && self.due.is_some(),
            document: self.document().to_owned(),
            phase: self.phase,
            paused: pending && !available,
            error: self.error.clone(),
            retry_at: self.due.filter(|due| *due > now()),
            can_retry: available
                && (self.phase == Phase::ReviewOriginal
                    || matches!(self.phase, Phase::Draft | Phase::Original)
                        && self.due.is_some_and(|due| due > now())
                        && self.not_before.is_none_or(|limit| limit <= now())),
            can_confirm_absent: available && self.phase == Phase::ReviewDraft && self.due.is_none(),
            can_close_original: self.phase == Phase::ReviewOriginal && self.due.is_none(),
            can_cancel: self.can_cancel(db)?,
            record: self
                .version
                .as_ref()
                .map(|version| version.record.id.clone()),
            attachment: self.attachment.as_ref().map(|record| record.id.clone()),
            url: self.url.clone(),
            other_erp: self.other_erp(state, db)?,
        })
    }

    /// The ERP plugin of a transfer that did not go through the current connection. Empty if its
    /// connection was replaced or removed.
    fn other_erp(&self, state: &State, db: &Connection) -> Result<Option<String>, Error> {
        let scope = self.scope();
        let used = super::storage::used_as(db, &scope.organization, Some(&scope.connection))?;
        if used.is_some() {
            return Ok(None);
        }
        let parked = super::storage::parked(db, &scope.organization)?;
        let found = parked.iter().find(|record| record.id == scope.connection);
        Ok(Some(found.map_or_else(String::new, |record| {
            service::plugin_name(state, &scope.organization, &record.package)
        })))
    }
}

#[derive(Serialize)]
pub struct View {
    id: String,
    /// Names the ERP if it is not the current one.
    other_erp: Option<String>,
    /// Changes an existing draft instead of creating one.
    update: bool,
    working: bool,
    document: String,
    phase: Phase,
    paused: bool,
    error: Option<String>,
    retry_at: Option<i64>,
    can_retry: bool,
    can_confirm_absent: bool,
    can_close_original: bool,
    can_cancel: bool,
    record: Option<String>,
    attachment: Option<String>,
    url: Option<String>,
}

impl View {
    pub fn working(&self) -> bool {
        self.working
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    tokens: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Retry,
    ConfirmAbsent,
    CloseOriginal,
    Cancel,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionInput {
    transfer: String,
    action: Action,
}

impl ActionInput {
    /// The other actions say that a person checked the ERP.
    pub fn safe(&self) -> bool {
        matches!(self.action, Action::Retry | Action::Cancel)
    }
}

pub(super) fn now() -> i64 {
    Utc::now().timestamp()
}

pub(super) fn existing(db: &Connection, candidate: &Candidate) -> Result<Option<Job>, Error> {
    let scope = &candidate.draft.vendor.scope;
    Ok(storage::for_document(
        db,
        &scope.organization,
        &candidate.draft.document,
        Some(&scope.connection),
        Some(&scope.company),
    )?
    .filter(|job| job.phase.active()))
}

/// Creates the transfer that a person or an unattended sync decided on, unless one is running.
pub(super) fn accept(db: &Connection, candidate: Candidate, origin: Origin) -> Result<Job, Error> {
    if let Some(job) = existing(db, &candidate)? {
        return Ok(job);
    }
    let link = link::storage::get(db, &candidate.draft.vendor.scope, &candidate.draft.document)?;
    if link.map(|link| link.record) != candidate.replaces {
        return Err(Error::Changed(
            "The invoice's ERP record changed. Preview the invoice again.",
        ));
    }
    let job = Job::new(candidate, origin);
    storage::insert(db, &job)?;
    Ok(job)
}

pub fn start(store: &Store, org: &str, input: Start) -> Result<Vec<View>, Error> {
    let mut tokens = HashSet::new();
    if input.tokens.is_empty()
        || input.tokens.len() > 20
        || !input
            .tokens
            .iter()
            .all(|token| super::valid_id(token) && tokens.insert(token))
    {
        return Err(Error::Invalid(
            "Choose between 1 and 20 distinct previewed invoices",
        ));
    }
    let views = with_org(store, org, |state, db| {
        let tx = db.transaction()?;
        let mut views = Vec::new();
        for token in &input.tokens {
            let Some((candidate, accepted)) = storage::preview(&tx, org, token, now())? else {
                return Err(Error::Changed(
                    "An ERP preview expired. Preview the invoices again.",
                ));
            };
            // A repeated confirmation returns the very same transfer, even after it finishes.
            if let Some(id) = accepted {
                let job = storage::by_id(&tx, org, &id)?
                    .ok_or(Error::NotFound("ERP transfer removed"))?;
                views.push(job.view(state, &tx, available(state, &tx, &job)?)?);
                continue;
            }
            let context = context(state, &tx, org, &candidate.revision)?;
            if !context.can_send
                || context.settings.scope != candidate.draft.vendor.scope
                || context.release != candidate.release
                || preview::local_stamp(
                    state,
                    &tx,
                    &context.record,
                    org,
                    &candidate.draft.document,
                )?
                .as_deref()
                    != Some(&candidate.stamp)
            {
                return Err(Error::Changed(
                    "An invoice or its ERP settings changed. Preview the invoices again.",
                ));
            }
            let job = accept(&tx, candidate, Origin::Manual)?;
            storage::accept_preview(&tx, token, &job.id)?;
            views.push(job.view(state, &tx, available(state, &tx, &job)?)?);
        }
        tx.commit()?;
        Ok(views)
    })?;
    store.erp_wanted.notify_one();
    Ok(views)
}

pub(super) fn available(state: &State, db: &Connection, job: &Job) -> Result<bool, Error> {
    let org = &job.scope().organization;
    let sending = service::sending(state, db, org)?;
    Ok(sending
        .iter()
        .any(|(record, _)| service::scope(org, record) == *job.scope()))
}

fn invoice_job(
    state: &State,
    db: &Connection,
    org: &str,
    document: &str,
    connection: Option<&str>,
) -> Result<Option<Job>, Error> {
    if !state
        .documents
        .iter()
        .any(|doc| doc.id == document && doc.org_id == org)
    {
        return Err(Error::NotFound("Unknown invoice"));
    }
    if let Some(record) = super::storage::used_as(db, org, connection)? {
        let (id, company) = (Some(record.id.as_str()), Some(record.company.as_str()));
        let job = storage::for_document(db, org, document, id, company)?;
        if job.is_some() {
            return Ok(job);
        }
    }
    if connection.is_some() {
        return Ok(None);
    }
    // A previous destination's completed transfer remains visible after a connection change.
    let copies = super::storage::parked(db, org)?;
    let copies = copies.iter().filter(|record| record.copies);
    let copies: Vec<_> = copies.map(|record| record.id.as_str()).collect();
    Ok(storage::previous(db, org, document, &copies)?)
}

pub fn status(
    store: &Store,
    org: &str,
    document: &str,
    connection: Option<&str>,
) -> Result<Option<View>, Error> {
    with_org(store, org, |state, db| {
        invoice_job(state, db, org, document, connection)?
            .map(|job| job.view(state, db, available(state, db, &job)?))
            .transpose()
    })
}

pub fn act(
    store: &Store,
    org: &str,
    document: &str,
    connection: Option<&str>,
    input: ActionInput,
) -> Result<View, Error> {
    let view = with_org(store, org, |state, db| {
        let mut job = invoice_job(state, db, org, document, connection)?
            .ok_or(Error::NotFound("No ERP transfer for this invoice"))?;
        if job.id != input.transfer {
            return Err(Error::Changed(
                "The ERP transfer changed. Refresh its status.",
            ));
        }
        let enabled = available(state, db, &job)?;
        if !enabled && !matches!(input.action, Action::CloseOriginal | Action::Cancel) {
            return Err(Error::Changed(
                "Enable the original ERP connection before retrying.",
            ));
        }
        match (input.action, job.phase, job.due) {
            (Action::Cancel, Phase::Draft, _) if job.can_cancel(db)? => {
                job.advance(Phase::Stopped);
                job.cancelled = true;
                job.error = Some("The transfer was cancelled before a draft was sent.".into());
                storage::finish(db, &mut job, None, false)?;
            }
            (Action::CloseOriginal, Phase::ReviewOriginal, None) => {
                job.advance(Phase::FinishedWithoutOriginal);
                job.error =
                    Some("The original PDF step was closed after review in the ERP.".into());
                storage::update(db, &job)?;
            }
            (Action::ConfirmAbsent, Phase::ReviewDraft, None) => {
                job.due = Some(now());
                job.error = Some("Checking the original draft key again.".into());
                storage::update(db, &job)?;
            }
            (Action::Retry, Phase::ReviewOriginal, None) => {
                // From now on a person is responsible, even while the unattended sync is off.
                job.origin = Origin::Manual;
                job.phase = Phase::Original;
                job.due = Some(now());
                storage::retry_original(db, &mut job)?;
            }
            (Action::Retry, Phase::Draft | Phase::Original, Some(due)) if due > now() => {
                let earliest = job.not_before.unwrap_or_default().max(now());
                job.due = Some(due.min(earliest));
                storage::schedule(db, &job)?;
            }
            _ => return Err(Error::Changed("This transfer no longer needs that action.")),
        }
        job.view(state, db, enabled)
    })?;
    store.erp_wanted.notify_one();
    Ok(view)
}

/// Stops unattended transfers that have not sent anything, after a person turned the sync off.
pub(super) fn stop_unattended(db: &Connection, org: &str, connection: &str) -> Result<(), Error> {
    for mut job in storage::active_jobs(db, org)? {
        if job.scope().connection != connection {
            continue;
        }
        if job.origin == Origin::Unattended && job.can_cancel(db)? {
            job.advance(Phase::Stopped);
            job.cancelled = true;
            job.error = Some("Unattended sync was turned off before a draft was sent.".into());
            storage::update(db, &job)?;
        }
    }
    Ok(())
}

/// A transfer in a backup, with the exact requests that may already have reached the ERP.
#[derive(Deserialize, Serialize)]
pub(super) struct Saved {
    job: Job,
    /// Requests by step.
    requests: Vec<(String, String)>,
}

pub(super) fn unfinished(db: &Connection, scope: &Scope) -> rusqlite::Result<Vec<Saved>> {
    storage::active_jobs(db, &scope.organization)?
        .into_iter()
        .filter(|job| job.scope() == scope)
        .map(|job| {
            Ok(Saved {
                requests: storage::requests(db, &job.id)?,
                job,
            })
        })
        .collect()
}

/// The original installation may have sent these writes after the backup, so each one first looks
/// up its key.
pub(super) fn restore(db: &Connection, scope: &Scope, saved: Vec<Saved>) -> rusqlite::Result<()> {
    for Saved { mut job, requests } in saved {
        if job.scope() != scope || !job.phase.active() || !super::valid_id(&job.id) {
            continue;
        }
        job.restored = true;
        job.url = None;
        job.uncertain |= matches!(job.phase, Phase::Draft | Phase::Original);
        job.not_before = None;
        job.due = job.due.map(|_| now());
        storage::insert(db, &job)?;
        for (step, request) in requests {
            storage::save_request(db, &job.id, &step, &request)?;
        }
    }
    Ok(())
}
