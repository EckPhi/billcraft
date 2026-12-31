//! The live connection: changes and requests that arrive while the ERP cannot reach BillCraft.
use super::*;
use crate::financial::contract::{BankQuery, ErpRequest, RequestOutcome, RequestResult};

mod links;
mod vendors;

pub(super) struct Live(#[allow(dead_code)] tokio::task::JoinSet<()>);

impl Live {
    fn start(world: &World) -> Self {
        let mut task = tokio::task::JoinSet::new();
        task.spawn(crate::financial::live::run(world.fixture.store.clone()));
        Self(task)
    }
}

impl World {
    /// The settings page's view of the live connection, once it looks as expected.
    pub(super) async fn live(&self, filter: impl Fn(&Value) -> bool) -> Value {
        let mut last = Value::Null;
        for _ in 0..500 {
            last = self.fixture.overview().await["connection"]["live"].clone();
            if filter(&last) {
                return last;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        panic!("the live connection never got there: {last}");
    }

    async fn condition(&self, condition: &str) -> Value {
        self.live(|live| live["status"]["condition"] == condition)
            .await
    }

    pub(super) async fn open(&self) -> Live {
        let live = Live::start(self);
        self.condition("connected").await;
        wait_for(|| self.waiting().then_some(())).await;
        live
    }

    fn waiting(&self) -> bool {
        Arc::strong_count(&self.books().feed.waiting) > 1
    }

    async fn uploads(&self, on: bool) -> StatusCode {
        let mut body = self.fixture.revision().await;
        body["uploads"] = json!(on);
        let path = "/api/erp-connection/requests";
        self.fixture.call("PUT", path, body).await.0
    }

    /// Somebody in the ERP sends a file or something else.
    fn asks(&self, id: &str, kind: &str, file: &[u8]) {
        let sha256 = crate::store::hex(&Sha256::digest(file));
        let request = ErpRequest {
            id: id.into(),
            kind: kind.into(),
            input: json!({"file_name": format!("{id}.pdf"), "sha256": sha256}),
        };
        let mut books = self.books();
        books.feed.files.insert(id.into(), file.to_vec());
        books.feed.batches.push(batch(&[], &[], &[request]));
    }

    async fn result(&self, id: &str) -> RequestResult {
        wait_for(|| {
            let books = self.books();
            let mut results = books.feed.results.iter();
            results.find(|result| result.request == id).cloned()
        })
        .await
    }

    fn inbox(&self) -> usize {
        self.fixture.store.read(|state| {
            let docs = state.documents.iter();
            docs.filter(|doc| doc.status == DocStatus::Pending).count()
        })
    }
}

fn period(account: &str, day: NaiveDate) -> BankQuery {
    BankQuery {
        account: account.into(),
        dates: DateRange {
            from: day,
            through: day,
        },
    }
}

#[tokio::test]
async fn a_match_arrives_over_the_connection_that_billcraft_opened() {
    let (world, _worker, ledger) = bank_world().await;
    let invoice = world.posted("told", "100.00", "0.00").await;
    world.paid_after_refresh("told", "unpaid").await;
    let _live = world.open().await;
    // The first connection reads everything once.
    tokio::time::sleep(Duration::from_millis(1500)).await;

    let booking = ledger.booking("t1", 10, "-100.00");
    let allocation = ledger.allocation("a1", &booking, &invoice, "-100.00");
    world.books().bookings = vec![booking];
    world.books().allocations = vec![allocation.clone()];
    world.settle_in_erp("told", "0.00", "0.00");
    // Neither the ERP nor the schedule says anything.
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(world.payment("told").await["status"], "unpaid");
    let reads = world.count(Operation::BookedTransactions);
    let change = batch(
        // BillCraft ignores what it does not follow.
        &[period(ACCOUNT, ago(10)), period("bank-c", ago(10))],
        &[],
        &[],
    );
    world.books().feed.batches.push(change);
    world.paid("told", "paid").await;
    assert!(world.count(Operation::BookedTransactions) > reads);
    let live = world.live(|live| !live["heard_at"].is_null()).await;
    assert!(!live["status"]["contact_at"].is_null());

    world.in_erp("told", |row| row.state = InvoiceState::Cancelled);
    let change = batch(&[], &[allocation.invoice], &[]);
    world.books().feed.batches.push(change);
    world.doubt("told", "not_posted").await;
    // The next request confirms the last batch.
    wait_for(|| (world.books().feed.confirmed == 2).then_some(())).await;
}

#[tokio::test]
async fn an_unknown_position_reads_everything_again() {
    let (world, _worker, ledger) = bank_world().await;
    let invoice = world.posted("late", "100.00", "0.00").await;
    world.paid_after_refresh("late", "unpaid").await;
    let live = world.open().await;
    let resets = |world: &World| world.books().feed.epoch.clone();
    assert_eq!(resets(&world), "a");
    drop(live);
    wait_for(|| (!world.waiting()).then_some(())).await;

    // While BillCraft is closed, the ERP drops its list, for example because it became too long.
    let booking = ledger.booking("t1", 10, "-100.00");
    world.books().allocations = vec![ledger.allocation("a1", &booking, &invoice, "-100.00")];
    world.books().bookings = vec![booking];
    world.settle_in_erp("late", "0.00", "0.00");
    world.books().feed.epoch = "b".into();
    let _live = Live::start(&world);
    world.paid("late", "paid").await;

    // A known position does not cause this.
    wait_for(|| world.waiting().then_some(())).await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let reads = world.count(Operation::BookedTransactions);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(world.count(Operation::BookedTransactions), reads);
}

#[tokio::test]
async fn a_waiting_request_blocks_nothing_and_ends_with_the_connection() {
    let world = World::new().await;
    let _worker = worker(&world.fixture);
    let _live = world.open().await;
    let polls = world.count(Operation::ReadChanges);
    world.sent("meanwhile", &[]).await;
    assert!(world.count(Operation::ReadChanges) <= polls + 3);

    wait_for(|| world.waiting().then_some(())).await;
    let start = Instant::now();
    assert_eq!(world.fixture.disable().await.0, StatusCode::OK);
    wait_for(|| (!world.waiting()).then_some(())).await;
    assert!(start.elapsed() < Duration::from_millis(500));
    let polls = world.count(Operation::ReadChanges);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(world.count(Operation::ReadChanges), polls);
    let live = world.live(|_| true).await;
    assert_eq!(live["status"], Value::Null);

    assert_eq!(world.fixture.enable().await.0, StatusCode::OK);
    world.condition("connected").await;
}

#[tokio::test]
async fn requests_need_a_permission_and_get_a_result() {
    let world = World::new().await;
    let _live = world.open().await;
    let live = world.live(|_| true).await;
    assert_eq!(live["uploads"], false);
    world.asks("early", "upload", b"%PDF-1.7 early");
    assert_eq!(
        world.result("early").await.outcome,
        RequestOutcome::NotAllowed
    );
    assert_eq!(world.count(Operation::ReadUpload), 0);
    assert_eq!(world.inbox(), 0);

    assert_eq!(world.uploads(true).await, StatusCode::OK);
    wait_for(|| (world.books().feed.accepts == ["upload"]).then_some(())).await;
    world.asks("first", "upload", b"%PDF-1.7 first");
    let first = world.result("first").await;
    assert_eq!(first.outcome, RequestOutcome::Done);
    assert_eq!(world.inbox(), 1);
    world.fixture.store.read(|state| {
        let doc = &state.documents[0];
        assert_eq!(Some(&doc.id), first.document.as_ref());
        assert_eq!(doc.metadata["file_name"], "first.pdf");
    });
    world.asks("second", "upload", b"%PDF-1.7 first");
    let second = world.result("second").await;
    assert_eq!(second.outcome, RequestOutcome::Known);
    assert_eq!(second.reason.as_deref(), Some("pending"));
    assert_eq!(second.document, first.document);

    world.asks("image", "upload", b"\x89PNG");
    let image = world.result("image").await;
    assert_eq!(image.reason.as_deref(), Some("rejected"));
    world.asks("gone", "upload", b"%PDF-1.7 gone");
    world.books().feed.files.remove("gone");
    let gone = world.result("gone").await;
    assert_eq!(gone.outcome, RequestOutcome::Refused);
    assert_eq!(gone.reason.as_deref(), Some("missing"));
    world.asks("future", "pay_everything", b"");
    let future = world.result("future").await;
    assert_eq!(future.outcome, RequestOutcome::Unsupported);
    assert_eq!(world.inbox(), 1);

    // The permission belongs to this ERP and company.
    let origin = world.books().origins[&world.fixture.org].clone();
    world.fixture.save(&origin, "Another GmbH").await;
    assert_eq!(world.live(|_| true).await["uploads"], false);
    world.fixture.save(&origin, "Example GmbH").await;
    assert_eq!(world.live(|_| true).await["uploads"], false);
}

#[tokio::test]
async fn an_outage_refuses_no_file() {
    let world = World::new().await;
    let _live = world.open().await;
    assert_eq!(world.uploads(true).await, StatusCode::OK);
    let down = (0..200).map(|_| plan(Operation::ReadUpload, 503, false));
    world.books().plans.extend(down);
    world.asks("patient", "upload", b"%PDF-1.7 patient");
    // An attempt that is still running sets the next time when it ends, so once is not enough.
    let hurry = || {
        let due = "UPDATE erp_requests SET due=0";
        let db = world.fixture.store.db.lock().unwrap();
        db.execute(due, []).unwrap();
    };
    for _ in 0..8 {
        let reads = world.count(Operation::ReadUpload);
        wait_for(|| {
            hurry();
            (world.count(Operation::ReadUpload) > reads).then_some(())
        })
        .await;
    }
    assert!(world.books().feed.results.is_empty());
    world.books().plans.clear();
    let result = wait_for(|| {
        hurry();
        world.books().feed.results.first().cloned()
    })
    .await;
    assert_eq!(result.outcome, RequestOutcome::Done);
}

#[tokio::test]
async fn turning_uploads_off_stops_a_file_on_its_way() {
    let world = World::new().await;
    let _live = world.open().await;
    assert_eq!(world.uploads(true).await, StatusCode::OK);
    let store = world.fixture.store.clone();
    world.books().during_upload = Some(Box::new(move || {
        let off = "UPDATE erp_live SET uploads=0";
        store.db.lock().unwrap().execute(off, []).unwrap();
    }));
    world.asks("late", "upload", b"%PDF-1.7 late");
    let result = world.result("late").await;
    assert_eq!(result.outcome, RequestOutcome::NotAllowed);
    assert_eq!(world.inbox(), 0);
}

#[tokio::test]
async fn an_interruption_repeats_no_request() {
    let world = World::new().await;
    let live = world.open().await;
    assert_eq!(world.uploads(true).await, StatusCode::OK);
    // The ERP stores the result, but its answer gets lost.
    world.books().plans.extend([
        plan(Operation::AnswerRequests, 503, true),
        plan(Operation::AnswerRequests, 503, true),
        plan(Operation::AnswerRequests, 503, true),
    ]);
    world.asks("once", "upload", b"%PDF-1.7 once");
    wait_for(|| (world.books().feed.results.len() >= 4).then_some(())).await;
    // The ERP was restored from a backup, and sends the request again.
    drop(live);
    wait_for(|| (!world.waiting()).then_some(())).await;
    let again = {
        let mut books = world.books();
        books.feed.results.clear();
        books.feed.epoch = "restored".into();
        books.feed.confirmed = 0;
        std::mem::take(&mut books.feed.batches).swap_remove(0)
    };
    let _live = Live::start(&world);
    wait_for(|| world.waiting().then_some(())).await;
    // The first answer was a reset.
    let resets = world.count(Operation::ReadChanges);
    wait_for(|| (world.count(Operation::ReadChanges) > resets).then_some(())).await;
    world.books().feed.batches.push(again);
    let result = world.result("once").await;
    assert_eq!(result.outcome, RequestOutcome::Done);
    assert_eq!(world.inbox(), 1);
    assert_eq!(world.count(Operation::ReadUpload), 1);
}

#[tokio::test]
async fn a_file_that_keeps_failing_does_not_hold_up_changes() {
    let (world, _worker, _) = bank_world().await;
    let _live = world.open().await;
    assert_eq!(world.uploads(true).await, StatusCode::OK);
    world
        .books()
        .plans
        .extend((0..30).map(|_| plan(Operation::ReadUpload, 503, false)));
    world.asks("broken", "upload", b"%PDF-1.7 broken");
    wait_for(|| (world.count(Operation::ReadUpload) > 0).then_some(())).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let reads = world.count(Operation::BookedTransactions);
    let change = batch(&[period(ACCOUNT, ago(0))], &[], &[]);
    world.books().feed.batches.push(change);
    wait_for(|| (world.count(Operation::BookedTransactions) > reads).then_some(())).await;
    assert!(world.books().feed.results.is_empty());
    let expire = "UPDATE erp_requests SET due=0, attempts=99";
    world
        .fixture
        .store
        .db
        .lock()
        .unwrap()
        .execute(expire, [])
        .unwrap();
    let result = world.result("broken").await;
    assert_eq!(result.reason.as_deref(), Some("unavailable"));
}

#[tokio::test]
async fn problems_are_shown_and_the_connection_returns() {
    let world = World::new().await;
    let _live = world.open().await;
    for (status, condition) in [
        (409, "occupied"),
        (404, "module_outdated"),
        (417, "module_outdated"),
        (503, "interrupted"),
    ] {
        world.books().status = Some(status);
        let live = world.condition(condition).await;
        assert!(!live["status"]["contact_at"].is_null());
        world.books().status = None;
        if condition == "module_outdated" {
            // This pause is long, because only an update of the ERP helps.
            assert_eq!(world.fixture.disable().await.0, StatusCode::OK);
            assert_eq!(world.fixture.enable().await.0, StatusCode::OK);
        }
        world.condition("connected").await;
    }
    world.books().status = Some(401);
    for _ in 0..500 {
        if world.fixture.overview().await["connection"]["status"] == "disabled" {
            return;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    panic!("a rejected credential must turn the connection off");
}
