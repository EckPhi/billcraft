//! Booked bank transactions and confirmed payments, read from the ERP. The ERP owns both. BillCraft
//! keeps a copy, never matches a payment itself, and never takes a missing answer as a fact.
pub(super) mod amount;
pub(crate) mod due;
pub(crate) mod records;
mod status;
pub(crate) mod storage;

use self::amount::Exact;
use self::status::{booking_standing, Feed};
pub(crate) use self::status::{Doubt, Gap, Standing, Status};
use self::storage::{Account, Batch, Confirmation, Filter, Known, Window};
use super::contract::{
    Allocation, BankQuery, BankTransaction, CoverageState, Data, DateRange, InvoiceKind, Money,
    Operation, RecordKind, Request, Scope,
};
use super::link;
use super::mapping::{self, Found};
use super::service::{self, scope, with_org, Error, Session};
use super::storage::Record;
use super::transfer::{now, StepFailure};
use crate::model::{new_id, DocStatus, Document, PluginEntry, State};
use crate::store::Store;
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;

/// Pages read for one month. More means that the adapter does not come to an end.
const MAX_PAGES: usize = 500;
const MAX_ACCOUNTS: usize = 50;
/// Pause after an answer that will not change by itself.
const RETRY: i64 = 3600;

/// Bookings have the bank's local date.
fn today() -> NaiveDate {
    chrono::Local::now().date_naive()
}

/// What the ERP said about the completeness of one month.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Coverage {
    /// The days that were read.
    pub dates: DateRange,
    pub state: CoverageState,
    pub intervals: Vec<DateRange>,
    pub source: Option<String>,
    pub last_successful_at: Option<DateTime<Utc>>,
}

/// Whether the adapter can read bookings and their payments.
fn supported(entry: &PluginEntry) -> bool {
    super::transport::declared(&entry.definition).is_ok_and(|grants| {
        [
            Operation::BookedTransactions,
            Operation::ConfirmedAllocations,
        ]
        .into_iter()
        .all(|operation| grants.iter().any(|grant| grant.operation == operation))
    })
}

/// The next month that the connection should read.
pub(super) fn due(
    db: &rusqlite::Connection,
    scope: &Scope,
    entry: &PluginEntry,
    now: i64,
) -> rusqlite::Result<Option<Window>> {
    if !supported(entry) {
        return Ok(None);
    }
    storage::due_window(db, scope, now, today())
}

/// Reads one month of an account and saves it as a whole, so an interruption changes nothing.
pub(super) async fn import(
    store: &Arc<Store>,
    org: &str,
    revision: &str,
    scope: &Scope,
    window: &Window,
) -> Result<(), StepFailure> {
    const UNUSABLE: &str = "The ERP adapter cannot read bookings.";
    let session = Session::open(store, org, revision).await?;
    let query = BankQuery {
        account: window.account.clone(),
        dates: window.dates,
    };
    // Coverage and payments come first. A booking that arrives in between is then complete with the
    // next read, while no payment is left without its booking.
    let coverage = match session.ask(Request::Coverage(query.clone()), None).await? {
        Some((Data::Coverage(found), _)) => Coverage {
            dates: window.dates,
            state: found.state,
            intervals: found.intervals,
            source: found.source,
            last_successful_at: found.last_successful_at,
        },
        _ => Coverage {
            dates: window.dates,
            state: CoverageState::Unknown,
            intervals: Vec::new(),
            source: None,
            last_successful_at: None,
        },
    };
    let allocations = pages(
        &session,
        Request::ConfirmedAllocations(query.clone()),
        |data| match data {
            Data::ConfirmedAllocations(page) => Some(page.items),
            _ => None,
        },
    )
    .await?
    .ok_or(StepFailure::review(UNUSABLE))?;
    let transactions = pages(
        &session,
        Request::BookedTransactions(query),
        |data| match data {
            Data::BookedTransactions(page) => Some(page.items),
            _ => None,
        },
    )
    .await?
    .ok_or(StepFailure::review(UNUSABLE))?;
    let batch = Batch {
        transactions,
        allocations,
        coverage,
    };
    with_org(store, org, |_, db| {
        let tx = db.transaction()?;
        service::seen(&tx, org, revision)?;
        // A person may have removed the account or changed its start during the read.
        let current = storage::accounts(&tx, scope)?.into_iter().any(|account| {
            account.id == window.account && account.start.max(window.month) == window.dates.from
        });
        if !current {
            return Ok(());
        }
        let time = now();
        let next = time + status::interval(window.month, today());
        for invoice in storage::apply(&tx, scope, window, batch, time, next)? {
            // The open amount in the ERP changed as well.
            link::storage::changed(&tx, scope, &invoice, time)?;
        }
        tx.commit()?;
        Ok(())
    })?;
    Ok(())
}

