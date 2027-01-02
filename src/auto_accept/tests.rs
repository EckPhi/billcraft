use super::*;
use crate::mail_check::tests::{intake::Mail, read as text};
use crate::model::{Acceptance, BankAccount};
use serde_json::json;

const SAVED: &str = "AT61 1904 3002 3457 3201";
const OTHER: &str = "DE89 3704 0044 0532 0130 00";

fn invoice(number: &str, more: &str) -> String {
    format!("Rechnung\nRechnungsnummer: {number}\nRechnungsdatum: 30.11.2026\n{more}\n")
}

const TOTAL: &str = "Gesamtbetrag 5,00 EUR";

/// Receives one invoice with this text. Returns it with the reasons why it waits.
pub(crate) fn arrives(mail: &Mail, name: &str, body: &str) -> (Document, Vec<String>) {
    mail.receive(&[name]);
    mail.save(name, text(body));
    (mail.doc(name), mail.check(name).hold)
}

fn vendor(mail: &Mail, change: impl FnOnce(&mut Vendor)) {
    mail.app.store.update(|state| change(&mut state.vendors[0]));
}

#[test]
fn the_values_are_saved_with_their_source() {
    let mut mail = Mail::new(Acceptance::AutoAccepted);
    let (doc, hold) = arrives(
        &mail,
        "a.pdf",
        &invoice("RE-12", &format!("Fällig am: 14.12.2026\n{TOTAL}")),
    );
    assert_eq!(hold, Vec::<String>::new());
    assert_eq!(doc.status, DocStatus::Accepted);
    assert_eq!(
        (doc.invoice_id.as_str(), doc.date.as_str()),
        ("RE-12", "2026-11-30")
    );
    assert_eq!(
        (doc.amount, doc.currency.as_deref()),
        (Some(5.0), Some("EUR"))
    );
    assert!(doc.auto_accepted && !doc.accepted_by_person);
    let sources = &doc.metadata[invoice::FIELD_SOURCES];
    for field in ["invoice_id", "date", "amount", "currency"] {
        assert_eq!(
            sources[field],
            json!({"kind": "pdf_text", "page": 1}),
            "{field}"
        );
    }
    assert_eq!(sources["fields.payment_method"], json!({"kind": "vendor"}));
    let details = json!(doc.invoice_details);
    assert_eq!(details["fields"]["payment_method"], "transfer");
    assert_eq!(details["fields"]["total"], "5");
    assert_eq!(details["fields"]["due_date"], "2026-12-14");
    assert_eq!(mail.exports(), 1);
}

#[test]
fn everything_unusual_waits_with_its_reason() {
    let mail = Mail::new(Acceptance::AutoAccepted);
    vendor(&mail, |vendor| {
        vendor.profile.iban = SAVED.replace(' ', "");
        vendor.profile.vat_id = "ATU12345675".into();
    });
    let (doc, _) = arrives(&mail, "first.pdf", &invoice("1", TOTAL));
    assert_eq!(doc.status, DocStatus::Accepted);
    let cases = [
        (
            "currency",
            invoice("3", "Gesamtbetrag 5,00 USD"),
            Hold::OtherCurrency,
        ),
        (
            "iban",
            invoice("4", &format!("{TOTAL}\nIBAN: {OTHER}")),
            Hold::Iban,
        ),
        (
            "both",
            invoice("5", &format!("{TOTAL}\nIBAN: {SAVED}\nIBAN: {OTHER}")),
            Hold::Iban,
        ),
        (
            "vat",
            invoice("6", &format!("{TOTAL}\nLieferant: Acme\nUID: ATU87654324")),
            Hold::OtherVatId,
        ),
        (
            "future",
            invoice("7", TOTAL).replace("30.11.2026", "30.12.2026"),
            Hold::FarDate,
        ),
        (
            "old",
            invoice("8", TOTAL).replace("30.11.2026", "30.10.2025"),
            Hold::FarDate,
        ),
        (
            "date",
            invoice("9", TOTAL).replace("Rechnungsdatum: 30.11.2026\n", ""),
            Hold::Date,
        ),
    ];
    for (name, body, hold) in cases {
        let (doc, reasons) = arrives(&mail, name, &body);
        assert_eq!(reasons, [hold.reason()], "{name}");
        assert_eq!(doc.status, DocStatus::Pending);
        assert!(doc.invoice_id.is_empty() && !doc.auto_accepted);
        assert!(!mail.check(name).auto_accept);
    }
    // The same account again is no reason.
    let (doc, hold) = arrives(
        &mail,
        "same.pdf",
        &invoice("10", &format!("{TOTAL}\nIBAN: {SAVED}\nUID: ATU 1234 5675")),
    );
    assert_eq!((doc.status, hold), (DocStatus::Accepted, vec![]));
}

