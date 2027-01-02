//! All reminders here are made up.
use super::*;
use crate::attention::{self, Action, Issue, Kind};
use crate::model::{Integration, Vendor};
use crate::pdf_text::{Extraction, TextStatus};
use crate::runner::App;
use mail_parser::MessageParser;
use serde_json::{json, Value};
use std::sync::Arc;

const ARRIVED: &str = "2026-12-01";

const LETTER: &str = "\
Muster Energie GmbH                                   Wien, 01.12.2026
2. Mahnung Nr. 90017
Kundennummer: 5550123

Rechnungsnr.     Rechnungsdatum    Fällig am      Offen
RE-2026-0815     01.10.2026        15.10.2026     120,00
RE-2026-0901     01.11.2026        15.11.2026      80,00
Mahnspesen                                          5,00 EUR
Gesamtbetrag                                      205,00 EUR

Bitte überweisen Sie den offenen Betrag bis spätestens 15.12.2026.
Zahlungen bis 29.11.2026 sind berücksichtigt.
";

fn numbers_of(text: &str) -> Vec<String> {
    read("", text, ARRIVED).numbers
}

#[test]
fn a_letter_with_a_table_is_read() {
    let found = read("", LETTER, ARRIVED);
    assert_eq!(found.numbers, ["RE-2026-0815", "RE-2026-0901"]);
    assert_eq!(found.level, Some(Level::Second));
    assert_eq!(found.fee.as_deref(), Some("5.00"));
    assert_eq!(found.currency.as_deref(), Some("EUR"));
    assert_eq!(found.deadline, "2026-12-15".parse().ok());
    assert!(!found.mentioned.iter().any(|number| number == "90017"));
}

#[test]
fn an_english_letter_is_read() {
    let text =
        "Example Hosting Ltd\nFinal reminder\nInvoice number: INV-2077\nAmount due  $ 49.00\n\
                Late payment fee: USD 7.50\nPlease pay by January 5, 2027.\n";
    let found = read("", text, ARRIVED);
    assert_eq!(found.numbers, ["INV-2077"]);
    assert_eq!(found.level, Some(Level::Last));
    assert_eq!(
        (found.fee.as_deref(), found.currency.as_deref()),
        (Some("7.50"), Some("USD"))
    );
    assert_eq!(found.deadline, "2027-01-05".parse().ok());
}

#[test]
fn numbers_are_found_in_sentences() {
    for (text, expected) in [
        (
            "unsere Rechnung Nr. 4711 vom 01.10.2026 ist offen",
            &["4711"][..],
        ),
        (
            "die Rechnungen 4711, 4712 und 4713 sind offen",
            &["4711", "4712", "4713"],
        ),
        ("Your invoice #INV-77 is overdue.", &["INV-77"]),
        ("Rechnung\n4711 über 119,00 EUR", &["4711"]),
        ("Rechnung vom 01.10.2026 über 119,00 EUR", &[]),
        ("invoice 30 days late, Rechnung 119,00 EUR", &[]),
        ("Mahnung Nr. 4711", &[]),
        ("Rechnung 2026", &[]),
        ("Rechnung 120 EUR offen", &[]),
        ("Ihre Rg.-Nr. 4711 ist offen", &["4711"]),
        (
            "Kundennummer   Rechnungsnummer\n5550123        4711",
            &["4711"],
        ),
    ] {
        assert_eq!(numbers_of(text), expected, "{text}");
    }
}

