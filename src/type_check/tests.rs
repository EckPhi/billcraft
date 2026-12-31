use super::*;
use crate::runner::{App, BLOCKED};
use crate::store::Store;
use axum::http::{Request, StatusCode};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

fn read(text: &str) -> Extraction {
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

fn kinds(text: &str) -> Vec<SignKind> {
    let found = signs(&read(text), None);
    found.iter().map(|sign| sign.kind).collect()
}

const INVOICE: &str = "Acme GmbH\nRechnung\nRechnungsnummer: 12\nGesamtbetrag: 5,00 EUR\n";
const CREDIT: &str = "Acme GmbH\nGutschrift Nr. 12\nGesamtbetrag: 5,00 EUR\n";

#[test]
fn a_heading_or_a_negative_total_is_a_sign() {
    use SignKind::{Heading, NegativeTotal};
    assert_eq!(kinds(CREDIT), [Heading]);
    assert_eq!(kinds(&INVOICE.replace("5,00", "-5,00")), [NegativeTotal]);
    assert_eq!(
        kinds(&CREDIT.replace("5,00", "-5,00")),
        [Heading, NegativeTotal]
    );
    for text in [
        "Acme GmbH      GUTSCHRIFT      Kundennummer 7\nGesamtbetrag: 5,00 EUR",
        "G U T S C H R I F T\nGesamtbetrag: 5,00 EUR",
        "Credit note CN-7\nTotal: 5.00 EUR",
        // The number of the credited invoice can stand above the title.
        "Rechnung Nr. 4711\nGutschrift\nGesamtbetrag: 5,00 EUR",
        "Rechnung Nr. 4711    Kunde 7\nGutschrift Nr. 12    Datum 01.12.2026\nTotal: 5.00 EUR",
        "Rechnung Nr. 4711    Kunde 7\nGutschrift Nr. 12    Datum 01.12.26\nTotal: 5.00 EUR",
    ] {
        assert_eq!(kinds(text), [Heading], "{text}");
    }
    let sign = &signs(&read(CREDIT), None)[0];
    assert_eq!(
        (sign.page, sign.text.as_str()),
        (Some(1), "Gutschrift Nr. 12")
    );
}

#[test]
fn every_usual_minus_makes_a_negative_total() {
    for amount in [
        "-5,00 EUR",
        "5,00-",
        "5,00- EUR",
        "\u{2212}5,00 EUR",
        "-$5.00",
        "($5.00)",
        "(5.00)",
        "- EUR 5,00",
        "EUR -5,00",
        "1.234,50- EUR",
    ] {
        for label in ["Gesamtbetrag:", "Total   "] {
            let text = format!("Rechnung 12\n{label} {amount}");
            let found = signs(&read(&text), None);
            assert_eq!(found.len(), 1, "{text}");
            assert!(found[0].text.contains(amount), "{:?}", found[0]);
        }
    }
    for amount in [
        "5,00 EUR",
        "$5.00",
        "5,00 - 2 % Skonto",
        "EUR 5,00 (netto 4,00)",
    ] {
        assert_eq!(
            kinds(&format!("Rechnung 12\nTotal: {amount}")),
            [],
            "{amount}"
        );
    }
}

#[test]
fn an_invoice_that_mentions_a_credit_note_has_no_sign() {
    for text in [
        INVOICE,
        "Rechnung 12\nPos  Text  Betrag\n1  Miete  15,00\n2  Gutschrift  -10,00\nGesamtbetrag: 5,00 EUR",
        "Rechnung 12\nGutschrift zu Rechnung 11      -10,00\nGesamtbetrag: 5,00 EUR",
        "Rechnung 12\nEine Gutschrift erhalten Sie gesondert.\nGesamtbetrag: 5,00 EUR",
        "Rechnung 12\nGesamtbetrag: 5,00 EUR\u{c}Gutschrift\nGutschrift 4 vom 01.12.2026",
        "Rechnung 12\nGesamtbetrag: 0,00 EUR",
    ] {
        assert_eq!(kinds(text), [], "{text}");
    }
}

#[test]
fn the_data_and_a_known_total_are_signs_without_a_page() {
    let found = signs(&read(INVOICE), Some(-5.0));
    assert_eq!(
        (found[0].kind, found[0].page),
        (SignKind::NegativeTotal, None)
    );
    let xml = include_str!("../../tests/fixtures/einvoice/cii-credit-note.xml");
    let mut text = read("Rechnung 12");
    text.e_invoice = crate::einvoice::of_document(b"%PDF-1.7", Some(xml.as_bytes()));
    assert_eq!(signs(&text, None)[0].kind, SignKind::EInvoice);
}

struct World {
    app: Arc<App>,
    store: Arc<Store>,
    org: String,
    out: std::path::PathBuf,
    _directory: tempfile::TempDir,
}

impl World {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(directory.path()).unwrap());
        let org = store.org("").id;
        let out = directory.path().join("out");
        store.update(|state| {
            crate::export::package::add_test_destination(
                state,
                json!({
                    "id": "folder", "org_id": org, "type": "filesystem", "enabled": true,
                    "fields": {"directoryPath": out}, "created_at": "2026-12-01T00:00:00Z"
                }),
            );
        });
        let (app, jobs) = App::new(store.clone(), true);
        tokio::spawn(crate::runner::export_worker(app.clone(), jobs));
        Self {
            app,
            store,
            org,
            out,
            _directory: directory,
        }
    }

    /// A new accepted document, as its provider would save it.
    fn add(&self, id: &str, provider: &str) {
        self.add_as(id, provider, "invoice", Some(5.0));
    }

    fn add_as(&self, id: &str, provider: &str, doc_type: &str, amount: Option<f64>) {
        let doc: Document = serde_json::from_value(json!({
            "id": id, "org_id": self.org, "type": doc_type, "date": "2026-12-01",
            "vendor": "Acme", "invoice_id": id, "amount": amount, "currency": "EUR",
            "provider": provider, "status": "accepted", "pdf_file": "",
            "created_at": "2026-12-01T00:00:00Z"
        }))
        .unwrap();
        let pdf = format!("%PDF-1.7 {id}");
        assert!(self.store.store_document(doc, pdf.as_bytes()).is_ok());
    }

    fn doc(&self, id: &str) -> Document {
        let find = |state: &State| state.documents.iter().find(|doc| doc.id == id).cloned();
        self.store.read(find).unwrap()
    }

    /// Waits until the destination has the document "doc".
    async fn sent(&self, dest: &str) {
        for _ in 0..500 {
            let exports = self.doc("doc").exports;
            if exports
                .get(dest)
                .is_some_and(|sent| sent.status == "completed")
            {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("{dest}: {:?}", self.doc("doc").exports);
    }

    fn save(&self, id: &str, text: &Extraction) {
        let doc = self.doc(id);
        let saved = self.store.save_text(&doc.org_id, &doc.pdf_sha256, text);
        saved.unwrap();
        settle_now(&self.app);
    }

    async fn status(&self, id: &str, wanted: &str) {
        for _ in 0..200 {
            let doc = self.doc(id);
            if doc
                .exports
                .get("folder")
                .is_some_and(|e| e.status == wanted)
            {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("{id} is not {wanted}: {:?}", self.doc(id).exports);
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

    async fn questions(&self) -> Vec<String> {
        let (_, view) = self.ask("GET", "/api/attention", Value::Null).await;
        let issues = view["issues"].as_array().unwrap().iter();
        let questions = issues.filter(|issue| issue["kind"] == "type_question");
        let id = |issue: &Value| issue["document"].as_str().unwrap().to_owned();
        questions.map(id).collect()
    }

    fn files(&self) -> usize {
        walk(&self.out)
    }
}

fn walk(path: &std::path::Path) -> usize {
    let entries = std::fs::read_dir(path).into_iter().flatten().flatten();
    entries
        .map(|entry| {
            if entry.path().is_dir() {
                walk(&entry.path())
            } else {
                1
            }
        })
        .sum()
}

#[tokio::test]
async fn a_credit_note_waits_for_the_answer_whatever_its_way_in() {
    for provider in ["local", "scan", "email"] {
        let world = World::new();
        world.add("doc", provider);
        world.app.auto_export("doc".into());
        world.status("doc", BLOCKED).await;
        world.save("doc", &read(CREDIT));
        assert_eq!(open(&world.doc("doc")), Some(Open::Question), "{provider}");
        assert_eq!(
            world.doc("doc").doc_type,
            "invoice",
            "Only a person changes it"
        );
        assert_eq!(world.questions().await, ["doc"]);

        // Not by hand either.
        let body = json!({"ids": ["doc"]});
        let (_, report) = world.ask("POST", "/api/documents/export", body).await;
        assert_eq!(report["queued"], false);
        assert_eq!(report["blocked"][0]["reason"], Open::Question.reason());
        assert_eq!(world.files(), 0);

        let answer = json!({"type": "refund"});
        let (status, _) = world.ask("POST", "/api/documents/doc/type", answer).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(world.doc("doc").doc_type, "refund");
        assert_eq!(world.questions().await, [""; 0]);
        world.status("doc", "completed").await;
    }
}

#[tokio::test]
async fn accepting_in_the_inbox_does_not_answer_the_question() {
    let world = World::new();
    world.add("doc", "email");
    let pending = |state: &mut State| state.documents[0].status = DocStatus::Pending;
    world.store.update_documents(pending).unwrap();
    world.save("doc", &read(CREDIT));
    assert_eq!(world.questions().await, [""; 0], "The Inbox shows it");
    let accept = json!({"ids": ["doc"], "status": "accepted"});
    world.ask("POST", "/api/documents/status", accept).await;
    world.status("doc", BLOCKED).await;
    assert_eq!(world.questions().await, ["doc"]);
}

#[tokio::test]
async fn an_invoice_is_sent_once_its_text_is_read() {
    let world = World::new();
    world.add("doc", "local");
    world.app.auto_export("doc".into());
    world.status("doc", BLOCKED).await;
    assert_eq!(world.questions().await, [""; 0], "There is no question yet");
    world.save("doc", &read(INVOICE));
    assert_eq!(world.doc("doc").type_check, None);
    world.status("doc", "completed").await;
}

#[tokio::test]
async fn a_self_billed_invoice_stays_one_and_is_not_asked_about_again() {
    let world = World::new();
    world.add("doc", "local");
    world.app.auto_export("doc".into());
    world.save("doc", &read(CREDIT));
    let answer = json!({"type": "invoice"});
    world.ask("POST", "/api/documents/doc/type", answer).await;
    world.status("doc", "completed").await;
    world.save("doc", &read(&CREDIT.replace("5,00", "-5,00")));
    world
        .ask("POST", "/api/documents/check-types", json!({}))
        .await;
    let doc = world.doc("doc");
    assert_eq!(doc.doc_type, "invoice");
    assert!(matches!(doc.type_check, Some(TypeCheck::Answered { .. })));
}

#[tokio::test]
async fn a_confirmed_type_is_an_answer() {
    // The page can still show the state before the text was read.
    for text in [Some(read(CREDIT)), None] {
        let world = World::new();
        world.add("doc", "local");
        world.app.auto_export("doc".into());
        world.status("doc", BLOCKED).await;
        if let Some(text) = &text {
            world.save("doc", text);
        }
        let open = open(&world.doc("doc"));
        // The form always sends its type. That alone does not confirm it.
        let edit = json!({"type": "invoice", "invoice_ocr_reviewed": ["amount"]});
        world.ask("PATCH", "/api/documents/doc", edit).await;
        assert_eq!(super::open(&world.doc("doc")), open);
        let edit = json!({"type": "invoice", "invoice_ocr_reviewed": ["type"]});
        world.ask("PATCH", "/api/documents/doc", edit).await;
        world.sent("folder").await;
    }
}

#[tokio::test]
async fn an_edited_type_is_an_answer() {
    let world = World::new();
    world.add("doc", "local");
    world.save("doc", &read(CREDIT));
    let edit = json!({"type": "refund"});
    world.ask("PATCH", "/api/documents/doc", edit).await;
    let back = json!({"type": "invoice"});
    world.ask("PATCH", "/api/documents/doc", back).await;
    assert_eq!(
        world.doc("doc").type_check,
        Some(TypeCheck::Answered { export: false })
    );
}

#[tokio::test]
async fn an_unread_pdf_is_sent_and_checked_when_its_text_arrives() {
    let world = World::new();
    world.add("doc", "local");
    world.app.auto_export("doc".into());
    let mut failed = read("");
    failed.status = TextStatus::Unavailable;
    world.save("doc", &failed);
    let unread =
        |world: &World| matches!(world.doc("doc").type_check, Some(TypeCheck::Unread { .. }));
    assert!(unread(&world));
    world.status("doc", "completed").await;
    settle_now(&world.app);
    assert!(unread(&world));
    world.save("doc", &read(CREDIT));
    assert_eq!(open(&world.doc("doc")), Some(Open::Question));

    // Signs count even if other pages could not be read.
    world.add("partial", "scan");
    let mut partial = read(CREDIT);
    partial.status = TextStatus::Partial;
    world.save("partial", &partial);
    assert_eq!(open(&world.doc("partial")), Some(Open::Question));
}

#[tokio::test]
async fn older_documents_are_only_checked_on_request() {
    let world = World::new();
    for (id, provider) in [("old", "local"), ("fine", "local"), ("site", "plugin")] {
        world.add(id, provider);
        let clear = |state: &mut State| {
            let mut docs = state.documents.iter_mut();
            docs.find(|doc| doc.id == id).unwrap().type_check = None;
        };
        assert!(world.store.update_documents(clear).is_ok());
        let text = if id == "fine" { INVOICE } else { CREDIT };
        world.save(id, &read(text));
        assert_eq!(world.doc(id).type_check, None);
    }
    let check = "/api/documents/check-types";
    let (_, done) = world.ask("POST", check, json!({})).await;
    assert_eq!(done, json!({"checked": 3, "questions": 2, "unread": 0}));
    assert_eq!(world.questions().await, ["old", "site"]);

    // The answer does not send a document that was never waiting.
    let answer = json!({"type": "refund"});
    world.ask("POST", "/api/documents/old/type", answer).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(world.doc("old").exports.is_empty());
}

#[tokio::test]
async fn an_answer_starts_no_export_that_nobody_asked_for() {
    let world = World::new();
    world.add("doc", "local");
    world.save("doc", &read(CREDIT));
    let answer = json!({"type": "invoice"});
    world.ask("POST", "/api/documents/doc/type", answer).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(world.doc("doc").exports.is_empty());
}

#[tokio::test]
async fn a_changed_type_keeps_the_exports_that_wait_for_something_else() {
    let world = World::new();
    let group = |requirement| {
        world.store.update_documents(|state| {
            state.tag_groups.clear();
            let made = crate::tags::create_group(state, &world.org, "Project", requirement);
            made.unwrap();
        })
    };
    group(crate::model::Requirement::Error).unwrap();
    world.add("doc", "plugin");
    world.app.auto_export("doc".into());
    world.status("doc", BLOCKED).await;
    let edit = json!({"type": "refund"});
    world.ask("PATCH", "/api/documents/doc", edit).await;
    world.status("doc", BLOCKED).await;
    group(crate::model::Requirement::Optional).unwrap();
    crate::web::requeue_unblocked(&world.app);
    world.status("doc", "completed").await;
}

#[tokio::test]
async fn the_answer_decides_which_destination_gets_the_document() {
    let world = World::new();
    let types = |state: &mut State| {
        let credit = world.out.with_file_name("credit");
        crate::export::package::add_test_destination(
            state,
            json!({
                "id": "credit", "org_id": world.org, "type": "filesystem", "enabled": true,
                "document_types": ["refund"], "fields": {"directoryPath": credit},
                "created_at": "2026-12-01T00:00:00Z"
            }),
        );
        state.destinations[0].document_types = vec!["invoice".into()];
    };
    world.store.update(types);
    world.add("doc", "local");
    world.app.auto_export("doc".into());
    world.status("doc", BLOCKED).await;
    world.save("doc", &read(CREDIT));
    let answer = json!({"type": "refund"});
    world.ask("POST", "/api/documents/doc/type", answer).await;
    world.sent("credit").await;
    assert!(!world.doc("doc").exports.contains_key("folder"));

    // A corrected answer reaches the other destination, too.
    let edit = json!({"type": "invoice"});
    world.ask("PATCH", "/api/documents/doc", edit).await;
    world.sent("folder").await;
}

#[tokio::test]
async fn an_unread_pdf_remembers_that_an_export_waits() {
    let world = World::new();
    world
        .store
        .update(|state| state.destinations[0].document_types = vec!["refund".into()]);
    world.add("doc", "local");
    world.app.auto_export("doc".into());
    let waits = |world: &World| export(&mut world.doc("doc")).is_some_and(|export| *export);
    for _ in 0..200 {
        if waits(&world) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let mut failed = read("");
    failed.status = TextStatus::Unavailable;
    world.save("doc", &failed);
    world.save("doc", &read(CREDIT));
    assert_eq!(open(&world.doc("doc")), Some(Open::Question));
    let answer = json!({"type": "refund"});
    world.ask("POST", "/api/documents/doc/type", answer).await;
    world.sent("folder").await;
}

#[tokio::test]
async fn an_export_after_the_check_is_remembered_too() {
    for answered in [true, false] {
        let world = World::new();
        world
            .store
            .update(|state| state.destinations[0].document_types = vec!["refund".into()]);
        world.add("doc", "local");
        let mut text = read(CREDIT);
        if !answered {
            text = read("");
            text.status = TextStatus::Unavailable;
        }
        world.save("doc", &text);
        if answered {
            let answer = json!({"type": "invoice"});
            world.ask("POST", "/api/documents/doc/type", answer).await;
        }
        world.app.auto_export("doc".into());
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(world.doc("doc").exports.is_empty());
        world.save("doc", &read(CREDIT));
        let answer = json!({"type": "refund"});
        world.ask("PATCH", "/api/documents/doc", answer).await;
        world.sent("folder").await;
    }
}

#[tokio::test]
async fn a_corrected_answer_still_sends_the_document() {
    // The question and a missing tag, each with a destination that only takes invoices.
    for provider in ["local", "plugin"] {
        let world = World::new();
        let only = |state: &mut State| {
            state.destinations[0].document_types = vec!["invoice".into()];
            if provider == "plugin" {
                let error = crate::model::Requirement::Error;
                crate::tags::create_group(state, &world.org, "Project", error).unwrap();
            }
        };
        world.store.update(only);
        world.add("doc", provider);
        world.app.auto_export("doc".into());
        world.status("doc", BLOCKED).await;
        world.save("doc", &read(CREDIT));
        for wrong in ["refund", "other"] {
            let answer = json!({"type": wrong});
            world.ask("POST", "/api/documents/doc/type", answer).await;
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            assert_eq!(world.files(), 0);
        }
        let edit = json!({"type": "invoice"});
        world.ask("PATCH", "/api/documents/doc", edit).await;
        let clear = |state: &mut State| state.tag_groups.clear();
        world.store.update_documents(clear).unwrap();
        crate::web::requeue_unblocked(&world.app);
        world.status("doc", "completed").await;
    }
}

#[tokio::test]
async fn a_collected_document_asks_only_if_it_contradicts_the_plugin() {
    // The type from the plugin, the total, a heading, and the type and total after the answer
    // "Invoice". Without an answer, there is no question.
    for (set, total, text, saved, asks) in [
        ("auto", 5.0, INVOICE, "invoice", false),
        ("auto", 5.0, CREDIT, "invoice", true),
        ("auto", -5.0, INVOICE, "refund", false),
        ("auto", -5.0, CREDIT, "refund", false),
        ("invoice", 5.0, INVOICE, "invoice", false),
        ("invoice", 5.0, CREDIT, "invoice", true),
        ("invoice", -5.0, INVOICE, "invoice", true),
        ("invoice", -5.0, CREDIT, "invoice", true),
        ("refund", 5.0, INVOICE, "refund", false),
        ("refund", 5.0, CREDIT, "refund", false),
        ("refund", -5.0, INVOICE, "refund", false),
        ("refund", -5.0, CREDIT, "refund", false),
    ] {
        let case = format!("{set} {total} {text}");
        let world = World::new();
        let (doc_type, amount) = crate::plugin::type_and_total(set, Some(total));
        world.add_as("doc", "portal", &doc_type, amount);
        assert_eq!(world.doc("doc").doc_type, saved, "{case}");
        world.app.auto_export("doc".into());
        world.save("doc", &read(text));
        if asks {
            assert_eq!(open(&world.doc("doc")), Some(Open::Question), "{case}");
            assert_eq!(world.files(), 0);
            let answer = json!({"type": "invoice"});
            world.ask("POST", "/api/documents/doc/type", answer).await;
        }
        world.sent("folder").await;
        assert_eq!(world.doc("doc").amount, Some(5.0), "{case}");
    }
}

#[tokio::test]
async fn the_answer_decides_about_the_sign_of_a_collected_total() {
    let printed = INVOICE.replace("5,00", "-5,00");
    for (text, answer, total) in [
        // Only the website shows a minus, for example because it lists payments.
        (Some(INVOICE), "invoice", 5.0),
        (None, "invoice", 5.0),
        (Some(INVOICE), "refund", 5.0),
        // An invoice over a negative amount is not turned into a payment.
        (Some(printed.as_str()), "invoice", -5.0),
        (Some(printed.as_str()), "refund", 5.0),
    ] {
        let world = World::new();
        let (doc_type, amount) = crate::plugin::type_and_total("invoice", Some(-5.0));
        world.add_as("doc", "portal", &doc_type, amount);
        let mut read = read(text.unwrap_or_default());
        if text.is_none() {
            read.status = TextStatus::Unavailable;
        }
        world.save("doc", &read);
        assert_eq!(open(&world.doc("doc")), Some(Open::Question));
        assert_eq!(world.doc("doc").amount, Some(-5.0));
        let body = json!({"type": answer});
        world.ask("POST", "/api/documents/doc/type", body).await;
        assert_eq!(world.doc("doc").amount, Some(total), "{text:?} {answer}");
    }
}