#[test]
fn an_iban_counts_only_if_somebody_transfers_money() {
    let mail = Mail::new(Acceptance::AutoAccepted);
    let body = invoice("1", &format!("{TOTAL}\nIBAN: {OTHER}"));
    let (_, hold) = arrives(&mail, "transfer.pdf", &body);
    assert_eq!(hold, [Hold::Iban.reason()], "The vendor has no IBAN");
    let debit = "Der Betrag wird per SEPA-Lastschrift von Ihrem Konto abgebucht.";
    let body = invoice("2", &format!("{TOTAL}\n{debit}\nIBAN: {OTHER}"));
    vendor(&mail, |vendor| vendor.usual_payment = None);
    let (doc, hold) = arrives(&mail, "debit.pdf", &body);
    assert_eq!((doc.status, hold), (DocStatus::Accepted, vec![]));
    // Nobody knows how this one is paid.
    let (_, hold) = arrives(&mail, "open.pdf", &invoice("3", TOTAL));
    assert_eq!(hold, [Hold::Payment.reason()]);
}

#[test]
fn a_qr_code_with_another_iban_waits() {
    use crate::payment::{Analysis, Candidate, Instruction};
    let mail = Mail::new(Acceptance::AutoAccepted);
    let store = &mail.app.store;
    // The included plugin needs no setup.
    let settings = json!({"enabled": true, "plugin": crate::payment::plugin::testing::LOCAL});
    store.update(|state| {
        state.organizations[0].payment_ocr = serde_json::from_value(settings).unwrap();
    });
    mail.receive(&["a.pdf"]);
    let doc = mail.doc("a.pdf");
    let fingerprint = store.org("").payment_ocr.fingerprint();
    let queue = || store.queue_payment(&doc.org_id, &doc.pdf_sha256, &fingerprint, false);
    queue().unwrap();
    mail.save("a.pdf", text(&invoice("1", TOTAL)));
    assert_eq!(mail.doc("a.pdf").status, DocStatus::Pending);
    assert!(
        mail.check("a.pdf").auto_accept,
        "The QR codes are not read yet"
    );

    let mut instruction = Instruction::new(1, "QR".into());
    let iban = Candidate::decoded("iban", &OTHER.replace(' ', ""), 1);
    instruction.qr.insert("iban".into(), iban);
    let analysis = Analysis {
        classification: "invoice".into(),
        pages: 1,
        partial: false,
        model: "local-qr".into(),
        instructions: vec![instruction],
        qr_locations: vec![],
        invoice: Default::default(),
        detailed_invoice: Default::default(),
        warnings: vec![],
    };
    store
        .save_payment_analysis(&doc.org_id, &doc.pdf_sha256, &fingerprint, &analysis)
        .unwrap();
    crate::mail_check::settle_now(&mail.app);
    assert_eq!(mail.check("a.pdf").hold, [Hold::Iban.reason()]);

    // A scan that failed says nothing about the codes.
    let mut partial = analysis.clone();
    partial.instructions.clear();
    partial.warnings = vec!["QR scan timed out on page 1.".into()];
    store
        .save_payment_analysis(&doc.org_id, &doc.pdf_sha256, &fingerprint, &partial)
        .unwrap();
    let found = read(store, &mail.doc("a.pdf")).unwrap().unwrap();
    assert!(found.codes_unread && !found.reading);
}

#[test]
fn a_page_without_text_waits() {
    let mail = Mail::new(Acceptance::AutoAccepted);
    mail.receive(&["a.pdf"]);
    let partial = crate::pdf_text::Extraction {
        pages: 2,
        unread_pages: 1,
        ..text(&invoice("1", TOTAL))
    };
    mail.save("a.pdf", partial);
    assert_eq!(mail.doc("a.pdf").status, DocStatus::Pending);
}