#[test]
fn what_is_not_clear_stays_empty() {
    let level = |text: &str| read("", text, ARRIVED).level;
    assert_eq!(level("1. Mahnung"), Some(Level::First));
    assert_eq!(level("Mahnstufe: 3"), Some(Level::Third));
    assert_eq!(level("3. und letzte Mahnung"), Some(Level::Last));
    assert_eq!(level("Zahlungserinnerung"), None);
    assert_eq!(level("1. Mahnung\n2. Mahnung"), None);
    assert_eq!(
        level("Auf unsere erste Mahnung haben Sie nicht reagiert."),
        None
    );

    assert_eq!(
        level("2. Mahnung\nLetzte Mahnung vom 15.11.2026"),
        Some(Level::Second)
    );
    assert_eq!(
        level("Zahlungserinnerung\nerste Mahnung vom 01.11.2026"),
        None
    );
    assert_eq!(level("2. Mahnung vom 01.12.2026"), Some(Level::Second));

    let fee = |text: &str| read("", text, ARRIVED).fee;
    for (text, expected) in [
        (
            "Betrag       Mahngebühr   Summe\n120,00 EUR   5,00 EUR     125,00 EUR",
            Some("5.00"),
        ),
        (
            "Invoice    Amount     Late fee\nINV-2077   USD 49.00  USD 7.50",
            Some("7.50"),
        ),
        (
            "zzgl. 5,00 EUR Mahnspesen = 125,00 EUR gesamt",
            Some("5.00"),
        ),
        ("inkl. 5,00 EUR Mahngebühr bis 15.12.2026", Some("5.00")),
        ("Mahngebühr bis 15.12.2026", None),
        ("Mahngebühr 15.12.2026", None),
        ("Mahngebühr in Höhe von\n5,00 EUR", Some("5.00")),
        ("Mahngebühr\n5,00 EUR", Some("5.00")),
        ("Mahngebühr\nGesamtbetrag 125,00 EUR", None),
    ] {
        assert_eq!(fee(text).as_deref(), expected, "{text}");
    }
    assert_eq!(fee("Mahngebühr 10,00 EUR").as_deref(), Some("10.00"));
    assert_eq!(fee("Mahnspesen: € 12"), Some("12.00".into()));
    assert_eq!(fee("Mahnspesen  0,00 EUR"), None);
    assert_eq!(fee("Mahngebühr 5,00 EUR\nMahngebühr 10,00 EUR"), None);
    assert_eq!(
        fee("Bei weiterem Verzug werden wir\nMahngebühren von 10,00 EUR verrechnen."),
        None
    );
    assert_eq!(fee("Otherwise we add a late fee of 10.00 EUR."), None);

    let deadline = |text: &str| read("", text, ARRIVED).deadline;
    for text in [
        "Die Rechnung war bis 15.10.2026 zu bezahlen.",
        "Bitte zahlen Sie innerhalb von 7 Tagen.",
        "Zahlungen bis 02.12.2026 sind berücksichtigt.",
        "Bitte zahlen Sie bis 10.12.2026 oder bis 20.12.2026.",
        "Please pay by 05/01/2027.",
        "Zahlung für den Leistungszeitraum 01.01.2026 bis 31.12.2026",
        "Your plan is active until 31 December 2026.",
    ] {
        assert_eq!(deadline(text), None, "{text}");
    }
    assert_eq!(
        deadline(
            "Zahlen Sie bis Freitag, den 11.12.2026. Zahlungen bis 02.12.2026 sind berücksichtigt."
        ),
        "2026-12-11".parse().ok()
    );
}

/// `Some(true)` if it is a reminder, `Some(false)` if a person has to say it.
fn mail(headers: &str, text: &str) -> Option<bool> {
    let raw = format!("From: a@example.com\r\n{headers}\r\n\r\n{text}");
    let message = MessageParser::default().parse(raw.as_bytes()).unwrap();
    recognize(&message, ARRIVED).map(|found| !found.unsure)
}

