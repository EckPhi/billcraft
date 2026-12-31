//! A credit note has its own status. Only a booking from the supplier counts as a refund.
use super::*;

impl World {
    /// A credit note of 100 EUR from three weeks ago, posted in the ERP.
    pub(super) async fn credit(&self, id: &str, open: &str, assigned: &str) -> String {
        let record = self.posted(id, open, assigned).await;
        self.edit(id, |doc| doc.doc_type = "refund".into());
        self.in_erp(id, |row| row.content.kind = InvoiceKind::CreditNote);
        record
    }
}

impl Ledger {
    pub(super) fn refund(
        &self,
        id: &str,
        booking: &BankTransaction,
        to: &str,
        amount: &str,
    ) -> Allocation {
        let mut refund = self.allocation(id, booking, to, amount);
        refund.kind = InvoiceKind::CreditNote;
        refund
    }
}

#[tokio::test]
async fn a_refund_counts_once_the_bank_has_booked_it() {
    let (world, _worker, ledger) = bank_world().await;
    let credit = world.credit("credit", "100.00", "0.00").await;
    let view = world.paid_after_refresh("credit", "open").await;
    assert_eq!(view["kind"], "credit_note");
    assert_eq!(view["remaining"]["amount"], "100.00");
    assert_eq!(view["covered_through"], json!(ago(0)));

    // The ERP counts a refund that no booking confirms.
    world.settle_in_erp("credit", "0.00", "0.00");
    world.recheck("credit").await;
    world.doubt("credit", "unconfirmed").await;

    let first = ledger.booking("t1", 10, "60.00");
    let second = ledger.booking("t2", 5, "40.00");
    let part = ledger.refund("a1", &first, &credit, "60.00");
    world.books().bookings = vec![first, second.clone()];
    world.books().allocations = vec![part];
    world.settle_in_erp("credit", "40.00", "0.00");
    let view = world.paid_after_refresh("credit", "partly_refunded").await;
    assert_eq!(view["paid"]["amount"], "60.00");
    assert_eq!(view["remaining"]["amount"], "40.00");
    assert_eq!(view["payments"][0]["booking_date"], json!(ago(10)));

    let mut rest = ledger.refund("a2", &second, &credit, "40.00");
    world.books().allocations.push(rest.clone());
    world.settle_in_erp("credit", "0.00", "0.00");
    let view = world.paid_after_refresh("credit", "refunded").await;
    assert_eq!(view["payments"].as_array().unwrap().len(), 2);
    let rows = world.entries(ago(5)).await;
    let row = rows.iter().find(|row| row["transaction"] == "t2").unwrap();
    assert_eq!(row["matching"], "matched");
    assert_eq!(row["invoices"][0]["kind"], "credit_note");
    assert_eq!(row["invoices"][0]["document"], "credit");

    // A person undoes the second match.
    rest.status = BankStatus::Retracted;
    rest.version.revision = "2".into();
    rest.provenance = provenance();
    world.books().allocations[1] = rest;
    world.settle_in_erp("credit", "40.00", "0.00");
    let view = world.paid_after_refresh("credit", "partly_refunded").await;
    let mut standings = view["payments"].as_array().unwrap().iter();
    assert!(standings.any(|row| row["standing"] == "retracted"));
}

#[tokio::test]
async fn assigned_and_foreign_credit_notes_are_told_apart() {
    let (world, _worker, ledger) = bank_world().await;
    let ids = ["assigned", "some", "both", "foreign", "vague", "more"];
    let mut records = Vec::new();
    for (id, open, assigned) in [
        (ids[0], "0.00", "100.00"),
        (ids[1], "70.00", "30.00"),
        (ids[2], "0.00", "30.00"),
        (ids[3], "0.00", "0.00"),
        (ids[4], "0.00", "0.00"),
        (ids[5], "0.00", "0.00"),
    ] {
        records.push(world.credit(id, open, assigned).await);
    }
    let rest = ledger.booking("t1", 9, "70.00");
    let mut dollars = ledger.booking("t2", 8, "110.00");
    dollars.amount.currency = "USD".into();
    let mut foreign = ledger.refund("a2", &dollars, &records[3], "110.00");
    foreign.bank_amount.currency = "USD".into();
    foreign.invoice_amount = Some(money("100.00", "EUR"));
    let mut other = dollars.clone();
    other.version.record.id = "t3".into();
    let mut vague = ledger.refund("a3", &other, &records[4], "110.00");
    vague.bank_amount.currency = "USD".into();
    let more = ledger.booking("t4", 7, "120.00");
    {
        let mut books = world.books();
        books.allocations = vec![
            ledger.refund("a1", &rest, &records[2], "70.00"),
            foreign,
            vague,
            ledger.refund("a4", &more, &records[5], "120.00"),
        ];
        books.bookings = vec![rest, dollars, other, more];
    }
    world.refresh().await;
    for id in ids {
        world.recheck(id).await;
    }
    world.paid("assigned", "assigned").await;
    let some = world.paid("some", "open").await;
    assert_eq!(some["credited"]["amount"], "30.00");
    assert_eq!(some["remaining"]["amount"], "70.00");
    let both = world.paid("both", "refunded").await;
    assert_eq!(both["paid"]["amount"], "70.00");
    assert_eq!(both["credited"]["amount"], "30.00");
    world.paid("foreign", "refunded").await;
    world.doubt("vague", "currency").await;
    world.doubt("more", "mismatch").await;
}

#[tokio::test]
async fn one_booking_for_an_invoice_minus_a_credit_note_is_no_refund() {
    let (world, _worker, ledger) = bank_world().await;
    let invoice = world.posted("invoice", "0.00", "30.00").await;
    world.credit("credit", "0.00", "30.00").await;
    world.in_erp("credit", |row| {
        row.content.total = Some(money("30.00", "EUR"));
    });
    let booking = ledger.booking("t1", 9, "-70.00");
    world.books().allocations = vec![ledger.allocation("a1", &booking, &invoice, "-70.00")];
    world.books().bookings = vec![booking];
    world.paid_after_refresh("invoice", "paid").await;
    let credit = world.paid_after_refresh("credit", "assigned").await;
    assert_eq!(credit["payments"], json!([]));
}

#[tokio::test]
async fn an_older_connector_never_makes_a_credit_note_open() {
    let (world, _worker, ledger) = bank_world().await;
    let record = world.credit("credit", "0.00", "0.00").await;
    // It leaves out the open amount and refunds of credit notes.
    world.in_erp("credit", |row| row.settlement = None);
    world.refresh().await;
    world.recheck("credit").await;
    let view = world.doubt("credit", "credit_note").await;
    // "Nothing refunded" would be a claim.
    assert_eq!(view["paid"], Value::Null);

    // A record cannot be both, so such a payment proves nothing.
    let booking = ledger.booking("t1", 9, "100.00");
    world.books().allocations = vec![ledger.allocation("a1", &booking, &record, "100.00")];
    world.books().bookings = vec![booking.clone()];
    world.refresh().await;
    world.doubt("credit", "mismatch").await;

    // A booking is enough, even if the ERP cannot explain the rest.
    let mut refund = ledger.refund("a1", &booking, &record, "100.00");
    refund.provenance = provenance();
    world.books().allocations = vec![refund];
    world.paid_after_refresh("credit", "refunded").await;
}