#[test]
fn two_different_totals_wait() {
    let mail = Mail::new(Acceptance::AutoAccepted);
    vendor(&mail, |vendor| vendor.profile.vat_id.clear());
    let (_, hold) = arrives(
        &mail,
        "a.pdf",
        &invoice("1", "Gesamtbetrag 5,00 EUR\nGesamtbetrag 7,00 EUR"),
    );
    assert_eq!(hold, [Hold::Total.reason()]);
}

#[test]
fn a_vendor_with_varying_amounts_has_the_highest_accepted_one_as_limit() {
    let mail = Mail::new(Acceptance::AutoAccepted);
    for (number, total) in [(1, "40,00"), (2, "90,00"), (3, "10,00"), (4, "200,00")] {
        vendor(&mail, |vendor| {
            vendor.price_notice = crate::price_notice::PriceNotice::Off
        });
        let name = format!("{number}.pdf");
        let (doc, hold) = arrives(
            &mail,
            &name,
            &invoice(&number.to_string(), &format!("Gesamtbetrag {total} EUR")),
        );
        assert_eq!((doc.status, hold), (DocStatus::Accepted, vec![]), "{name}");
        // A person accepted only the first three.
        mail.app.store.update(|state| {
            let doc = state.documents.last_mut().unwrap();
            doc.accepted_by_person = number < 4;
            doc.auto_accepted = number == 4;
            doc.date = format!("2026-0{number}-01");
        });
    }
    vendor(&mail, |vendor| {
        vendor.price_notice = crate::price_notice::PriceNotice::On
    });
    let total = |total: &str| format!("Gesamtbetrag {total} EUR");
    let (_, hold) = arrives(&mail, "5.pdf", &invoice("5", &total("120,00")));
    assert_eq!(hold, [Hold::HigherThanAll.reason()]);
    assert!(
        mail.check("5.pdf").auto_accept,
        "It is compared again later"
    );
    let (doc, _) = arrives(&mail, "6.pdf", &invoice("6", &total("85,00")));
    assert_eq!(doc.status, DocStatus::Accepted);
}

#[test]
fn a_new_sender_waits_until_a_person_accepted_it() {
    let mail = Mail::new(Acceptance::AutoAccepted);
    vendor(&mail, |vendor| vendor.sender_addresses.clear());
    let (_, hold) = arrives(&mail, "a.pdf", &invoice("1", TOTAL));
    assert_eq!(hold, [Hold::Sender.reason()]);
    mail.app.store.update(|state| {
        let doc = &mut state.documents[0];
        doc.status = DocStatus::Accepted;
        doc.accepted_by_person = true;
    });
    let (doc, _) = arrives(&mail, "b.pdf", &invoice("2", TOTAL));
    assert_eq!(doc.status, DocStatus::Accepted);
}

#[test]
fn a_possible_credit_note_waits() {
    let mail = Mail::new(Acceptance::AutoAccepted);
    let (doc, hold) = arrives(&mail, "a.pdf", &invoice("1", "Gesamtbetrag -5,00 EUR"));
    assert_eq!(doc.status, DocStatus::Pending);
    assert!(
        hold.contains(&Hold::CreditNote.reason().to_owned()),
        "{hold:?}"
    );
}

#[tokio::test]
async fn saved_values_of_a_person_stay() {
    let mail = Mail::new(Acceptance::ManualReview);
    arrives(&mail, "a.pdf", &invoice("1", TOTAL));
    let path = format!("/api/documents/{}", mail.doc("a.pdf").id);
    let change = json!({"invoice_id": "X-1", "date": "2026-11-29", "currency": "USD",
        "invoice_details": {"fields": {"total": "6.00"}}});
    mail.ask("PATCH", &path, change).await;
    let auto = json!({"acceptance": "auto_accepted"});
    let (_, body) = mail.ask("PATCH", "/api/vendors/acme", auto).await;
    assert_eq!(body["accepted"], 1, "{body}");
    let doc = mail.doc("a.pdf");
    assert_eq!(
        (doc.invoice_id.as_str(), doc.date.as_str()),
        ("X-1", "2026-11-29")
    );
    assert_eq!(
        (doc.amount, doc.currency.as_deref()),
        (Some(6.0), Some("USD"))
    );
}