#[test]
fn an_email_without_a_pdf_can_be_a_reminder() {
    for (headers, text) in [
        (
            "Subject: Zahlungserinnerung",
            "Die Rechnung 4711 ist noch offen.",
        ),
        ("Subject: WG: 2. Mahnung zu Rechnung 4711", "Hallo"),
        ("Subject: Payment reminder", "Please pay EUR 20.00."),
        ("Subject: Invoice INV-77 is overdue", "Hello"),
        ("Subject: Overdue: Invoice INV-77", "Hello"),
        ("Subject: Past due: invoice INV-77", "Hello"),
        ("Subject: Ihre Rechnung 4711 ist überfällig", "Hallo"),
    ] {
        assert_eq!(mail(headers, text), Some(true), "{headers}");
    }
    let list = "List-Unsubscribe: <https://example.com/u>\r\nSubject:";
    for (headers, text) in [
        (
            "Subject: Ihre Rechnung 4711".into(),
            "Wir haben noch keine Zahlung erhalten.",
        ),
        (
            "Subject: Your account".into(),
            "Invoice INV-77 has not been paid.",
        ),
        (
            "Subject: Zahlungserinnerung".into(),
            "Bitte melden Sie sich.",
        ),
        ("Subject: Offene Rechnung 4711".into(), "Hallo"),
        ("Subject: Rechnung 4711 noch offen".into(), "Hallo"),
        ("Subject: Rechnung 4711 noch nicht bezahlt".into(), "Hallo"),
        (
            "Subject: Ihre Rechnung".into(),
            "Die Rechnung 4711 ist noch offen.",
        ),
        (
            "Subject: Ihre Rechnung".into(),
            "Wir möchten Sie an die Rechnung Nr. 4711 erinnern.",
        ),
        (
            "Subject: Ihr Konto".into(),
            "Zu Rechnung 4711 haben wir bisher keinen Zahlungseingang.",
        ),
        ("Subject: Your account is past due".into(), "Invoice INV-77"),
        (
            "Subject: Your account".into(),
            "We noticed that invoice INV-77 is still outstanding.",
        ),
        (
            format!("{list} Zahlungserinnerung"),
            "Rechnung 4711 ist offen.",
        ),
        (
            "Subject: Kundenservice".into(),
            "Zahlungserinnerung\nRechnung 4711 ist offen.",
        ),
    ] {
        assert_eq!(mail(&headers, text), Some(false), "{headers}");
    }
    for (headers, text) in [
        ("Subject: AW: Zahlungserinnerung".into(), "Rechnung 4711 ist bezahlt."),
        ("Subject: Reminder: our webinar".into(), "It starts at 10."),
        (
            "Subject: Ihre Rechnung 4711".into(),
            "Gesamtbetrag 20,00 EUR. Wenn die Rechnung noch nicht bezahlt ist, verrechnen wir Spesen.",
        ),
        (
            "Subject: Your invoice INV-77".into(),
            "Total EUR 20.00. If an invoice is overdue, we charge a late fee.",
        ),
        (
            "Subject: Invoice INV-77".into(),
            "Total EUR 20.00. Invoices that are past due are charged 5 % interest.",
        ),
        (
            "Subject: Ihre Rechnung 4711".into(),
            "Bei Zahlungsverzug ist die Rechnung überfällig.",
        ),
        (format!("{list} Fünf Tipps: Mahnung schreiben"), "Lesen Sie mehr."),
        ("Subject: Hallo".into(), "Wir haben noch keine Zahlung erhalten."),
    ] {
        assert_eq!(mail(&headers, text), None, "{headers}: {text}");
    }
}

struct World {
    app: Arc<App>,
    integration: Integration,
    _directory: tempfile::TempDir,
}

