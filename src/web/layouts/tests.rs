use super::*;
use crate::auto_accept::tests::{accept, arrives};
use crate::mail_check::tests::intake::Mail;
use crate::model::Acceptance;

const IBAN: &str = "AT61 1904 3002 3457 3201";

/// Labels that BillCraft does not know.
fn page(number: &str, day: &str, total: &str) -> String {
    format!(
        "Rechnung\nMuster Betrieb                Kundendienst\n\
         Belegkennung                  Erstellt\n\
         {number}                       {day}\n\n\
         Wartung                       7,00\n\
         Alles zusammen                {total} EUR\n\
         Vielen Dank für Ihren Auftrag\n{IBAN}\n"
    )
}

fn typed(number: &str, day: &str, total: &str) -> Value {
    let manual = json!({"kind": "manual"});
    json!({
        "invoice_id": number, "date": day, "currency": "EUR",
        "invoice_details": {"fields": {"total": total}},
        "invoice_field_sources": {"invoice_id": manual, "date": manual, "amount": manual, "currency": manual},
    })
}

/// Accepts a first invoice after a person filled in its values.
async fn taught() -> Mail {
    let mail = Mail::new(Acceptance::ManualReview);
    arrives(&mail, "1.pdf", &page("AB-1001", "03.11.2026", "119,00"));
    accept(&mail, "1.pdf", typed("AB-1001", "2026-11-03", "119")).await;
    mail
}

async fn review(mail: &Mail, name: &str) -> Value {
    let path = format!("/api/documents/{}/payment", mail.doc(name).id);
    mail.ask("GET", &path, Value::Null).await.1
}

fn layouts(mail: &Mail) -> Vec<Layout> {
    mail.app
        .store
        .read(|state| state.vendors[0].layouts.clone())
}

#[tokio::test]
async fn the_next_invoice_is_filled_in_and_says_where_from() {
    let mail = taught().await;
    arrives(&mail, "2.pdf", &page("AB-1002", "04.12.2026", "88,20"));
    let data = review(&mail, "2.pdf").await;
    let found = &data["invoice_suggestions"];
    for (name, value) in [
        ("invoice_id", "AB-1002"),
        ("date", "2026-12-04"),
        ("amount", "88.2"),
        ("currency", "EUR"),
    ] {
        assert_eq!(found[name]["value"], value, "{name}");
        assert_eq!(found[name]["remembered"], true, "{name}");
    }
    accept(&mail, "2.pdf", json!({})).await;
    let doc = mail.doc("2.pdf");
    let source = &doc.metadata[FIELD_SOURCES]["invoice_id"];
    assert_eq!(source, &json!({"kind": "remembered", "page": 1}));
    assert_eq!(
        (doc.invoice_id.as_str(), doc.amount),
        ("AB-1002", Some(88.2))
    );
}

#[tokio::test]
async fn no_account_is_ever_remembered() {
    let mut saved = json!(layouts(&taught().await));
    // Random ids and times can have any digits.
    for name in ["id", "created_at"] {
        saved[0][name].take();
    }
    for rule in saved[0]["rules"].as_array_mut().unwrap() {
        rule["counted"].take();
    }
    let saved = saved.to_string();
    for text in ["AT61", "1904", "iban", "1001", "119"] {
        assert!(
            !saved.to_lowercase().contains(&text.to_lowercase()),
            "{saved}"
        );
    }
}

