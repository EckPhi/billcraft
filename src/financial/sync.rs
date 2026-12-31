//! Work without a person: checking linked records, reading bookings, sending newly accepted invoices, updating
//! untouched drafts and reviewing a backfill. The transfer worker runs it between transfers.
use super::bank;
use super::contract::{Data, Request, Scope};
use super::link::{self, storage, Desk};
use super::preview::{self, Local, Locals, Purpose};
use super::service::{self, scope, with_org, Error, Session};
use super::storage::Record;
use super::transfer::{self, now, Candidate, Origin, StepFailure};
use crate::model::{new_id, DocStatus, State};
use crate::store::Store;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Pause after a failure that says nothing about how long to wait.
const RETRY: i64 = 5;
const OUTAGE: i64 = 30;
/// Changes that nothing announces, such as a finished text extraction, are noticed this late.
const RESCAN: Duration = Duration::from_secs(60);
const BACKFILL_BATCH: u32 = 5;

/// Looks for invoices that an unattended sync should send. It runs after changes, and takes at most
/// a small share of the time, because it holds the state.
pub(super) struct Scan {
    wanted: bool,
    next: Instant,
    finished: Instant,
}

impl Default for Scan {
    fn default() -> Self {
        Self {
            wanted: true,
            next: Instant::now(),
            finished: Instant::now(),
        }
    }
}

impl Scan {
    pub fn request(&mut self) {
        self.wanted = true;
    }

    pub fn run(&mut self, store: &Store) {
        let start = Instant::now();
        if start < self.next || !self.wanted && start < self.finished + RESCAN {
            return;
        }
        self.wanted = false;
        let orgs = store.read(|state| {
            let ids = state.organizations.iter().map(|org| org.id.clone());
            ids.collect::<Vec<_>>()
        });
        for org in orgs {
            if with_org(store, &org, |state, db| scan(state, db, &org)).is_err() {
                eprintln!("Could not look for unsent ERP changes");
            }
        }
        self.finished = Instant::now();
        self.next = self.finished + (start.elapsed() * 20).max(Duration::from_millis(200));
    }
}

fn scan(state: &State, db: &mut rusqlite::Connection, org: &str) -> Result<(), Error> {
    let Some((record, _)) =
        service::usable(state, db, org)?.filter(|(record, _)| record.unattended)
    else {
        return Ok(());
    };
    let tx = db.transaction()?;
    let desk = Desk::open(state, &tx, &record, org)?;
    if !desk.can_update() {
        return Ok(());
    }
    for row in storage::waiting(&tx, org)? {
        if storage::get(&tx, &desk.scope, &row.document)?.is_some() {
            // The ERP already has a record, even if it was deleted there.
            storage::settle(&tx, org, &row.document)?;
            continue;
        }
        let local = desk.locals.get(&row.document);
        if local.as_ref().is_some_and(Local::credit_notes_unsupported) {
            // An update of the adapter must not send everything that piled up until then.
            storage::dequeue(&tx, org, &row.document)?;
            continue;
        }
        let ready = local.is_some_and(|local| {
            local.draft.is_some()
                && !local.undecided()
                && (row.hold_stamp.is_none() || row.hold_stamp != local.stamp)
        });
        if ready != row.ready {
            storage::set_ready(&tx, org, &row.document, ready)?;
        }
    }
    for link in storage::all(&tx, &desk.scope, true)? {
        let Some(local) = desk.locals.get(&link.document) else {
            continue;
        };
        let changed = local
            .draft
            .as_ref()
            .is_some_and(|draft| link.outdated(draft) && !link.other_kind(draft.kind));
        if changed
            && !local.undecided()
            && link.held(local.stamp.as_ref()).is_none()
            && !transfer::storage::active(&tx, &desk.scope, &link.document)?
        {
            desk.update(&tx, &link, Origin::Unattended)?;
        }
    }
    drop(desk);
    tx.commit()?;
    Ok(())
}

enum Work {
    Send(String),
    /// The time at which the check was due tells it apart from a later request.
    Check(String, storage::Due),
    Bookings(bank::storage::Window),
    Review(Vec<String>),
}

pub(super) struct Task {
    org: String,
    revision: String,
    scope: Scope,
    work: Work,
}