/// Every page of a request, or `None` if the adapter does not support it.
async fn pages<T>(
    session: &Session<'_>,
    request: Request,
    items: impl Fn(Data) -> Option<Vec<T>>,
) -> Result<Option<Vec<T>>, StepFailure> {
    let mut all = Vec::new();
    let mut cursor = None;
    for _ in 0..MAX_PAGES {
        let Some((data, next)) = session.ask(request.clone(), cursor.as_ref()).await? else {
            return Ok(None);
        };
        let Some(page) = items(data) else {
            return Ok(None);
        };
        all.extend(page);
        cursor = next;
        if cursor.is_none() {
            return Ok(Some(all));
        }
    }
    Err(StepFailure::review(
        "The ERP returned too many pages of bookings.",
    ))
}

/// Remembers why a month could not be read.
pub(super) fn failed(
    db: &rusqlite::Connection,
    scope: &Scope,
    window: &Window,
    failure: &StepFailure,
) -> rusqlite::Result<()> {
    // After a passing failure the connection rests, and the month stays due.
    let retry_at = (!failure.retry).then(|| now() + RETRY);
    storage::failed(db, scope, window, failure.message, retry_at)
}

#[derive(Serialize)]
pub struct Overview {
    /// `null` without a connection.
    revision: Option<String>,
    enabled: bool,
    /// The adapter can read bookings.
    supported: bool,
    accounts: Vec<AccountView>,
}

#[derive(Serialize)]
struct AccountView {
    #[serde(flatten)]
    account: Account,
    months: Vec<MonthView>,
    /// The oldest of the last successful reads, so nothing is older than this.
    refreshed_at: Option<i64>,
    /// How old the data in these reads can be, according to the ERP.
    observed_at: Option<i64>,
    /// Months that were never read.
    pending: usize,
    stale: bool,
    problem: Option<String>,
    /// Complete from the start of the account up to this day.
    covered_through: Option<NaiveDate>,
    confirmations: Vec<Confirmation>,
}

#[derive(Serialize)]
struct MonthView {
    month: NaiveDate,
    refreshed_at: Option<i64>,
    /// What the ERP reported, without the confirmations of a person.
    coverage: Option<Coverage>,
}

fn overview_in(state: &State, db: &rusqlite::Connection, org: &str) -> Result<Overview, Error> {
    let Some(record) = super::storage::connection(db, org)? else {
        return Ok(Overview {
            revision: None,
            enabled: false,
            supported: false,
            accounts: Vec::new(),
        });
    };
    let accounts = Feed::all(db, &scope(org, &record))?
        .into_iter()
        .map(|feed| AccountView {
            covered_through: feed.covered_through(feed.account.start),
            stale: feed.stale(now(), today()),
            observed_at: feed.observed(),
            refreshed_at: feed.reads.iter().filter_map(|read| read.refreshed).min(),
            pending: feed
                .reads
                .iter()
                .filter(|read| read.refreshed.is_none())
                .count(),
            problem: feed
                .reads
                .iter()
                .rev()
                .find_map(|read| read.problem.clone()),
            months: feed
                .reads
                .into_iter()
                .map(|read| MonthView {
                    month: read.month,
                    refreshed_at: read.refreshed,
                    coverage: read.coverage,
                })
                .collect(),
            confirmations: feed.confirmations,
            account: feed.account,
        })
        .collect();
    Ok(Overview {
        enabled: service::usable(state, db, org)?.is_some(),
        supported: service::adapter(state, org, &record.package).is_some_and(supported),
        revision: Some(record.revision),
        accounts,
    })
}