fn merge(into: &mut Value, change: Value) {
    match change {
        Value::Object(change) => {
            for (key, value) in change {
                merge(&mut into[key], value);
            }
        }
        value => *into = value,
    }
}

/// Accepts the document like a person who presses Accept: the form saves what it shows.
pub(crate) async fn accept(mail: &Mail, name: &str, change: Value) {
    let doc = mail.doc(name);
    let found = read(&mail.app.store, &doc).unwrap().unwrap();
    let shown = filled(&doc, &found.data).unwrap();
    let mut body = json!({
        "invoice_id": shown.invoice_id, "date": shown.date, "currency": shown.currency,
        "type": "invoice", "note": "", "invoice_ocr_reviewed": [],
        "invoice_details": shown.invoice_details,
        "invoice_field_sources": shown.metadata[invoice::FIELD_SOURCES],
    });
    merge(&mut body, change);
    let path = format!("/api/documents/{}", doc.id);
    let (status, body) = mail.ask("PATCH", &path, body).await;
    assert_eq!(status, 200, "{body}");
    let accept = json!({"ids": [doc.id], "status": "accepted"});
    let (status, body) = mail.ask("POST", "/api/documents/status", accept).await;
    assert_eq!(status, 200, "{body}");
}

async fn offered(mail: &Mail) -> bool {
    let (_, vendors) = mail.ask("GET", "/api/vendors", Value::Null).await;
    vendors[0]["auto_accept_offer"] == true
}