impl World {
    /// The vendor "Muster Energie" sends from example.com.
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(crate::store::Store::open(directory.path()).unwrap());
        let (app, _) = App::new(store.clone(), true);
        let org = store.org("").id;
        store.update(|state| {
            state.vendors.push(Vendor {
                id: "v".into(),
                domains: vec!["example.com".into()],
                ..Vendor::new(&org, "Muster Energie")
            });
        });
        let integration = serde_json::from_value(json!({
            "id": "mail", "org_id": org, "kind": "email", "name": "Mail",
            "created_at": "2026-12-01T00:00:00Z"
        }))
        .unwrap();
        Self {
            app,
            integration,
            _directory: directory,
        }
    }

    fn invoice(&self, id: &str, number: &str, change: Value) {
        let mut doc = json!({
            "id": id, "org_id": self.integration.org_id, "type": "invoice", "date": "2026-10-01",
            "vendor": "Muster Energie", "vendor_id": "v", "invoice_id": number, "amount": 120.0,
            "currency": "EUR", "provider": "shop", "status": "accepted", "pdf_file": "",
            "created_at": "2026-10-01T00:00:00Z",
        });
        for (field, value) in change.as_object().unwrap() {
            doc[field] = value.clone();
        }
        let doc = serde_json::from_value(doc).unwrap();
        let store = &self.app.store;
        store
            .update_documents(|state| state.documents.push(doc))
            .unwrap();
    }

    /// An email with these PDFs, whose text is read right away.
    fn receive(&self, id: &str, subject: &str, text: &str, files: &[(&str, &str)]) {
        let parts: String = files
            .iter()
            .map(|(name, _)| {
                format!(
                    "--B\r\nContent-Type: application/pdf\r\n\
                     Content-Disposition: attachment; filename=\"{name}\"\r\n\r\n%PDF-1.7 {name}\r\n"
                )
            })
            .collect();
        let raw = format!(
            "From: billing@example.com\r\nSubject: {subject}\r\nMessage-ID: <{id}@example.com>\r\n\
             Date: Tue, 01 Dec 2026 10:00:00 +0000\r\nMIME-Version: 1.0\r\n\
             Content-Type: multipart/mixed; boundary=B\r\n\r\n\
             --B\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{text}\r\n{parts}--B--\r\n"
        );
        crate::email::save_message(&self.app, &self.integration, raw.as_bytes(), "run");
        for (name, text) in files {
            self.read(name, text);
        }
    }

    fn read(&self, name: &str, text: &str) {
        let doc = self.doc(name);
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
        let store = &self.app.store;
        store
            .save_text(&doc.org_id, &doc.pdf_sha256, &text)
            .unwrap();
        crate::mail_check::settle_now(&self.app);
    }

    fn doc(&self, name: &str) -> Document {
        self.app.store.read(|state| {
            let mut docs = state.documents.iter();
            docs.find(|doc| doc.file_name() == name).unwrap().clone()
        })
    }

    fn views(&self) -> Vec<View> {
        let store = &self.app.store;
        store.read(|state| list(state, &self.integration.org_id))
    }

    fn issues(&self) -> Vec<Issue> {
        let now = "2026-12-02T10:00:00Z".parse().unwrap();
        let store = &self.app.store;
        let found = attention::overview(store, &self.integration.org_id, now).unwrap();
        let reminders = |issue: &Issue| issue.kind == Kind::PaymentReminder;
        found.issues.into_iter().filter(reminders).collect()
    }

    async fn ask(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        use tower::ServiceExt;
        let request = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let router = crate::web::router(self.app.clone());
        let response = router.oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await;
        (
            status,
            serde_json::from_slice(&bytes.unwrap()).unwrap_or_default(),
        )
    }
}

fn ids(view: &View) -> Vec<&str> {
    view.invoices
        .iter()
        .map(|named| named.id.as_str())
        .collect()
}

#[tokio::test]
async fn a_pdf_is_linked_to_its_invoices_and_never_accepted() {
    let world = World::new();
    world.invoice("a", "RE-2026-0815", json!({}));
    world.receive("1", "Mahnung", "Siehe Anhang.", &[("m.pdf", LETTER)]);
    let views = world.views();
    assert_eq!(views.len(), 1, "the email and its PDF are one reminder");
    assert_eq!(views[0].certainty, Certainty::Certain);
    assert_eq!(ids(&views[0]), ["a"]);
    assert_eq!(views[0].missing, ["RE-2026-0901"]);
    let issues = world.issues();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].document.as_deref(), Some("a"));
    assert_eq!(
        issues[0].detail,
        "On 2026-12-01 the vendor sent a payment reminder. The invoice RE-2026-0901 is not in \
         BillCraft. It is the second reminder. A fee of 5.00 EUR was added"
    );
    // The invoice arrives after its reminder.
    world.invoice("b", "RE 2026 0901", json!({"status": "pending"}));
    assert_eq!(ids(&world.views()[0]), ["a", "b"]);

    let id = world.doc("m.pdf").id;
    let accept = json!({"ids": [id], "status": "accepted"});
    let (status, _) = world.ask("POST", "/api/documents/status", accept).await;
    assert_eq!(status, 422);
    assert_eq!(world.doc("m.pdf").status, DocStatus::Pending);
    let (_, found) = world
        .ask("GET", "/api/documents/a/payment-reminders", Value::Null)
        .await;
    assert_eq!(found["about"][0]["id"], json!(id));
    let invoice = world.app.store.read(|state| state.documents[0].clone());
    assert_eq!(invoice.amount, Some(120.0), "a fee does not change it");

    // It was an invoice after all.
    let path = format!("/api/documents/{id}/is-invoice");
    assert_eq!(world.ask("POST", &path, json!({})).await.0, 200);
    let views = world.views();
    assert!(views.iter().all(|view| view.document.is_none()));
}

