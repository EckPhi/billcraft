//! The live connection: BillCraft asks the ERP what is new, and the ERP holds that request until
//! there is something. BillCraft opens it, so it also works where the ERP cannot reach BillCraft,
//! such as the desktop app.
//!
//! The connection only transports. A stored list in the ERP with a position makes it reliable: a
//! batch and its position are saved in one step, and only the next request confirms them. A change is
//! only a hint of what to read again, as in [`super::notify`]. A request asks BillCraft to do
//! something, and gets a result.
use super::contract::{ChangeBatch, Data, ErpRequest, Operation, RequestOutcome, RequestResult};
use super::contract::{Request, Scope};
use super::service::{self, scope, with_org, Error, Outcome, Session};
use super::vendors;
use super::{bank, link, notify, overview, storage, transfer, transport, unlinked, valid_digest};
use crate::model::DocStatus;
use crate::store::{IntakeError, Store};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS erp_live (
        connection TEXT NOT NULL, company TEXT NOT NULL,
        -- The end of the last batch that was saved.
        position TEXT,
        -- When a change or request last arrived.
        heard_at INTEGER,
        -- Whether people in the ERP may send files to the Inbox.
        uploads INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (connection, company)
    );
    -- Kept after the answer, so that a repeated request is not carried out twice.
    CREATE TABLE IF NOT EXISTS erp_requests (
        connection TEXT NOT NULL, company TEXT NOT NULL, id TEXT NOT NULL,
        kind TEXT NOT NULL, input TEXT NOT NULL,
        result TEXT, answered INTEGER NOT NULL DEFAULT 0,
        attempts INTEGER NOT NULL DEFAULT 0, due INTEGER NOT NULL DEFAULT 0,
        received_at INTEGER NOT NULL,
        PRIMARY KEY (connection, company, id)
    );
";

const UPLOAD: &str = "upload";
/// Proxies and web servers commonly allow a request at least 30 seconds.
const WAIT: u16 = if cfg!(test) { 1 } else { 25 };
/// An answer that came faster did not wait.
const WAITED: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 2000 });
/// Connecting fails after 3 seconds. Only a request that took longer was ended on the way.
const CONNECTED: Duration = Duration::from_millis(if cfg!(test) { 500 } else { 5000 });
/// How often the connections are compared with the settings.
const TICK: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 1000 });
const ATTEMPTS: u32 = 5;
/// While the ERP cannot be reached, a request waits for most of a day.
const OUTAGE_ATTEMPTS: u32 = 100;
/// Errors and timeouts can come from an outage or from one file. This takes most of an hour.
const UNCLEAR_ATTEMPTS: u32 = 10;
/// How long to carry out requests before asking for changes again.
const SLICE: Duration = Duration::from_secs(5);
/// The ERP keeps the list this long for a BillCraft that was just closed.
const RESERVED: Duration = seconds(90);
const ANSWERS: usize = 50;
/// Lists of invoices are long, and a request to the ERP may have 512 KiB.
const ANSWER_BYTES: usize = 256 * 1024;
/// A search takes a while, so this many seconds pass before the next one if the ERP did not take the result.
const REPEAT: i64 = 60;
const REMEMBERED: i64 = 90 * 24 * 3600;

pub(super) const fn seconds(count: u64) -> Duration {
    Duration::from_millis(count * if cfg!(test) { 20 } else { 1000 })
}

/// Withdraws what people in the ERP may ask for and see. The permission belongs to one company.
pub(super) fn revoke(db: &Connection, connection: &str) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE erp_live SET uploads=0, links=0, vendors=0, overview=0, address=NULL
         WHERE connection=?1",
        [connection],
    )?;
    pause(db, connection)
}

/// Prepares the connection for a time in which BillCraft does not follow its ERP. The permissions stay,
/// but a person starts the sync of each vendor again, because both sides can change meanwhile.
pub(super) fn pause(db: &Connection, connection: &str) -> rusqlite::Result<()> {
    vendors::storage::stop(db, connection)?;
    forget_found(db, connection)
}

/// Drops lists of invoices that are still on their way. They are made again if that is allowed.
fn forget_found(db: &Connection, connection: &str) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE erp_requests SET result=NULL, attempts=0, due=0
         WHERE kind IN (?2, ?3) AND (result IS NOT NULL OR answered=0) AND connection=?1",
        [connection, unlinked::FIND, vendors::erp::FIND],
    )?;
    Ok(())
}

/// As [`forget_found`], after an invoice of the organization was deleted.
pub(super) fn forget_found_in(db: &Connection, org: &str) -> rusqlite::Result<()> {
    for record in storage::connections(db, org)? {
        forget_found(db, &record.id)?;
    }
    Ok(())
}

