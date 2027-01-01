//! Notifications from the ERP: what they cause, and what they do not reveal.
use super::*;

const CHANGES: &str = "/api/erp-changes";

impl World {
    fn credential(&self, org: &str, scopes: &[&str]) -> (String, String) {
        let scopes = scopes.iter().map(|scope| (*scope).to_owned()).collect();
        let store = &self.fixture.store;
        let (credential, secret) = store.create_api_credential("ERP", org, scopes).unwrap();
        (credential.id, secret.expose().to_owned())
    }

    async fn notify(&self, secret: &str, body: &Value) -> (StatusCode, Value) {
        let request = Request::builder()
            .method("POST")
            .uri(CHANGES)
            .header(header::AUTHORIZATION, format!("Bearer {secret}"))
            .body(Body::from(body.to_string()))
            .unwrap();
        let reply = self.fixture.router.clone().oneshot(request).await.unwrap();
        let status = reply.status();
        assert_eq!(
            reply.headers().contains_key(header::RETRY_AFTER),
            status == StatusCode::TOO_MANY_REQUESTS
        );
        let bytes = axum::body::to_bytes(reply.into_body(), 1 << 20).await;
        (status, serde_json::from_slice(&bytes.unwrap()).unwrap())
    }

    /// The due times of all months and linked invoices.
    fn plan(&self) -> Vec<(String, i64)> {
        let db = self.fixture.store.db.lock().unwrap();
        let mut query = db
            .prepare(
                "SELECT account || month, due FROM erp_bank_windows
             UNION ALL SELECT document, next_check FROM erp_links ORDER BY 1",
            )
            .unwrap();
        let rows = query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap();
        rows.collect::<Result<_, _>>().unwrap()
    }
}

fn change(company: &str, account: &str, day: NaiveDate, invoices: &[&str]) -> Value {
    json!({
        "company": company,
        "bank_periods": [{"bank_account": account, "from": day, "through": day}],
        "invoices": invoices,
    })
}

fn accepted((status, reply): (StatusCode, Value)) {
    assert_eq!(
        (status, reply),
        (StatusCode::ACCEPTED, json!({"accepted": true}))
    );
}

#[tokio::test]
async fn a_match_arrives_without_waiting_for_the_scheduled_read() {
    let (world, _worker, ledger) = bank_world().await;
    let invoice = world.posted("told", "100.00", "0.00").await;
    world.paid_after_refresh("told", "unpaid").await;
    let (_, secret) = world.credential(&world.fixture.org, &["notify", "upload"]);
    let company = ledger.scope.company.clone();

    let booking = ledger.booking("t1", 10, "-100.00");
    let allocation = ledger.allocation("a1", &booking, &invoice, "-100.00");
    world.books().bookings = vec![booking];
    world.books().allocations = vec![allocation];
    world.settle_in_erp("told", "0.00", "0.00");
    // Nobody told BillCraft, and the next scheduled read is far away.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(world.payment("told").await["status"], "unpaid");
    let body = change(&company, ACCOUNT, ago(10), &[]);
    accepted(world.notify(&secret, &body).await);
    world.paid("told", "paid").await;

    // The ERP changes only the invoice.
    world.in_erp("told", |row| row.state = InvoiceState::Cancelled);
    let body = json!({"company": company, "bank_periods": [], "invoices": [invoice]});
    accepted(world.notify(&secret, &body).await);
    world.doubt("told", "not_posted").await;
}

#[tokio::test]
async fn repeated_notifications_share_a_read() {
    let (world, _worker, ledger) = bank_world().await;
    let (_, secret) = world.credential(&world.fixture.org, &["notify"]);
    let company = ledger.scope.company.clone();
    let before = world.count(Operation::BookedTransactions);
    for _ in 0..40 {
        accepted(
            world
                .notify(&secret, &change(&company, ACCOUNT, ago(0), &[]))
                .await,
        );
    }
    // Longer than two pauses, so every read that is still to come has happened.
    tokio::time::sleep(Duration::from_millis(4500)).await;
    let reads = world.count(Operation::BookedTransactions) - before;
    assert!((1..=4).contains(&reads), "{reads} reads");
}