#[test]
fn an_email_with_a_copy_of_the_invoice_is_a_reminder() {
    let world = World::new();
    world.invoice("a", "RE-4711", json!({}));
    let copy = "Rechnung\nRechnungsnummer: RE-4711\nGesamtbetrag 5,00 EUR\n";
    let text = "Rechnung RE-4711 ist offen.";
    world.receive("1", "Zahlungserinnerung", text, &[("copy.pdf", copy)]);
    let views = world.views();
    assert_eq!(views.len(), 1);
    assert_eq!(
        (views[0].document.as_ref(), ids(&views[0])),
        (None, vec!["a"])
    );
    // The same file again is a duplicate, but the second reminder still counts.
    world.receive("2", "2. Mahnung", text, &[("copy.pdf", copy)]);
    assert_eq!(world.views().len(), 2);
    world.receive("2", "2. Mahnung", text, &[("copy.pdf", copy)]);
    assert_eq!(world.views().len(), 2, "an email that is read again");
    assert!(world.app.store.read(|state| state.missed_mails.is_empty()));
}

#[tokio::test]
async fn only_one_invoice_of_the_sender_is_linked() {
    let world = World::new();
    world.invoice(
        "other",
        "4711",
        json!({"vendor_id": "x", "vendor": "Other"}),
    );
    world.receive("1", "Zahlungserinnerung", "Rechnung 4711 ist offen.", &[]);
    let view = world.views().remove(0);
    assert_eq!((ids(&view), &*view.unclear), (vec![], &["4711".into()][..]));
    assert_eq!(
        world.issues()[0].detail,
        "On 2026-12-01 a payment reminder arrived, but it is not clear which invoice it is about"
    );
    world.invoice("a", "4711", json!({}));
    assert_eq!(ids(&world.views()[0]), ["a"]);
    // A number can come back in another year.
    world.invoice("b", "4711", json!({"date": "2025-10-01"}));
    let view = world.views().remove(0);
    assert_eq!((ids(&view), &*view.unclear), (vec![], &["4711".into()][..]));

    let path = format!("/api/payment-reminders/{}", view.id);
    let (_, found) = world
        .ask("GET", &format!("{path}/choices?search=muster"), Value::Null)
        .await;
    let found: Vec<_> = found
        .as_array()
        .unwrap()
        .iter()
        .map(|doc| &doc["id"])
        .collect();
    assert_eq!(found, [&json!("a"), &json!("b")], "the newest is first");
    let choose = json!({"invoices": ["b"]});
    assert_eq!(world.ask("POST", &path, choose).await.0, 200);
    let chosen = world.views().remove(0);
    assert_eq!((ids(&chosen), chosen.chosen), (vec!["b"], true));
    let unknown = json!({"invoices": ["nothing"]});
    assert_eq!(world.ask("POST", &path, unknown).await.0, 404);
    assert_eq!(ids(&world.views()[0]), ["b"]);
}