/// Drops finished lists that the ERP did not get. Until it is back, somebody can delete or exclude an invoice, or change a vendor.
fn search_again(db: &Connection, scope: &Scope, due: i64) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE erp_requests SET result=NULL, attempts=0, due=?4
         WHERE connection=?1 AND company=?2 AND kind IN (?3, ?5) AND answered=0 AND result LIKE '%\"data\":{%'",
        params![
            scope.connection,
            scope.company,
            unlinked::FIND,
            due,
            vendors::erp::FIND
        ],
    )?;
    Ok(())
}

/// What the settings page shows about each organization's connection.
#[derive(Default)]
pub struct Board(Mutex<HashMap<String, Status>>);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Condition {
    Connecting,
    Connected,
    /// The adapter works, but the module in the ERP is too old.
    ModuleOutdated,
    /// Another BillCraft reads the list, or this one did until a moment ago.
    Occupied,
    Interrupted,
}

#[derive(Clone, Debug, Serialize)]
struct Status {
    #[serde(skip)]
    revision: String,
    condition: Condition,
    outcome: Option<Outcome>,
    http_status: Option<u16>,
    /// When the ERP last answered.
    contact_at: Option<i64>,
    /// Counts the times that the ERP answered after an interruption, or lost its list.
    #[serde(skip)]
    contacts: u32,
    #[serde(skip)]
    overview: Option<overview::Delivery>,
    /// Counts how often the vendor sync began to look for changes, and which look ended last.
    #[serde(skip)]
    looks: (u64, u64),
}

impl Board {
    pub(super) fn look_begins(&self, org: &str, revision: &str) -> u64 {
        let mut number = 0;
        self.change(org, revision, |status| {
            status.looks.0 += 1;
            number = status.looks.0;
        });
        number
    }

    pub(super) fn look_ends(&self, org: &str, revision: &str, number: u64) {
        self.change(org, revision, |status| status.looks.1 = number);
    }

    /// The last look that began, and the last one that ended.
    pub(super) fn looks(&self, org: &str, revision: &str) -> (u64, u64) {
        self.get(org, revision)
            .map_or((0, 0), |status| status.looks)
    }

    /// Which contact with the ERP this is, while the connection works.
    pub(super) fn contact(&self, org: &str, revision: &str) -> Option<u32> {
        let status = self.get(org, revision)?;
        (status.condition == Condition::Connected).then_some(status.contacts)
    }

    pub(super) fn deliver(&self, org: &str, revision: &str, delivery: Option<overview::Delivery>) {
        self.change(org, revision, |status| status.overview = delivery);
    }

    fn connected(&self, org: &str, revision: &str, reset: bool) {
        self.change(org, revision, |seen| {
            if reset || seen.condition != Condition::Connected {
                seen.contacts += 1;
            }
            seen.condition = Condition::Connected;
            seen.outcome = None;
            seen.http_status = None;
            seen.contact_at = Some(transfer::now());
        });
    }

    fn change(&self, org: &str, revision: &str, change: impl FnOnce(&mut Status)) {
        let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let status = all.entry(org.to_owned()).or_insert_with(|| Status {
            revision: String::new(),
            condition: Condition::Connecting,
            outcome: None,
            http_status: None,
            contact_at: None,
            contacts: 0,
            overview: None,
            looks: (0, 0),
        });
        if status.revision != revision {
            status.revision = revision.to_owned();
            status.condition = Condition::Connecting;
            status.outcome = None;
            status.http_status = None;
            status.contact_at = None;
            status.overview = None;
        }
        change(status);
    }

    fn get(&self, org: &str, revision: &str) -> Option<Status> {
        let all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        all.get(org)
            .filter(|status| status.revision == revision)
            .cloned()
    }
}

#[derive(Serialize)]
pub(super) struct View {
    /// Missing while the connection is off.
    status: Option<Status>,
    heard_at: Option<i64>,
    uploads: bool,
    links: bool,
    /// Whether vendors are kept in sync. `null` if the adapter cannot do it.
    vendors: Option<bool>,
    /// `null` if the adapter cannot send the overview.
    overview: Option<overview::View>,
}

/// Whether the adapter can wait for changes.
pub(super) fn supported(definition: &serde_json::Value) -> bool {
    transport::offers(definition, Operation::ReadChanges)
}

pub(super) fn view(
    board: &Board,
    db: &Connection,
    org: &str,
    record: &storage::Record,
    definition: &serde_json::Value,
    enabled: bool,
) -> rusqlite::Result<View> {
    let saved = saved(db, &scope(org, record))?;
    let status = enabled.then(|| board.get(org, &record.revision)).flatten();
    let delivery = status.as_ref().and_then(|status| status.overview);
    Ok(View {
        overview: overview::supported(definition)
            .then(|| overview::view(db, record, delivery))
            .transpose()?,
        status,
        heard_at: saved.heard_at,
        uploads: saved.uploads,
        links: saved.links,
        vendors: vendors::supported(definition).then_some(saved.vendors),
    })
}

/// Whether an administrator turned on the sync of vendors.
pub(super) fn vendors_on(db: &Connection, scope: &Scope) -> rusqlite::Result<bool> {
    Ok(saved(db, scope)?.vendors)
}

