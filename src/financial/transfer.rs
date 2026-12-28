//! Manual ERP transfers. The database is the source of truth for each write and its recovery.
pub(crate) mod storage;
mod worker;

pub use worker::run;

use super::contract::{
    InvoiceDraft, Operation, RecordId, RecordKind, RecordVersion, Request, Scope,
};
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
    #[serde(default)]
    pub replaces: Option<String>,
}

pub(super) struct Context {
    pub record: Record,
    pub release: String,
    pub settings: ConnectionSettings,
    pub can_send: bool,
}

pub(super) fn context(
    state: &State,
    db: &Connection,
    org: &str,
    revision: &str,
) -> Result<Context, Error> {
    let (record, release, settings) = service::prepare(state, db, org, revision)?;
    let entry = service::adapter(state, &record.package).ok_or(service::SETTINGS_CHANGED)?;
    let grants = super::transport::declared(&entry.definition).map_err(Error::Storage)?;
    let can_send = [
        Operation::UpsertInvoice,
        Operation::LookupInvoiceWrite,
        Operation::AttachOriginal,
        Operation::FindInvoices,
    ]
    .iter()
    .all(|operation| grants.iter().any(|grant| grant.operation == *operation));
    Ok(Context {
        record,
        release,
        settings,
        can_send,
    })
}

pub(super) fn record_id(context: &Context, kind: RecordKind, id: &str) -> RecordId {
    RecordId {
        scope: context.settings.scope.clone(),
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
    candidate: Candidate,
    phase: Phase,
    uncertain: bool,
    version: Option<RecordVersion>,
    original: Option<Request>,
    attachment: Option<RecordId>,
    url: Option<String>,
    error: Option<String>,
    attempts: u32,
    due: Option<i64>,
    #[serde(default)]
    not_before: Option<i64>,
}

impl Job {
    fn new(mut candidate: Candidate) -> Self {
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
        }
    }

    fn scope(&self) -> &Scope {
        &self.candidate.draft.vendor.scope
    }

    fn document(&self) -> &str {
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

    fn view(&self, db: &Connection, available: bool) -> Result<View, Error> {
        let pending = self.phase.active();
        Ok(View {
            id: self.id.clone(),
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
        })
    }
}

#[derive(Serialize)]
pub struct View {
    id: String,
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

pub(super) fn previous_record(
    db: &Connection,
    candidate: &Candidate,
) -> Result<Option<(String, RecordId)>, Error> {
    storage::last_sent(db, &candidate.draft.vendor.scope, &candidate.draft.document)?
        .map(|job| {
            let version = job.version.ok_or(Error::Changed(
                "The previous ERP record could not be verified.",
            ))?;
            Ok((job.id, version.record))
        })
        .transpose()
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
                views.push(job.view(&tx, available(state, &tx, &job)?)?);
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
            let job = if let Some(job) = existing(&tx, &candidate)? {
                job
            } else {
                if previous_record(&tx, &candidate)?.map(|(id, _)| id) != candidate.replaces {
                    return Err(Error::Changed(
                        "The previous ERP transfer changed. Preview the invoice again.",
                    ));
                }
                let job = Job::new(candidate);
                storage::insert(&tx, &job)?;
                job
            };
            storage::accept_preview(&tx, token, &job.id)?;
            views.push(job.view(&tx, available(state, &tx, &job)?)?);
        }
        tx.commit()?;
        Ok(views)
    })?;
    store.erp_wanted.notify_one();
    Ok(views)
}

fn available(state: &State, db: &Connection, job: &Job) -> Result<bool, Error> {
    Ok(
        service::usable(state, db, &job.scope().organization)?.is_some_and(|(record, _)| {
            service::scope(&job.scope().organization, &record) == *job.scope()
        }),
    )
}

fn invoice_job(
    state: &State,
    db: &Connection,
    org: &str,
    document: &str,
) -> Result<Option<Job>, Error> {
    if !state
        .documents
        .iter()
        .any(|doc| doc.id == document && doc.org_id == org)
    {
        return Err(Error::NotFound("Unknown invoice"));
    }
    let current = super::storage::connection(db, org)?;
    let (connection, company) = current.as_ref().map_or((None, None), |record| {
        (Some(record.id.as_str()), Some(record.company.as_str()))
    });
    let job = storage::for_document(db, org, document, connection, company)?;
    if job.is_some() {
        return Ok(job);
    }
    // A previous destination's completed transfer remains visible after a connection change.
    Ok(storage::for_document(db, org, document, None, None)?)
}

pub fn status(store: &Store, org: &str, document: &str) -> Result<Option<View>, Error> {
    with_org(store, org, |state, db| {
        invoice_job(state, db, org, document)?
            .map(|job| job.view(db, available(state, db, &job)?))
            .transpose()
    })
}

pub fn act(store: &Store, org: &str, document: &str, input: ActionInput) -> Result<View, Error> {
    let view = with_org(store, org, |state, db| {
        let mut job = invoice_job(state, db, org, document)?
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
                job.error = Some("The transfer was cancelled before a draft was sent.".into());
                storage::update(db, &job)?;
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
        job.view(db, enabled)
    })?;
    store.erp_wanted.notify_one();
    Ok(view)
}
