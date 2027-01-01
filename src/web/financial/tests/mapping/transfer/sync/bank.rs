//! Bookings and confirmed payments, read from the mock ERP by the worker.
use super::*;
use crate::financial::contract::{BankStatus, Money, Provenance, Scope, Settlement};
use chrono::{Datelike, Days, NaiveDate, Utc};

mod booking;
mod credit_links;
mod credit_notes;
mod payment_code;

const BANK: &str = "/api/erp-bank";
const ACCOUNT: &str = "bank-a";

fn ago(days: u64) -> NaiveDate {
    let today = chrono::Local::now().date_naive();
    today.checked_sub_days(Days::new(days)).unwrap()
}

fn money(amount: &str, currency: &str) -> Money {
    Money {
        amount: amount.into(),
        currency: currency.into(),
        scale: 2,
    }
}

impl World {
    async fn scope(&self) -> Scope {
        let connection = self.fixture.overview().await["connection"].clone();
        let text = |name: &str| connection[name].as_str().unwrap().to_owned();
        Scope {
            organization: self.fixture.org.clone(),
            connection: text("id"),
            company: text("company"),
        }
    }

    async fn bank(&self, method: &str, path: &str, mut body: Value) -> (StatusCode, Value) {
        body["revision"] = self.fixture.revision().await["revision"].clone();
        let path = format!("{BANK}{path}");
        self.fixture.call(method, &path, body).await
    }

    async fn select(&self, account: &str, start: Value) -> Value {
        let body = json!({"account": account, "start": start});
        let (code, reply) = self.bank("PUT", "/accounts", body).await;
        assert_eq!(code, StatusCode::OK, "{reply}");
        reply
    }

    /// Reads every month again and waits for the answers.
    async fn refresh(&self) -> Value {
        let pending = || {
            let db = self.fixture.store.db.lock().unwrap();
            db.query_row(
                "SELECT count(*) = 0 OR min(due) <= 0 FROM erp_bank_windows",
                [],
                |row| row.get::<_, bool>(0),
            )
            .unwrap()
        };
        let (code, reply) = self.bank("POST", "/refresh", json!({})).await;
        assert_eq!(code, StatusCode::OK, "{reply}");
        wait_for(|| (!pending()).then_some(())).await;
        self.fixture.call("GET", BANK, Value::Null).await.1
    }

    async fn payment(&self, id: &str) -> Value {
        let path = format!("/api/erp-payments/{id}");
        let (code, view) = self.fixture.call("GET", &path, Value::Null).await;
        assert_eq!(code, StatusCode::OK, "{view}");
        view
    }