#[derive(Default)]
struct Saved {
    position: Option<String>,
    heard_at: Option<i64>,
    uploads: bool,
    links: bool,
    vendors: bool,
}

impl Saved {
    /// The kinds of requests that an administrator allows.
    fn accepts(&self) -> Vec<String> {
        let uploads = self.uploads.then_some(UPLOAD);
        let links = [unlinked::FIND, unlinked::LINK].into_iter();
        let vendors = vendors::erp::KINDS.into_iter().filter(|_| self.vendors);
        let kinds = uploads
            .into_iter()
            .chain(links.filter(|_| self.links))
            .chain(vendors);
        kinds.map(str::to_owned).collect()
    }
}

fn saved(db: &Connection, scope: &Scope) -> rusqlite::Result<Saved> {
    let found = db
        .query_row(
            "SELECT position, heard_at, uploads, links, vendors FROM erp_live WHERE connection=?1 AND company=?2",
            [&scope.connection, &scope.company],
            |row| {
                Ok(Saved {
                    position: row.get(0)?,
                    heard_at: row.get(1)?,
                    uploads: row.get(2)?,
                    links: row.get(3)?,
                    vendors: row.get(4)?,
                })
            },
        )
        .optional()?;
    Ok(found.unwrap_or_default())
}

/// Deletes what belongs to the connection.
pub(super) fn forget(db: &Connection, connection: &str) -> rusqlite::Result<()> {
    for table in [
        "erp_live",
        "erp_requests",
        "erp_vendor_sync",
        "erp_vendor_log",
    ] {
        db.execute(
            &format!("DELETE FROM {table} WHERE connection=?1"),
            [connection],
        )?;
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestsInput {
    pub revision: String,
    /// What is missing stays as it is.
    pub uploads: Option<bool>,
    pub links: Option<bool>,
    pub vendors: Option<bool>,
}

/// Chooses what people in the ERP may ask for.
pub fn allow(store: &Store, org: &str, input: &RequestsInput) -> Result<service::Overview, Error> {
    with_org(store, org, |state, db| {
        let record = service::seen(db, org, &input.revision)?;
        if input.vendors == Some(true) {
            let entry = service::adapter(state, org, &record.package);
            if !entry.is_some_and(|entry| vendors::supported(&entry.definition)) {
                return Err(Error::Invalid("The ERP adapter cannot sync vendors"));
            }
        }
        let tx = db.transaction()?;
        tx.execute(
            "INSERT INTO erp_live(connection, company, uploads, links, vendors)
             VALUES(?1, ?2, coalesce(?3, 0), coalesce(?4, 0), coalesce(?5, 0))
             ON CONFLICT(connection, company) DO UPDATE
             SET uploads=coalesce(?3, uploads), links=coalesce(?4, links), vendors=coalesce(?5, vendors)",
            params![record.id, record.company, input.uploads, input.links, input.vendors],
        )?;
        if input.vendors == Some(false) {
            vendors::storage::stop(&tx, &record.id)?;
        }
        if input.links == Some(false) || input.vendors == Some(false) {
            forget_found(&tx, &record.id)?;
        }
        tx.commit()?;
        Ok(())
    })?;
    service::overview(store, org)
}

/// Keeps one connection open for each enabled organization.
pub async fn run(store: Arc<Store>) {
    let Ok(_only) = store.erp_live_worker.try_lock() else {
        return;
    };
    // Dropping a task drops its lifeline, which ends a request that is still waiting. This also
    // happens when BillCraft stops.
    let mut open: HashMap<String, (String, tokio::task::JoinSet<()>)> = HashMap::new();
    // Tell this process apart from another BillCraft with a copy of the same data, and organizations
    // with the same company apart from each other.
    let mut readers: HashMap<String, String> = HashMap::new();
    let mut tick = tokio::time::interval(TICK);
    loop {
        tick.tick().await;
        let Some(wanted) = wanted(&store) else {
            continue;
        };
        open.retain(|org, (revision, _)| wanted.get(org) == Some(revision));
        for (org, revision) in wanted {
            let reader = readers
                .entry(org.clone())
                .or_insert_with(crate::model::new_id);
            open.entry(org.clone()).or_insert_with(|| {
                let mut task = tokio::task::JoinSet::new();
                task.spawn(overview::keep_sent(
                    store.clone(),
                    org.clone(),
                    revision.clone(),
                    reader.clone(),
                ));
                task.spawn(vendors::sync::keep_synced(
                    store.clone(),
                    org.clone(),
                    revision.clone(),
                ));
                task.spawn(keep_open(
                    store.clone(),
                    org,
                    revision.clone(),
                    reader.clone(),
                ));
                (revision, task)
            });
        }
    }
}

/// The revision of each enabled connection whose adapter can wait for changes.
fn wanted(store: &Store) -> Option<HashMap<String, String>> {
    let found = store.read(|state| -> Result<_, Error> {
        let db = store.db.lock().unwrap_or_else(|e| e.into_inner());
        let mut found = HashMap::new();
        for org in &state.organizations {
            if let Some((record, entry)) = service::usable(state, &db, &org.id)? {
                if supported(&entry.definition) {
                    found.insert(org.id.clone(), record.revision);
                }
            }
        }
        Ok(found)
    });
    if found.is_err() {
        eprintln!("Could not read the ERP connections");
    }
    found.ok()
}

/// How long to wait in the ERP, and between two requests.
struct Pace {
    wait: u16,
    /// Requests that lasted as long as they should.
    steady: u32,
    failures: u32,
    resets: u32,
}

impl Pace {
    const fn new() -> Self {
        Self {
            wait: WAIT,
            steady: 0,
            failures: 0,
            resets: 0,
        }
    }

    fn answered(&mut self, batch: &ChangeBatch, took: Duration) -> Duration {
        self.failures = 0;
        if batch.reset {
            // One is normal. If they go on, something else changes the list all the time.
            self.resets += 1;
            return seconds(if self.resets > 1 { 300 } else { 0 });
        }
        self.resets = 0;
        let empty = batch.bank_periods.is_empty()
            && batch.invoices.is_empty()
            && batch.vendors.is_empty()
            && batch.requests.is_empty();
        if !empty {
            return Duration::ZERO;
        }
        let waited = took >= WAITED;
        if waited || self.wait == 0 {
            self.steady += 1;
        }
        if self.steady >= 30 && self.wait < WAIT {
            self.steady = 0;
            self.wait = (self.wait * 2).clamp(WAIT.min(3), WAIT);
        }
        if waited {
            Duration::ZERO
        } else {
            // The ERP is too busy to let requests wait, or was asked not to.
            seconds(10)
        }
    }

    /// Something between BillCraft and the ERP may not allow requests to last this long.
    fn cut_off(&mut self, outcome: Outcome, status: Option<u16>, took: Duration) -> bool {
        let cut = self.wait > 0
            && match outcome {
                Outcome::Unreachable => took >= CONNECTED,
                Outcome::TimedOut => took >= WAITED,
                _ => took >= WAITED && matches!(status, Some(408 | 502 | 504)),
            };
        if cut {
            self.steady = 0;
            self.wait = if self.wait > 4 { self.wait / 2 } else { 0 };
        }
        cut
    }

    fn failed(&mut self) -> Duration {
        self.failures += 1;
        seconds((1_u64 << self.failures.min(9)).min(300))
    }

    /// Asking an ERP that is off or out of reach costs nothing, for example after the computer slept.
    fn unreachable(&mut self) -> Duration {
        self.failed().min(seconds(60))
    }
}

async fn keep_open(store: Arc<Store>, org: String, revision: String, reader: String) {
    let mut pace = Pace::new();
    let start = Instant::now();
    store.erp_live.change(&org, &revision, |_| {});
    loop {
        let (error, took) = match converse(&store, &org, &revision, &reader, &mut pace).await {
            Ok(never) => match never {},
            Err(failure) => failure,
        };
        let (condition, outcome, status, pause) = match error {
            Error::Missing | Error::Changed(_) | Error::Invalid(_) | Error::NotFound(_) => {
                // The settings changed. If they still allow this connection, it goes on.
                tokio::time::sleep(seconds(2)).await;
                continue;
            }
            Error::Erp(_, Some(401)) => {
                if service::pause_unauthorized(&store, &org, &revision).is_err() {
                    eprintln!("Could not pause ERP connection after a rejected credential");
                }
                let outcome = Some(Outcome::CredentialRejected);
                (Condition::Interrupted, outcome, Some(401), seconds(300))
            }
            Error::Erp(_, Some(409)) => {
                pace.failures = 0;
                // Usually this BillCraft was only restarted.
                let condition = if start.elapsed() < RESERVED {
                    Condition::Connecting
                } else {
                    Condition::Occupied
                };
                (condition, None, None, seconds(20))
            }
            // Frappe answers with 417 if a method does not exist.
            Error::Erp(Outcome::EndpointMissing, status) | Error::Erp(_, status @ Some(417)) => {
                let missing = Some(Outcome::EndpointMissing);
                (Condition::ModuleOutdated, missing, status, seconds(300))
            }
            Error::RateLimited(wait) => {
                let pause = pace.failed().max(wait);
                let limited = Some(Outcome::RateLimited);
                (Condition::Interrupted, limited, Some(429), pause)
            }
            Error::Erp(outcome, status) => {
                let first = pace.failures == 0;
                let cut = pace.cut_off(outcome, status, took);
                let pause = match outcome {
                    Outcome::Unreachable | Outcome::TimedOut => pace.unreachable(),
                    _ => pace.failed(),
                };
                if cut && first {
                    // Asking again with a shorter wait usually works, so this is no problem yet.
                    tokio::time::sleep(seconds(1)).await;
                    continue;
                }
                (Condition::Interrupted, Some(outcome), status, pause)
            }
            Error::Storage(error) => {
                eprintln!("Could not save changes from the ERP: {error:#}");
                (Condition::Interrupted, None, None, pace.failed())
            }
        };
        store.erp_live.change(&org, &revision, |seen| {
            seen.condition = condition;
            seen.outcome = outcome;
            seen.http_status = status;
        });
        tokio::time::sleep(pause).await;
    }
}

type Failed = (Error, Duration);

fn at_once(error: impl Into<Error>) -> Failed {
    (error.into(), Duration::ZERO)
}

/// Exchanges changes, requests and results until something fails. A failure comes with the time that
/// the last request took.
async fn converse(
    store: &Arc<Store>,
    org: &str,
    revision: &str,
    reader: &str,
    pace: &mut Pace,
) -> Result<std::convert::Infallible, Failed> {
    let (_alive, lifeline) = tokio::sync::watch::channel(());
    let session = Session::open_live(store, org, revision, lifeline)
        .await
        .map_err(at_once)?;
    let scope = with_org(store, org, |_, db| {
        Ok(scope(org, &service::seen(db, org, revision)?))
    })
    .map_err(at_once)?;
    loop {
        let answered = work(&session, store, revision, &scope)
            .await
            .map_err(at_once)?;
        let due = next_due(store, &scope).map_err(at_once)?;
        // Results that could not be sent must not hold up the changes, but are sent again soon.
        let longest = if answered {
            pace.wait
        } else {
            pace.wait.min(10)
        };
        let saved = with_org(store, org, |_, db| Ok(saved(db, &scope)?)).map_err(at_once)?;
        let request = Request::ReadChanges {
            reader: reader.to_owned(),
            accepts: saved.accepts(),
            position: saved.position,
            wait_seconds: due.map_or(longest, |due| longest.min(due)),
        };
        let start = Instant::now();
        let answer = session.ask(request, None).await;
        let took = start.elapsed();
        let batch = match answer.map_err(|error| (error, took))? {
            Some((Data::ReadChanges(batch), _)) => batch,
            _ => return Err((Error::Erp(Outcome::AdapterError, None), took)),
        };
        let pause = pace.answered(&batch, took);
        let reset = batch.reset;
        receive(store, revision, &scope, batch).map_err(at_once)?;
        store.erp_live.connected(org, revision, reset);
        // The next request in line does not wait.
        if due != Some(0) {
            tokio::time::sleep(pause).await;
        }
    }
}

/// Saves a batch together with its position. After an interruption the same batch arrives again,
/// which only marks the same things as due once more.
fn receive(store: &Store, revision: &str, scope: &Scope, batch: ChangeBatch) -> Result<(), Error> {
    let org = &scope.organization;
    let due = with_org(store, org, |_, db| {
        let tx = db.transaction()?;
        service::seen(&tx, org, revision)?;
        let time = transfer::now();
        let heard = !batch.bank_periods.is_empty()
            || !batch.invoices.is_empty()
            || !batch.vendors.is_empty()
            || !batch.requests.is_empty();
        if batch.reset {
            bank::storage::request(&tx, scope, None)?;
            link::storage::recheck_all(&tx, scope)?;
            vendors::storage::changed(&tx, scope, None)?;
        }
        let periods = batch.bank_periods.iter();
        let periods = periods.map(|period| (period.account.as_str(), period.dates));
        let invoices = batch.invoices.iter().map(|invoice| invoice.id.as_str());
        notify::mark(&tx, scope, periods, invoices, time)?;
        for vendor in &batch.vendors {
            vendors::storage::changed(&tx, scope, Some(&vendor.id))?;
        }
        for request in &batch.requests {
            remember(&tx, scope, request, time)?;
        }
        tx.execute(
            "DELETE FROM erp_requests WHERE answered=1 AND received_at<?1",
            [time - REMEMBERED],
        )?;
        tx.execute(
            "INSERT INTO erp_live(connection, company, position, heard_at) VALUES(?1, ?2, ?3, ?4)
             ON CONFLICT(connection, company) DO UPDATE
             SET position=excluded.position, heard_at=coalesce(excluded.heard_at, heard_at)
             WHERE position IS NOT excluded.position OR excluded.heard_at IS NOT NULL",
            params![
                scope.connection,
                scope.company,
                batch.position,
                heard.then_some(time)
            ],
        )?;
        tx.commit()?;
        Ok(heard || batch.reset)
    })?;
    if due {
        store.erp_wanted.notify_one();
    }
    Ok(())
}

fn remember(
    db: &Connection,
    scope: &Scope,
    request: &ErpRequest,
    time: i64,
) -> rusqlite::Result<()> {
    // If BillCraft already has a result, the ERP did not get it, so it is sent again.
    db.execute(
        "INSERT INTO erp_requests(connection, company, id, kind, input, received_at)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(connection, company, id) DO UPDATE SET answered=0",
        params![
            scope.connection,
            scope.company,
            request.id,
            request.kind,
            request.input.to_string(),
            time
        ],
    )?;
    Ok(())
}

struct Pending {
    id: String,
    kind: String,
    input: String,
    attempts: u32,
}

/// The seconds until the next request without a result can be carried out.
fn next_due(store: &Store, scope: &Scope) -> Result<Option<u16>, Error> {
    let db = store.db.lock().unwrap_or_else(|e| e.into_inner());
    let due: Option<i64> = db.query_row(
        "SELECT min(due) FROM erp_requests
         WHERE connection=?1 AND company=?2 AND answered=0 AND result IS NULL",
        [&scope.connection, &scope.company],
        |row| row.get(0),
    )?;
    Ok(due.map(|due| (due - transfer::now()).clamp(0, WAIT.into()) as u16))
}

/// The credential or the settings are the problem, not one request.
const fn concerns_all(error: &Error) -> bool {
    matches!(
        error,
        Error::Erp(_, Some(401)) | Error::Changed(_) | Error::Missing | Error::Storage(_)
    )
}

/// Carries out requests for a while and sends their results. Returns whether the ERP has them all.
async fn work(
    session: &Session<'_>,
    store: &Arc<Store>,
    revision: &str,
    scope: &Scope,
) -> Result<bool, Error> {
    // BillCraft stopped before it sent them.
    with_org(store, &scope.organization, |_, db| {
        Ok(search_again(db, scope, 0)?)
    })?;
    let start = Instant::now();
    while start.elapsed() < SLICE {
        let pending = with_org(store, &scope.organization, |_, db| {
            Ok(db
                .query_row(
                    "SELECT id, kind, input, attempts FROM erp_requests
                     WHERE connection=?1 AND company=?2 AND answered=0 AND result IS NULL AND due<=?3
                     ORDER BY received_at, rowid LIMIT 1",
                    params![scope.connection, scope.company, transfer::now()],
                    |row| {
                        Ok(Pending {
                            id: row.get(0)?,
                            kind: row.get(1)?,
                            input: row.get(2)?,
                            attempts: row.get(3)?,
                        })
                    },
                )
                .optional()?)
        })?;
        let Some(pending) = pending else { break };
        let (result, limited) = match carry_out(session, store, revision, scope, &pending).await {
            Ok(result) => (Some(result), None),
            Err(error @ (Error::Erp(_, Some(401)) | Error::Changed(_) | Error::Missing)) => {
                return Err(error)
            }
            Err(error) => {
                let limit = match error {
                    Error::RateLimited(_)
                    | Error::Erp(Outcome::Unreachable | Outcome::RateLimited, _)
                    | Error::Erp(_, Some(502..=504)) => OUTAGE_ATTEMPTS,
                    Error::Erp(Outcome::TimedOut | Outcome::ErpError, _) => UNCLEAR_ATTEMPTS,
                    _ => ATTEMPTS,
                };
                // One request that keeps failing must not hold up the changes.
                let refused =
                    (pending.attempts + 1 >= limit).then(|| pending.refused("unavailable"));
                (
                    refused,
                    Some(error).filter(|error| matches!(error, Error::RateLimited(_))),
                )
            }
        };
        let found = result.as_ref().is_some_and(|result| result.data.is_some());
        let result = result
            .map(|result| serde_json::to_string(&result))
            .transpose()
            .map_err(|error| Error::Storage(error.into()))?;
        let retry = transfer::now() + (10 << pending.attempts.min(6));
        with_org(store, &scope.organization, |_, db| {
            // An administrator can have changed it meanwhile. Then it is carried out again, and refused.
            if found && !saved(db, scope)?.accepts().contains(&pending.kind) {
                return Ok(());
            }
            db.execute(
                "UPDATE erp_requests SET result=?4, attempts=attempts+1, due=?5
                 WHERE connection=?1 AND company=?2 AND id=?3",
                params![scope.connection, scope.company, pending.id, result, retry],
            )?;
            Ok(())
        })?;
        if let Some(error) = limited {
            return Err(error);
        }
        if found {
            // The next request can take long, or stop everything.
            break;
        }
    }
    match answer(session, store, scope).await {
        Ok(()) => Ok(true),
        Err(error) if concerns_all(&error) => Err(error),
        Err(_) => Ok(false),
    }
}

async fn answer(session: &Session<'_>, store: &Store, scope: &Scope) -> Result<(), Error> {
    loop {
        let results = with_org(store, &scope.organization, |_, db| {
            let mut query = db.prepare(
                "SELECT result FROM erp_requests WHERE connection=?1 AND company=?2
                 AND answered=0 AND result IS NOT NULL ORDER BY received_at, rowid LIMIT ?3",
            )?;
            let rows = query.query_map(
                params![scope.connection, scope.company, ANSWERS as i64],
                |row| row.get::<_, String>(0),
            )?;
            let (mut results, mut size) = (Vec::new(), 0);
            for row in rows {
                let row = row?;
                size += row.len();
                if size > ANSWER_BYTES && !results.is_empty() {
                    break;
                }
                let result = serde_json::from_str::<RequestResult>(&row);
                results.push(result.map_err(|error| Error::Storage(error.into()))?);
            }
            Ok(results)
        })?;
        if results.is_empty() {
            return Ok(());
        }
        let ids: Vec<_> = results.iter().map(|row| row.request.clone()).collect();
        let request = Request::AnswerRequests { results };
        let error = match session.ask(request, None).await {
            Ok(Some((Data::AnswerRequests(()), _))) => None,
            Ok(_) => Some(Error::Erp(Outcome::AdapterError, None)),
            Err(error) => Some(error),
        };
        if let Some(error) = error {
            with_org(store, &scope.organization, |_, db| {
                Ok(search_again(db, scope, transfer::now() + REPEAT)?)
            })?;
            return Err(error);
        }
        with_org(store, &scope.organization, |_, db| {
            for id in &ids {
                // A list of invoices is not kept. If the ERP asks for it again, it is made again.
                db.execute(
                    "UPDATE erp_requests SET answered=1, due=0,
                         attempts=CASE WHEN kind IN (?4, ?5) THEN 0 ELSE attempts END,
                         result=CASE WHEN kind IN (?4, ?5) THEN NULL ELSE result END
                     WHERE connection=?1 AND company=?2 AND id=?3",
                    [
                        &*scope.connection,
                        &*scope.company,
                        &**id,
                        unlinked::FIND,
                        vendors::erp::FIND,
                    ],
                )?;
            }
            Ok(())
        })?;
    }
}

impl Pending {
    fn result(
        &self,
        outcome: RequestOutcome,
        document: Option<String>,
        reason: Option<&str>,
    ) -> RequestResult {
        RequestResult {
            request: self.id.clone(),
            outcome,
            document,
            reason: reason.map(str::to_owned),
            data: None,
        }
    }

    fn refused(&self, reason: &str) -> RequestResult {
        self.result(RequestOutcome::Refused, None, Some(reason))
    }
}

/// An error means that another attempt can help.
async fn carry_out(
    session: &Session<'_>,
    store: &Arc<Store>,
    revision: &str,
    scope: &Scope,
    pending: &Pending,
) -> Result<RequestResult, Error> {
    let kind = pending.kind.as_str();
    let about_vendors = vendors::erp::KINDS.contains(&kind);
    if !about_vendors && ![UPLOAD, unlinked::FIND, unlinked::LINK].contains(&kind) {
        return Ok(pending.result(RequestOutcome::Unsupported, None, None));
    }
    let allowed = || {
        with_org(store, &scope.organization, |_, db| {
            Ok(saved(db, scope)?.accepts().contains(&pending.kind))
        })
    };
    if !allowed()? {
        return Ok(pending.result(RequestOutcome::NotAllowed, None, None));
    }
    if about_vendors {
        use vendors::erp::Answer;
        let input = &pending.input;
        let answer = vendors::erp::carry_out(session, store, revision, scope, kind, input).await?;
        return Ok(match answer {
            Answer::Found(data) => RequestResult {
                data: Some(data),
                ..pending.result(RequestOutcome::Done, None, None)
            },
            Answer::Done => pending.result(RequestOutcome::Done, None, None),
            Answer::Known => pending.result(RequestOutcome::Known, None, None),
            Answer::NotAllowed => pending.result(RequestOutcome::NotAllowed, None, None),
            Answer::Refused(code) => pending.refused(code),
        });
    }
    if pending.kind == unlinked::FIND {
        let Ok(input) = serde_json::from_str(&pending.input) else {
            return Ok(pending.refused("rejected"));
        };
        let found = unlinked::find(store, revision, scope, &input).await?;
        return Ok(RequestResult {
            data: Some(found),
            ..pending.result(RequestOutcome::Done, None, None)
        });
    }
    if pending.kind == unlinked::LINK {
        let Ok(input) = serde_json::from_str::<unlinked::LinkInput>(&pending.input) else {
            return Ok(pending.refused("rejected"));
        };
        let allowed = |db: &Connection| Ok(saved(db, scope)?.links);
        return Ok(
            match unlinked::link(store, revision, scope, &input, &allowed).await? {
                unlinked::Linked::Now => {
                    pending.result(RequestOutcome::Done, Some(input.document), None)
                }
                unlinked::Linked::Before => {
                    pending.result(RequestOutcome::Known, Some(input.document), None)
                }
                unlinked::Linked::NotAllowed => {
                    pending.result(RequestOutcome::NotAllowed, None, None)
                }
                unlinked::Linked::Refused(code) => pending.refused(code),
            },
        );
    }
    #[derive(Deserialize)]
    struct Upload {
        file_name: String,
        sha256: String,
    }
    let Ok(upload) = serde_json::from_str::<Upload>(&pending.input) else {
        return Ok(pending.refused("rejected"));
    };
    if !valid_digest(&upload.sha256) {
        return Ok(pending.refused("rejected"));
    }
    let request = Request::ReadUpload {
        request: pending.id.clone(),
        sha256: upload.sha256,
    };
    let pdf = match session.ask(request, None).await {
        Ok(Some((Data::ReadUpload(_), _))) => session.take_received(),
        Ok(_) => return Err(Error::Erp(Outcome::AdapterError, None)),
        // The person deleted the file, or it changed.
        Err(Error::Erp(_, Some(400 | 409))) => return Ok(pending.refused("missing")),
        // The file arrived, but it is not the one that the request describes.
        Err(Error::Erp(Outcome::AdapterError, _)) if session.take_received().is_some() => {
            return Ok(pending.refused("missing"))
        }
        Err(error) => return Err(error),
    };
    let Some(pdf) = pdf.filter(|pdf| pdf.starts_with(b"%PDF-")) else {
        return Ok(pending.refused("rejected"));
    };
    let mut metadata = crate::scan::Metadata::default();
    if let Some(text) = crate::scan::recognize(&pdf).await {
        metadata.fill_missing(&text);
    }
    // An administrator can have changed it meanwhile.
    if !allowed()? {
        return Ok(pending.result(RequestOutcome::NotAllowed, None, None));
    }
    into_inbox(store, scope, pending, &upload.file_name, metadata, pdf).await
}

const REQUEST: &str = "erp_request";

async fn into_inbox(
    store: &Arc<Store>,
    scope: &Scope,
    pending: &Pending,
    file_name: &str,
    metadata: crate::scan::Metadata,
    pdf: Vec<u8>,
) -> Result<RequestResult, Error> {
    let mut doc = crate::scan::document(store, &scope.organization, metadata);
    doc.metadata
        .insert("file_name".into(), file_name.trim().into());
    // Tells a repeated attempt apart from a file that was already there.
    doc.metadata
        .insert(REQUEST.into(), pending.id.clone().into());
    let saving = store.clone();
    let stored = tokio::task::spawn_blocking(move || saving.store_document(doc, &pdf))
        .await
        .map_err(|error| Error::Storage(error.into()))?;
    match stored {
        Ok(doc) => Ok(pending.result(RequestOutcome::Done, Some(doc.id), None)),
        Err(IntakeError::Duplicate {
            id,
            status,
            deleted,
        }) => {
            let mine = store.read(|state| {
                let known = state.documents.iter().find(|doc| doc.id == id);
                known.is_some_and(|doc| {
                    doc.metadata.get(REQUEST).and_then(|value| value.as_str()) == Some(&pending.id)
                })
            });
            if mine {
                return Ok(pending.result(RequestOutcome::Done, Some(id), None));
            }
            let place = match status {
                _ if deleted => "deleted",
                DocStatus::Pending => "pending",
                DocStatus::Accepted => "accepted",
                DocStatus::Ignored => "ignored",
            };
            Ok(pending.result(RequestOutcome::Known, Some(id), Some(place)))
        }
        Err(IntakeError::Storage(error)) => Err(Error::Storage(error.into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn batch(reset: bool) -> ChangeBatch {
        ChangeBatch {
            position: "1".into(),
            reset,
            bank_periods: vec![],
            invoices: vec![],
            vendors: vec![],
            requests: vec![],
        }
    }

    #[test]
    fn the_pace_follows_what_the_erp_and_its_proxy_allow() {
        let mut pace = Pace {
            wait: 25,
            ..Pace::new()
        };
        assert_eq!(pace.answered(&batch(false), WAITED), Duration::ZERO);
        assert_eq!(
            pace.answered(&batch(false), Duration::ZERO),
            seconds(10),
            "an ERP that does not wait is not asked all the time"
        );
        // A proxy that allows less than 25 seconds.
        for expected in [12, 6, 3, 0] {
            assert!(pace.cut_off(Outcome::ErpError, Some(504), WAITED));
            assert_eq!(pace.wait, expected);
        }
        assert!(!pace.cut_off(Outcome::ErpError, Some(504), WAITED));
        for _ in 0..30 {
            assert_eq!(pace.answered(&batch(false), Duration::ZERO), seconds(10));
        }
        assert_eq!(pace.wait, WAIT.min(3), "the proxy may allow it again");
        pace.wait = 12;
        assert!(
            !pace.cut_off(Outcome::Unreachable, None, WAITED),
            "a failed connection"
        );
        assert!(pace.cut_off(Outcome::Unreachable, None, CONNECTED));
        assert!(!pace.cut_off(Outcome::ErpError, Some(500), WAITED));

        let pauses: Vec<_> = (0..10).map(|_| pace.failed()).collect();
        assert_eq!(pauses[..3], [seconds(2), seconds(4), seconds(8)]);
        assert_eq!(pauses[9], seconds(300));
        assert_eq!(pace.unreachable(), seconds(60));
        pace.answered(&batch(false), WAITED);
        assert_eq!(pace.failed(), seconds(2));

        assert_eq!(pace.answered(&batch(true), WAITED), Duration::ZERO);
        assert_eq!(pace.answered(&batch(true), WAITED), seconds(300));
    }
}