#[test]
fn a_number_without_a_label_counts_for_an_invoice_of_the_sender() {
    let world = World::new();
    let text = "Offen: AB12345 20,00 EUR, Kunde 77123";
    world.receive("1", "Zahlungserinnerung", text, &[]);
    let view = world.views().remove(0);
    assert!(view.invoices.is_empty() && view.missing.is_empty());
    world.invoice("a", "AB-12345", json!({}));
    assert_eq!(ids(&world.views()[0]), ["a"]);
}

#[tokio::test]
async fn a_person_can_correct_what_was_recognized() {
    let world = World::new();
    world.receive(
        "1",
        "Hallo",
        "Text",
        &[("x.pdf", "Ihre Zahlungserinnerung\nRechnung 4711\n20,00 EUR")],
    );
    let view = world.views().remove(0);
    assert_eq!(view.certainty, Certainty::Question);
    assert_eq!(
        world.issues()[0].detail,
        "A PDF from an email of 2026-12-01 may be a payment reminder. The invoice 4711 is not in \
         BillCraft"
    );
    let path = format!("/api/payment-reminders/{}", view.id);
    let yes = json!({"is_reminder": true});
    assert_eq!(world.ask("POST", &path, yes.clone()).await.0, 200);
    crate::mail_check::settle_now(&world.app);
    assert_eq!(world.views()[0].certainty, Certainty::Certain);
    let no = json!({"is_reminder": false});
    assert_eq!(world.ask("POST", &path, no.clone()).await.0, 200);
    crate::mail_check::settle_now(&world.app);
    assert!(world.views().is_empty());
    let check = world.doc("x.pdf").email.unwrap().check.unwrap();
    assert_eq!(check.verdict, Verdict::Uncertain);

    // A PDF that BillCraft took for something else.
    world.receive(
        "2",
        "Hallo",
        "Text",
        &[("y.pdf", "Lieferschein\nRechnung 4712 ist offen")],
    );
    let path = format!("/api/payment-reminders/{}", world.doc("y.pdf").id);
    assert_eq!(world.ask("POST", &path, yes).await.0, 200);
    assert_eq!(world.views()[0].missing, ["4712"]);

    world.receive("3", "Zahlungserinnerung", "Rechnung 99887 ist offen.", &[]);
    let id = world
        .views()
        .into_iter()
        .find(|view| view.document.is_none());
    let path = format!("/api/payment-reminders/{}", id.unwrap().id);
    assert_eq!(world.ask("POST", &path, no).await.0, 200);
    assert!(world.views().iter().all(|view| view.document.is_some()));
}

#[test]
fn reminders_from_before_this_version_are_read() {
    let world = World::new();
    world.receive("1", "Hallo", "Text", &[("m.pdf", LETTER)]);
    let store = &world.app.store;
    store
        .update_documents(|state| {
            let check = state.documents[0].email.as_mut().unwrap().check.as_mut();
            check.unwrap().reminder = None;
        })
        .unwrap();
    assert!(world.views().is_empty());
    crate::mail_check::settle_now(&world.app);
    assert_eq!(world.views().len(), 1);
}

#[tokio::test]
async fn a_decision_applies_until_the_reminder_changes() {
    let world = World::new();
    world.receive("1", "Zahlungserinnerung", "Rechnung 4711 ist offen.", &[]);
    let issue = world.issues().remove(0);
    let decision = json!({"issue": issue.id, "facts": issue.facts, "action": "acknowledged"});
    let (status, _) = world
        .ask("POST", "/api/attention/decisions", decision)
        .await;
    assert_eq!(status, 200);
    world.invoice("a", "4711", json!({}));
    let issue = world.issues().remove(0);
    assert_eq!(issue.document.as_deref(), Some("a"));
    assert_eq!(issue.state, Action::Acknowledged, "a link is no news");
    world.receive("2", "2. Mahnung", "Rechnung 4711 ist offen.", &[]);
    let open = world.issues().into_iter();
    assert_eq!(open.filter(|issue| issue.state == Action::Open).count(), 1);
}