/// One task for each connection that is free. Notifications can keep invoices due all the time, so
/// a connection in `checked`, which checked an invoice last, reads bookings first.
pub(super) fn tasks(store: &Store, busy: &HashSet<String>, checked: &HashSet<String>) -> Vec<Task> {
    let time = now();
    let found = store.read(|state| -> Result<Vec<Task>, Error> {
        let db = store.db.lock().unwrap_or_else(|error| error.into_inner());
        let mut tasks = Vec::new();
        for org in transfer::storage::idle(&db, time)? {
            let Some((record, entry)) = service::usable(state, &db, &org)? else {
                continue;
            };
            if busy.contains(&record.id) {
                continue;
            }
            let scope = scope(&org, &record);
            let send = match record.unattended {
                true => storage::next_ready(&db, &org)?,
                false => None,
            };
            // Bookings are looked up only if it is their turn, because that can take a while.
            let mut check = None;
            let mut bookings = None;
            if send.is_none() {
                check = storage::due_check(&db, &scope, time)?;
                if check.is_none() || checked.contains(&record.id) {
                    bookings = bank::due(&db, &scope, entry, time)?;
                }
            }
            let work = if let Some(document) = send {
                Work::Send(document)
            } else if let Some(window) = bookings {
                Work::Bookings(window)
            } else if let Some((document, due)) = check {
                Work::Check(document, due)
            } else {
                let mut documents = Vec::new();
                if storage::backfill(&db, &scope)?.is_some() {
                    documents = storage::unchecked(&db, &org, BACKFILL_BATCH)?;
                }
                if documents.is_empty() {
                    continue;
                }
                Work::Review(documents)
            };
            tasks.push(Task {
                org,
                revision: record.revision,
                scope,
                work,
            });
        }
        Ok(tasks)
    });
    found.unwrap_or_else(|_| {
        eprintln!("Could not load pending ERP checks");
        Vec::new()
    })
}

impl Task {
    pub fn connection(&self) -> &str {
        &self.scope.connection
    }

    /// Notes whether bookings go first the next time.
    pub fn take_turn(&self, checked: &mut HashSet<String>) {
        match self.work {
            Work::Check(..) => checked.insert(self.scope.connection.clone()),
            Work::Bookings(_) => checked.remove(&self.scope.connection),
            Work::Send(_) | Work::Review(_) => false,
        };
    }

    pub async fn run(self, store: &Arc<Store>) {
        let result = match &self.work {
            Work::Send(document) => self.send(store, document).await,
            Work::Check(document, due) => self.check(store, document, *due).await,
            Work::Bookings(window) => {
                bank::import(store, &self.org, &self.revision, &self.scope, window).await
            }
            Work::Review(documents) => self.review(store, documents).await,
        };
        let Err(failure) = result else { return };
        // Without this pause, a lasting failure would repeat at once.
        let wait = match self.settle(store, failure) {
            Ok(wait) => wait,
            Err(_) => {
                eprintln!("Could not save the result of an ERP check");
                RETRY
            }
        };
        let saved = with_org(store, &self.org, |_, db| {
            Ok(transfer::storage::cool_down(
                db,
                &self.scope,
                now().saturating_add(wait),
            )?)
        });
        if saved.is_err() {
            tokio::time::sleep(Duration::from_secs(RETRY as u64)).await;
        }
    }

    /// Records a failure, and returns how long the connection should rest.
    fn settle(&self, store: &Store, failure: StepFailure) -> Result<i64, Error> {
        if failure.unauthorized {
            service::pause_unauthorized(store, &self.org, &self.revision)?;
        }
        if let Work::Bookings(window) = &self.work {
            with_org(store, &self.org, |_, db| {
                Ok(bank::failed(db, &self.scope, window, &failure)?)
            })?;
        }
        if failure.retry {
            let advertised = failure
                .retry_after
                .map_or(0, |wait| i64::try_from(wait.as_secs()).unwrap_or(i64::MAX));
            let usual = if failure.connection_backoff {
                OUTAGE
            } else {
                RETRY
            };
            return Ok(advertised.max(usual));
        }
        // Waiting does not help, so this invoice must not hold up the others.
        let message = failure.message;
        with_org(store, &self.org, |state, db| {
            match &self.work {
                Work::Check(document, due) => {
                    if let Some(mut link) = storage::get(db, &self.scope, document)? {
                        link.problem = Some(message.into());
                        let time = now();
                        storage::save_checked(db, &self.scope, &link, *due, link.next_check(time))?;
                    }
                }
                Work::Send(document) => {
                    let record = service::seen(db, &self.org, &self.revision)?;
                    let stamp = preview::local_stamp(state, db, &record, &self.org, document)?;
                    let reason = json!({"findings": [], "message": message});
                    let stamp = stamp.unwrap_or_default();
                    storage::hold(db, &self.org, document, &stamp, &reason)?;
                }
                Work::Bookings(_) => {}
                Work::Review(documents) => {
                    for document in documents {
                        let failed = Reviewed::failed(message);
                        storage::save_backfill_row(db, &self.org, document, Some(&failed))?;
                    }
                }
            }
            Ok(())
        })?;
        Ok(0)
    }

