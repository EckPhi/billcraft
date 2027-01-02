use super::*;
use crate::pdf_text::{Extraction, TextStatus};
use crate::runner::App;
use crate::store::Store;
use axum::http::{Request, StatusCode};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

fn text(text: &str) -> Extraction {
    Extraction {
        status: TextStatus::Extracted,
        text: text.into(),
        pages: 1,
        ocr_pages: 0,
        ocr_text_pages: Vec::new(),
        e_invoice: None,
        unread_pages: 0,
        missing_tool: false,
        error: None,
    }
}

const INVOICE: &str = "Acme GmbH\nRechnung\nRechnungsnummer: RE-2026-17\n\
    Rechnungsdatum: 01.12.2026\nGesamtbetrag: 119,00 EUR\n";

struct World {
    app: Arc<App>,
    store: Arc<Store>,
    org: String,
    _directory: tempfile::TempDir,
}

impl World {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(directory.path()).unwrap());
        let org = store.org("").id;
        store.update(|state| {
            for id in ["acme", "other"] {
                state.vendors.push(crate::model::Vendor {
                    id: id.into(),
                    ..crate::model::Vendor::new(&org, id)
                });
            }
            crate::export::package::add_test_destination(
                state,
                json!({
                    "id": "folder", "name": "Archive", "org_id": org, "type": "filesystem", "enabled": true,
                    "fields": {"directoryPath": directory.path().join("out")}, "created_at": "2026-12-01T00:00:00Z"
                }),
            );
        });
        let (app, jobs) = App::new(store.clone(), true);
        tokio::spawn(crate::runner::export_worker(app.clone(), jobs));
        Self {
            app,
            store,
            org,
            _directory: directory,
        }
    }

    /// An accepted invoice from a website, with these other values.
    fn add(&self, id: &str, change: Value) {
        let mut doc = json!({
            "id": id, "org_id": self.org, "type": "invoice", "date": "2026-12-01", "vendor": "acme",
            "vendor_id": "acme", "invoice_id": "RE-2026-17", "amount": 119.0, "currency": "EUR",
            "provider": id, "integration_id": id, "status": "accepted", "pdf_file": "",
            "type_check": {"state": "answered"}, "created_at": "2026-12-01T00:00:00Z"
        });
        let fields = doc.as_object_mut().unwrap();
        fields.extend(change.as_object().unwrap().clone());
        let doc = serde_json::from_value(doc).unwrap();
        let pdf = format!("%PDF-1.7 {id}");
        assert!(self.store.store_document(doc, pdf.as_bytes()).is_ok());
    }

    /// A file without any known value, whose text is read later.
    fn upload(&self, id: &str) {
        let none = Value::Null;
        self.add(
            id,
            json!({"provider": "local", "integration_id": none, "invoice_id": "", "amount": none,
            "currency": none, "date": "2026-12-20", "type_check": none}),
        );
    }

    fn read(&self, id: &str, content: &str) {
        let doc = self.doc(id);
        let saved = self
            .store
            .save_text(&doc.org_id, &doc.pdf_sha256, &text(content));
        saved.unwrap();
        self.settle();
    }

    fn settle(&self) {
        settle_now(&self.app);
        crate::type_check::settle_now(&self.app);
        crate::mail_check::settle_now(&self.app);
        settle_now(&self.app);
    }

    fn doc(&self, id: &str) -> Document {
        let find = |state: &State| state.documents.iter().find(|doc| doc.id == id).cloned();
        self.store.read(find).unwrap()
    }

    fn edit(&self, id: &str, change: impl FnOnce(&mut Document)) {
        let find = |state: &mut State| {
            change(state.documents.iter_mut().find(|doc| doc.id == id).unwrap());
        };
        self.store.update_documents(find).unwrap();
        self.settle();
    }

    fn with(&self, id: &str) -> Vec<String> {
        others(&self.doc(id)).unwrap_or_default().to_vec()
    }

    async fn exported(&self, id: &str) {
        for _ in 0..500 {
            let exports = self.doc(id).exports;
            if exports
                .get("folder")
                .is_some_and(|sent| sent.status == "completed")
            {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("{id}: {:?}", self.doc(id));
    }

    async fn ask(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("x-org", &self.org)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let router = crate::web::router(self.app.clone());
        let response = router.oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await;
        let body = serde_json::from_slice(&bytes.unwrap()).unwrap_or(Value::Null);
        (status, body)
    }

    async fn answer(&self, id: &str, other: &str, answer: &str) -> StatusCode {
        let uri = format!("/api/documents/{id}/same-invoice");
        let body = json!({"other": other, "answer": answer});
        self.ask("POST", &uri, body).await.0
    }
}

#[tokio::test]
async fn only_documents_that_can_be_the_same_are_compared() {
    let none = Value::Null;
    let cases = [
        (json!({}), true),
        (json!({"invoice_id": "re 2026/17"}), true),
        // A corrected invoice.
        (json!({"amount": 95.0}), true),
        (json!({"date": "2026-12-05"}), true),
        (json!({"amount": none, "date": "2026-12-05"}), true),
        (json!({"type": "receipt"}), true),
        // The sender of an email and the name of the website can be two vendors.
        (json!({"vendor_id": "other"}), true),
        (json!({"vendor_id": none}), true),
        (json!({"invoice_id": "RE-2026-18"}), false),
        (json!({"amount": 95.0, "date": "2025-12-01"}), false),
        (json!({"vendor_id": "other", "amount": 95.0}), false),
        (json!({"vendor_id": "other", "currency": "USD"}), false),
        (json!({"vendor_id": "other", "date": "2026-12-05"}), false),
        (json!({"vendor_id": "other", "amount": none}), false),
        (json!({"type": "refund"}), false),
        (json!({"type": "outgoing_invoice"}), false),
        (json!({"type": "other"}), false),
        (json!({"org_id": "elsewhere"}), false),
        (json!({"invoice_id": "-"}), false),
    ];
    let world = World::new();
    world.add("a", json!({}));
    for (index, (change, same)) in cases.into_iter().enumerate() {
        let id = format!("case{index}");
        world.add(&id, change.clone());
        assert_eq!(world.with(&id) == ["a"], same, "{change}");
        let status = if same {
            DocStatus::Pending
        } else {
            DocStatus::Accepted
        };
        assert_eq!(world.doc(&id).status, status, "{change}");
        assert_eq!(world.doc("a").status, DocStatus::Accepted);
        let purge = |state: &mut State| state.documents.retain(|doc| doc.id == "a");
        world.store.update_documents(purge).unwrap();
        assert!(!open(&world.doc("a")));
    }
}

#[tokio::test]
async fn the_later_document_waits_until_a_person_answers() {
    let world = World::new();
    world.add("portal", json!({}));
    world.app.auto_export("portal".into());
    world.exported("portal").await;
    world.add("mail", json!({"provider": "email"}));
    world.app.auto_export("mail".into());
    world.settle();
    let doc = world.doc("mail");
    assert_eq!((doc.status, doc.exports.len()), (DocStatus::Pending, 0));
    // The question names what differs and where the invoice already is, on both sides.
    for (id, other) in [("mail", "portal"), ("portal", "mail")] {
        let uri = format!("/api/documents/{id}/same-invoice");
        let (_, found) = world.ask("GET", &uri, Value::Null).await;
        assert_eq!(found["document"]["id"], id);
        assert_eq!(found["others"][0]["id"], other);
        let portal = if id == "portal" {
            &found["document"]
        } else {
            &found["others"][0]
        };
        assert_eq!(portal["sent"], json!(["Archive"]));
        assert_eq!(portal["number"], "RE-2026-17");
    }
    // Accept keeps it in the Inbox.
    let accept = json!({"ids": ["mail"], "status": "accepted", "incomplete": true});
    let (_, answer) = world.ask("POST", "/api/documents/status", accept).await;
    assert_eq!(answer["asked"], json!(["mail"]));
    assert_eq!(world.doc("mail").status, DocStatus::Pending);

    assert_eq!(
        world.answer("mail", "portal", "different").await,
        StatusCode::OK
    );
    world.exported("mail").await;
    assert_eq!(
        world.answer("mail", "portal", "different").await,
        StatusCode::CONFLICT
    );
    // The answer is remembered.
    world.edit("mail", |doc| doc.date = "2026-12-02".into());
    world.edit("portal", |doc| doc.date = "2026-12-02".into());
    assert!(!open(&world.doc("mail")) && !open(&world.doc("portal")));
}

#[tokio::test]
async fn the_other_document_goes_to_the_trash() {
    let world = World::new();
    world.add("a", json!({}));
    world.add("b", json!({}));
    // From the side of the first document.
    assert_eq!(world.answer("a", "b", "keep_other").await, StatusCode::OK);
    assert!(world.doc("a").deleted_at.is_some());
    world.exported("b").await;
    // A restored document is asked about again. The other one left BillCraft in the meantime.
    let restore = json!({"ids": ["a"]});
    world.ask("POST", "/api/documents/restore", restore).await;
    world.settle();
    assert_eq!(
        (world.with("a"), world.with("b")),
        (vec!["b".to_owned()], vec![])
    );
    assert_eq!(world.answer("a", "b", "keep_other").await, StatusCode::OK);
    assert!(world.doc("a").deleted_at.is_some() && world.doc("b").deleted_at.is_none());
}

#[tokio::test]
async fn a_number_that_is_known_later_is_compared() {
    let world = World::new();
    world.add("portal", json!({}));
    world.upload("upload");
    world.app.auto_export("upload".into());
    assert!(unread(&world.doc("upload")));
    world.read("upload", INVOICE);
    let doc = world.doc("upload");
    assert_eq!(world.with("upload"), ["portal"]);
    assert_eq!(doc.status, DocStatus::Pending);
    let read = doc.same_invoice.unwrap().read.unwrap();
    assert_eq!(
        (read.date.as_str(), read.total),
        ("2026-12-01", Some(119.0))
    );
    // A correction ends the question, and sends the document on.
    world.edit("upload", |doc| doc.invoice_id = "RE-2026-71".into());
    assert!(!open(&world.doc("upload")));
    world.exported("upload").await;
    world.edit("portal", |doc| doc.invoice_id = "RE-2026-71".into());
    // The upload was exported already, so now the first one waits.
    assert_eq!(world.with("portal"), ["upload"]);
}

#[tokio::test]
async fn a_customer_number_on_every_invoice_is_no_sign() {
    let world = World::new();
    world.upload("november");
    world.read("november", &INVOICE.replace("01.12.", "01.11."));
    world.upload("december");
    world.read("december", INVOICE);
    assert!(world.doc("december").same_invoice.unwrap().read.is_some());
    assert!(!open(&world.doc("december")));
    world.upload("copy");
    world.read("copy", &format!("{INVOICE}Kopie\n"));
    assert_eq!(world.with("copy"), ["december"]);
}

#[tokio::test]
async fn auto_accept_waits_for_the_answer() {
    let world = World::new();
    world.add("portal", json!({}));
    let email = json!({"from_name": "", "from_address": "billing@example.com", "to": "",
        "subject": "", "message_id": ""});
    world.add("mail", json!({"status": "pending", "email": email}));
    world.read("mail", INVOICE);
    let accept = json!({"acceptance": "auto_accepted", "usual_payment": "transfer",
        "sender_addresses": ["billing@example.com"]});
    let (status, _) = world.ask("PATCH", "/api/vendors/acme", accept).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(world.doc("mail").status, DocStatus::Pending);
    world.answer("mail", "portal", "different").await;
    world.settle();
    let mail = world.doc("mail");
    assert_eq!(mail.status, DocStatus::Accepted, "{mail:?}");
    world.exported("mail").await;
}

#[tokio::test]
async fn a_document_that_a_person_did_not_accept_stays_in_the_inbox() {
    let world = World::new();
    world.add("portal", json!({}));
    world.add("mail", json!({"status": "pending"}));
    world.answer("mail", "portal", "keep_this").await;
    assert_eq!(world.doc("mail").status, DocStatus::Pending);
    assert!(world.doc("portal").deleted_at.is_some());
}

#[tokio::test]
async fn older_documents_are_only_compared_with_new_ones() {
    let world = World::new();
    for id in ["old1", "old2"] {
        world.upload(id);
        world.read(id, &format!("{INVOICE}{id}\n"));
    }
    // As an earlier version left them.
    let reset = |state: &mut State| {
        for doc in &mut state.documents {
            (doc.same_invoice, doc.status) = (None, DocStatus::Accepted);
        }
    };
    world.store.update_documents(reset).unwrap();
    world
        .store
        .same_invoice
        .older_done
        .store(false, Ordering::Relaxed);
    world.settle();
    for id in ["old1", "old2"] {
        let doc = world.doc(id);
        assert!(doc.same_invoice.as_ref().unwrap().read.is_some());
        assert!(!open(&doc) && doc.status == DocStatus::Accepted);
    }
    world.add("new", json!({}));
    assert_eq!(world.with("new"), ["old1", "old2"]);
    assert!(!open(&world.doc("old2")));
}

#[tokio::test]
async fn a_document_that_left_billcraft_stays_accepted_and_is_listed() {
    let world = World::new();
    world.add("a", json!({}));
    world.add("b", json!({"invoice_id": "2"}));
    for id in ["a", "b"] {
        world.app.auto_export(id.into());
        world.exported(id).await;
    }
    world.edit("b", |doc| doc.invoice_id = "RE-2026-17".into());
    assert_eq!(world.doc("b").status, DocStatus::Accepted);
    let (_, found) = world.ask("GET", "/api/attention", Value::Null).await;
    let issues = found["issues"].as_array().unwrap();
    let mut issues = issues
        .iter()
        .filter(|issue| issue["kind"] == "same_invoice");
    assert_eq!(issues.next().unwrap()["document"], "b");
    // Not by hand either.
    let export = json!({"ids": ["b"], "for_zip": true});
    let (_, report) = world
        .ask("POST", "/api/documents/export-validation", export)
        .await;
    assert_eq!(report["blocked"][0]["reason"], REASON);
}

#[tokio::test]
async fn an_id_of_the_website_does_not_hide_the_printed_number() {
    let world = World::new();
    world.add("mail", json!({"provider": "email"}));
    let id = json!({"invoice_id": "4711:0815:RE-2026-17"});
    world.add("portal", id);
    assert!(!open(&world.doc("portal")) && unread(&world.doc("portal")));
    world.read("portal", INVOICE);
    assert_eq!(world.with("portal"), ["mail"]);
    let mail = world.doc("mail");
    assert_eq!(shown_number(&world.doc("portal"), &[&mail]), "RE-2026-17");
    // The website tells its own documents apart.
    world.add(
        "statement",
        json!({"invoice_id": "4711:0815:S", "provider": "portal", "integration_id": "portal"}),
    );
    world.read("statement", &format!("{INVOICE}Einzelnachweis\n"));
    assert_eq!(world.with("statement"), ["mail"]);
    // Another month with the same customer number.
    world.add(
        "next",
        json!({"invoice_id": "4711:0815:18", "date": "2027-01-01"}),
    );
    world.read("next", &INVOICE.replace("01.12.2026", "01.01.2027"));
    assert!(!open(&world.doc("next")));
}

#[tokio::test]
async fn a_new_vendor_only_stops_auto_accept() {
    let world = World::new();
    world.add("portal", json!({}));
    world.add("mail", json!({"vendor_id": "other"}));
    assert!(open(&world.doc("mail")));
    world.edit("mail", |doc| {
        doc.vendor_id = Some("acme".into());
        crate::mail_check::stop_auto_accept(doc);
    });
    assert!(open(&world.doc("mail")));
    world.answer("mail", "portal", "different").await;
    assert_eq!(world.doc("mail").status, DocStatus::Accepted);
}

#[tokio::test]
async fn accepting_an_attachment_that_was_no_invoice_can_ask() {
    let world = World::new();
    world.add("portal", json!({}));
    let email = json!({"from_name": "", "to": "", "message_id": "", "date": "", "from_address": "a@example.com", "subject": "", "check": {"verdict": "not_invoice", "by_person": true}});
    world.add(
        "mail",
        json!({"provider": "email", "status": "pending", "email": email}),
    );
    assert!(!open(&world.doc("mail")));
    let accept = json!({"ids": ["mail"], "status": "accepted", "incomplete": true});
    let (_, answer) = world.ask("POST", "/api/documents/status", accept).await;
    assert_eq!(answer["asked"], json!(["mail"]));
    assert_eq!(world.with("mail"), ["portal"]);
    world.answer("mail", "portal", "different").await;
    assert_eq!(world.doc("mail").status, DocStatus::Accepted);
}

#[tokio::test]
async fn text_that_was_read_in_the_trash_is_compared_after_the_restore() {
    let world = World::new();
    world.add("portal", json!({}));
    world.upload("upload");
    world.edit("upload", |doc| doc.deleted_at = Some(chrono::Utc::now()));
    world.read("upload", INVOICE);
    assert!(unread(&world.doc("upload")));
    let restore = json!({"ids": ["upload"]});
    world.ask("POST", "/api/documents/restore", restore).await;
    let wake = world.store.rules_wanted.notified();
    let wake = tokio::time::timeout(std::time::Duration::from_secs(1), wake);
    assert!(wake.await.is_ok(), "The worker runs");
    world.settle();
    assert_eq!(world.with("upload"), ["portal"]);
}

#[tokio::test]
async fn an_older_upload_that_is_read_late_is_compared_with_new_documents() {
    let world = World::new();
    world.upload("old");
    let reset = |state: &mut State| state.documents[0].same_invoice = None;
    world.store.update_documents(reset).unwrap();
    world.add("new", json!({}));
    assert!(!open(&world.doc("new")));
    world.read("old", INVOICE);
    assert_eq!(world.with("new"), ["old"]);
}

#[tokio::test]
async fn a_collected_credit_note_waits_for_the_number_in_its_pdf() {
    let world = World::new();
    world.add("mail", json!({"provider": "email", "type": "refund"}));
    for (id, content) in [
        ("same", INVOICE),
        ("other", "Acme GmbH\nGutschrift Nr. 18\n"),
    ] {
        world.add(
            id,
            json!({"invoice_id": format!("payment:{id}"), "type": "refund", "type_check": null}),
        );
        world.app.auto_export(id.into());
        for _ in 0..500 {
            if !world.doc(id).exports.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(
            world.doc(id).exports["folder"].error.as_deref(),
            Some(READING)
        );
        world.read(id, content);
    }
    assert_eq!(world.with("same"), ["mail"]);
    assert_eq!(world.doc("same").status, DocStatus::Pending);
    world.exported("other").await;
}

/// A file in the Inbox as versions before 2.11 saved it.
fn from_old_version(world: &World, id: &str, number: &str) {
    world.upload(id);
    world.edit(id, |doc| {
        (doc.invoice_id, doc.status) = (number.into(), DocStatus::Pending);
        (doc.same_invoice, doc.type_check) = (None, None);
        doc.metadata.clear();
    });
}

#[tokio::test]
async fn a_file_name_that_an_older_version_saved_as_the_number_is_replaced() {
    let world = World::new();
    from_old_version(&world, "mail", "Rechnung_RE-2026-17_AN-80_1067");
    world.read("mail", INVOICE);
    let doc = world.doc("mail");
    assert_eq!(doc.invoice_id, "");
    assert_eq!(doc.file_name(), "Rechnung_RE-2026-17_AN-80_1067.pdf");
    assert!(!open(&doc));
    // A copy from the website with other bytes is recognized.
    world.add("portal", json!({"invoice_id": "630:380"}));
    world.read("portal", INVOICE);
    assert_eq!(world.with("portal"), ["mail"]);
}

#[tokio::test]
async fn a_number_that_can_be_from_a_person_stays() {
    let world = World::new();
    let printed = format!("{INVOICE}Kennung: AB RE-2026-17\n");
    for (id, number, content) in [
        ("same", "RE 2026/17", INVOICE),
        ("other", "Scan_0815", INVOICE),
        ("printed", "AB-RE-2026-17", printed.as_str()),
    ] {
        from_old_version(&world, id, number);
        world.read(id, content);
        assert_eq!(world.doc(id).invoice_id, number);
    }
    let name = "Rechnung_RE-2026-17_1067";
    for (id, change) in [
        (
            "amount",
            (|doc| doc.amount = Some(119.0)) as fn(&mut Document),
        ),
        ("accepted", |doc| doc.status = DocStatus::Accepted),
        ("scan", |doc| doc.provider = "scan".into()),
        ("reviewed", |doc| {
            let reviewed = json!(["invoice_id"]);
            doc.metadata.insert("invoice_ocr_reviewed".into(), reviewed);
        }),
    ] {
        from_old_version(&world, id, name);
        world.edit(id, change);
        world.read(id, INVOICE);
        assert_eq!(world.doc(id).invoice_id, name, "{id}");
    }
}

#[test]
fn a_file_name_can_look_like_the_heading() {
    let text = "Rechnung 12345\nKennung AB-12345\n";
    assert!(is_file_name("Rechnung_12345", "12345", text));
    assert!(!is_file_name("AB-12345", "12345", text));
    assert!(!is_file_name("12345", "12345", text));
}

#[tokio::test]
async fn files_from_an_older_version_with_the_same_name_are_not_compared() {
    let world = World::new();
    for id in ["november", "december"] {
        from_old_version(&world, id, "Rechnung");
    }
    let reset = |state: &mut State| {
        for doc in &mut state.documents {
            (doc.same_invoice, doc.status) = (None, DocStatus::Pending);
        }
        state.documents[1].status = DocStatus::Accepted;
    };
    world.store.update_documents(reset).unwrap();
    for (id, number, date) in [
        ("november", "RE-2026-11", "01.11.2026"),
        ("december", "RE-2026-12", "01.12.2026"),
    ] {
        let content = INVOICE.replace("RE-2026-17", number);
        world.read(id, &content.replace("01.12.2026", date));
        assert_eq!(world.doc(id).invoice_id, "Rechnung");
    }
    assert!(world.doc("november").same_invoice.unwrap().read.is_some());
    assert!(!open(&world.doc("november")) && !open(&world.doc("december")));
    assert_eq!(world.doc("december").status, DocStatus::Accepted);
}