#[test]
fn a_table_in_html_keeps_its_cells_apart() {
    let raw =
        "From: a@example.com\r\nSubject: Zahlungserinnerung\r\nContent-Type: text/html\r\n\r\n\
        <table><tr><td>Rechnungsnummer</td><td>RE-4711</td></tr><tr><td>Betrag</td>\
        <td>120,00 EUR</td></tr></table>";
    let message = MessageParser::default().parse(raw.as_bytes()).unwrap();
    let found = recognize(&message, ARRIVED).unwrap();
    assert_eq!(found.numbers, ["RE-4711"]);
}

#[test]
fn a_reminder_under_another_title_is_never_accepted() {
    let world = World::new();
    world.app.store.update(|state| {
        let mut vendors = state.vendors.iter_mut();
        let vendor = vendors.find(|vendor| vendor.id == "v").unwrap();
        vendor.acceptance = Acceptance::AutoAccepted;
        vendor.sender_addresses = vec!["billing@example.com".into()];
        vendor.usual_payment = Some(crate::invoice_details::PaymentMethod::Transfer);
    });
    let body = "Rechnungsnummer: RE-4711\nRechnungsdatum: 01.12.2026\nGesamtbetrag 125,00 EUR\n";
    for (index, (subject, title)) in [
        ("Erinnerung an Rechnung RE-4711", "1. Erinnerung"),
        ("Offene Rechnung RE-4711", "Mahnschreiben"),
        ("Invoice RE-4711 past due", "Final Demand"),
        ("Invoice RE-4711 past due", "Something else"),
        (
            "Ihre Rechnung RE-4711",
            "Rechnung RE-4711: Zahlungserinnerung",
        ),
        ("Ihre Rechnung RE-4711", "Rechnung RE-4711 - Mahnung"),
        ("Freundliche Erinnerung", "Offene Rechnung RE-4711"),
        ("2. Erinnerung", "Leider"),
        ("Invoice", "Invoice Overdue"),
        ("Invoice", "Late Payment Notice"),
        (
            "Invoice",
            "Rechnung\nLeider haben wir noch keine Zahlung erhalten.",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("{index}.pdf");
        world.receive(
            &name,
            subject,
            "Hallo",
            &[(&name, &format!("{title}\n{body}"))],
        );
        assert_eq!(world.doc(&name).status, DocStatus::Pending, "{title}");
    }
    // A normal invoice still is.
    let invoice = format!("Rechnung\n{body}").replace("4711", "4712");
    world.receive("ok", "Ihre Rechnung", "Hallo", &[("ok.pdf", &invoice)]);
    assert_eq!(world.doc("ok.pdf").status, DocStatus::Accepted);
}

#[tokio::test]
async fn a_copy_of_the_invoice_does_not_hide_its_reminder() {
    let world = World::new();
    let copy = "Rechnung\nRechnungsnummer: RE-4711\nGesamtbetrag 5,00 EUR\nMahnung   5,00 EUR\n";
    let text = "Rechnung RE-4711 ist offen.";
    world.receive("1", "2. Mahnung", text, &[("copy.pdf", copy)]);
    let views = world.views();
    assert_eq!(views.len(), 1, "{views:?}");
    assert_eq!(views[0].certainty, Certainty::Certain);
    assert!(views[0].document.is_none());
    let id = world.doc("copy.pdf").id;
    let no = json!({"is_reminder": false});
    let path = format!("/api/payment-reminders/{id}");
    world.ask("POST", &path, no).await;
    assert_eq!(world.views().len(), 1);
}

#[tokio::test]
async fn an_answer_counts_for_the_next_email_and_gives_the_missed_one_back() {
    let world = World::new();
    let missed = || async {
        let (_, found) = world.ask("GET", "/api/missed-mails", Value::Null).await;
        found.as_array().unwrap().len()
    };
    world.receive("1", "Rechnung 4711 überfällig", "Hallo", &[]);
    assert_eq!(missed().await, 0, "Open Issues tell about it");
    let path = format!("/api/payment-reminders/{}", world.views()[0].id);
    let no = json!({"is_reminder": false});
    assert_eq!(world.ask("POST", &path, no.clone()).await.0, 200);
    assert_eq!((world.views().len(), missed().await), (0, 1));

    world.receive("2", "Ihre offene Rechnung 4712", "Hallo", &[]);
    let view = world.views().remove(0);
    assert_eq!((view.certainty, missed().await), (Certainty::Question, 2));
    let path = format!("/api/payment-reminders/{}", view.id);
    assert_eq!(world.ask("POST", &path, no).await.0, 200);
    world.receive("3", "Ihre offene Rechnung 4713", "Hallo", &[]);
    assert!(world.views().is_empty());
}

#[test]
fn a_number_with_spaces_is_linked() {
    let world = World::new();
    world.invoice("a", "RE-2026-0815", json!({}));
    world.invoice("b", "2026/0816", json!({}));
    let text = "Rechnung Nr. RE 2026 0815 und 2026 / 0816 sind offen, 20,00 EUR";
    world.receive("1", "Zahlungserinnerung", text, &[]);
    let view = world.views().remove(0);
    assert_eq!((ids(&view), view.missing.len()), (vec!["a", "b"], 0));
}

#[test]
fn terms_about_late_payments_lead_to_no_question() {
    let world = World::new();
    let invoice = "Rechnung\nRechnungsnummer: RE-4711\nGesamtbetrag 5,00 EUR\n";
    let text = "Interest accrues on amounts that are overdue.";
    let files = [("a.pdf", invoice)];
    world.receive("1", "Ihre Rechnung RE-4711", text, &files);
    assert!(world.views().is_empty());
    // A later email brings the same file again.
    let text = "Wir haben noch keine Zahlung erhalten.";
    world.receive("2", "Ihre Rechnung RE-4711", text, &files);
    assert_eq!(world.views().len(), 1);
}

#[test]
fn an_email_that_points_to_its_pdf_says_what_the_pdf_says() {
    let world = World::new();
    world.invoice("a", "RE-4711", json!({}));
    let file =
        "Ihre Zahlungserinnerung\nRechnung RE-4711\nMahnspesen 5,00 EUR\nZahlbar bis 15.12.2026\n";
    let text = "Der offene Betrag ist 125,00 EUR. Details im Anhang.";
    world.receive("1", "Zahlungserinnerung", text, &[("m.pdf", file)]);
    let views = world.views();
    assert_eq!(views.len(), 1);
    assert_eq!(ids(&views[0]), ["a"]);
    assert_eq!(views[0].fee.as_deref(), Some("5.00"));
    assert_eq!(views[0].deadline, "2026-12-15".parse().ok());
}

#[test]
fn the_terms_of_an_invoice_ask_for_nothing_again() {
    for text in [
        "Interest is charged on any amounts that have not been paid by the due date.",
        "Any invoice which has not been paid within 30 days is subject to interest.",
        "If we have not received payment in time, we charge a late fee.",
        "Ist bis zum Fälligkeitstag noch keine Zahlung eingegangen, berechnen wir Verzugszinsen.",
        "Bitte noch keine Zahlung leisten, der Betrag wird abgebucht.",
        "Noch offen: 120,00 EUR",
        "Haben wir bis zum Fälligkeitstag keine Zahlung erhalten, berechnen wir Zinsen.",
        "Können wir bis dahin keinen Zahlungseingang feststellen, berechnen wir Mahnspesen.",
        "Your account may be suspended if it has not been paid within 30 days.",
        "Access to your account will be suspended if the invoice has not been paid.",
        "Zahlung nach Mahnung",
    ] {
        assert!(!asks_again(text), "{text}");
    }
    for text in [
        "Leider haben wir noch keine Zahlung erhalten.",
        "Bisher konnten wir keinen Zahlungseingang feststellen.",
        "We have not yet received your payment.",
        "Zu dieser Rechnung ist bisher noch keine Zahlung eingegangen.",
        "Auf unserem Konto ist noch kein Zahlungseingang zu verzeichnen.",
        "This invoice has not yet been paid.",
        "We noticed that your invoice INV-77 has not been paid.",
    ] {
        assert!(asks_again(text), "{text}");
    }
}
