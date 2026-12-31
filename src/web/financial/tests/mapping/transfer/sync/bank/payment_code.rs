//! What the ERP says about a payment decides about the code to pay it.
use super::*;

impl World {
    pub(super) fn confirm_account(&self, id: &str) {
        let review = json!({"revision": 1, "fields": {
            "payee": "Acme", "iban": "AT611904300234573201", "amount": "100.00", "reference": "1",
        }});
        self.edit(id, |doc| {
            doc.payment_review = Some(serde_json::from_value(review).unwrap());
        });
    }

    pub(super) async fn code(&self, id: &str) -> Value {
        let path = format!("/api/documents/{id}/payment-code");
        let (code, reply) = self.fixture.call("GET", &path, Value::Null).await;
        assert_eq!(code, StatusCode::OK, "{reply}");
        reply
    }

    /// Waits for the reason, because the worker first has to store what the ERP answered.
    pub(super) async fn no_code(&self, id: &str, reason: &str) {
        let mut last = Value::Null;
        for _ in 0..500 {
            last = self.code(id).await;
            if last["problems"].to_string().contains(reason) {
                assert_eq!(last["image"], Value::Null);
                return;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        panic!("{id} never was without a code because of \"{reason}\": {last}");
    }

    async fn asks_for(&self, id: &str, amount: &str) -> Value {
        let mut last = Value::Null;
        for _ in 0..500 {
            last = self.code(id).await;
            if last["transfer"]["amount"] == amount {
                return last;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        panic!("{id} never asked for {amount}: {last}");
    }
}

#[tokio::test]
async fn the_code_asks_only_for_what_is_open() {
    let (world, _worker, ledger) = bank_world().await;
    let invoice = world.posted("part", "100.00", "0.00").await;
    world.confirm_account("part");
    world.paid_after_refresh("part", "unpaid").await;
    let code = world.code("part").await;
    assert_eq!(code["status"], "unpaid");
    assert_eq!(code["transfer"]["amount"], "100.00");
    assert!(!code["notes"].to_string().contains("open"));

    let first = ledger.booking("t1", 10, "-60.00");
    world.books().allocations = vec![ledger.allocation("a1", &first, &invoice, "-60.00")];
    world.books().bookings = vec![first];
    world.settle_in_erp("part", "40.00", "0.00");
    world.paid_after_refresh("part", "partial").await;
    // The payment can be known before the open amount of the ERP is read again.
    let code = world.asks_for("part", "40.00").await;
    assert_eq!(code["status"], "partial");
    assert_eq!(code["transfer"]["amount"], "40.00");
    assert!(code["notes"]
        .to_string()
        .contains("has only 40.00 EUR open"));

    // The rest is paid according to the ERP, but no booking confirms it.
    world.settle_in_erp("part", "0.00", "0.00");
    world.recheck("part").await;
    world.no_code("part", "nothing open").await;
    // Without its open amount, nobody knows how much is left.
    world.in_erp("part", |row| row.settlement = None);
    world.recheck("part").await;
    world.paid("part", "partial").await;
    world.no_code("part", "open amount").await;

    let second = ledger.booking("t2", 5, "-40.00");
    let allocation = ledger.allocation("a2", &second, &invoice, "-40.00");
    world.books().allocations.push(allocation);
    world.books().bookings.push(second);
    world.paid_after_refresh("part", "paid").await;
    world.no_code("part", "paid").await;
    // A payment that disappears without an explanation could still be there.
    world.books().allocations.pop();
    world.refresh().await;
    world.doubt("part", "no_longer_reported").await;
    world.no_code("part", "Check").await;
}

#[tokio::test]
async fn a_saved_part_that_may_be_paid_already_is_noted() {
    let (world, _worker, _) = bank_world().await;
    world.posted("deposit", "50.00", "50.00").await;
    world.confirm_account("deposit");
    world.recheck("deposit").await;
    let warned = |code: Value| {
        code["notes"]
            .to_string()
            .contains("saved amount was already")
    };
    assert!(!warned(world.asks_for("deposit", "50.00").await));
    world.edit("deposit", |doc| {
        let review = doc.payment_review.as_mut().unwrap();
        review.fields.insert("amount".into(), Some("50".into()));
    });
    assert!(warned(world.asks_for("deposit", "50.00").await));
}

#[tokio::test]
async fn a_corrected_total_in_the_erp_limits_the_code() {
    let (world, _worker, _) = bank_world().await;
    world.posted("fixed", "90.00", "0.00").await;
    world.in_erp("fixed", |row| {
        row.content.total = Some(money("90.00", "EUR"))
    });
    world.confirm_account("fixed");
    world.recheck("fixed").await;
    let code = world.asks_for("fixed", "90.00").await;
    assert!(code["notes"]
        .to_string()
        .contains("instead of the saved 100.00"));
}

#[tokio::test]
async fn the_open_amount_counts_without_bank_data() {
    let (world, _worker, _) = bank_world().await;
    world.posted("reduced", "70.00", "30.00").await;
    world.confirm_account("reduced");
    world.recheck("reduced").await;
    world.select(ACCOUNT, Value::Null).await;
    let code = world.asks_for("reduced", "70.00").await;
    assert_eq!(
        (&code["status"], &code["doubt"]),
        (&json!("unknown"), &Value::Null)
    );
    assert_eq!(code["transfer"]["amount"], "70.00");
    world.in_erp("reduced", |row| {
        row.settlement.as_mut().unwrap().open = money("70.00", "USD");
        row.settlement.as_mut().unwrap().credited = money("30.00", "USD");
        row.content.total = Some(money("100.00", "USD"));
    });
    world.recheck("reduced").await;
    world.no_code("reduced", "USD").await;
    world.in_erp("reduced", |row| row.state = InvoiceState::Cancelled);
    world.recheck("reduced").await;
    world.no_code("reduced", "cancelled").await;
}

#[tokio::test]
async fn an_unknown_status_is_named_and_a_credit_note_gets_no_code() {
    let (world, _worker, _) = bank_world().await;
    world.invoice("local", &[]);
    world.confirm_account("local");
    let code = world.code("local").await;
    assert_eq!(
        (&code["status"], &code["doubt"]),
        (&json!("unknown"), &json!("not_linked"))
    );
    assert!(code["image"].is_string());

    world.credit("credit", "100.00", "0.00").await;
    world.confirm_account("credit");
    world.recheck("credit").await;
    world.edit("credit", |doc| doc.doc_type = "invoice".into());
    world.no_code("credit", "credit note").await;
}
