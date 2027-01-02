use super::*;
use crate::attention::{overview, Kind};
use crate::pdf_text::{Extraction, TextStatus};
use serde_json::Value;

struct World {
    _directory: tempfile::TempDir,
    store: Store,
    org: String,
}

impl World {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let org = store.org("").id;
        Self {
            _directory: directory,
            store,
            org,
        }
    }

    /// An accepted invoice from a website that did not tell its total.
    fn add(&self, id: &str, text: Option<&str>, change: Value) {
        let mut doc = json!({
            "id": id, "org_id": self.org, "type": "invoice", "date": "2026-11-12",
            "vendor": "Test Shop", "invoice_id": format!("R-{id}"), "currency": "USD",
            "provider": "shop", "integration_id": "i", "status": "accepted", "pdf_file": "",
            "pdf_sha256": id, "created_at": "2026-12-11T00:00:00Z", "same_invoice": {},
        });
        for (field, value) in change.as_object().unwrap() {
            doc[field] = value.clone();
        }
        let doc = serde_json::from_value(doc).unwrap();
        self.store
            .update_documents(|state| state.documents.push(doc))
            .unwrap();
        if let Some(text) = text {
            let text = Extraction {
                status: TextStatus::Extracted,
                text: text.into(),
                pages: 1,
                ocr_pages: 0,
                ocr_text_pages: Vec::new(),
                e_invoice: None,
                unread_pages: 0,
                missing_tool: false,
                error: None,
            };
            self.store.save_text(&self.org, id, &text).unwrap();
        }
    }

    fn row(&self, id: &str) -> Row {
        let rows = list(&self.store, &self.org).unwrap().rows;
        rows.into_iter().find(|row| row.id == id).unwrap()
    }

    fn doc(&self, id: &str) -> Document {
        let find = |doc: &&Document| doc.id == id;
        self.store
            .read(|state| state.documents.iter().find(find).unwrap().clone())
    }

    fn save(&self, id: &str, total: &str, currency: &str) -> Result<usize> {
        let checked = Checked {
            id: id.into(),
            total: total.into(),
            currency: currency.into(),
            number: None,
            date: None,
        };
        save(&self.store, &self.org, vec![checked])
    }

    fn issues(&self) -> Vec<String> {
        let found = overview(&self.store, &self.org, chrono::Utc::now()).unwrap();
        let issues = found.issues.into_iter();
        let issues = issues.filter(|issue| issue.kind == Kind::MissingTotal);
        issues.filter_map(|issue| issue.document).collect()
    }
}

#[test]
fn the_total_in_the_pdf_is_shown_and_saved_only_by_a_person() {
    let world = World::new();
    world.add("a", Some("Invoice\nInvoice\u{1}total   €11.90"), json!({}));
    let row = world.row("a");
    assert_eq!(row.total.as_deref(), Some("11.9"));
    assert_eq!(row.currency.as_deref(), Some("EUR"));
    let evidence = row.evidence.unwrap();
    assert_eq!(
        (evidence.page, evidence.quote.as_str()),
        (1, "Invoice total   €11.90")
    );
    assert_eq!(world.doc("a").amount, None);
    assert_eq!(world.issues(), ["a"]);

    assert!(world.save("a", "11,90", "EUR").is_err());
    assert!(world.save("a", "", "EUR").is_err());
    assert!(world.save("a", "11.90", "euro").is_err());
    assert_eq!(world.doc("a").amount, None);
    assert_eq!(world.save("a", "11.90", "EUR").unwrap(), 1);
    let doc = world.doc("a");
    assert_eq!(doc.amount, Some(11.9));
    assert_eq!(doc.currency.as_deref(), Some("EUR"));
    let exact = doc.invoice_details.fields[&Field::Total].as_deref();
    assert_eq!(exact, Some("11.90"));
    assert!(world.issues().is_empty());
    // Another value that somebody saved meanwhile stays.
    assert_eq!(world.save("a", "20", "USD").unwrap(), 0);
    assert_eq!(world.doc("a").amount, Some(11.9));
}

#[test]
fn an_unclear_total_is_left_to_the_person() {
    let world = World::new();
    world.add("none", Some("Lieferschein"), json!({}));
    world.add("unread", None, json!({}));
    let negative = "Rechnungsbetrag: -42,00 €";
    world.add("negative", Some(negative), json!({}));
    world.add("refund", Some(negative), json!({"type": "refund"}));
    for id in ["none", "unread", "negative"] {
        let row = world.row(id);
        assert_eq!(row.total, None, "{id}");
        assert!(row.problem.is_some(), "{id}");
    }
    assert_eq!(world.row("none").currency, None);
    let refund = world.row("refund");
    assert_eq!(refund.total.as_deref(), Some("42"));
    assert_eq!(refund.problem, None);
    assert_eq!(world.save("refund", "-42", "EUR").unwrap(), 1);
    assert_eq!(world.doc("refund").amount, Some(42.0));
    assert!(world.save("negative", "-42", "EUR").is_err());
}

#[test]
fn invoices_with_a_total_are_listed_first() {
    let world = World::new();
    for index in 0..LISTED {
        world.add(&format!("none{index}"), Some("Lieferschein"), json!({}));
    }
    let old = json!({"date": "2020-01-01"});
    world.add("old", Some("Rechnungsbetrag: 42,00 €"), old);
    let list = list(&world.store, &world.org).unwrap();
    assert_eq!((list.count, list.rows.len()), (LISTED + 1, LISTED));
    assert_eq!(list.rows[0].id, "old");
}

#[test]
fn only_accepted_invoices_without_a_total_are_listed() {
    let world = World::new();
    world.add("known", None, json!({"amount": 1.0}));
    world.add("inbox", None, json!({"status": "pending"}));
    world.add("other", None, json!({"type": "other"}));
    world.add("elsewhere", None, json!({"org_id": "x"}));
    world.add(
        "deleted",
        None,
        json!({"deleted_at": "2026-12-12T00:00:00Z"}),
    );
    assert_eq!(list(&world.store, &world.org).unwrap().count, 0);
    assert!(world.issues().is_empty());
    for id in ["inbox", "elsewhere", "deleted"] {
        assert_eq!(world.save(id, "5", "EUR").unwrap(), 0, "{id}");
    }
}