    async fn check(
        &self,
        store: &Arc<Store>,
        document: &str,
        due: storage::Due,
    ) -> Result<(), StepFailure> {
        let load = || {
            with_org(store, &self.org, |_, db| {
                Ok(storage::get(db, &self.scope, document)?)
            })
        };
        let Some(before) = load()? else {
            return Ok(());
        };
        let session = Session::open(store, &self.org, &self.revision).await?;
        let request = Request::ReadInvoice {
            invoice: before.record_id(&self.scope),
        };
        let invoice = match session.ask(request, None).await? {
            Some((Data::ReadInvoice(invoice), _)) => invoice.map(|invoice| *invoice),
            _ => {
                return Err(StepFailure::review("The ERP adapter cannot read invoices."));
            }
        };
        with_org(store, &self.org, |state, db| {
            // A person may have decided about the record in the meantime.
            let Some(mut link) = storage::get(db, &self.scope, document)?
                .filter(|link| link.record == before.record)
            else {
                return Ok(());
            };
            let time = now();
            link.observe(invoice, time);
            if !state.documents.iter().any(|doc| doc.id == document) {
                // Only the record's state matters after the invoice was permanently deleted.
                link.forget_values();
            }
            storage::save_checked(db, &self.scope, &link, due, link.next_check(time))?;
            Ok(())
        })?;
        Ok(())
    }

    async fn send(&self, store: &Arc<Store>, document: &str) -> Result<(), StepFailure> {
        let ids = vec![document.to_owned()];
        let row = preview::examine(store, &self.org, &self.revision, ids, Purpose::New)
            .await?
            .pop()
            .ok_or(Error::NotFound("Unknown invoice"))?;
        with_org(store, &self.org, |state, db| {
            let tx = db.transaction()?;
            let context = transfer::context(state, &tx, &self.org, &self.revision)?;
            let waiting = storage::next_ready(&tx, &self.org)?;
            if !context.record.unattended || waiting.as_deref() != Some(document) {
                return Ok(());
            }
            let stamp = preview::local_stamp(state, &tx, &context.record, &self.org, document)?;
            let approved = row.candidate.as_ref().map(|candidate| &candidate.stamp);
            if approved.is_some() && approved != stamp.as_ref() {
                return Err(Error::Changed("The invoice changed during the check."));
            }
            if row.unattended() {
                if let Some(candidate) = row.candidate {
                    transfer::accept(&tx, candidate, Origin::Unattended)?;
                }
            } else if row.undecided() {
                // The scan notices when the rule is decided, so this needs no lasting hold.
                storage::set_ready(&tx, &self.org, document, false)?;
            } else {
                let reason = json!({"findings": row.findings, "message": null});
                let stamp = stamp.unwrap_or_default();
                storage::hold(&tx, &self.org, document, &stamp, &reason)?;
            }
            tx.commit()?;
            Ok(())
        })?;
        Ok(())
    }

    async fn review(&self, store: &Arc<Store>, documents: &[String]) -> Result<(), StepFailure> {
        let examine = |ids| preview::examine(store, &self.org, &self.revision, ids, Purpose::New);
        match examine(documents.to_vec()).await.map_err(StepFailure::from) {
            Ok(rows) => return Ok(self.save_review(store, rows)?),
            Err(failure) if failure.retry || documents.len() == 1 => return Err(failure),
            Err(_) => {}
        }
        // One invoice that the adapter cannot handle must not spoil its neighbours.
        for document in documents {
            match examine(vec![document.clone()])
                .await
                .map_err(StepFailure::from)
            {
                Ok(rows) => self.save_review(store, rows)?,
                Err(failure) if failure.retry => return Err(failure),
                Err(failure) => {
                    let failed = Reviewed::failed(failure.message);
                    with_org(store, &self.org, |_, db| {
                        storage::save_backfill_row(db, &self.org, document, Some(&failed))?;
                        Ok(())
                    })?;
                }
            }
        }
        Ok(())
    }

