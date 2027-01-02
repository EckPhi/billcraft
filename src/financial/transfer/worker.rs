use super::{now, storage, Candidate, Job, Origin, Phase, REQUIRED};
use crate::financial::contract::{
    Data, InvoiceKind, InvoiceState, Operation, ProviderError, Reply, Request,
};
use crate::financial::preview::Purpose;
use crate::financial::service::{self, with_org, Error, Outcome, Session};
use crate::financial::transport::{Failure, WriteCheckpoint};
use crate::financial::{preview, read_original, sync, HostError};
use crate::store::Store;
use futures_util::{future::BoxFuture, stream::FuturesUnordered, FutureExt, StreamExt};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

const CONCURRENT_CONNECTIONS: usize = 3;
const INVOICE_CHANGED: &str = "The invoice changed before dispatch.";
const SYNC_OFF: &str = "Unattended sync is off, so a person has to decide about this transfer.";
const UNDECIDED: &str = "A tagging rule could not be decided, so a person has to check the tags.";

pub async fn run(store: Arc<Store>) {
    let Ok(_worker) = store.erp_worker.try_lock() else {
        return;
    };
    // Store owns an exclusive process lock. When the worker sees an in-flight marker from
    // a previous process, the next step reconciles that write before trying it again.
    let mut connections = HashSet::new();
    let mut checked = HashSet::new();
    let mut running: FuturesUnordered<BoxFuture<'_, String>> = FuturesUnordered::new();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut scan = sync::Scan::default();
    loop {
        scan.run(&store);
        if running.len() < CONCURRENT_CONNECTIONS {
            let jobs = store.read(|state| {
                let db = store.db.lock().unwrap_or_else(|error| error.into_inner());
                storage::due(&db, now()).map(|jobs| {
                    jobs.into_iter()
                        .filter(|job| super::available(state, &db, job).unwrap_or(false))
                        .collect::<Vec<_>>()
                })
            });
            match jobs {
                Ok(jobs) => {
                    for job in jobs {
                        let connection = job.scope().connection.clone();
                        if !connections.insert(connection.clone()) {
                            continue;
                        }
                        let store = store.clone();
                        running.push(
                            async move {
                                step(&store, job).await;
                                connection
                            }
                            .boxed(),
                        );
                        if running.len() >= CONCURRENT_CONNECTIONS {
                            break;
                        }
                    }
                    // Transfers go first. Other work uses connections that have none.
                    for task in sync::tasks(&store, &connections, &checked) {
                        if running.len() >= CONCURRENT_CONNECTIONS {
                            break;
                        }
                        task.take_turn(&mut checked);
                        let connection = task.connection().to_owned();
                        connections.insert(connection.clone());
                        let store = store.clone();
                        running.push(
                            async move {
                                task.run(&store).await;
                                connection
                            }
                            .boxed(),
                        );
                    }
                }
                Err(_) => eprintln!("Could not load pending ERP transfers"),
            }
        }
        tokio::select! {
            _ = tick.tick() => {}
            _ = store.erp_wanted.notified() => scan.request(),
            Some(connection) = running.next() => {
                connections.remove(&connection);
                scan.request();
            }
        }
    }
}

