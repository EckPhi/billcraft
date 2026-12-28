use super::*;
use crate::payment::{Candidate, Instruction};
use serde_json::json;

fn invoice(fields: serde_json::Value) -> Document {
    let mut doc = json!({
        "id": "one", "org_id": "o", "type": "invoice", "date": "2026-12-01", "provider": "local",
        "pdf_file": "", "created_at": "2026-12-01T00:00:00Z",
    });
    doc.as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    serde_json::from_value(doc).unwrap()
}

#[test]
fn totals_are_exact_decimals() {
    for (fields, expected) in [
        (json!({"amount": 1234.56}), Some("1234.56")),
        (json!({"amount": 1e21}), Some("1000000000000000000000")),
        (
            json!({"amount": 0.1, "invoice_details": {"fields": {"total": "+0.100"}}}),
            Some("0.100"),
        ),
        (json!({}), None),
        (
            json!({"invoice_details": {"fields": {"total": "1".repeat(39)}}}),
            None,
        ),
    ] {
        assert_eq!(total(&invoice(fields)).as_deref(), expected);
    }
    assert!(is_negative("-0.01") && !is_negative("-0.00") && !is_negative("5"));
}

#[test]
fn payment_suggestions_need_a_review() {
    const PRINTED: &str = "AT61 1904 3002 3457 3201";
    let candidate = |raw| Candidate::printed("value", raw, raw, 1);
    let mut instruction = Instruction::new(1, "slip".into());
    instruction
        .printed
        .insert("iban".into(), candidate(PRINTED));
    let mut analysis: Analysis = serde_json::from_value(json!({
        "classification": "ordinary_invoice", "pages": 1, "partial": false, "model": "test",
        "instructions": [instruction], "warnings": [],
    }))
    .unwrap();
    let doc = invoice(json!({}));
    let found = payment_findings(&doc, Some(&analysis));
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].level, Status::Ready);
    let value = "AT611904300234573201".to_owned();
    assert_eq!(
        found[0].reason,
        Reason::UnreviewedPayment {
            field: "iban",
            value
        }
    );

    // The same IBAN in the QR code agrees, and another one does not.
    let qr = &mut analysis.instructions[0].qr;
    qr.insert("iban".into(), candidate("AT611904300234573201"));
    assert_eq!(payment_findings(&doc, Some(&analysis)), found);
    let qr = &mut analysis.instructions[0].qr;
    qr.insert("iban".into(), candidate("DE89370400440532013000"));
    let found = payment_findings(&doc, Some(&analysis));
    assert_eq!(found[0].level, Status::Warning);

    for reviewed in [
        json!({"invoice_details": {"accounts": [{"iban": "AT611904300234573201"}]}}),
        json!({"invoice_details": {"accounts": []}}),
        json!({"payment_review": {"fields": {"iban": null}}}),
    ] {
        assert_eq!(payment_findings(&invoice(reviewed), Some(&analysis)), []);
    }
}