    fn save_review(&self, store: &Store, rows: Vec<preview::Row>) -> Result<(), Error> {
        with_org(store, &self.org, |_, db| {
            let tx = db.transaction()?;
            service::seen(&tx, &self.org, &self.revision)?;
            for mut row in rows {
                let reviewed = Reviewed {
                    candidate: row.candidate.take(),
                    row: serde_json::to_value(&row)
                        .map_err(|error| Error::Storage(error.into()))?,
                    message: None,
                };
                storage::save_backfill_row(&tx, &self.org, &row.id, Some(&reviewed))?;
            }
            tx.commit()?;
            Ok(())
        })
    }
}

/// The saved preview of an existing invoice.
#[derive(Deserialize, Serialize)]
struct Reviewed {
    row: Value,
    candidate: Option<Candidate>,
    /// Why the invoice could not be checked.
    message: Option<String>,
}

impl Reviewed {
    fn failed(message: &str) -> Self {
        Self {
            row: Value::Null,
            candidate: None,
            message: Some(message.to_owned()),
        }
    }
}

#[derive(Serialize)]
pub struct Overview {
    /// `null` without a connection.
    revision: Option<String>,
    enabled: bool,
    unattended: bool,
    /// Records with a decision to make.
    links: Vec<link::View>,
    /// Linked invoices, including those without anything to do.
    linked: usize,
    /// Accepted invoices that an unattended sync cannot send yet.
    waiting: Vec<WaitingRow>,
    /// Transfers that stopped or need a decision.
    transfers: Vec<TransferRow>,
    active: usize,
    backfill: Option<BackfillView>,
}

#[derive(Serialize)]
struct Title {
    document: String,
    vendor: String,
    invoice_number: String,
    date: String,
}

fn title(locals: &Locals<'_>, document: &str) -> Option<Title> {
    let doc = locals.get(document)?.doc;
    Some(Title {
        document: doc.id.clone(),
        vendor: doc.vendor.clone(),
        invoice_number: doc.number_or_file().into(),
        date: doc.date.clone(),
    })
}

#[derive(Serialize)]
struct WaitingRow {
    #[serde(flatten)]
    title: Title,
    /// A person has to decide. Otherwise the invoice is sent once nothing blocks it.
    held: bool,
    findings: Value,
    message: Value,
}

#[derive(Serialize)]
struct TransferRow {
    #[serde(flatten)]
    title: Title,
    transfer: transfer::View,
}

#[derive(Serialize)]
struct BackfillView {
    id: String,
    start: Option<String>,
    sent: u32,
    /// Invoices that are not checked yet.
    pending: usize,
    rows: Vec<BackfillRow>,
}

#[derive(Serialize)]
struct BackfillRow {
    #[serde(flatten)]
    title: Title,
    /// Selects this exact result. Missing if the invoice cannot be sent.
    token: Option<String>,
    /// The preview, or `null` if the check failed.
    preview: Value,
    message: Option<String>,
}

pub fn overview(store: &Store, org: &str) -> Result<Overview, Error> {
    with_org(store, org, |state, db| overview_in(state, db, org))
}

/// The invoices whose ERP record needs a person, and why in a form that changes with the reason.
pub(crate) fn attention(
    state: &State,
    db: &rusqlite::Connection,
    org: &str,
) -> Result<Vec<(String, String)>, Error> {
    let overview = json!(overview_in(state, db, org)?);
    let rows = |list: &str| overview[list].as_array().cloned().unwrap_or_default();
    let id = |row: &Value| row["document"].as_str().unwrap_or_default().to_owned();
    let mut found: Vec<_> = rows("links")
        .iter()
        .map(|row| {
            let facts = json!([
                row["status"],
                row["orphan"],
                row["changes"],
                row["edits"],
                row["findings"],
                row["message"],
                row["problem"]
            ]);
            (id(row), facts.to_string())
        })
        .collect();
    found.extend(rows("transfers").iter().map(|row| {
        let transfer = &row["transfer"];
        (
            id(row),
            json!([transfer["phase"], transfer["error"]]).to_string(),
        )
    }));
    found.extend(rows("waiting").iter().map(|row| {
        let facts = json!([row["held"], row["findings"], row["message"]]);
        (id(row), facts.to_string())
    }));
    // One entry for each invoice is enough, because the page shows everything about it.
    found.sort_unstable();
    found.dedup_by(|next, first| next.0 == first.0);
    Ok(found)
}