async fn step(store: &Arc<Store>, mut job: Job) {
    let org = job.scope().organization.clone();
    let context = with_org(store, &org, |state, db| {
        let current = crate::financial::storage::used_as(db, &org, Some(&job.scope().connection))?
            .ok_or(service::SETTINGS_CHANGED)?;
        let context = super::context(state, db, &org, &current.revision)?;
        if context.settings.scope != *job.scope() {
            return Err(service::SETTINGS_CHANGED);
        }
        Ok(context)
    });
    let Ok(context) = context else { return };
    let revision = &context.record.revision;
    let known = job.version.is_some();
    let result = process(store, &mut job, revision, &context.release).await;
    let mut cooldown = None;
    if let Err(failure) = result {
        if failure.unauthorized && service::pause_unauthorized(store, &org, revision).is_err() {
            eprintln!("Could not pause ERP connection after a rejected credential");
        }
        job.uncertain |= failure.uncertain;
        // The version that an update expects never returns, so an earlier attempt cannot succeed.
        job.uncertain &= !(failure.conflict && job.candidate.update);
        job.error = Some(failure.message.into());
        job.attempts = job.attempts.saturating_add(1);
        if failure.retry {
            let time = now();
            job.not_before = failure
                .retry_after
                .map(|wait| time.saturating_add(i64::try_from(wait.as_secs()).unwrap_or(i64::MAX)));
            job.due = Some(time.saturating_add(delay(&job, failure.retry_after)));
            if failure.connection_backoff {
                cooldown = job.due;
            }
        } else {
            job.withdrawn = job.origin == Origin::Unattended
                && job.phase == Phase::Draft
                && !job.uncertain
                && (failure.withheld || overtaken(store, &job));
            job.cancelled |= job.withdrawn;
            job.phase = match job.phase {
                Phase::Draft if !job.uncertain => Phase::Stopped,
                Phase::Draft | Phase::ReviewDraft => Phase::ReviewDraft,
                _ => Phase::ReviewOriginal,
            };
            job.due = None;
            job.not_before = None;
        }
    }
    let saved = {
        let mut db = store.db.lock().unwrap_or_else(|error| error.into_inner());
        let wrote = !known && job.version.is_some();
        storage::finish(&mut db, &mut job, cooldown, wrote)
    };
    if saved.is_err() {
        eprintln!("Could not save an ERP transfer result");
        // The due row and dispatch marker are still on disk. Keep this connection
        // claimed briefly so a storage failure cannot hammer the ERP.
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// Whether the invoice is no longer the one that the unattended sync decided to send.
fn overtaken(store: &Store, job: &Job) -> bool {
    let org = &job.scope().organization;
    with_org(store, org, |state, db| {
        let record = crate::financial::storage::used_as(db, org, Some(&job.scope().connection))?
            .ok_or(service::SETTINGS_CHANGED)?;
        let local = preview::Locals::load(state, db, &record, org)?.get(job.document());
        Ok(local.is_none_or(|local| {
            local.undecided() || local.stamp.as_ref() != Some(&job.candidate.stamp)
        }))
    })
    .unwrap_or(false)
}

fn delay(job: &Job, retry_after: Option<Duration>) -> i64 {
    let backoff = (5_i64 << job.attempts.saturating_sub(1).min(10)).min(3600);
    // Stable per job and attempt, so simultaneous failures do not all come due together.
    let spread =
        i64::from(job.id.as_bytes()[job.attempts as usize % job.id.len()]) % (backoff / 4 + 1);
    let advertised =
        retry_after.map_or(0, |time| i64::try_from(time.as_secs()).unwrap_or(i64::MAX));
    advertised.max(backoff + spread)
}

async fn process(
    store: &Arc<Store>,
    job: &mut Job,
    revision: &str,
    release: &str,
) -> Result<(), StepFailure> {
    let org = job.scope().organization.clone();
    let session = Session::open_checkpoint(
        store,
        &org,
        revision,
        Some(checkpoint(store, job, revision)),
    )
    .await
    .map_err(StepFailure::from_service)?;
    match job.phase {
        Phase::Draft | Phase::ReviewDraft => draft(store, job, &session, revision, release).await,
        Phase::Original | Phase::ReviewOriginal => original(job, &session).await,
        Phase::Complete | Phase::FinishedWithoutOriginal | Phase::Stopped => Ok(()),
    }
}

async fn draft(
    store: &Arc<Store>,
    job: &mut Job,
    session: &Session<'_>,
    revision: &str,
    release: &str,
) -> Result<(), StepFailure> {
    let draft = &job.candidate.draft;
    if job.uncertain || job.phase == Phase::ReviewDraft {
        let data = ask(
            session,
            Request::LookupInvoiceWrite {
                document: draft.document.clone(),
                idempotency_key: draft.idempotency_key.clone(),
            },
        )
        .await?;
        match data {
            Some(Data::LookupInvoiceWrite(Some(version))) => {
                save_draft(job, version);
                return Ok(());
            }
            Some(Data::LookupInvoiceWrite(None)) if job.phase == Phase::ReviewDraft => {
                job.advance(Phase::Stopped);
                job.error = Some(if job.candidate.update {
                    "The earlier update did not reach the ERP. Send the changes again."
                } else {
                    "The previous draft was confirmed absent. Preview the invoice again to send it."
                }.into());
                return Ok(());
            }
            Some(Data::LookupInvoiceWrite(None)) => {
                // The original installation may have sent the invoice again with another key.
                if job.restored {
                    review(store, job, revision).await?;
                }
            }
            _ => return Err(StepFailure::review("The ERP did not confirm the original draft key. Check the connection and the ERP before resolving this transfer.")),
        }
    } else {
        let saved = {
            let db = store.db.lock().unwrap_or_else(|error| error.into_inner());
            storage::has_draft_request(&db, &job.id).map_err(|_| {
                StepFailure::later("BillCraft could not read the saved draft request.")
            })?
        };
        if !saved {
            if release != job.candidate.release {
                return Err(StepFailure::review(
                    "The ERP adapter changed. Preview the invoice again.",
                ));
            }
            check_capabilities(
                session,
                draft.kind,
                !draft.shares.is_empty(),
                job.candidate.update,
            )
            .await?;
        }
        review(store, job, revision).await?;
    }
    // An unavailable or damaged original should be caught before a draft can be created.
    if !super::super::valid_file_name(&job.candidate.file) {
        return Err(StepFailure::review(
            "The original PDF has an invalid filename.",
        ));
    }
    if !job.candidate.update {
        read_original(store, &draft.document, &draft.document_sha256)
            .await
            .map_err(|error| StepFailure::review(original_error(error)))?;
    }
    match ask(session, Request::upsert(draft.clone())).await? {
        Some(
            Data::UpsertInvoice(version)
            | Data::UpsertCreditNote(version)
            | Data::UpsertDividedInvoice(version),
        ) => {
            save_draft(job, version);
            Ok(())
        }
        _ => Err(StepFailure::review(
            "The ERP adapter does not support creating drafts.",
        )),
    }
}

/// The ERP may have changed since the person or the unattended sync decided.
async fn review(store: &Arc<Store>, job: &Job, revision: &str) -> Result<(), StepFailure> {
    let purpose = if job.candidate.update {
        Purpose::Update
    } else {
        Purpose::New
    };
    let ids = vec![job.document().to_owned()];
    let current = preview::examine(store, &job.scope().organization, revision, ids, purpose)
        .await
        .map_err(StepFailure::from_service)?
        .pop()
        .and_then(|row| row.candidate);
    if current.is_some_and(|candidate| same_review(&job.candidate, candidate)) {
        return Ok(());
    }
    Err(StepFailure::review(if job.candidate.update {
        "The invoice or its mappings changed, or the ERP no longer has a mapped record. Check the mappings and send the changes again."
    } else {
        "The invoice, its mappings or the ERP duplicate check changed. Preview it again."
    }))
}

async fn check_capabilities(
    session: &Session<'_>,
    kind: InvoiceKind,
    divided: bool,
    update: bool,
) -> Result<(), StepFailure> {
    let capabilities = session
        .ask(Request::Capabilities, None)
        .await
        .map_err(StepFailure::from_service)?;
    if matches!(capabilities, Some((Data::Capabilities(operations), _))
        if REQUIRED.iter().all(|op| operations.contains(op))
            && (!divided || operations.contains(&Operation::UpsertDividedInvoice))
            && (kind.is_invoice() || operations.contains(&Operation::UpsertCreditNote))
            && (!update || operations.contains(&Operation::ReadInvoice)))
    {
        return Ok(());
    }
    if divided {
        return Err(StepFailure::review("The ERP adapter must support divided invoices, draft recovery, original upload and duplicate search."));
    }
    if !kind.is_invoice() {
        return Err(StepFailure::review("The ERP adapter must support credit notes, draft recovery, original upload and duplicate search."));
    }
    Err(StepFailure::review("The ERP adapter must support draft creation, draft recovery, original upload and duplicate search."))
}

fn same_review(approved: &Candidate, mut current: Candidate) -> bool {
    current
        .draft
        .idempotency_key
        .clone_from(&approved.draft.idempotency_key);
    current.draft.expected.clone_from(&approved.draft.expected);
    current.draft == approved.draft
        && current.stamp == approved.stamp
        && current.similar == approved.similar
        && current.replaces == approved.replaces
}

fn save_draft(job: &mut Job, version: crate::financial::contract::RecordVersion) {
    if job.candidate.update {
        // The original is already there, or a person decided about it. A check reads the draft back.
        job.version = Some(version);
        job.advance(Phase::Complete);
        return;
    }
    job.original = Some(Request::AttachOriginal {
        document: job.document().to_owned(),
        document_sha256: job.candidate.draft.document_sha256.clone(),
        idempotency_key: uuid::Uuid::new_v4().to_string(),
        invoice: version.record.clone(),
        file_name: job.candidate.file.clone(),
    });
    job.version = Some(version);
    job.advance(Phase::Original);
}

async fn original(job: &mut Job, session: &Session<'_>) -> Result<(), StepFailure> {
    let version = job.version.as_ref().ok_or_else(|| {
        StepFailure::review("BillCraft does not have the saved ERP draft for this upload.")
    })?;
    let request = Request::ReadInvoice {
        invoice: version.record.clone(),
    };
    match ask(session, request).await? {
        Some(Data::ReadInvoice(Some(invoice))) => {
            if invoice
                .document
                .as_deref()
                .is_some_and(|doc| doc != job.document())
            {
                return Err(StepFailure::review(
                    "The ERP record belongs to a different invoice.",
                ));
            }
            job.url.clone_from(&invoice.url);
            job.snapshot = Some((*invoice).clone());
            let file = invoice
                .attachments
                .into_iter()
                .filter(|file| {
                    file.sha256
                        .eq_ignore_ascii_case(&job.candidate.draft.document_sha256)
                })
                .min_by(|a, b| a.record.id.cmp(&b.record.id));
            if let Some(file) = file {
                job.attachment = Some(file.record);
                job.advance(Phase::Complete);
                return Ok(());
            }
            if invoice.state != InvoiceState::Draft {
                return Err(StepFailure::review(
                    "Open the invoice in your ERP. It is no longer a draft.",
                ));
            }
        }
        Some(Data::ReadInvoice(None)) => {
            return Err(StepFailure::review(
                "The ERP draft could not be found. Check the record in your ERP.",
            ))
        }
        None => {} // A replay of this upload uses the same key and verified original.
        _ => {
            return Err(StepFailure::review(
                "The ERP did not return a usable invoice record.",
            ))
        }
    }
    let saved = job.original.clone().ok_or_else(|| {
        StepFailure::review("BillCraft does not have the saved original upload request.")
    })?;
    match ask(session, saved).await? {
        Some(Data::AttachOriginal(file)) => {
            job.attachment = Some(file.record);
            job.advance(Phase::Complete);
            Ok(())
        }
        _ => Err(StepFailure::review(
            "The ERP adapter does not support uploading the original PDF.",
        )),
    }
}

fn checkpoint(store: &Arc<Store>, job: &Job, revision: &str) -> WriteCheckpoint {
    let store = store.clone();
    let job = job.clone();
    let revision = revision.to_owned();
    Box::new(move |wire| {
        let scope = job.scope();
        with_org(&store, &scope.organization, |state, db| {
            let (record, _, settings) =
                service::prepare(state, db, &scope.organization, &revision)?;
            if settings.scope != *scope {
                return Err(service::SETTINGS_CHANGED);
            }
            let local =
                preview::Locals::load(state, db, &record, &scope.organization)?.get(job.document());
            let undecided = local.as_ref().is_some_and(preview::Local::undecided);
            let stamp = local.and_then(|local| local.stamp);
            if stamp.is_none()
                || job.phase == Phase::Draft && stamp.as_ref() != Some(&job.candidate.stamp)
            {
                return Err(Error::Changed(INVOICE_CHANGED));
            }
            // A backup or an earlier attempt may contain a decision that no longer holds.
            if job.origin == Origin::Unattended {
                if !record.unattended {
                    return Err(Error::Changed(SYNC_OFF));
                }
                if job.phase == Phase::Draft && undecided {
                    return Err(Error::Changed(UNDECIDED));
                }
            }
            let plugin = service::adapter(state, &scope.organization, &record.package)
                .ok_or(service::SETTINGS_CHANGED)?;
            let secret =
                crate::financial::storage::credential(db, &state.secrets.vault, &record.id)?
                    .ok_or(service::SETTINGS_CHANGED)?;
            let credential = service::scheme(plugin)?
                .header(&secret)
                .map_err(Error::Storage)?;
            storage::dispatch(db, &job.id, job.phase, wire).map_err(Error::Storage)?;
            Ok(credential)
        })
        .map_err(|error| match error {
            Error::Changed(INVOICE_CHANGED) => Failure::WriteChanged,
            Error::Changed(reason @ (SYNC_OFF | UNDECIDED)) => Failure::Withheld(reason),
            Error::Storage(error) if error.is::<storage::ChangedRequest>() => Failure::WriteChanged,
            Error::Storage(_) => Failure::CheckpointUnavailable,
            _ => Failure::Revoked,
        })
    })
}

pub(in crate::financial) struct StepFailure {
    pub message: &'static str,
    pub retry: bool,
    pub connection_backoff: bool,
    uncertain: bool,
    pub unauthorized: bool,
    conflict: bool,
    /// BillCraft itself held back an unattended write.
    withheld: bool,
    pub retry_after: Option<Duration>,
}

impl From<Error> for StepFailure {
    fn from(error: Error) -> Self {
        Self::from_service(error)
    }
}

impl StepFailure {
    pub fn review(message: &'static str) -> Self {
        Self {
            message,
            retry: false,
            connection_backoff: false,
            uncertain: false,
            unauthorized: false,
            conflict: false,
            withheld: false,
            retry_after: None,
        }
    }

    fn later(message: &'static str) -> Self {
        Self {
            retry: true,
            ..Self::review(message)
        }
    }

    fn erp_later(message: &'static str) -> Self {
        Self {
            connection_backoff: true,
            ..Self::later(message)
        }
    }

    fn rejected() -> Self {
        Self {
            unauthorized: true,
            ..Self::later(
                "The ERP rejected the credential. Repair and enable the connection to resume.",
            )
        }
    }

    fn from_service(error: Error) -> Self {
        match error {
            Error::Erp(_, Some(401)) => Self::rejected(),
            Error::RateLimited(wait) => Self {
                retry_after: Some(wait),
                ..Self::erp_later("The ERP is rate limiting requests.")
            },
            Error::Erp(Outcome::RateLimited, _) => {
                Self::erp_later("The ERP is rate limiting requests.")
            }
            Error::Erp(Outcome::Unreachable | Outcome::TimedOut | Outcome::ErpError, _) => {
                Self::erp_later("The ERP is temporarily unavailable.")
            }
            Error::NotFound(_) => Self::review("The original invoice is no longer available."),
            Error::Changed(_) => {
                Self::later("The ERP settings or invoice changed during the attempt.")
            }
            Error::Storage(_) => Self::later("BillCraft could not read or save the transfer."),
            _ => Self::review("The ERP connection or adapter could not complete this step."),
        }
    }
}

fn original_error(error: HostError) -> &'static str {
    match error {
        HostError::OriginalTooLarge => "The original PDF exceeds the ERP upload limit.",
        _ => "The original PDF is missing or has changed.",
    }
}

async fn ask(session: &Session<'_>, request: Request) -> Result<Option<Data>, StepFailure> {
    let operation = request.operation();
    let (answer, observed) = session.transfer(request).await;
    let mut failure = match (observed.last_failure, answer) {
        (Some(Failure::Status(401)), _) => StepFailure::rejected(),
        (Some(Failure::Status(429)), _) | (_, Ok(Reply::Error(ProviderError::RateLimited))) => {
            StepFailure::erp_later("The ERP is rate limiting requests.")
        }
        (Some(Failure::TimedOut), _) => StepFailure::erp_later("The ERP request timed out."),
        (
            Some(Failure::Unreachable | Failure::UnreadableBody | Failure::Status(408 | 500..=599)),
            _,
        ) => StepFailure::erp_later("The ERP is temporarily unavailable."),
        (Some(Failure::Revoked), _) => {
            StepFailure::later("The ERP connection was changed or disabled.")
        }
        (Some(Failure::CheckpointUnavailable), _) => {
            StepFailure::later("BillCraft could not save the write checkpoint.")
        }
        (Some(Failure::WriteChanged), _) => StepFailure::review(
            "The invoice or the adapter's saved request changed before sending.",
        ),
        (Some(Failure::Withheld(reason)), _) => StepFailure {
            withheld: true,
            ..StepFailure::review(reason)
        },
        (_, Ok(Reply::Ok(data))) => return Ok(Some(data)),
        (None, Ok(Reply::Unsupported)) => return Ok(None),
        (_, Ok(Reply::Error(ProviderError::Conflict))) => {
            return Err(StepFailure {
                conflict: true,
                ..StepFailure::review(
                    "The ERP refused the request because the record is in conflict.",
                )
            });
        }
        (_, Ok(Reply::Error(ProviderError::UncertainWrite | ProviderError::Unavailable))) => {
            StepFailure::erp_later(
                "The ERP could not confirm the result. BillCraft will check again.",
            )
        }
        (_, Err(error @ (HostError::OriginalTooLarge | HostError::OriginalUnavailable))) => {
            StepFailure::review(original_error(error))
        }
        (_, _) if operation.is_write() && observed.may_have_written => StepFailure::later(
            "The ERP returned an unusable write result. BillCraft will check again.",
        ),
        (_, _) => StepFailure::review(
            "The ERP could not complete this step. Check the connection and the record.",
        ),
    };
    failure.retry_after = observed.retry_after;
    failure.uncertain = observed.may_have_written;
    Err(failure)
}