#[tokio::test]
async fn three_invoices_without_a_correction_lead_to_the_offer() {
    let mail = Mail::new(Acceptance::ManualReview);
    let body = |number: u32| invoice(&number.to_string(), &format!("{TOTAL}\nIBAN: {OTHER}"));
    for number in 1..=3 {
        assert!(!offered(&mail).await);
        let name = format!("{number}.pdf");
        arrives(&mail, &name, &body(number));
        accept(&mail, &name, json!({"note": "A note is no correction"})).await;
    }
    assert!(offered(&mail).await);
    let path = "/api/vendors/acme/auto-accept-offer";
    let (_, offer) = mail.ask("GET", path, Value::Null).await;
    let numbers: Vec<_> = offer["invoices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| &i["number"])
        .collect();
    assert_eq!(numbers, ["3", "2", "1"]);
    assert_eq!(offer["new_ibans"], json!([OTHER.replace(' ', "")]));
    assert_eq!(
        (&offer["payment"], &offer["erp"]),
        (&Value::Null, &json!(false))
    );

    // A corrected invoice starts the count again.
    arrives(&mail, "4.pdf", &body(4));
    let change = json!({"invoice_id": "4a", "invoice_ocr_reviewed": ["invoice_id"],
        "invoice_field_sources": {"invoice_id": {"kind": "manual"}}});
    accept(&mail, "4.pdf", change).await;
    assert!(!offered(&mail).await);
    assert_eq!(mail.ask("GET", path, Value::Null).await.0, 404);
    for number in 5..=7 {
        let name = format!("{number}.pdf");
        arrives(&mail, &name, &body(number));
        accept(&mail, &name, json!({})).await;
    }
    assert!(offered(&mail).await);
    // "Not now" counts for good.
    let declined = json!({"auto_accept_declined": true});
    mail.ask("PATCH", "/api/vendors/acme", declined).await;
    assert!(!offered(&mail).await);
}

#[tokio::test]
async fn the_offer_saves_the_iban_and_how_it_is_paid() {
    let mail = Mail::new(Acceptance::ManualReview);
    vendor(&mail, |vendor| vendor.usual_payment = None);
    for number in 1..=3 {
        let name = format!("{number}.pdf");
        let more = format!("{TOTAL}\nIBAN: {OTHER}");
        arrives(&mail, &name, &invoice(&number.to_string(), &more));
        let change = json!({
            "invoice_details": {"fields": {"payment_method": "transfer"}},
            "invoice_field_sources": {"fields.payment_method": {"kind": "manual"}}});
        accept(&mail, &name, change).await;
    }
    let path = "/api/vendors/acme/auto-accept-offer";
    let (_, offer) = mail.ask("GET", path, Value::Null).await;
    assert_eq!(offer["payment"], "transfer", "{offer}");
    // One more waits in the Inbox when the offer is accepted.
    arrives(
        &mail,
        "waiting.pdf",
        &invoice("9", &format!("{TOTAL}\nIBAN: {OTHER}")),
    );
    let change = json!({"acceptance": "auto_accepted", "usual_payment": offer["payment"],
        "other_accounts": [BankAccount { iban: OTHER.into(), bic: String::new() }]});
    let (_, body) = mail.ask("PATCH", "/api/vendors/acme", change).await;
    assert_eq!(body["accepted"], 1, "{body}");
    let more = format!("{TOTAL}\nIBAN: {OTHER}");
    let (doc, hold) = arrives(&mail, "4.pdf", &invoice("4", &more));
    assert_eq!((doc.status, hold), (DocStatus::Accepted, vec![]));
    let (_, page) = mail
        .ask("GET", "/api/invoices?auto_accepted=true", Value::Null)
        .await;
    assert_eq!(page["total"], 2, "{page}");
}

#[test]
fn only_the_first_invoice_has_no_limit_if_no_person_accepted_one() {
    let mail = Mail::new(Acceptance::AutoAccepted);
    let total = |total: &str| format!("Gesamtbetrag {total} EUR");
    let (doc, _) = arrives(
        &mail,
        "a.pdf",
        &invoice("1", &total("40,00")).replace("30.11", "30.10"),
    );
    assert_eq!(doc.status, DocStatus::Accepted);
    let (_, hold) = arrives(&mail, "b.pdf", &invoice("2", &total("50000,00")));
    assert_eq!(hold, [Hold::HigherThanAll.reason()]);
}

#[tokio::test]
async fn a_changed_vendor_is_checked_again_and_manual_review_forgets_the_reason() {
    let mail = Mail::new(Acceptance::AutoAccepted);
    for (name, number, iban) in [
        ("a.pdf", "1", OTHER),
        ("b.pdf", "2", "AT48 3200 0000 1234 5864"),
    ] {
        let body = invoice(number, &format!("{TOTAL}\nIBAN: {iban}"));
        let (_, hold) = arrives(&mail, name, &body);
        assert_eq!(hold, [Hold::Iban.reason()]);
    }
    mail.ask("PATCH", "/api/vendors/acme", json!({"iban": OTHER}))
        .await;
    crate::mail_check::settle_now(&mail.app);
    assert_eq!(mail.doc("a.pdf").status, DocStatus::Accepted);
    assert_eq!(mail.check("b.pdf").hold, [Hold::Iban.reason()]);
    let manual = json!({"acceptance": "manual_review"});
    mail.ask("PATCH", "/api/vendors/acme", manual).await;
    assert!(mail.check("b.pdf").hold.is_empty());
}

#[tokio::test]
async fn a_removed_row_is_a_correction() {
    let mail = Mail::new(Acceptance::ManualReview);
    let body = |number: u32| invoice(&number.to_string(), &format!("{TOTAL}\nIBAN: {SAVED}"));
    for number in 1..=3 {
        let name = format!("{number}.pdf");
        arrives(&mail, &name, &body(number));
        let doc = mail.doc(&name);
        let found = read(&mail.app.store, &doc).unwrap().unwrap();
        let shown = json!(filled(&doc, &found.data).unwrap().invoice_details);
        assert_eq!(shown["accounts"].as_array().unwrap().len(), 1, "{shown}");
        let kept = if number == 2 {
            json!([])
        } else {
            shown["accounts"].clone()
        };
        let sources = if number == 2 {
            json!({"accounts.0.iban": null})
        } else {
            json!({})
        };
        let change =
            json!({"invoice_details": {"accounts": kept}, "invoice_field_sources": sources});
        accept(&mail, &name, change).await;
    }
    assert!(!offered(&mail).await);
    for number in 4..=5 {
        let name = format!("{number}.pdf");
        arrives(&mail, &name, &body(number));
        accept(&mail, &name, json!({})).await;
    }
    assert!(offered(&mail).await);
}