fn overview_in(state: &State, db: &rusqlite::Connection, org: &str) -> Result<Overview, Error> {
    let Some(record) = super::storage::connection(db, org)? else {
        return Ok(Overview {
            revision: None,
            enabled: false,
            unattended: false,
            links: Vec::new(),
            linked: 0,
            waiting: Vec::new(),
            transfers: Vec::new(),
            active: 0,
            backfill: None,
        });
    };
    let desk = Desk::open(state, db, &record, org)?;
    let locals = &desk.locals;
    let mut links = desk.views(db)?;
    let linked = links.len();
    links.retain(link::View::attention);
    let latest = transfer::storage::latest(db, &desk.scope)?;
    let mut transfers = Vec::new();
    let mut active = 0;
    for job in &latest {
        let view = job.view(state, db, transfer::available(state, db, job)?)?;
        active += usize::from(view.working());
        // A stopped transfer matters only until the invoice has an ERP record.
        let obsolete = job.stopped() && storage::get(db, &desk.scope, job.document())?.is_some();
        if !job.attention() || obsolete {
            continue;
        }
        if let Some(title) = title(locals, job.document()) {
            transfers.push(TransferRow {
                title,
                transfer: view,
            });
        }
    }
    let mut waiting = Vec::new();
    for row in storage::waiting(db, org)? {
        let Some(local) = locals.get(&row.document) else {
            continue;
        };
        let accepted = local.doc.deleted_at.is_none() && local.doc.status == DocStatus::Accepted;
        // These stay in BillCraft on purpose.
        if !accepted || local.status == preview::Status::Excluded || local.unsupported_type() {
            continue;
        }
        let held = row.hold_stamp.is_some() && row.hold_stamp == local.stamp;
        let reason = row.hold.filter(|_| held).unwrap_or_else(|| {
            let blocking = |finding: &&preview::Finding| {
                finding.level >= preview::Status::Blocked || local.undecided()
            };
            let findings: Vec<_> = local.findings.iter().filter(blocking).collect();
            json!({"findings": findings, "message": null})
        });
        if let Some(title) = title(locals, &row.document) {
            waiting.push(WaitingRow {
                title,
                held,
                findings: reason["findings"].clone(),
                message: reason["message"].clone(),
            });
        }
    }
    let backfill = storage::backfill(db, &desk.scope)?
        .map(|run| backfill_view(db, locals, org, run))
        .transpose()?;
    Ok(Overview {
        enabled: service::usable(state, db, org)?.is_some(),
        unattended: record.unattended,
        revision: Some(record.revision),
        links,
        linked,
        waiting,
        transfers,
        active,
        backfill,
    })
}

fn backfill_view(
    db: &rusqlite::Connection,
    locals: &Locals<'_>,
    org: &str,
    run: storage::Backfill,
) -> Result<BackfillView, Error> {
    let mut view = BackfillView {
        id: run.id,
        start: run.start,
        sent: run.sent,
        pending: 0,
        rows: Vec::new(),
    };
    for (document, result) in storage::backfill_rows::<Reviewed>(db, org)? {
        let Some((token, reviewed)) = result else {
            view.pending += 1;
            continue;
        };
        if let Some(title) = title(locals, &document) {
            view.rows.push(BackfillRow {
                title,
                token: reviewed.candidate.is_some().then_some(token),
                preview: reviewed.row,
                message: reviewed.message,
            });
        }
    }
    Ok(view)
}