pub fn overview(store: &Store, org: &str) -> Result<Overview, Error> {
    with_org(store, org, |state, db| overview_in(state, db, org))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchInput {
    pub revision: String,
    pub text: String,
}

pub async fn search(store: &Arc<Store>, org: &str, input: SearchInput) -> Result<Found, Error> {
    let kind = RecordKind::BankAccount;
    mapping::find(store, org, &input.revision, kind, &input.text).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountInput {
    pub revision: String,
    pub account: String,
    /// The search that found the account. The ERP confirms it again.
    #[serde(default)]
    pub text: String,
    /// The first booking date to read. `null` removes the account and its data.
    #[serde(deserialize_with = "Option::deserialize")]
    pub start: Option<NaiveDate>,
}

pub async fn save_account(
    store: &Arc<Store>,
    org: &str,
    input: AccountInput,
) -> Result<Overview, Error> {
    let mut chosen = None;
    if let Some(start) = input.start {
        let earliest = NaiveDate::from_ymd_opt(2000, 1, 1).expect("the date exists");
        if start > today() || start < earliest {
            return Err(Error::Invalid("Choose a start date between 2000 and today"));
        }
        let known = with_org(store, org, |state, db| {
            let record = service::seen(db, org, &input.revision)?;
            if !service::adapter(state, org, &record.package).is_some_and(supported) {
                return Err(Error::Invalid("The ERP adapter cannot read bookings"));
            }
            let accounts = storage::accounts(db, &scope(org, &record))?;
            if accounts.len() >= MAX_ACCOUNTS {
                return Err(Error::Invalid("Too many bank accounts"));
            }
            Ok(accounts
                .into_iter()
                .find(|account| account.id == input.account))
        })?;
        chosen = Some(match known {
            Some(account) => Account { start, ..account },
            None => {
                let search = SearchInput {
                    revision: input.revision.clone(),
                    text: input.text,
                };
                let found = self::search(store, org, search).await?;
                let shown = found
                    .items
                    .into_iter()
                    .find(|shown| shown.id == input.account)
                    .ok_or(Error::NotFound("The ERP does not have this bank account"))?;
                Account {
                    id: shown.id,
                    label: shown.label,
                    detail: shown.detail,
                    start,
                }
            }
        });
    }
    change(store, org, &input.revision, |_, tx, scope| {
        match &chosen {
            Some(account) => {
                storage::save_account(tx, scope, account)?;
                // Records that were read before may lack their open amounts.
                link::storage::recheck_all(tx, scope)?;
            }
            None => storage::remove_account(tx, scope, &input.account)?,
        }
        Ok(())
    })
}

/// Applies a decision to the connection that the person saw, and looks for new work.
fn change(
    store: &Store,
    org: &str,
    revision: &str,
    action: impl FnOnce(&State, &rusqlite::Connection, &Scope) -> Result<(), Error>,
) -> Result<Overview, Error> {
    let overview = with_org(store, org, |state, db| {
        let tx = db.transaction()?;
        let record = service::seen(&tx, org, revision)?;
        action(state, &tx, &scope(org, &record))?;
        let overview = overview_in(state, &tx, org)?;
        tx.commit()?;
        Ok(overview)
    })?;
    store.erp_wanted.notify_one();
    Ok(overview)
}

/// Reads all months of all accounts again.
pub fn refresh(store: &Store, org: &str, input: service::RevisionInput) -> Result<Overview, Error> {
    change(store, org, &input.revision, |state, db, scope| {
        if service::usable(state, db, org)?.is_none() {
            return Err(Error::Invalid(
                "Approve and enable the ERP connection first",
            ));
        }
        link::storage::recheck_failed(db, scope, now())?;
        Ok(storage::request(db, scope, None)?)
    })
}

fn known_account(
    db: &rusqlite::Connection,
    scope: &Scope,
    account: &str,
) -> Result<Account, Error> {
    storage::accounts(db, scope)?
        .into_iter()
        .find(|known| known.id == account)
        .ok_or(Error::NotFound("Unknown bank account"))
}

fn note(text: &str) -> Result<String, Error> {
    let text = text.trim();
    if text.len() > 1000 || text.chars().any(char::is_control) {
        return Err(Error::Invalid("Enter a shorter note on one line"));
    }
    Ok(text.to_owned())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmInput {
    pub revision: String,
    pub account: String,
    pub from: NaiveDate,
    pub through: NaiveDate,
    /// How the person checked it.
    pub note: String,
}

/// A person declares that the ERP has every booking of a period. This proves no payment.
pub fn confirm(store: &Store, org: &str, input: ConfirmInput) -> Result<Overview, Error> {
    let note = note(&input.note)?;
    if note.is_empty() {
        return Err(Error::Invalid("Describe how you checked the bookings"));
    }
    change(store, org, &input.revision, |_, db, scope| {
        let account = known_account(db, scope, &input.account)?;
        if input.from > input.through || input.through > today() || input.from < account.start {
            return Err(Error::Invalid(
                "Choose a period between the account's start date and today",
            ));
        }
        let confirmation = Confirmation {
            id: new_id(),
            account: account.id,
            period: DateRange {
                from: input.from,
                through: input.through,
            },
            note,
            confirmed_at: Utc::now(),
        };
        storage::save_confirmation(db, scope, &confirmation)?;
        // The confirmation counts once its months are read again.
        Ok(storage::request(db, scope, Some(&confirmation.account))?)
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WithdrawInput {
    pub revision: String,
    pub confirmation: String,
}

pub fn withdraw(store: &Store, org: &str, input: WithdrawInput) -> Result<Overview, Error> {
    change(store, org, &input.revision, |_, db, scope| {
        if !storage::remove_confirmation(db, scope, &input.confirmation)? {
            return Err(Error::NotFound("Unknown confirmation"));
        }
        Ok(())
    })
}

/// The state of a booking.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Matching {
    /// The ERP assigned all of it.
    Matched,
    Partial,
    Unmatched,
    Reversed,
    Retracted,
    NoLongerReported,
    Mismatch,
}

#[derive(Serialize)]
pub struct Entry {
    account: String,
    transaction: String,
    booking_date: NaiveDate,
    value_date: Option<NaiveDate>,
    amount: Money,
    incoming: bool,
    counterparty: Option<String>,
    counterparty_iban: Option<String>,
    description: Option<String>,
    url: Option<String>,
    provider_status: String,
    observed_at: DateTime<Utc>,
    matching: Matching,
    allocated: Option<Money>,
    invoices: Vec<InvoiceRef>,
}

/// An ERP invoice that the booking pays, or a credit note that it refunds.
#[derive(Serialize)]
struct InvoiceRef {
    kind: InvoiceKind,
    record: String,
    /// The BillCraft invoice, if there is one.
    document: Option<String>,
    vendor: Option<String>,
    invoice_number: Option<String>,
}

/// How much of a booking the ERP assigned to invoices.
fn matching(
    booking: &Known<BankTransaction>,
    allocations: &[Known<Allocation>],
) -> (Matching, Option<Exact>) {
    match booking_standing(booking) {
        Standing::Reversed => return (Matching::Reversed, None),
        Standing::Retracted => return (Matching::Retracted, None),
        Standing::Missing => return (Matching::NoLongerReported, None),
        _ => {}
    }
    let sum = status::allocated(&booking.item, allocations);
    let compared = sum.and_then(|sum| Some((sum, sum.compare(Exact::of(&booking.item.amount)?)?)));
    let Some((sum, compared)) = compared else {
        return (Matching::Mismatch, None);
    };
    let matching = match (compared, sum.sign()) {
        (Ordering::Equal, _) => Matching::Matched,
        (_, Ordering::Equal) => Matching::Unmatched,
        _ => Matching::Partial,
    };
    (matching, Some(sum))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntriesQuery {
    /// Any day of the month.
    pub month: NaiveDate,
}

/// The bookings of a month, to explain a payment. Matching them is up to the ERP.
pub fn entries(store: &Store, org: &str, query: EntriesQuery) -> Result<Vec<Entry>, Error> {
    with_org(store, org, |state, db| {
        let Some(record) = super::storage::connection(db, org)? else {
            return Ok(Vec::new());
        };
        entries_in(state, db, &scope(org, &record), query.month)
    })
}

fn entries_in(
    state: &State,
    db: &rusqlite::Connection,
    scope: &Scope,
    month: NaiveDate,
) -> Result<Vec<Entry>, Error> {
    let filter = Filter::Dates(storage::month_of(month));
    let mut allocations: HashMap<(String, String), Vec<Known<Allocation>>> = HashMap::new();
    // An allocation can have another date than its booking, which must not hide the contradiction.
    for known in storage::facts::<Allocation>(db, scope, Filter::All)? {
        let record = &known.item.transaction;
        let key = (
            record.account.clone().unwrap_or_default(),
            record.id.clone(),
        );
        allocations.entry(key).or_default().push(known);
    }
    let links: HashMap<_, _> = link::storage::all(db, scope, false)?
        .into_iter()
        .map(|link| (link.record, link.document))
        .collect();
    let documents: HashMap<_, _> = state
        .documents
        .iter()
        .filter(|doc| doc.org_id == scope.organization)
        .map(|doc| (doc.id.as_str(), doc))
        .collect();
    let mut entries = Vec::new();
    for booking in storage::facts::<BankTransaction>(db, scope, filter)? {
        let item = &booking.item;
        let record = &item.version.record;
        let key = (
            record.account.clone().unwrap_or_default(),
            record.id.clone(),
        );
        let parts = allocations.remove(&key).unwrap_or_default();
        let (matching, sum) = matching(&booking, &parts);
        let incoming = !item.amount.amount.starts_with('-');
        let mut invoices: Vec<InvoiceRef> = Vec::new();
        for part in &parts {
            let id = &part.item.invoice.id;
            let counts = part.item.status == super::contract::BankStatus::Confirmed
                && !part.reversed
                && !part.missing;
            if !counts || invoices.iter().any(|known| known.record == *id) {
                continue;
            }
            let doc = links.get(id).and_then(|id| documents.get(id.as_str()));
            invoices.push(InvoiceRef {
                kind: part.item.kind,
                record: id.clone(),
                document: doc.map(|doc| doc.id.clone()),
                vendor: doc.map(|doc| doc.vendor.clone()),
                invoice_number: doc.map(|doc| doc.invoice_id.clone()),
            });
        }
        let item = booking.item;
        entries.push(Entry {
            account: key.0,
            transaction: key.1,
            booking_date: item.booking_date,
            value_date: item.value_date,
            incoming,
            allocated: sum.and_then(|sum| sum.money(&item.amount.currency, item.amount.scale)),
            amount: item.amount,
            counterparty: item.counterparty,
            counterparty_iban: item.counterparty_iban,
            description: item.description,
            url: item.url,
            provider_status: item.provenance.provider_status,
            observed_at: item.provenance.observed_at,
            matching,
            invoices,
        });
    }
    Ok(entries)
}

/// The payment of an invoice according to the bank. Its due date, payment details and QR code are
/// only requests to pay, so they are not part of this.
#[derive(Serialize)]
pub struct PaymentView {
    /// What the ERP says that the record is, or else the type of the document.
    kind: InvoiceKind,
    status: Status,
    /// Why the status is unknown.
    doubt: Option<Doubt>,
    total: Option<Money>,
    /// For a credit note, what is assigned to invoices.
    credited: Option<Money>,
    /// Confirmed by bookings. For a credit note, what the supplier refunded.
    paid: Option<Money>,
    remaining: Option<Money>,
    pending: Option<Money>,
    /// Bookings of all accounts are complete up to this day, from the invoice date.
    covered_through: Option<NaiveDate>,
    /// The bank data is at least as recent as this.
    observed_at: Option<i64>,
    payments: Vec<PaymentRow>,
}

#[derive(Serialize)]
struct PaymentRow {
    account: String,
    transaction: String,
    allocation: String,
    booking_date: NaiveDate,
    value_date: Option<NaiveDate>,
    /// The booked amount for this invoice, with the direction of the booking.
    bank_amount: Money,
    invoice_amount: Option<Money>,
    standing: Standing,
    provider_status: String,
    observed_at: DateTime<Utc>,
    url: Option<String>,
}

/// `None` as long as nobody selected a bank account.
pub fn payment(store: &Store, org: &str, document: &str) -> Result<Option<PaymentView>, Error> {
    with_org(store, org, |state, db| {
        let doc = state
            .documents
            .iter()
            .find(|doc| doc.id == document && doc.org_id == org)
            .ok_or(Error::NotFound("Unknown invoice"))?;
        let Some(record) = super::storage::connection(db, org)? else {
            return Ok(None);
        };
        payment_in(db, &record, org, doc)
    })
}

fn payment_in(
    db: &rusqlite::Connection,
    record: &Record,
    org: &str,
    doc: &Document,
) -> Result<Option<PaymentView>, Error> {
    let scope = scope(org, record);
    let feeds = Feed::all(db, &scope)?;
    if feeds.is_empty() {
        return Ok(None);
    }
    let link = link::storage::get(db, &scope, &doc.id)?;
    let kind = link.as_ref().and_then(link::Link::kind);
    let payments = match &link {
        Some(link) => status::payments(db, &scope, &link.record, kind)?,
        None => Vec::new(),
    };
    let date = doc.date.parse().ok();
    let verdict = status::verdict(link.as_ref(), date, &payments, &feeds, now(), today());
    let settled = link.and_then(|link| link.settled);
    let labels: HashMap<_, _> = feeds
        .iter()
        .map(|feed| (feed.account.id.as_str(), feed.account.label.as_str()))
        .collect();
    let rows = payments.into_iter().map(|payment| {
        let allocation = payment.allocation;
        let account = allocation.transaction.account.unwrap_or_default();
        let (value_date, url) = payment
            .booking
            .map_or((None, None), |booking| (booking.value_date, booking.url));
        PaymentRow {
            account: labels
                .get(account.as_str())
                .map_or_else(|| account.clone(), |label| (*label).to_owned()),
            transaction: allocation.transaction.id,
            allocation: allocation.version.record.id,
            booking_date: allocation.booking_date,
            value_date,
            bank_amount: allocation.bank_amount,
            invoice_amount: allocation.invoice_amount,
            standing: payment.standing,
            provider_status: allocation.provenance.provider_status,
            observed_at: allocation.provenance.observed_at,
            url,
        }
    });
    Ok(Some(PaymentView {
        kind: kind
            .or_else(|| InvoiceKind::of(&doc.doc_type))
            .unwrap_or_default(),
        status: verdict.status.unwrap_or(Status::Unknown),
        doubt: verdict.doubt,
        paid: verdict.paid,
        remaining: verdict.remaining,
        pending: verdict.pending,
        covered_through: verdict.covered_through,
        observed_at: feeds.iter().filter_map(Feed::observed).min(),
        payments: rows.collect(),
        total: settled.as_ref().map(|settled| settled.total.clone()),
        credited: settled
            .and_then(|settled| settled.settlement)
            .map(|settlement| settlement.credited),
    }))
}

/// What the bank data says about one month, for the export by booking month.
pub(crate) struct Booked {
    /// The ID and label of each account, and why its bookings may be incomplete.
    pub accounts: Vec<(String, String, Option<Gap>)>,
    pub invoices: Vec<BookedInvoice>,
}

/// An ERP invoice for which the ERP reported a payment in the month, or a credit note with a refund,
/// in whatever standing.
pub(crate) struct BookedInvoice {
    pub kind: InvoiceKind,
    pub record: String,
    /// The linked BillCraft invoice.
    pub document: Option<String>,
    /// A person deleted the BillCraft invoice for good.
    pub deleted: bool,
    /// The ERP cancelled or deleted the invoice.
    pub void: bool,
    pub total: Option<Money>,
    /// All payments, also those of other months.
    pub payments: Vec<BookedPayment>,
}

pub(crate) struct BookedPayment {
    pub account: String,
    pub transaction: String,
    pub allocation: String,
    pub booking_date: NaiveDate,
    pub bank_amount: Money,
    /// In the currency of the invoice, and negative for a refund. `None` if that is not known.
    pub paid: Option<Money>,
    pub standing: Standing,
}

/// What all months of an organization have in common. Read it once for several months.
pub(crate) struct Books {
    scope: Scope,
    feeds: Vec<Feed>,
    /// By the ID of the ERP record.
    links: HashMap<String, link::Link>,
}

/// `None` as long as nobody selected a bank account.
pub(crate) fn books(db: &rusqlite::Connection, org: &str) -> rusqlite::Result<Option<Books>> {
    let Some(record) = super::storage::connection(db, org)? else {
        return Ok(None);
    };
    let scope = scope(org, &record);
    let feeds = Feed::all(db, &scope)?;
    if feeds.is_empty() {
        return Ok(None);
    }
    let links = link::storage::all(db, &scope, false)?
        .into_iter()
        .map(|link| (link.record.clone(), link))
        .collect();
    Ok(Some(Books {
        scope,
        feeds,
        links,
    }))
}

pub(crate) fn booked(
    state: &State,
    db: &rusqlite::Connection,
    org: &str,
    books: &Books,
    month: DateRange,
) -> rusqlite::Result<Booked> {
    let Books {
        scope,
        feeds,
        links,
    } = books;
    let mut records: Vec<String> = storage::facts::<Allocation>(db, scope, Filter::Dates(month))?
        .into_iter()
        .map(|known| known.item.invoice.id)
        .collect();
    records.sort_unstable();
    records.dedup();
    let mut invoices = Vec::new();
    for record in records {
        let link = links.get(&record);
        let doc = link.and_then(|link| {
            state
                .documents
                .iter()
                .find(|doc| doc.id == link.document && doc.org_id == org)
        });
        let total = link
            .and_then(|link| link.settled.as_ref())
            .map(|settled| settled.total.clone());
        let currency = total
            .as_ref()
            .map(|total| total.currency.clone())
            .or_else(|| doc?.currency.clone())
            .unwrap_or_default();
        let scale = total.as_ref().map_or(0, |total| total.scale);
        let known = link.and_then(link::Link::kind);
        let payments = status::payments(db, scope, &record, known)?;
        let kind = known
            .or_else(|| Some(payments.last()?.allocation.kind))
            .unwrap_or_default();
        let payments = payments
            .into_iter()
            .map(|payment| {
                let scale = scale.max(payment.allocation.bank_amount.scale);
                let paid = payment
                    .amount(&currency)
                    .and_then(|amount| amount.money(&currency, scale));
                let allocation = payment.allocation;
                let account = allocation.transaction.account.unwrap_or_default();
                BookedPayment {
                    account: feeds
                        .iter()
                        .find(|feed| feed.account.id == account)
                        .map_or(account, |feed| feed.account.label.clone()),
                    transaction: allocation.transaction.id,
                    allocation: allocation.version.record.id,
                    booking_date: allocation.booking_date,
                    bank_amount: allocation.bank_amount,
                    paid,
                    standing: payment.standing,
                }
            })
            .collect();
        invoices.push(BookedInvoice {
            kind,
            deleted: link.is_some() && doc.is_none(),
            document: doc.map(|doc| doc.id.clone()),
            void: link.is_some_and(|link| {
                matches!(link.state, link::State::Cancelled | link::State::Deleted)
            }),
            record,
            total,
            payments,
        });
    }
    let (now, today) = (now(), today());
    Ok(Booked {
        accounts: feeds
            .iter()
            .map(|feed| {
                let gap = feed.gap(month, now, today);
                (feed.account.id.clone(), feed.account.label.clone(), gap)
            })
            .collect(),
        invoices,
    })
}

/// What is known about the payments of an organization, for the overview of open issues.
pub(crate) struct Payments {
    /// The connection can read new bookings.
    pub enabled: bool,
    /// The ID and label of each bank account that has no recent or complete data, and why.
    pub accounts: Vec<(String, String, String)>,
    /// Invoices with an ERP record.
    pub invoices: Vec<Settling>,
}

pub(crate) struct Settling {
    pub document: String,
    pub status: Status,
    pub doubt: Option<Doubt>,
    pub remaining: Option<Money>,
    /// The ERP counts a payment that no booking confirms yet.
    pub pending: bool,
    /// The last day up to which all bookings since the invoice date are known.
    pub covered: Option<NaiveDate>,
    /// Months with a confirmed payment (YYYY-MM).
    pub months: Vec<String>,
    /// The booking date of the last confirmed payment.
    pub last: Option<NaiveDate>,
    pub url: Option<String>,
}

/// `None` as long as nobody selected a bank account.
pub(crate) fn payments(
    state: &State,
    db: &rusqlite::Connection,
    org: &str,
) -> Result<Option<Payments>, Error> {
    let Some(record) = super::storage::connection(db, org)? else {
        return Ok(None);
    };
    let scope = scope(org, &record);
    let feeds = Feed::all(db, &scope)?;
    if feeds.is_empty() {
        return Ok(None);
    }
    let (now, today) = (now(), today());
    let mut invoices = Vec::new();
    let docs = state.documents.iter().filter(|doc| {
        doc.org_id == org && doc.deleted_at.is_none() && doc.status == DocStatus::Accepted
    });
    let dates: HashMap<_, _> = docs.map(|doc| (doc.id.as_str(), &doc.date)).collect();
    for link in link::storage::all(db, &scope, false)? {
        let Some(date) = dates.get(link.document.as_str()) else {
            continue;
        };
        let payments = status::payments(db, &scope, &link.record, link.kind())?;
        let verdict = status::verdict(
            Some(&link),
            date.parse().ok(),
            &payments,
            &feeds,
            now,
            today,
        );
        let dates: Vec<_> = payments
            .iter()
            .filter(|payment| payment.standing == Standing::Confirmed)
            .map(|payment| payment.allocation.booking_date)
            .collect();
        let mut months: Vec<_> = dates
            .iter()
            .map(|date| date.format("%Y-%m").to_string())
            .collect();
        months.sort_unstable();
        months.dedup();
        invoices.push(Settling {
            status: verdict.status.unwrap_or(Status::Unknown),
            doubt: verdict.doubt,
            remaining: verdict.remaining,
            pending: verdict.pending.is_some(),
            covered: verdict.covered_through.filter(|_| !verdict.interrupted),
            months,
            last: dates.into_iter().max(),
            url: link.url,
            document: link.document,
        });
    }
    let accounts = feeds.into_iter().filter_map(|feed| {
        let stale = feed.stale(now, today);
        // Banks and imports need some days, and nothing before that matters here.
        let recent = (today - chrono::Duration::days(35)).max(feed.account.start);
        let late = feed
            .covered_through(recent)
            .is_none_or(|day| day < today - chrono::Duration::days(7));
        let problem = feed.reads.iter().rev().find_map(|r| r.problem.clone());
        let text = problem.or_else(|| {
            let text = if !feed.imported() {
                "The bookings are still being read for the first time."
            } else if stale {
                "The bank data is not recent."
            } else if late {
                "The ERP does not confirm that all recent bookings are there."
            } else {
                return None;
            };
            Some(text.into())
        })?;
        Some((feed.account.id, feed.account.label, text))
    });
    Ok(Some(Payments {
        enabled: service::usable(state, db, org)?.is_some(),
        accounts: accounts.collect(),
        invoices,
    }))
}

/// The same amount in the other direction.
pub(crate) fn negated(amount: &Money) -> Option<Money> {
    Exact::of(amount)?
        .negated()
        .money(&amount.currency, amount.scale)
}

/// The exact sum of amounts in one currency.
pub(crate) fn sum<'a>(amounts: impl IntoIterator<Item = &'a Money>) -> Option<Money> {
    let mut amounts = amounts.into_iter();
    let first = amounts.next()?;
    let (mut total, mut scale) = (Exact::of(first)?, first.scale);
    for amount in amounts.by_ref() {
        if amount.currency != first.currency {
            return None;
        }
        total = total.plus(Exact::of(amount)?)?;
        scale = scale.max(amount.scale);
    }
    total.money(&first.currency, scale)
}

/// The decisions of people, for a backup. The ERP can report everything else again.
#[derive(Default, Deserialize, Serialize)]
pub(super) struct Saved {
    accounts: Vec<Account>,
    confirmations: Vec<Confirmation>,
}

pub(super) fn save(db: &rusqlite::Connection, scope: &Scope) -> rusqlite::Result<Saved> {
    Ok(Saved {
        accounts: storage::accounts(db, scope)?,
        confirmations: storage::confirmations(db, scope)?,
    })
}

pub(super) fn restore(
    db: &rusqlite::Connection,
    scope: &Scope,
    saved: Saved,
) -> anyhow::Result<()> {
    for account in &saved.accounts {
        anyhow::ensure!(
            super::valid_id(&account.id),
            "The backup contains an invalid bank account"
        );
        storage::save_account(db, scope, account)?;
    }
    for confirmation in &saved.confirmations {
        storage::save_confirmation(db, scope, confirmation)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Versions before 2.11.0 that were built from `main` stored reasons for bookings.
    #[test]
    fn reasons_from_an_earlier_build_are_ignored_and_removed() {
        let saved: Saved = serde_json::from_value(serde_json::json!({
            "accounts": [{"id": "a", "label": "Giro", "detail": null, "start": "2026-11-01"}],
            "reviews": [{"account": "a", "transaction": "t1", "stamp": "2026-12-02 -4.90 EUR",
                "reason": "fee", "note": "", "reviewed_at": "2026-12-03T00:00:00Z"}],
            "confirmations": [],
        }))
        .unwrap();
        assert_eq!(saved.accounts.len(), 1);
        let again = serde_json::to_value(&saved).unwrap();
        assert!(again.get("reviews").is_none());

        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE erp_bank_reviews (org TEXT)")
            .unwrap();
        db.execute_batch(storage::SCHEMA).unwrap();
        let tables = "SELECT count(*) FROM sqlite_master WHERE name='erp_bank_reviews'";
        let left: i64 = db.query_row(tables, [], |row| row.get(0)).unwrap();
        assert_eq!(left, 0);
    }
}
