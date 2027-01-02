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

#[test]
fn signed_tax_rates_are_normalized_and_unrepresentable_amounts_block_the_invoice() {
    let doc = invoice(json!({
        "invoice_id": "INV-001", "currency": "EUR",
        "invoice_details": {
            "fields": {"subtotal": "+100.00", "total": "+119.00"},
            "tax_breakdown": [{"rate": "+19", "taxable_amount": "+100.00", "tax_amount": "+19.00"}]
        },
    }));
    let (_, subtotal, taxes) = draft_amounts(&doc, InvoiceKind::Invoice, "119.00", "EUR").unwrap();
    assert_eq!(subtotal.unwrap().amount, "100.00");
    assert_eq!(taxes[0].rate.as_deref(), Some("19"));
    assert_eq!(taxes[0].amount.as_ref().unwrap().amount, "19.00");
    let mut invalid = doc;
    invalid.invoice_details.tax_breakdown.as_mut().unwrap()[0]
        .insert(TaxField::TaxAmount, Some("0.0000000000000000001".into()));
    let judged = judge(
        &State::default(),
        &invalid,
        transfer::Able::default(),
        &|| PdfText::Pending,
    );
    assert!(judged
        .findings
        .contains(&block(Reason::InvalidTaxOrSubtotal)));
}

#[test]
fn payment_details_stay_with_the_selected_iban_and_keep_explicit_field_choices() {
    let iban = "AT611904300234573201";
    let doc = invoice(json!({
        "payment_review": {"fields": {"iban": iban}},
        "invoice_details": {"accounts": [
            {"iban": iban, "reference": "Invoice A"},
            {"iban": "DE89370400440532013000", "bic": "COBADEFFXXX", "payee": "Account B", "reference": "Invoice B"}
        ]}
    }));
    let payment = reviewed_payment(&doc).unwrap();
    assert_eq!(payment.iban.as_deref(), Some(iban));
    assert_eq!(payment.reference.as_deref(), Some("Invoice A"));
    assert!(payment.bic.is_none());
    assert!(payment.payee.is_none());
    let mut doc = doc;
    doc.payment_review
        .as_mut()
        .unwrap()
        .fields
        .insert("payee".into(), Some("Reviewed payee".into()));
    assert_eq!(
        reviewed_payment(&doc).unwrap().payee.as_deref(),
        Some("Reviewed payee")
    );
}

#[test]
fn credit_notes_have_positive_amounts_however_they_are_printed() {
    let amounts = |total: &str, subtotal: &str, taxes: [(&str, &str); 2]| {
        let rows = taxes.map(
            |(taxable, tax)| json!({"rate": "20", "taxable_amount": taxable, "tax_amount": tax}),
        );
        let doc = invoice(json!({
            "type": "refund", "currency": "EUR",
            "invoice_details": {"fields": {"subtotal": subtotal}, "tax_breakdown": rows},
        }));
        let (total, subtotal, taxes) =
            draft_amounts(&doc, InvoiceKind::CreditNote, total, "EUR").unwrap();
        let taxes = taxes.into_iter().map(|line| {
            let part = |money: Option<Money>| money.unwrap().amount;
            (part(line.taxable), part(line.amount))
        });
        (
            total.amount,
            subtotal.unwrap().amount,
            taxes.collect::<Vec<_>>(),
        )
    };
    let row = |taxable: &str, tax: &str| (taxable.to_owned(), tax.to_owned());
    let expected = (
        "108.00".to_owned(),
        "90.00".to_owned(),
        // The second line corrects the first one, so it keeps the opposite sign.
        vec![row("100.00", "20.00"), row("-10.00", "-2.00")],
    );
    let positive = [("100.00", "20.00"), ("-10.00", "-2.00")];
    let negative = [("-100.00", "-20.00"), ("10.00", "2.00")];
    assert_eq!(amounts("108.00", "90.00", positive), expected);
    assert_eq!(amounts("-108.00", "-90.00", negative), expected);
    assert_eq!(amounts("-108.00", "90.00", positive), expected);
    assert_eq!(amounts("108", "-90", negative), expected);
}

#[test]
fn a_tax_correction_on_a_credit_note_keeps_its_sign() {
    let tax = |total: &str, subtotal: Option<&str>, taxable: Option<&str>, tax: &str| {
        let doc = invoice(json!({
            "type": "refund", "currency": "EUR",
            "invoice_details": {
                "fields": {"subtotal": subtotal},
                "tax_breakdown": [{"rate": "20", "taxable_amount": taxable, "tax_amount": tax}],
            },
        }));
        draft_amounts(&doc, InvoiceKind::CreditNote, total, "EUR")
            .map(|(_, _, taxes)| taxes[0].amount.clone().unwrap().amount)
    };
    let amount = |text: &str| Ok(text.to_owned());
    // The subtotal and the total tell a correction from an amount that is printed negative.
    assert_eq!(
        tax("100.00", Some("120.00"), None, "-20.00"),
        amount("-20.00")
    );
    assert_eq!(
        tax("-100.00", Some("-120.00"), None, "20.00"),
        amount("-20.00")
    );
    assert_eq!(
        tax("120.00", Some("100.00"), None, "-20.00"),
        amount("20.00")
    );
    assert_eq!(
        tax("-120.00", Some("-100.00"), None, "-20.00"),
        amount("20.00")
    );
    // So does the taxable base, which has the direction of the credit note.
    assert_eq!(
        tax("100.00", None, Some("120.00"), "-20.00"),
        amount("-20.00")
    );
    assert_eq!(
        tax("120.00", None, Some("-100.00"), "-20.00"),
        amount("20.00")
    );
    // Without them, the printed signs have to agree.
    assert_eq!(tax("120.00", None, None, "20.00"), amount("20.00"));
    assert_eq!(tax("-120.00", None, None, "20.00"), amount("20.00"));
    assert_eq!(tax("-120.00", None, None, "-20.00"), amount("20.00"));
    assert_eq!(
        tax("100.00", None, None, "-20.00"),
        Err(AmountError::UnclearTaxSigns)
    );
}

#[test]
fn an_invoice_keeps_its_signs() {
    let doc = invoice(json!({"currency": "EUR", "invoice_details": {
        "tax_breakdown": [{"rate": "20", "taxable_amount": "-5.00", "tax_amount": "-1.00"}]}}));
    let (_, _, taxes) = draft_amounts(&doc, InvoiceKind::Invoice, "10.00", "EUR").unwrap();
    assert_eq!(taxes[0].amount.as_ref().unwrap().amount, "-1.00");
}

#[test]
fn a_printed_account_is_not_sent_if_nobody_transfers_the_amount() {
    let iban = "AT611904300234573201";
    let doc = |method: &str, review: serde_json::Value| {
        invoice(json!({
            "payment_review": {"fields": review},
            "invoice_details": {"fields": {"payment_method": method}, "accounts": [{"iban": iban}]}
        }))
    };
    for method in ["direct_debit", "paid"] {
        assert!(reviewed_payment(&doc(method, json!({}))).is_none());
        let confirmed = reviewed_payment(&doc(method, json!({"iban": iban}))).unwrap();
        assert_eq!(confirmed.iban.as_deref(), Some(iban));
    }
    assert!(reviewed_payment(&doc("transfer", json!({}))).is_some());
}