/// Checks every linked record now, and looks again at invoices that were held.
pub fn check_all(
    store: &Store,
    org: &str,
    input: service::RevisionInput,
) -> Result<Overview, Error> {
    let overview = with_org(store, org, |state, db| {
        let record = service::seen(db, org, &input.revision)?;
        if service::usable(state, db, org)?.is_none() {
            return Err(Error::Invalid(
                "Approve and enable the ERP connection first",
            ));
        }
        link::request_checks(db, &scope(org, &record))?;
        overview_in(state, db, org)
    })?;
    store.erp_wanted.notify_one();
    Ok(overview)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackfillInput {
    pub revision: String,
    /// Only invoices with this date or a later one.
    pub start: Option<chrono::NaiveDate>,
}

/// Starts to preview the existing invoices that the ERP does not have yet. Sends nothing.
pub fn start_backfill(store: &Store, org: &str, input: BackfillInput) -> Result<Overview, Error> {
    let start = input.start.map(|date| date.to_string());
    let overview = with_org(store, org, |state, db| {
        let tx = db.transaction()?;
        let context = transfer::context(state, &tx, org, &input.revision)?;
        if !context.can_send {
            return Err(Error::Invalid("The ERP adapter cannot create drafts"));
        }
        let scope = context.settings.scope;
        let linked: HashSet<String> = storage::all(&tx, &scope, false)?
            .into_iter()
            .map(|link| link.document)
            .collect();
        let mut documents = Vec::new();
        for doc in &state.documents {
            // An invoice without a date stays visible, so that a person can complete it.
            let recent =
                doc.date.is_empty() || start.as_ref().is_none_or(|start| doc.date >= *start);
            if doc.org_id == org
                && doc.deleted_at.is_none()
                && doc.status == DocStatus::Accepted
                && recent
                && !linked.contains(&doc.id)
                && !transfer::storage::active(&tx, &scope, &doc.id)?
            {
                documents.push((&doc.date, doc.id.as_str()));
            }
        }
        documents.sort_unstable();
        let documents: Vec<_> = documents.into_iter().map(|(_, id)| id).collect();
        storage::create_backfill(&tx, &scope, &new_id(), start.as_deref(), &documents)?;
        let overview = overview_in(state, &tx, org)?;
        tx.commit()?;
        Ok(overview)
    })?;
    store.erp_wanted.notify_one();
    Ok(overview)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SendInput {
    pub backfill: String,
    pub tokens: HashSet<String>,
}

#[derive(Serialize)]
pub struct Sent {
    queued: u32,
    /// Selected invoices that changed after their check. They are checked again.
    changed: usize,
    overview: Overview,
}

/// Queues the selected previews. The worker checks each one again before it writes.
pub fn send_backfill(store: &Store, org: &str, input: SendInput) -> Result<Sent, Error> {
    if input.tokens.is_empty() {
        return Err(Error::Invalid("Choose at least one invoice"));
    }
    let sent = with_org(store, org, |state, db| {
        let tx = db.transaction()?;
        let record = open_backfill(&tx, org, &input.backfill)?;
        let context = transfer::context(state, &tx, org, &record.revision)?;
        let scope = &context.settings.scope;
        let locals = Locals::load(state, &tx, &context.record, org)?;
        let mut queued = 0_u32;
        for (document, result) in storage::backfill_rows::<Reviewed>(&tx, org)? {
            let Some((token, reviewed)) = result else {
                continue;
            };
            let Some(candidate) = reviewed.candidate.filter(|_| input.tokens.contains(&token))
            else {
                continue;
            };
            let stamp = locals.get(&document).and_then(|local| local.stamp);
            let current = context.can_send
                && candidate.draft.vendor.scope == *scope
                && candidate.release == context.release
                && stamp.as_ref() == Some(&candidate.stamp);
            if current && transfer::accept(&tx, candidate, Origin::Backfill).is_ok() {
                queued += 1;
            } else {
                storage::save_backfill_row(&tx, org, &document, None::<&Reviewed>)?;
            }
        }
        storage::backfill_sent(&tx, org, queued)?;
        drop(locals);
        let overview = overview_in(state, &tx, org)?;
        tx.commit()?;
        Ok(Sent {
            queued,
            changed: input.tokens.len().saturating_sub(queued as usize),
            overview,
        })
    })?;
    store.erp_wanted.notify_one();
    Ok(sent)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloseInput {
    pub backfill: String,
}

/// Discards the review. Invoices that are already queued are still sent.
pub fn close_backfill(store: &Store, org: &str, input: CloseInput) -> Result<Overview, Error> {
    with_org(store, org, |state, db| {
        let tx = db.transaction()?;
        open_backfill(&tx, org, &input.backfill)?;
        storage::remove_backfill(&tx, org)?;
        let overview = overview_in(state, &tx, org)?;
        tx.commit()?;
        Ok(overview)
    })
}

fn open_backfill(db: &rusqlite::Connection, org: &str, id: &str) -> Result<Record, Error> {
    let record = super::storage::connection(db, org)?.ok_or(service::SETTINGS_CHANGED)?;
    storage::backfill(db, &scope(org, &record))?
        .filter(|run| run.id == id)
        .map(|_| record)
        .ok_or(Error::Changed(
            "Another backfill was started. Reload the page.",
        ))
}