    /// Waits, because a changed payment first lets the worker read the invoice again.
    async fn paid(&self, id: &str, status: &str) -> Value {
        let mut last = Value::Null;
        for _ in 0..500 {
            last = self.payment(id).await;
            if last["status"] == status {
                return last;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        panic!("{id} never became {status}: {last}");
    }

    async fn doubt(&self, id: &str, doubt: &str) -> Value {
        let mut last = Value::Null;
        for _ in 0..500 {
            last = self.payment(id).await;
            if last["doubt"] == doubt {
                assert_eq!(last["status"], "unknown");
                return last;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        panic!("{id} never got the doubt {doubt}: {last}");
    }

    /// Waits until the ERP's answer without an open amount is stored. The doubt can be older.
    async fn doubt_without_credit(&self, id: &str, doubt: &str) {
        let mut last = Value::Null;
        for _ in 0..500 {
            last = self.payment(id).await;
            if last["credited"].is_null() && last["doubt"] == doubt {
                assert_eq!(last["status"], "unknown");
                return;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        panic!("{id} never got the doubt {doubt} without a credit: {last}");
    }

    /// The bookings in the month of a day.
    async fn entries(&self, day: NaiveDate) -> Vec<Value> {
        let path = format!("{BANK}/entries?month={day}");
        let (code, reply) = self.fixture.call("GET", &path, Value::Null).await;
        assert_eq!(code, StatusCode::OK, "{reply}");
        reply.as_array().unwrap().clone()
    }

    /// An invoice of 100 EUR from three weeks ago, posted in the ERP.
    async fn posted(&self, id: &str, open: &str, credited: &str) -> String {
        self.sent(id, &[]).await;
        self.edit(id, |doc| doc.date = ago(20).to_string());
        self.in_erp(id, |row| {
            row.state = InvoiceState::Posted;
            row.content.total = Some(money("100.00", "EUR"));
        });
        self.settle_in_erp(id, open, credited);
        let books = self.books();
        let mut rows = books.drafts.values();
        let row = rows
            .find(|row| row.document.as_deref() == Some(id))
            .unwrap();
        row.version.record.id.clone()
    }

    fn settle_in_erp(&self, id: &str, open: &str, credited: &str) {
        self.in_erp(id, |row| {
            row.settlement = Some(Settlement {
                open: money(open, "EUR"),
                credited: money(credited, "EUR"),
            });
        });
    }
}

struct Ledger {
    scope: Scope,
}

impl Ledger {
    fn version(&self, kind: RecordKind, id: &str) -> RecordVersion {
        RecordVersion {
            record: RecordId {
                scope: self.scope.clone(),
                account: Some(ACCOUNT.into()),
                kind,
                id: id.into(),
            },
            revision: "1".into(),
        }
    }

    fn booking(&self, id: &str, days: u64, amount: &str) -> BankTransaction {
        BankTransaction {
            version: self.version(RecordKind::BankTransaction, id),
            booking_date: ago(days),
            value_date: None,
            amount: money(amount, "EUR"),
            status: BankStatus::Confirmed,
            reverses: None,
            provenance: provenance(),
            counterparty: Some("Acme".into()),
            counterparty_iban: None,
            description: Some(format!("Booking {id}")),
            url: None,
        }
    }

    fn allocation(
        &self,
        id: &str,
        booking: &BankTransaction,
        to: &str,
        amount: &str,
    ) -> Allocation {
        let mut invoice = self.version(RecordKind::Invoice, to).record;
        invoice.account = None;
        Allocation {
            version: self.version(RecordKind::Allocation, id),
            kind: InvoiceKind::Invoice,
            invoice,
            transaction: booking.version.record.clone(),
            booking_date: booking.booking_date,
            bank_amount: money(amount, "EUR"),
            invoice_amount: None,
            status: BankStatus::Confirmed,
            reverses: None,
            provenance: provenance(),
        }
    }
}

fn provenance() -> Provenance {
    Provenance {
        provider_status: "Reconciled".into(),
        observed_at: Utc::now(),
    }
}

/// An ERP with one bank account, which is complete, and a selected start date.
async fn bank_world() -> (World, tokio::task::JoinHandle<()>, Ledger) {
    let world = World::new().await;
    world.books().bank_accounts = named(&[(ACCOUNT, "Giro"), ("bank-b", "Savings")]);
    world.books().complete = Some(DateRange {
        from: ago(60),
        through: ago(0),
    });
    let worker = worker(&world.fixture);
    let ledger = Ledger {
        scope: world.scope().await,
    };
    world.select(ACCOUNT, json!(ago(45))).await;
    world.refresh().await;
    (world, worker, ledger)
}

fn count(world: &World, table: &str) -> i64 {
    let db = world.fixture.store.db.lock().unwrap();
    let query = format!("SELECT count(*) FROM {table}");
    db.query_row(&query, [], |row| row.get(0)).unwrap()
}

#[tokio::test]
async fn partial_split_and_consolidated_payments_follow_the_erp() {
    let (world, _worker, ledger) = bank_world().await;
    let first = world.posted("first", "100.00", "0.00").await;
    let second = world.posted("second", "100.00", "0.00").await;
    let unpaid = world.paid_after_refresh("first", "unpaid").await;
    assert_eq!(unpaid["remaining"]["amount"], "100.00");
    assert_eq!(unpaid["covered_through"], json!(ago(0)));

    let partial = ledger.booking("t1", 10, "-60.00");
    let shared = ledger.booking("t2", 5, "-140.00");
    {
        let mut books = world.books();
        books.allocations = vec![ledger.allocation("a1", &partial, &first, "-60.00")];
        books.bookings = vec![partial, shared.clone()];
    }
    world.settle_in_erp("first", "0.00", "0.00");
    // The ERP counts a payment of 40 that no booking confirms.
    let view = world.paid_after_refresh("first", "partial").await;
    assert_eq!(view["paid"]["amount"], "60.00");
    assert_eq!(view["remaining"]["amount"], "40.00");
    assert_eq!(view["pending"]["amount"], "40.00");
    assert_eq!(view["payments"][0]["booking_date"], json!(ago(10)));
    assert_eq!(view["payments"][0]["value_date"], Value::Null);
    assert_eq!(view["payments"][0]["account"], "Giro");

    // Three allocations need a second page if they are in the same month.
    world.books().allocations.extend([
        ledger.allocation("a2", &shared, &first, "-40.00"),
        ledger.allocation("a3", &shared, &second, "-100.00"),
    ]);
    world.settle_in_erp("second", "0.00", "0.00");
    let view = world.paid_after_refresh("first", "paid").await;
    assert_eq!(view["payments"].as_array().unwrap().len(), 2);
    assert_eq!(view["pending"], Value::Null);
    world.paid("second", "paid").await;
    // Reading the same months again adds nothing.
    world.refresh().await;
    assert_eq!(count(&world, "erp_bank_transactions"), 2);
    assert_eq!(count(&world, "erp_bank_allocations"), 3);
    for day in [ago(10), ago(5)] {
        let rows = world.entries(day).await;
        assert!(!rows.is_empty() && rows.iter().all(|row| row["matching"] == "matched"));
    }
}

impl World {
    async fn paid_after_refresh(&self, id: &str, status: &str) -> Value {
        self.refresh().await;
        self.recheck(id).await;
        self.paid(id, status).await
    }
}

#[tokio::test]
async fn an_undone_match_never_counts_and_needs_an_explanation() {
    let (world, _worker, ledger) = bank_world().await;
    let invoice = world.posted("undone", "0.00", "0.00").await;
    let booking = ledger.booking("t1", 10, "-100.00");
    let allocation = ledger.allocation("a1", &booking, &invoice, "-100.00");
    world.books().bookings = vec![booking];
    world.books().allocations = vec![allocation.clone()];
    world.paid_after_refresh("undone", "paid").await;

    // The ERP leaves the match out without a word.
    world.books().allocations.clear();
    world.settle_in_erp("undone", "100.00", "0.00");
    world.refresh().await;
    let view = world.doubt("undone", "no_longer_reported").await;
    assert_eq!(view["payments"][0]["standing"], "missing");
    assert_eq!(world.entries(ago(10)).await[0]["matching"], "unmatched");

    // Its log says that a person undid it.
    let mut retracted = allocation.clone();
    retracted.status = BankStatus::Retracted;
    retracted.version.revision = "2".into();
    retracted.provenance = provenance();
    world.books().allocations = vec![retracted.clone()];
    let view = world.paid_after_refresh("undone", "unpaid").await;
    assert_eq!(view["payments"][0]["standing"], "retracted");

    // A late answer from before the correction changes nothing.
    world.books().allocations = vec![allocation.clone()];
    world.refresh().await;
    world.paid("undone", "unpaid").await;
    let mut again = allocation;
    again.version.revision = "3".into();
    again.provenance = provenance();
    world.books().allocations = vec![again.clone()];
    world.settle_in_erp("undone", "0.00", "0.00");
    world.paid_after_refresh("undone", "paid").await;

    // The bank returns the money, and the ERP reverses the allocation.
    let returned = ledger.booking("t2", 3, "100.00");
    let mut reversal = ledger.allocation("a2", &returned, &invoice, "100.00");
    reversal.status = BankStatus::Reversed;
    reversal.reverses = Some(again.version.record.clone());
    world.books().bookings.push(returned);
    world.books().allocations.push(reversal);
    world.settle_in_erp("undone", "100.00", "0.00");
    let view = world.paid_after_refresh("undone", "unpaid").await;
    assert_eq!(view["payments"][0]["standing"], "reversed");
}

#[tokio::test]
async fn an_invoice_counts_as_unpaid_only_if_the_bookings_are_complete() {
    let (world, _worker, _ledger) = bank_world().await;
    world.books().complete = None;
    world.posted("open", "100.00", "0.00").await;
    world.refresh().await;
    world.recheck("open").await;
    world.doubt("open", "coverage").await;
    let confirm = |from: NaiveDate, through: NaiveDate, note: &str| json!({"account": ACCOUNT, "from": from, "through": through, "note": note});
    let path = "/confirmations";
    for refused in [
        confirm(ago(40), ago(2), " "),
        confirm(ago(2), ago(40), "Statement"),
        confirm(ago(50), ago(2), "Statement"),
    ] {
        assert_eq!(
            world.bank("POST", path, refused).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    let body = confirm(ago(40), ago(2), "Compared with the statement");
    let (code, reply) = world.bank("POST", path, body).await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    let view = world.paid("open", "unpaid").await;
    assert_eq!(view["covered_through"], json!(ago(2)));
    let overview = world.refresh().await;
    let account = &overview["accounts"][0];
    // The ERP's own statement stays apart from the person's.
    assert_eq!(account["months"][0]["coverage"]["state"], "unknown");
    let confirmation = &account["confirmations"][0];
    assert_eq!(confirmation["note"], "Compared with the statement");
    let body = json!({"confirmation": confirmation["id"]});
    assert_eq!(world.bank("DELETE", path, body).await.0, StatusCode::OK);
    world.doubt("open", "coverage").await;
}

#[tokio::test]
async fn credits_overpayments_currencies_and_contradictions_are_told_apart() {
    let (world, _worker, ledger) = bank_world().await;
    let ids = [
        "credited",
        "reduced",
        "over",
        "foreign",
        "vague",
        "contradicting",
    ];
    let mut records = Vec::new();
    for (id, open, credit) in [
        (ids[0], "0.00", "100.00"),
        (ids[1], "0.00", "30.00"),
        (ids[2], "-20.00", "0.00"),
        (ids[3], "0.00", "0.00"),
        (ids[4], "0.00", "0.00"),
        (ids[5], "0.00", "0.00"),
    ] {
        records.push(world.posted(id, open, credit).await);
    }
    let mut dollars = ledger.booking("t3", 8, "-110.00");
    dollars.amount.currency = "USD".into();
    let mut foreign = ledger.allocation("a3", &dollars, &records[3], "-110.00");
    foreign.bank_amount.currency = "USD".into();
    let mut vague_booking = dollars.clone();
    vague_booking.version.record.id = "t4".into();
    let mut vague = ledger.allocation("a4", &vague_booking, &records[4], "-110.00");
    vague.bank_amount.currency = "USD".into();
    foreign.invoice_amount = Some(money("-100.00", "EUR"));
    let reduced = ledger.booking("t1", 9, "-70.00");
    let over = ledger.booking("t2", 9, "-120.00");
    let small = ledger.booking("t5", 7, "-50.00");
    {
        let mut books = world.books();
        books.allocations = vec![
            ledger.allocation("a1", &reduced, &records[1], "-70.00"),
            ledger.allocation("a2", &over, &records[2], "-120.00"),
            foreign,
            vague,
            ledger.allocation("a5", &small, &records[5], "-100.00"),
        ];
        books.bookings = vec![reduced, over, dollars, vague_booking, small];
    }
    world.refresh().await;
    for id in ids {
        world.recheck(id).await;
    }
    world.paid("credited", "credited").await;
    world.paid("reduced", "paid").await;
    let over = world.paid("over", "overpaid").await;
    assert_eq!(over["remaining"]["amount"], "-20.00");
    world.paid("foreign", "paid").await;
    world.doubt("vague", "currency").await;
    world.doubt("contradicting", "mismatch").await;
    let rows = world.entries(ago(7)).await;
    let small = rows.iter().find(|row| row["transaction"] == "t5").unwrap();
    assert_eq!(small["matching"], "mismatch");

    // Without the open amount, only confirmed payments count. The credit of 30 is not known then.
    for id in ["credited", "reduced", "over", "foreign", "contradicting"] {
        world.in_erp(id, |row| row.settlement = None);
        world.recheck(id).await;
    }
    world.doubt("credited", "no_amounts").await;
    world.paid("reduced", "partial").await;
    world.paid("over", "overpaid").await;
    world.paid("foreign", "paid").await;
    world
        .doubt_without_credit("contradicting", "mismatch")
        .await;
    // Before it is posted, nothing is claimed.
    world.in_erp("over", |row| row.state = InvoiceState::Draft);
    world.recheck("over").await;
    world.doubt("over", "not_posted").await;
    world.invoice("local", &[]);
    world.doubt("local", "not_linked").await;
}

#[tokio::test]
async fn a_discounted_invoice_is_partly_paid_if_the_erp_does_not_explain_the_rest() {
    let (world, _worker, ledger) = bank_world().await;
    let invoice = world.posted("discounted", "0.00", "0.00").await;
    world.in_erp("discounted", |row| row.settlement = None);
    world.refresh().await;
    world.recheck("discounted").await;
    // It could be paid already, so this is never "unpaid".
    let view = world.doubt("discounted", "no_amounts").await;
    assert_eq!(view["total"]["amount"], "100.00");

    let first = ledger.booking("t1", 40, "-40.00");
    let second = ledger.booking("t2", 5, "-58.00");
    let allocations = [
        ledger.allocation("a1", &first, &invoice, "-40.00"),
        ledger.allocation("a2", &second, &invoice, "-58.00"),
    ];
    world.books().bookings = vec![first, second];
    for (count, paid) in [(1, "40.00"), (2, "98.00")] {
        world.books().allocations = allocations[..count].to_vec();
        world.refresh().await;
        world.recheck("discounted").await;
        let view = world.paid("discounted", "partial").await;
        assert_eq!(view["paid"]["amount"], paid);
        assert_eq!(view["total"]["amount"], "100.00");
        // Nobody knows whether the rest is still open.
        for unknown in ["remaining", "pending", "credited", "doubt"] {
            assert_eq!(view[unknown], Value::Null, "{unknown}");
        }
        let mut dates: Vec<_> = view["payments"].as_array().unwrap().iter().collect();
        dates.sort_by_key(|row| row["booking_date"].to_string());
        let dates: Vec<_> = dates.iter().map(|row| &row["booking_date"]).collect();
        assert_eq!(dates, [&json!(ago(40)), &json!(ago(5))][..count]);
    }

    // A payment that disappears without an explanation still makes everything uncertain.
    world.books().allocations.pop();
    world.refresh().await;
    world.doubt("discounted", "no_longer_reported").await;
}

#[tokio::test]
async fn an_allocation_against_the_direction_of_its_booking_proves_nothing() {
    let (world, _worker, ledger) = bank_world().await;
    let more = world.posted("more", "0.00", "50.00").await;
    let back = world.posted("back", "0.00", "0.00").await;
    // Together they equal the booking, but it never contained 150.
    let booking = ledger.booking("t1", 10, "-100.00");
    world.in_erp("more", |row| {
        row.content.total = Some(money("200.00", "EUR"));
    });
    world.books().allocations = vec![
        ledger.allocation("a1", &booking, &more, "-150.00"),
        ledger.allocation("a2", &booking, &back, "50.00"),
    ];
    world.books().bookings = vec![booking];
    world.refresh().await;
    for id in ["more", "back"] {
        world.recheck(id).await;
        let view = world.doubt(id, "mismatch").await;
        assert_eq!(view["payments"][0]["standing"], "mismatched");
    }
    assert_eq!(world.entries(ago(10)).await[0]["matching"], "mismatch");
}

#[tokio::test]
async fn successful_reads_of_an_outdated_source_do_not_look_current() {
    let (world, _worker, ledger) = bank_world().await;
    let invoice = world.posted("cached", "0.00", "0.00").await;
    let booking = ledger.booking("t1", 10, "-100.00");
    world.books().allocations = vec![ledger.allocation("a1", &booking, &invoice, "-100.00")];
    world.books().bookings = vec![booking];
    world.paid_after_refresh("cached", "paid").await;

    // The ERP keeps answering, but its bank data stays the same.
    let observed = Utc::now() - chrono::Duration::days(3);
    world.books().observed = Some(observed);
    for _ in 0..2 {
        let overview = world.refresh().await;
        let account = &overview["accounts"][0];
        assert_eq!(account["stale"], true);
        assert_eq!(account["observed_at"], observed.timestamp());
        assert!(account["refreshed_at"].as_i64().unwrap() > observed.timestamp() + 200_000);
        let view = world.doubt("cached", "stale").await;
        assert_eq!(view["observed_at"], observed.timestamp());
        // The next round shows the same without the open amount.
        world.in_erp("cached", |row| row.settlement = None);
        world.recheck("cached").await;
    }
    world.doubt_without_credit("cached", "stale").await;
    world.books().observed = None;
    world.refresh().await;
    world.paid("cached", "paid").await;
}

#[tokio::test]
async fn a_later_start_ends_the_coverage_before_it_at_once() {
    let (world, worker, _ledger) = bank_world().await;
    world.select(ACCOUNT, json!(ago(60))).await;
    world.posted("early", "100.00", "0.00").await;
    let first = ago(20).with_day(1).unwrap();
    world.edit("early", |doc| doc.date = first.to_string());
    world.paid_after_refresh("early", "unpaid").await;

    // The month is not read again.
    worker.abort();
    world
        .select(ACCOUNT, json!(first.with_day(15).unwrap()))
        .await;
    let view = world.payment("early").await;
    assert_eq!(view["doubt"], "coverage");
    assert_eq!(view["covered_through"], Value::Null);
}

#[tokio::test]
async fn a_payment_that_only_the_erp_knows_is_neither_paid_nor_unpaid() {
    let (world, _worker, _ledger) = bank_world().await;
    for (id, open, pending) in [("all", "0.00", "100.00"), ("some", "70.00", "30.00")] {
        world.posted(id, open, "0.00").await;
        world.refresh().await;
        world.recheck(id).await;
        let view = world.doubt(id, "unconfirmed").await;
        assert_eq!(view["covered_through"], json!(ago(0)));
        assert_eq!(view["paid"]["amount"], "0.00");
        assert_eq!(view["pending"]["amount"], pending);
    }
}

#[tokio::test]
async fn an_interrupted_or_stale_import_keeps_the_facts_but_claims_nothing_new() {
    let (world, _worker, ledger) = bank_world().await;
    let invoice = world.posted("stale", "0.00", "0.00").await;
    let booking = ledger.booking("t1", 10, "-100.00");
    world.books().allocations = vec![ledger.allocation("a1", &booking, &invoice, "-100.00")];
    world.books().bookings = vec![booking];
    world.paid_after_refresh("stale", "paid").await;

    // The payments arrive without their match, but the bookings do not arrive at all.
    world.books().allocations.clear();
    for _ in 0..40 {
        let failure = plan(Operation::BookedTransactions, 500, false);
        world.books().plans.push(failure);
    }
    let (code, _) = world.bank("POST", "/refresh", json!({})).await;
    assert_eq!(code, StatusCode::OK);
    let mut problem = Value::Null;
    for _ in 0..500 {
        let overview = world.fixture.call("GET", BANK, Value::Null).await.1;
        problem = overview["accounts"][0]["problem"].clone();
        if !problem.is_null() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(problem, "The ERP is temporarily unavailable.");
    assert_eq!(world.payment("stale").await["status"], "paid");
    {
        let db = world.fixture.store.db.lock().unwrap();
        db.execute("UPDATE erp_bank_windows SET refreshed=refreshed-200000", [])
            .unwrap();
    }
    let view = world.doubt("stale", "stale").await;
    // The evidence is still visible.
    assert_eq!(view["paid"]["amount"], "100.00");
    let overview = world.fixture.call("GET", BANK, Value::Null).await.1;
    assert_eq!(overview["accounts"][0]["stale"], true);
}

#[tokio::test]
async fn a_month_lists_its_bookings_without_asking_for_a_decision() {
    let (world, _worker, ledger) = bank_world().await;
    world.books().bookings = vec![
        ledger.booking("fee", 10, "-4.90"),
        ledger.booking("rent", 10, "850.00"),
        ledger.booking("earlier", 42, "-1.00"),
    ];
    world.refresh().await;
    let rows = world.entries(ago(10)).await;
    let row = |id: &str| rows.iter().find(|row| row["transaction"] == id);
    for (id, incoming) in [("fee", false), ("rent", true)] {
        let row = row(id).unwrap();
        assert_eq!(row["incoming"], incoming);
        assert_eq!(row["matching"], "unmatched");
        assert_eq!(row["description"], format!("Booking {id}"));
        assert!(row.get("review").is_none() && row.get("stamp").is_none());
    }
    assert!(row("earlier").is_none());

    let path = format!("{BANK}/entries");
    let (code, _) = world.fixture.call("GET", &path, Value::Null).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let body = json!({"account": ACCOUNT, "transaction": "fee", "stamp": "", "reason": "fee"});
    let (code, _) = world.bank("PUT", "/reviews", body).await;
    assert_eq!(code, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn bank_data_stays_within_its_organization_and_selected_accounts() {
    let (world, _worker, ledger) = bank_world().await;
    let mut other = ledger.booking("hidden", 10, "-5.00");
    other.version.record.account = Some("bank-b".into());
    world.books().bookings = vec![ledger.booking("own", 10, "-5.00"), other];
    world.refresh().await;
    assert_eq!(count(&world, "erp_bank_transactions"), 1);
    for path in [BANK.to_owned(), format!("{BANK}/entries?month={}", ago(10))] {
        let (code, reply) = world
            .fixture
            .call_as("other-org", "GET", &path, Value::Null)
            .await;
        assert_eq!(code, StatusCode::OK);
        assert!(!reply.to_string().contains("Giro") && !reply.to_string().contains("own"));
    }
    world.invoice("mine", &[]);
    let (code, _) = world
        .fixture
        .call_as("other-org", "GET", "/api/erp-payments/mine", Value::Null)
        .await;
    assert_eq!(code, StatusCode::NOT_FOUND);
    let body = json!({"account": "unknown", "start": ago(5)});
    let (code, _) = world.bank("PUT", "/accounts", body).await;
    assert_eq!(code, StatusCode::NOT_FOUND);
    let body = json!({"revision": "outdated", "account": ACCOUNT, "start": null});
    let path = format!("{BANK}/accounts");
    let (code, _) = world.fixture.call("PUT", &path, body).await;
    assert_eq!(code, StatusCode::CONFLICT);

    // Removing the account forgets its bookings, and a later start the earlier ones.
    world.select(ACCOUNT, json!(ago(9))).await;
    assert_eq!(count(&world, "erp_bank_transactions"), 0);
    world.select(ACCOUNT, Value::Null).await;
    for table in ["erp_bank_accounts", "erp_bank_windows"] {
        assert_eq!(count(&world, table), 0, "{table}");
    }
    assert_eq!(world.payment("mine").await, Value::Null);
}

#[tokio::test]
async fn a_backup_keeps_decisions_and_the_bookings_are_read_again() {
    let (world, worker, ledger) = bank_world().await;
    world.sent("kept", &[]).await;
    world.books().bookings = vec![ledger.booking("fee", 10, "-4.90")];
    world.refresh().await;
    let body = json!({"account": ACCOUNT, "from": ago(20), "through": ago(5), "note": "Statement"});
    let (code, reply) = world.bank("POST", "/confirmations", body).await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    let backup = backup(&world, true, true);
    worker.abort();
    let world = restore(world, &backup);
    let overview = world.fixture.call("GET", BANK, Value::Null).await.1;
    assert_eq!(overview["accounts"][0]["label"], "Giro");
    assert_eq!(count(&world, "erp_bank_transactions"), 0);
    assert_eq!(count(&world, "erp_bank_confirmations"), 1);
    assert_eq!(
        world.fixture.save_credential(json!(SECRET)).await.0,
        StatusCode::OK
    );
    assert_eq!(world.fixture.enable().await.0, StatusCode::OK);
    let _worker = self::worker(&world.fixture);
    world.refresh().await;
    wait_for(|| (count(&world, "erp_bank_transactions") == 1).then_some(())).await;
    assert_eq!(world.entries(ago(10)).await[0]["transaction"], "fee");
}

mod live;
mod notify;

#[tokio::test]
async fn a_credit_note_is_never_an_unpaid_invoice() {
    let (world, _worker, _) = bank_world().await;
    world.posted("invoice", "60.00", "40.00").await;
    world.credit("credit", "100.00", "0.00").await;
    world.recheck("credit").await;
    world.recheck("invoice").await;
    world.paid("credit", "open").await;
    // The invoice shows what the accountant assigned to it.
    let invoice = world.paid("invoice", "unpaid").await;
    assert_eq!(invoice["credited"]["amount"], "40.00");
    assert_eq!(invoice["remaining"]["amount"], "60.00");
    let issues = world
        .fixture
        .call("GET", "/api/attention", Value::Null)
        .await
        .1;
    let mut issues = issues["issues"].as_array().unwrap().iter();
    // Only the changed type needs a decision.
    let payment = |issue: &Value| issue["document"] == "credit" && issue["kind"] != "erp_sync";
    assert!(!issues.any(payment));

    // BillCraft calls it an invoice, but nobody owes this money.
    world.edit("credit", |doc| doc.doc_type = "invoice".into());
    let issues = world
        .fixture
        .call("GET", "/api/attention", Value::Null)
        .await
        .1;
    let mut issues = issues["issues"].as_array().unwrap().iter();
    let issue = issues.find(|issue| issue["id"] == "payment_unknown:credit");
    let text = "The ERP has this invoice as a credit note";
    assert_eq!(issue.unwrap()["detail"], text, "{issue:?}");
}

#[tokio::test]
async fn the_states_keep_the_erp_and_the_bank_apart() {
    let (world, _worker, ledger) = bank_world().await;
    let record = world.posted("bought", "0.00", "0.00").await;
    world.posted("part", "40.00", "0.00").await;
    world.invoice("fresh", &[]);
    let amount = "-100.00";
    let booking = ledger.booking("b", 5, amount);
    let allocation = ledger.allocation("a", &booking, &record, amount);
    {
        let mut books = world.books();
        books.bookings.push(booking);
        books.allocations.push(allocation);
    }
    world.refresh().await;
    world.paid("bought", "paid").await;
    // The worker reads each record on its own.
    let revision = world.fixture.revision().await["revision"].clone();
    let body = json!({"revision": revision});
    let sync = &world.fixture;
    sync.call("POST", "/api/erp-sync/check", body).await;
    let call = |path: &'static str| world.fixture.call("GET", path, Value::Null);
    for _ in 0..500 {
        let (_, part) = call("/api/erp-states?ids=part").await;
        if part["invoices"][0]["erps"][0]["settlement"].is_string() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let (code, states) = call("/api/erp-states").await;
    assert_eq!(code, StatusCode::OK, "{states}");
    assert_eq!(states["bank_data"], "available");
    let of = |id: &str| {
        let mut all = states["invoices"].as_array().unwrap().iter();
        all.find(|invoice| invoice["id"] == id).unwrap().clone()
    };
    let bought = of("bought");
    assert_eq!(bought["erps"][0]["state"], "posted", "{bought}");
    assert_eq!(bought["erps"][0]["settlement"], "settled");
    assert_eq!(bought["bank"]["status"], "paid");
    assert_eq!(of("part")["erps"][0]["settlement"], "partly_settled");
    assert_ne!(of("part")["bank"]["status"], "paid");
    assert_eq!(of("fresh")["erps"][0]["state"], "not_sent");
    let (_, one) = call("/api/erp-states?ids=part").await;
    assert_eq!(one["invoices"].as_array().unwrap().len(), 1);
    let (code, _) = call("/api/erp-states?ids=part,unknown").await;
    assert_eq!(code, StatusCode::NOT_FOUND);
}