#[tokio::test]
async fn auto_accept_uses_it_and_waits_if_the_page_says_something_else() {
    let mail = taught().await;
    for name in ["a.pdf", "b.pdf"] {
        arrives(
            &mail,
            name,
            &page(
                &format!("AB-{}", 7 + name.len() * usize::from(name == "b.pdf")),
                "10.11.2026",
                "90,00",
            ),
        );
        let data = review(&mail, name).await;
        assert_eq!(data["unproven_places"][0], "invoice_id");
        accept(&mail, name, json!({})).await;
    }
    mail.app.store.update(|state| {
        let vendor = &mut state.vendors[0];
        vendor.acceptance = Acceptance::AutoAccepted;
        vendor.profile.iban = IBAN.replace(' ', "");
    });
    // Without a number or a total that it knows, the check of the email is not sure.
    let page = |number: &str, day: &str| {
        let text = page(number, day, "88,20");
        format!("{text}Rechnungsnummer: {number}\n")
    };
    let (doc, hold) = arrives(&mail, "2.pdf", &page("AB-1002", "04.12.2026"));
    assert_eq!(hold, Vec::<String>::new());
    assert_eq!((doc.status, doc.amount), (DocStatus::Accepted, Some(88.2)));

    let text = page("AB-1003", "05.12.2026");
    let text = format!("{text}Gesamtbetrag: 99,00 EUR\n");
    let (doc, hold) = arrives(&mail, "3.pdf", &text);
    assert_eq!(doc.status, DocStatus::Pending);
    assert!(
        hold.iter().any(|why| why.contains("another place")),
        "{hold:?}"
    );
    let data = review(&mail, "3.pdf").await;
    assert!(data["invoice_suggestions"]["amount"].is_null());
    let both = data["differing_places"]["amount"].as_array().unwrap();
    let values: Vec<_> = both.iter().map(|one| one["value"].as_str()).collect();
    assert_eq!(values, [Some("99"), Some("88.2")]);
    // A person can choose each of them, with its source.
    let remembered = json!({"kind": "remembered", "page": 1});
    let choice = json!({
        "invoice_details": {"fields": {"total": "88.2"}},
        "invoice_field_sources": {"amount": remembered},
    });
    accept(&mail, "3.pdf", choice).await;
    assert_eq!(mail.doc("3.pdf").amount, Some(88.2));
}

#[tokio::test]
async fn a_place_can_be_removed_at_the_vendor() {
    let mail = taught().await;
    let (_, vendors) = mail.ask("GET", "/api/vendors", Value::Null).await;
    let layout = &vendors[0]["layouts"][0];
    assert!(layout["fixed"].is_null());
    assert_eq!(layout["document"], "1.pdf");
    let id = layout["id"].as_str().unwrap();
    let path = format!("/api/vendors/acme/layouts/{id}/invoice_id");
    assert_eq!(mail.ask("DELETE", &path, Value::Null).await.0, 200);
    assert_eq!(mail.ask("DELETE", &path, Value::Null).await.0, 404);
    arrives(&mail, "2.pdf", &page("AB-1002", "04.12.2026", "88,20"));
    let found = review(&mail, "2.pdf").await["invoice_suggestions"].take();
    assert!(found["invoice_id"].is_null());
    assert_eq!(found["date"]["value"], "2026-12-04");
}

#[tokio::test]
async fn a_click_says_which_of_two_equal_values_counts() {
    let mail = Mail::new(Acceptance::ManualReview);
    let text = page("AB-1001", "03.11.2026", "119,00");
    let text = text.replace("Alles", "Anzahlung offen              119,00\nAlles");
    arrives(&mail, "1.pdf", &text);
    let mut change = typed("AB-1001", "2026-11-03", "119");
    change["invoice_picks"] = json!({"amount": {"page": 1, "nth": 1, "of": 2}, "note": "x"});
    accept(&mail, "1.pdf", change).await;
    let layouts = layouts(&mail);
    let rule = layouts[0]
        .rules
        .iter()
        .find(|rule| rule.field == Name::Amount);
    assert_eq!(rule.unwrap().anchor, "alles zusammen");
    assert!(!mail.doc("1.pdf").metadata.contains_key(PICKS));
}

#[tokio::test]
async fn a_correction_after_accepting_teaches_the_same() {
    let mail = Mail::new(Acceptance::ManualReview);
    arrives(&mail, "1.pdf", &page("AB-1001", "03.11.2026", "119,00"));
    let mut change = typed("AB-1001", "2026-11-03", "119");
    for source in change["invoice_field_sources"].as_object_mut().unwrap() {
        *source.1 = Value::Null;
    }
    accept(&mail, "1.pdf", change).await;
    assert_eq!(layouts(&mail), []);
    let change = json!({
        "invoice_id": "AB-1001",
        "invoice_field_sources": {"invoice_id": {"kind": "manual"}},
    });
    let path = format!("/api/documents/{}", mail.doc("1.pdf").id);
    assert_eq!(mail.ask("PATCH", &path, change).await.0, 200);
    assert_eq!(layouts(&mail)[0].rules.len(), 1);
}