#[tokio::test]
async fn bookings_are_read_while_invoices_keep_changing() {
    let (world, _worker, _) = bank_world().await;
    world.posted("busy", "100.00", "0.00").await;
    world.paid_after_refresh("busy", "unpaid").await;
    // Whenever the invoice was checked, the next check is due at once.
    world
        .fixture
        .store
        .db
        .lock()
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER busy AFTER UPDATE OF next_check ON erp_links WHEN new.next_check > 0
             BEGIN UPDATE erp_links SET next_check = 0 WHERE rowid = new.rowid; END;
             UPDATE erp_links SET next_check = 1;",
        )
        .unwrap();
    let reads = world.count(Operation::BookedTransactions);
    world.refresh().await;
    assert!(world.count(Operation::BookedTransactions) > reads);
    // The invoices still get their turn.
    world.in_erp("busy", |row| row.state = InvoiceState::Cancelled);
    world.doubt("busy", "not_posted").await;
}

#[tokio::test]
async fn unknown_and_foreign_records_are_ignored_without_a_hint() {
    let (world, worker, ledger) = bank_world().await;
    let invoice = world.posted("mine", "100.00", "0.00").await;
    world.paid_after_refresh("mine", "unpaid").await;
    worker.abort();
    let _ = worker.await;
    let company = ledger.scope.company.clone();
    let org = &world.fixture.org;
    let (id, secret) = world.credential(org, &["notify"]);
    let (_, foreign) = world.credential("other-org", &["notify"]);
    let (_, reader) = world.credential(org, &["read", "upload", "collect"]);
    let right = change(&company, ACCOUNT, ago(10), &[&invoice]);

    let plan = world.plan();
    accepted(world.notify(&foreign, &right).await);
    for body in [
        change("Someone else", ACCOUNT, ago(10), &[&invoice]),
        change(&company, "bank-b", ago(10), &["unknown"]),
        change(&company, ACCOUNT, ago(900), &[]),
        json!({"company": company, "bank_periods": [], "invoices": []}),
    ] {
        accepted(world.notify(&secret, &body).await);
    }
    for body in [
        json!({"company": company, "bank_periods": []}),
        json!({"company": company, "bank_periods": [], "invoices": [], "paid": "100.00"}),
        json!({"company": "", "bank_periods": [], "invoices": []}),
        json!({"company": company, "bank_periods": [], "invoices": vec!["x"; 101]}),
        json!({"company": company, "invoices": [], "bank_periods": [
            {"bank_account": ACCOUNT, "from": ago(1), "through": ago(2)}]}),
        json!("text"),
    ] {
        let (status, reply) = world.notify(&secret, &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {reply}");
    }
    assert_eq!(world.notify(&reader, &right).await.0, StatusCode::FORBIDDEN);
    // An open server without a credential, too.
    let (status, _) = world.fixture.call("POST", CHANGES, right.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(world.plan(), plan);

    // The scope gives no access to anything else.
    let request = Request::builder()
        .uri("/api/documents")
        .header(header::AUTHORIZATION, format!("Bearer {secret}"))
        .body(Body::empty())
        .unwrap();
    let reply = world.fixture.router.clone().oneshot(request).await.unwrap();
    assert_eq!(reply.status(), StatusCode::FORBIDDEN);

    accepted(world.notify(&secret, &right).await);
    let changed = world.plan();
    let differ = plan.iter().zip(&changed).filter(|(old, new)| old != new);
    assert_eq!(differ.count(), 2, "one month and one invoice: {changed:?}");

    world
        .fixture
        .store
        .revoke_api_credential(&id, None)
        .unwrap();
    let (status, _) = world.notify(&secret, &right).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_disabled_connection_stays_silent_and_floods_are_refused() {
    let (world, _worker, ledger) = bank_world().await;
    let (_, secret) = world.credential(&world.fixture.org, &["notify"]);
    let (_, other) = world.credential(&world.fixture.org, &["notify"]);
    assert_eq!(world.fixture.disable().await.0, StatusCode::OK);
    let before = world.books().wire.len();
    let body = change(&ledger.scope.company, ACCOUNT, ago(10), &[]);
    for _ in 0..60 {
        accepted(world.notify(&secret, &body).await);
    }
    let (status, _) = world.notify(&secret, &body).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    accepted(world.notify(&other, &body).await);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(world.books().wire.len(), before);
    let overview = world.fixture.overview().await;
    assert_eq!(overview["connection"]["status"], "disabled");
}
