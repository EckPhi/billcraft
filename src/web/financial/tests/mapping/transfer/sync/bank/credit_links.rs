//! A document can name the credited invoice, and the ERP can assign a credit note. Both are shown,
//! and neither changes anything else.
use super::*;
use crate::financial::contract::Assignment;
use crate::invoice_details::Field;

impl World {
    async fn credit_links(&self, id: &str) -> Value {
        let path = format!("/api/credit-links/{id}");
        let (code, view) = self.fixture.call("GET", &path, Value::Null).await;
        assert_eq!(code, StatusCode::OK, "{view}");
        view
    }

    /// Waits, because the worker reads the ERP record first.
    async fn links_until(&self, id: &str, done: impl Fn(&Value) -> bool) -> Value {
        let mut last = Value::Null;
        for _ in 0..500 {
            last = self.credit_links(id).await;
            if done(&last) {
                return last;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        panic!("the links of {id} never got there: {last}");
    }

    /// A credit note that only BillCraft has.
    fn names(&self, id: &str, number: &str) {
        if !self.has(id) {
            self.invoice(id, &[]);
        }
        self.edit(id, |doc| {
            doc.doc_type = "refund".into();
            let fields = &mut doc.invoice_details.fields;
            fields.insert(Field::CreditedInvoice, Some(number.into()));
        });
    }

    fn has(&self, id: &str) -> bool {
        let find = |state: &crate::model::State| state.documents.iter().any(|doc| doc.id == id);
        self.fixture.store.read(find)
    }

    fn assign(&self, id: &str, to: &[(&str, &str, &str)], scope: &Scope) {
        let rows = to.iter().map(|(record, number, amount)| Assignment {
            record: RecordId {
                scope: scope.clone(),
                account: None,
                kind: RecordKind::Invoice,
                id: (*record).into(),
            },
            number: Some((*number).into()),
            amount: money(amount, "EUR"),
            url: None,
        });
        let rows = rows.collect();
        self.in_erp(id, |row| row.assignments = Some(rows));
    }
}

/// The document, number, whether it is named, and the assigned amount.
type Row<'a> = (Option<&'a str>, Option<&'a str>, bool, Option<&'a str>);

fn rows(view: &Value) -> Vec<Row<'_>> {
    let items = view["items"].as_array().into_iter().flatten();
    items
        .map(|item| {
            (
                item["document"].as_str(),
                item["number"].as_str(),
                item["named"].as_bool().unwrap(),
                item["assigned"]["amount"].as_str(),
            )
        })
        .collect()
}

#[tokio::test]
async fn a_named_invoice_is_linked_only_if_exactly_one_has_the_number() {
    // Without any ERP.
    let world = World::new().await;
    world.invoice("invoice", &[]);
    world.names("credit", " inv-INVOICE ");
    let view = world.credit_links("credit").await;
    assert_eq!(
        (&view["kind"], &view["named"], &view["matches"]),
        (&json!("credit_note"), &json!("inv-INVOICE"), &json!(1))
    );
    let named = (Some("invoice"), Some("INV-invoice"), true, None);
    assert_eq!(rows(&view), [named]);
    let view = world.credit_links("invoice").await;
    assert_eq!(view["kind"], "invoice");
    let credit = (Some("credit"), Some("INV-credit"), true, None);
    assert_eq!(rows(&view), [credit]);

    // The same number from another vendor, as another type, ignored or deleted does not count.
    let other = "other";
    world.invoice(other, &[]);
    let number = |doc: &mut Document| doc.invoice_id = "INV-invoice".into();
    let changes: [fn(&mut Document); 4] = [
        |doc| doc.vendor_id = Some("another".into()),
        |doc| doc.doc_type = "receipt".into(),
        |doc| doc.status = crate::model::DocStatus::Ignored,
        |doc| doc.deleted_at = Some(Utc::now()),
    ];
    let original = world
        .fixture
        .store
        .read(|state| state.documents.iter().find(|doc| doc.id == other).cloned())
        .unwrap();
    for change in changes {
        world.edit(other, |doc| {
            *doc = original.clone();
            number(doc);
            change(doc);
        });
        assert_eq!(rows(&world.credit_links("credit").await), [named]);
        assert_eq!(rows(&world.credit_links(other).await), []);
    }

    // Two invoices of the vendor have it, so nobody knows which one is meant.
    world.edit(other, |doc| {
        *doc = original.clone();
        number(doc);
    });
    let view = world.credit_links("credit").await;
    assert_eq!((&view["matches"], rows(&view)), (&json!(2), vec![]));
    assert_eq!(rows(&world.credit_links("invoice").await), []);

    // A corrected number, and one that no invoice has.
    world.names("credit", "INV-other");
    world.edit(other, |doc| doc.invoice_id = "INV-other".into());
    let view = world.credit_links("credit").await;
    assert_eq!(rows(&view), [(Some(other), Some("INV-other"), true, None)]);
    assert_eq!(rows(&world.credit_links("invoice").await), []);
    world.names("credit", "missing");
    let view = world.credit_links("credit").await;
    assert_eq!(
        (&view["named"], &view["matches"]),
        (&json!("missing"), &json!(0))
    );
    assert_eq!(rows(&view), []);

    let (code, _) = world
        .fixture
        .call_as("other-org", "GET", "/api/credit-links/credit", Value::Null)
        .await;
    assert_eq!(code, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn assignments_of_the_erp_are_shown_on_both_documents() {
    let (world, _worker, ledger) = bank_world().await;
    let scope = &ledger.scope;
    let first = world.posted("first", "60.00", "40.00").await;
    let second = world.posted("second", "0.00", "100.00").await;
    let credit = world.credit("credit", "0.00", "100.00").await;
    let more = world.credit("more", "40.00", "60.00").await;
    // An adapter without assignments.
    world.names("credit", "INV-first");
    for id in ["first", "second", "credit", "more"] {
        world.recheck(id).await;
    }
    world.paid("credit", "assigned").await;
    let named = (Some("first"), Some("INV-first"), true, None);
    assert_eq!(rows(&world.credit_links("credit").await), [named]);
    let paid = world.payment("second").await;

    // One credit note for several invoices, one of which only the ERP has.
    world.assign(
        "credit",
        &[
            (&first, "R1", "40.00"),
            (&second, "R2", "40.00"),
            ("erp-only", "R3", "20.00"),
        ],
        scope,
    );
    world.recheck("credit").await;
    let view = world
        .links_until("credit", |view| rows(view).len() == 3)
        .await;
    assert_eq!(
        rows(&view),
        [
            (Some("first"), Some("INV-first"), true, Some("40.00")),
            (Some("second"), Some("INV-second"), false, Some("40.00")),
            (None, Some("R3"), false, Some("20.00")),
        ]
    );
    // Several credit notes for one invoice.
    let to = [(&*credit, "C1", "40.00"), (&*more, "C2", "60.00")];
    world.assign("second", &to, scope);
    world.recheck("second").await;
    let view = world
        .links_until("second", |view| rows(view).len() == 2)
        .await;
    assert_eq!(
        rows(&view),
        [
            (Some("credit"), Some("INV-credit"), false, Some("40.00")),
            (Some("more"), Some("INV-more"), false, Some("60.00")),
        ]
    );
    assert_eq!(world.payment("second").await, paid);

    // The document names another invoice than the ERP has assigned.
    world.assign("credit", &[(&second, "R2", "100.00")], scope);
    world.recheck("credit").await;
    let view = world
        .links_until("credit", |view| rows(view).len() == 2)
        .await;
    assert_eq!(
        rows(&view),
        [
            named,
            (Some("second"), Some("INV-second"), false, Some("100.00")),
        ]
    );
    // A deleted invoice is still assigned in the ERP.
    world.edit("second", |doc| doc.deleted_at = Some(Utc::now()));
    let rest = (None, Some("R2"), false, Some("100.00"));
    assert_eq!(rows(&world.credit_links("credit").await), [named, rest]);

    // The named invoice exists only in the ERP.
    world.names("credit", "r2");
    let view = world.credit_links("credit").await;
    assert_eq!(view["matches"], 0);
    assert_eq!(rows(&view), [(None, Some("R2"), true, Some("100.00"))]);

    // Somebody undoes the assignment.
    world.assign("credit", &[], scope);
    world.recheck("credit").await;
    world
        .links_until("credit", |view| rows(view).is_empty())
        .await;
}

#[tokio::test]
async fn a_named_and_assigned_invoice_is_one_link_even_if_its_erp_record_is_unknown() {
    let (world, _worker, ledger) = bank_world().await;
    let scope = &ledger.scope;
    // Entered in the ERP by hand, and never sent from BillCraft.
    world.invoice("unsent", &[]);
    world.posted("sent", "0.00", "100.00").await;
    world.credit("credit", "0.00", "100.00").await;
    world.names("credit", "INV-unsent");
    world.assign("credit", &[("by-hand", "inv-unsent", "100.00")], scope);
    world.recheck("credit").await;
    let view = world
        .links_until("credit", |view| view["items"][0]["assigned"].is_object())
        .await;
    let both = (Some("unsent"), Some("INV-unsent"), true, Some("100.00"));
    assert_eq!(rows(&view), [both]);

    // This invoice has another record in the ERP, so the assigned one is not it.
    world.names("credit", "INV-sent");
    world.assign("credit", &[("by-hand", "INV-sent", "100.00")], scope);
    world.recheck("credit").await;
    let view = world
        .links_until("credit", |view| view["items"][1]["number"] == "INV-sent")
        .await;
    assert_eq!(
        rows(&view),
        [
            (Some("sent"), Some("INV-sent"), true, None),
            (None, Some("INV-sent"), false, Some("100.00")),
        ]
    );
}

#[tokio::test]
async fn an_ignored_invoice_can_still_be_the_named_and_assigned_one() {
    let (world, _worker, ledger) = bank_world().await;
    let invoice = world.posted("invoice", "0.00", "100.00").await;
    world.credit("credit", "0.00", "100.00").await;
    world.names("credit", "INV-invoice");
    world.assign("credit", &[(&invoice, "R1", "100.00")], &ledger.scope);
    world.edit("invoice", |doc| {
        doc.status = crate::model::DocStatus::Ignored
    });
    world.recheck("credit").await;
    let view = world
        .links_until("credit", |view| !rows(view).is_empty())
        .await;
    let both = (Some("invoice"), Some("INV-invoice"), true, Some("100.00"));
    assert_eq!(rows(&view), [both]);
}

#[tokio::test]
async fn assignments_of_the_other_kind_are_left_out_after_a_type_change() {
    let (world, _worker, ledger) = bank_world().await;
    world.credit("credit", "0.00", "100.00").await;
    world.assign("credit", &[("record", "R1", "100.00")], &ledger.scope);
    world.recheck("credit").await;
    world
        .links_until("credit", |view| !rows(view).is_empty())
        .await;
    world.edit("credit", |doc| doc.doc_type = "invoice".into());
    let view = world.credit_links("credit").await;
    assert_eq!((&view["kind"], rows(&view)), (&json!("invoice"), vec![]));
}
