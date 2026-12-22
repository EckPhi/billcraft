use super::*;
use serde_json::json;

#[test]
fn exact_amounts_blanks_and_iban_validation() {
    for (raw, expected) in [
        ("1.234,56", "1234.56"),
        ("1234.56", "1234.56"),
        ("1.234.567,89", "1234567.89"),
        ("1234,56", "1234.56"),
        ("12.3", "12.30"),
        ("123.456.789.012,34", "123456789012.34"),
    ] {
        assert_eq!(normalize("amount", raw).as_deref(), Some(expected), "{raw}");
    }
    for raw in [
        "",
        "1.234",
        ".123,45",
        "1234.567,89",
        "1..234,56",
        "1.23,45",
        "1,234.56",
        "1.234.567.890.123,45",
    ] {
        assert_eq!(normalize("amount", raw), None, "{raw}");
    }
    assert_eq!(
        normalize("iban", "at61 1904\t3002 3457\u{a0}3201"),
        Some("AT611904300234573201".into())
    );
    assert_eq!(normalize("iban", "AT61 1904 3002 3457 3202"), None);
}

#[test]
fn missing_evidence_is_never_agreement() {
    let mut instruction = Instruction::new(1, "Zahlungsanweisung".into());
    instruction.printed.insert(
        "amount".into(),
        Candidate::printed("blank", "", "Betrag", 1),
    );
    instruction
        .qr
        .insert("amount".into(), Candidate::decoded("amount", "12.30", 1));
    assert_eq!(instruction.comparison("amount"), "qr_only");
    instruction.printed.insert(
        "amount".into(),
        Candidate::printed("value", "12,30", "Betrag 12,30", 1),
    );
    assert_eq!(instruction.comparison("amount"), "agreement");
    instruction.printed.insert(
        "amount".into(),
        Candidate::printed("value", "11,00", "Betrag 11,00", 1),
    );
    assert_eq!(instruction.comparison("amount"), "conflict");
}

#[test]
fn manual_patch_preserves_clears_and_rejects_stale_saves() {
    let mut review = Review::default();
    review
        .apply(0, &json!({"fields":{"payee":"My payee","amount":null}}))
        .unwrap();
    assert_eq!(review.revision, 1);
    assert_eq!(review.fields["amount"], None);
    assert!(review
        .apply(0, &json!({"fields":{"payee":"stale"}}))
        .is_err());
    assert_eq!(review.fields["payee"].as_deref(), Some("My payee"));
    assert!(review
        .apply(1, &json!({"fields":{"unexpected":"x"}}))
        .is_err());
}

#[test]
fn epc_parser_preserves_absent_amount_and_reference_kind() {
    let code = b"BCD\r\n002\r\n1\r\nSCT\r\n\r\nExample\r\nAT611904300234573201\r\n\r\n\r\nRF18539007547034";
    let parsed = qr::parse_epc(code, 1).unwrap();
    assert!(!parsed.contains_key("amount"));
    assert_eq!(parsed["currency"].value.as_deref(), Some("EUR"));
    assert_eq!(parsed["reference"].raw, "RF18539007547034");
    assert!(!parsed.contains_key("remittance"));
    assert!(qr::parse_epc(b"https://example.com", 1).is_err());
    assert!(qr::parse_epc(b"BCD\n999\n1\nSCT", 1).is_err());
}

#[test]
fn provider_fields_require_page_and_quote_support() {
    let input = include_str!("../../tests/fixtures/payment-slips/standalone.json");
    let mut response: serde_json::Value = serde_json::from_str(input).unwrap();
    let analysis = provider::parse_response(&response, 1).unwrap();
    assert_eq!(analysis.classification, "standalone_slip");
    assert_eq!(analysis.instructions[0].printed["amount"].state, "blank");
    assert_eq!(
        analysis.instructions[0].printed["iban"].value.as_deref(),
        Some("AT611904300234573201")
    );
    let mut annotation: serde_json::Value =
        serde_json::from_str(response["document_annotation"].as_str().unwrap()).unwrap();
    annotation["instructions"][0]["fields"]["payee"]["raw"] = json!("Invented payee");
    response["document_annotation"] = json!(annotation.to_string());
    let analysis = provider::parse_response(&response, 1).unwrap();
    assert_eq!(
        analysis.instructions[0].printed["payee"].state,
        "unsupported"
    );
    assert!(analysis.instructions[0].printed["payee"].value.is_none());
    assert_eq!(
        provider::parse_response(&response, 2)
            .unwrap()
            .classification,
        "uncertain"
    );
}

#[test]
fn mistral_keeps_invalid_values_with_printed_evidence() -> anyhow::Result<()> {
    for (field, label, raw) in [
        ("iban", "IBAN", "AT25190430023457320"),
        ("iban", "IBAN", "AT87A904300234573201"),
        ("amount", "Betrag", ".123,45"),
        ("amount", "Betrag", "1234.567,89"),
    ] {
        let mut response: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/payment-slips/standalone.json"
        ))?;
        let mut annotation: Value =
            serde_json::from_str(response["document_annotation"].as_str().unwrap())?;
        let quote = format!("{label}: {raw}");
        response["pages"][0]["markdown"] = json!(format!("Zahlungsanweisung\n{quote}"));
        annotation["instructions"][0]["fields"][field] =
            json!({"state":"value","raw":raw,"quote":quote});
        response["document_annotation"] = json!(annotation.to_string());
        let analysis = provider::parse_response(&response, 1)?;
        let candidate = &analysis.instructions[0].printed[field];
        assert_eq!(candidate.state, "invalid", "{raw}");
        assert_eq!(candidate.value, None);
        assert_eq!(candidate.raw, raw);
        assert_eq!(candidate.evidence.quote, quote);
        assert_eq!(candidate.evidence.page, 1);
    }
    Ok(())
}

#[test]
fn stored_review_and_analysis_are_independent_and_org_scoped() -> anyhow::Result<()> {
    use std::sync::Arc;
    let dir = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(dir.path())?);
    let org = store.org("").id;
    let doc: crate::model::Document = serde_json::from_value(
        json!({"id":"pay", "org_id":org,"type":"invoice","date":"2026-12-01","provider":"scan","pdf_file":"","created_at":"2026-12-01T00:00:00Z","amount":999.0}),
    )?;
    let doc = store
        .store_document(doc, b"%PDF-1.7 fixture")
        .map_err(|_| anyhow::anyhow!("intake"))?;
    let before = store.read(|s| s.documents[0].clone());
    let review = store.patch_payment_review(
        &org,
        &doc.id,
        0,
        &json!({"fields":{"amount":"12.30","reference":null}}),
    )?;
    assert_eq!(review.revision, 1);
    let a = provider::parse_response(
        &serde_json::from_str(include_str!(
            "../../tests/fixtures/payment-slips/standalone.json"
        ))?,
        1,
    )?;
    store.save_payment_analysis(&org, &doc.pdf_sha256, "test", &a)?;
    assert!(store
        .payment_job("other", &doc.pdf_sha256, "test")?
        .is_none());
    assert!(store
        .patch_payment_review("other", &doc.id, 1, &json!({"fields":{}}))
        .is_err());
    assert!(store
        .patch_payment_review(&org, &doc.id, 0, &json!({"fields":{"amount":"15.00"}}))
        .is_err());
    let after = store.read(|s| s.documents[0].clone());
    assert_eq!(before.amount, after.amount);
    assert_eq!(before.exports, after.exports);
    assert_eq!(before.status, after.status);
    assert_eq!(before.tags, after.tags);
    assert_eq!(after.payment_review.unwrap().fields["reference"], None);
    drop(store);
    let store = crate::store::Store::open(dir.path())?;
    assert_eq!(
        store.read(|s| s.documents[0].payment_review.as_ref().unwrap().revision),
        1
    );
    Ok(())
}

#[test]
fn local_decoder_reads_actual_qr_pixels() -> anyhow::Result<()> {
    let decoded = qr::decode_image(
        include_bytes!("../../tests/fixtures/payment-slips/epc-qr.png"),
        2,
    )?;
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded[0].qr["amount"].value.as_deref(), Some("15.00"));
    assert_eq!(decoded[0].evidence.page, 2);
    assert!(decoded[0].evidence.region.is_some());
    Ok(())
}

#[tokio::test]
async fn pdf_evidence_and_conflicting_qr_are_independent() -> anyhow::Result<()> {
    // Mandatory in this targeted test, unlike legacy optional OCR smoke tests.
    let pdf = include_bytes!("../../tests/fixtures/payment-slips/conflict.pdf");
    assert_eq!(qr::page_count(pdf).await?, 2);
    let image = qr::render_page(pdf, 2).await?;
    let decoded = qr::decode_image(&image, 2)?;
    assert_eq!(decoded.len(), 1);
    let mut analysis = provider::parse_response(
        &serde_json::from_str(include_str!(
            "../../tests/fixtures/payment-slips/standalone.json"
        ))?,
        1,
    )?;
    analysis.pages = 2;
    analysis.classification = "attached_slip".into();
    analysis.instructions[0].evidence.page = 2;
    analysis.instructions[0].printed.insert(
        "amount".into(),
        Candidate::printed("value", "12,30", "Betrag: 12,30", 2),
    );
    let original_code = decoded[0].qr_code.clone().unwrap();
    worker::attach_codes(&mut analysis, decoded);
    assert_eq!(
        analysis.instructions[0].qr_code.as_ref(),
        Some(&original_code)
    );
    assert_eq!(analysis.instructions[0].comparison("amount"), "conflict");
    assert_eq!(
        analysis.instructions[0].qr["amount"].value.as_deref(),
        Some("15.00")
    );
    Ok(())
}

#[test]
fn provider_classification_is_not_inferred_from_qr_and_regions_are_bounded() -> anyhow::Result<()> {
    let mut response: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/payment-slips/standalone.json"
    ))?;
    response["document_annotation"] =
        json!({"classification":"ordinary_invoice","instructions":[]})
            .to_string()
            .into();
    let mut analysis = provider::parse_response(&response, 1)?;
    worker::attach_codes(
        &mut analysis,
        qr::decode_image(
            include_bytes!("../../tests/fixtures/payment-slips/epc-qr.png"),
            1,
        )?,
    );
    assert_eq!(analysis.classification, "ordinary_invoice");
    assert!(analysis.instructions[0].printed.is_empty());
    assert!(analysis.instructions[0].warnings[0].contains("not paired"));
    Ok(())
}

#[test]
fn changed_printed_evidence_has_a_new_identity() -> anyhow::Result<()> {
    let mut response: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/payment-slips/standalone.json"
    ))?;
    let before = provider::parse_response(&response, 1)?;
    let mut annotation: Value =
        serde_json::from_str(response["document_annotation"].as_str().unwrap())?;
    response["pages"][0]["markdown"] =
        json!("Zahlungsanweisung\nEmpfänger: Different\nIBAN: AT61 1904 3002 3457 3201\nBetrag:");
    annotation["instructions"][0]["fields"]["payee"] =
        json!({"state":"value","raw":"Different","quote":"Empfänger: Different"});
    response["document_annotation"] = json!(annotation.to_string());
    let after = provider::parse_response(&response, 1)?;
    assert_ne!(before.instructions[0].id, after.instructions[0].id);
    Ok(())
}

#[test]
fn deleted_jobs_are_not_claimed_and_inflight_results_finish_safely() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = crate::store::Store::open(dir.path())?;
    let org = store.org("").id;
    let doc = serde_json::from_value(
        json!({"id":"trash","org_id":org,"type":"invoice","date":"","provider":"scan","pdf_file":"","created_at":"2026-12-01T00:00:00Z"}),
    )?;
    let doc = store.add_document(doc, b"%PDF-1.7 trash").unwrap();
    store.queue_payment(&org, &doc.pdf_sha256, "test", false)?;
    let jobs = store.pending_payments()?;
    store.update_documents(|s| s.documents[0].deleted_at = Some(chrono::Utc::now()))?;
    assert!(!store.claim_payment(&jobs[0])?);
    let a = provider::parse_response(
        &serde_json::from_str(include_str!(
            "../../tests/fixtures/payment-slips/standalone.json"
        ))?,
        1,
    )?;
    store.save_payment_analysis(&org, &doc.pdf_sha256, "test", &a)?;
    assert_eq!(
        store
            .payment_job(&org, &doc.pdf_sha256, "test")?
            .unwrap()
            .status,
        "completed"
    );
    Ok(())
}

#[test]
fn restored_settings_and_unsupported_substrings_cannot_authorize_suggestions() -> anyhow::Result<()>
{
    assert!(Settings {
        enabled: true,
        region: String::new(),
        key_env: "BC_MISTRAL_KEY".into(),
        ..Default::default()
    }
    .validate()
    .is_err());
    assert!(Settings {
        enabled: true,
        region: "eu".into(),
        key_env: "PATH".into(),
        ..Default::default()
    }
    .key()
    .is_none());
    let mut response: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/payment-slips/standalone.json"
    ))?;
    let mut annotation: Value =
        serde_json::from_str(response["document_annotation"].as_str().unwrap())?;
    annotation["instructions"][0]["label"] = json!("IBAN");
    response["document_annotation"] = json!(annotation.to_string());
    assert_eq!(
        provider::parse_response(&response, 1)?.classification,
        "uncertain"
    );
    annotation["instructions"][0]["label"] = json!("Zahlungsanweisung");
    annotation["instructions"][0]["fields"]["amount"] =
        json!({"state":"value","raw":"12.30","quote":"Betrag: 112.30"});
    response["pages"][0]["markdown"] = json!("Zahlungsanweisung\nBetrag: 112.30");
    response["document_annotation"] = json!(annotation.to_string());
    assert!(
        provider::parse_response(&response, 1)?.instructions[0].printed["amount"]
            .value
            .is_none()
    );
    Ok(())
}

#[test]
fn per_field_sources_survive_other_adoptions_but_manual_clears_remove_them() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = crate::store::Store::open(dir.path())?;
    let org = store.org("").id;
    let config = store.org("").payment_ocr;
    let doc = serde_json::from_value(
        json!({"id":"sources","org_id":org,"type":"invoice","date":"","provider":"scan","pdf_file":"","created_at":"2026-12-01T00:00:00Z"}),
    )?;
    let doc = store.add_document(doc, b"%PDF-1.7 sources").unwrap();
    let mut analysis = provider::parse_response(
        &serde_json::from_str(include_str!(
            "../../tests/fixtures/payment-slips/standalone.json"
        ))?,
        1,
    )?;
    let first = analysis.instructions[0].id.clone();
    let mut second = Instruction::new(1, "Second form".into());
    let mut amount = Candidate::printed("value", "15,00", "Betrag: 15,00", 1);
    amount.value = normalize("amount", "15,00");
    second.printed.insert("amount".into(), amount);
    second.bind_identity();
    let second_id = second.id.clone();
    analysis.instructions.push(second);
    store.save_payment_analysis(&org, &doc.pdf_sha256, &config.fingerprint(), &analysis)?;
    let review = store.patch_payment_review(&org,&doc.id,0,&json!({"fields":{"payee":"Example","amount":"15.00"},"adoptions":{"payee":first,"amount":second_id}}))?;
    assert_ne!(review.sources["payee"].id, review.sources["amount"].id);
    let review = store.patch_payment_review(
        &org,
        &doc.id,
        1,
        &json!({"fields":{"amount":null},"adoptions":{}}),
    )?;
    assert!(review.sources.contains_key("payee"));
    assert!(!review.sources.contains_key("amount"));
    analysis.instructions[0]
        .printed
        .get_mut("payee")
        .unwrap()
        .raw = "Changed".into();
    analysis.instructions[0].bind_identity();
    store.save_payment_analysis(&org, &doc.pdf_sha256, &config.fingerprint(), &analysis)?;
    assert!(store
        .patch_payment_review(
            &org,
            &doc.id,
            2,
            &json!({"fields":{"payee":"Example"},"adoptions":{"payee":first}})
        )
        .is_err());
    Ok(())
}

#[test]
fn attached_slip_keeps_page_evidence_and_never_uses_invoice_total() -> anyhow::Result<()> {
    let mut response: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/payment-slips/standalone.json"
    ))?;
    let mut annotation: Value =
        serde_json::from_str(response["document_annotation"].as_str().unwrap())?;
    annotation["classification"] = json!("attached_slip");
    annotation["instructions"][0]["page"] = json!(2);
    response["pages"][0]["index"] = json!(1);
    response["pages"].as_array_mut().unwrap().insert(
        0,
        json!({"index":0,"markdown":"Invoice total: 999,00 EUR","blocks":[]}),
    );
    response["document_annotation"] = json!(annotation.to_string());
    let a = provider::parse_response(&response, 2)?;
    assert_eq!(a.classification, "attached_slip");
    assert_eq!(a.instructions[0].evidence.page, 2);
    assert_eq!(a.instructions[0].printed["amount"].state, "blank");
    response["pages"][1]["markdown"] = json!("Zahlungsanweisung\nInvoice total: 999,00 EUR");
    annotation["instructions"][0]["fields"]["amount"] =
        json!({"state":"value","raw":"999,00","quote":"Invoice total: 999,00 EUR"});
    response["document_annotation"] = json!(annotation.to_string());
    assert!(
        provider::parse_response(&response, 2)?.instructions[0].printed["amount"]
            .value
            .is_none()
    );
    Ok(())
}

#[test]
fn partial_amount_tokens_are_not_supported_payment_values() -> anyhow::Result<()> {
    for (page_text, quote, raw) in [
        ("Betrag: 12,30", "Betrag: 12,30", "12"),
        ("Betrag: 12,30", "Betrag: 12,30", "30"),
        ("Betrag: 112,30", "12,30", "12,30"),
        (
            "Rechnungsbetrag EUR 999,00",
            "Rechnungsbetrag EUR 999,00",
            "999,00",
        ),
    ] {
        let mut response: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/payment-slips/standalone.json"
        ))?;
        let mut annotation: Value =
            serde_json::from_str(response["document_annotation"].as_str().unwrap())?;
        response["pages"][0]["markdown"] = json!(format!("Zahlungsanweisung\n{page_text}"));
        annotation["instructions"][0]["fields"]["amount"] =
            json!({"state":"value","raw":raw,"quote":quote});
        response["document_annotation"] = json!(annotation.to_string());
        assert!(
            provider::parse_response(&response, 1)?.instructions[0].printed["amount"]
                .value
                .is_none(),
            "{page_text} / {raw}"
        );
    }
    Ok(())
}

#[test]
fn mistral_requires_quotes_inside_the_specific_slip() -> anyhow::Result<()> {
    let mut response: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/payment-slips/standalone.json"
    ))?;
    let mut annotation: Value =
        serde_json::from_str(response["document_annotation"].as_str().unwrap())?;
    annotation["classification"] = json!("attached_slip");
    annotation["instructions"][0]["fields"]["amount"] =
        json!({"state":"value","raw":"999,00","quote":"Betrag: 999,00 EUR"});
    response["document_annotation"] = json!(annotation.to_string());
    for markdown in [
        "Rechnung\nBetrag: 999,00 EUR\n# Zahlungsanweisung\nBetrag:",
        "# Zahlungsanweisung\nBetrag:\nRechnung\nBetrag: 999,00 EUR",
        "# Zahlungsanweisung\nBetrag:\n# Zahlschein\nBetrag: 999,00 EUR",
        "# Zahlungsanweisung\nBetrag:\n# Zahlungsanweisung\nBetrag: 999,00 EUR",
    ] {
        response["pages"][0]["markdown"] = json!(markdown);
        let analysis = provider::parse_response(&response, 1)?;
        assert_eq!(
            analysis.instructions[0].printed["amount"].state,
            "unsupported"
        );
    }
    annotation["instructions"][0]["fields"]["amount"] =
        json!({"state":"blank","raw":"","quote":"Betrag:"});
    response["document_annotation"] = json!(annotation.to_string());
    response["pages"][0]["markdown"] =
        json!("Rechnung\nBetrag: 999,00 EUR\n# Zahlungsanweisung\nBetrag:");
    let analysis = provider::parse_response(&response, 1)?;
    assert_eq!(analysis.instructions[0].printed["amount"].state, "blank");
    Ok(())
}

fn swiss_fixture(
    iban: &str,
    currency: &str,
    amount: &str,
    kind: &str,
    reference: &str,
    message: &str,
) -> String {
    [
        "SPC",
        "0200",
        "1",
        iban,
        "S",
        "Example AG",
        "Teststrasse",
        "1",
        "3000",
        "Bern",
        "CH",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        amount,
        currency,
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        kind,
        reference,
        message,
        "EPD",
    ]
    .join("\n")
}

fn observe(payload: Option<&[u8]>) -> Instruction {
    qr::observe(
        payload,
        Evidence {
            page: 3,
            quote: "QR code".into(),
            region: Some([0.25, 0.5, 0.5, 0.75]),
        },
    )
}

#[test]
fn qr_observations_preserve_bytes_and_distinguish_non_payment_outcomes() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use qr::Status;
    let original = b"BCD\r\n002\r\n2\r\nSCT\r\n\r\nFran\xe7ois\r\nAT611904300234573201";
    let instruction = observe(Some(original));
    assert_eq!(instruction.qr["payee"].raw, "François");
    assert!(!instruction.qr.contains_key("amount"));
    let encoded = serde_json::to_string(&instruction).unwrap();
    let decoded: Instruction = serde_json::from_str(&encoded).unwrap();
    let code = decoded.qr_code.unwrap();
    assert_eq!(code.status, Status::Epc);
    assert_eq!(
        STANDARD.decode(code.payload_base64.unwrap()).unwrap(),
        original
    );
    assert_eq!(code.evidence.region, instruction.evidence.region);
    assert_eq!(code.evidence.page, 3);

    for (payload, expected) in [
        (
            Some(b"https://example.invalid".as_slice()),
            Status::Unrelated,
        ),
        (Some(b"BCD\n999\n1\nSCT"), Status::Unsupported),
        (Some(b"SPC\n0201\n1"), Status::Unsupported),
        (
            Some(b"BCD\n002\n1\nSCT\n\nExample\nAT611904300234573202"),
            Status::Invalid,
        ),
        (
            Some(b"BCD\n002\n1\nSCT\n\nExample\nAT611904300234573201\nEUR1 0.00"),
            Status::Invalid,
        ),
        (None, Status::Unreadable),
    ] {
        let instruction = observe(payload);
        assert!(instruction.qr.is_empty());
        let code = instruction.qr_code.unwrap();
        assert_eq!(code.status, expected);
        assert_eq!(code.payload_base64.is_some(), payload.is_some());
    }
}

#[test]
fn swiss_qr_validates_reference_coupling_and_notification() {
    use qr::Status;
    const QR_IBAN: &str = "CH4431999123000889012";
    const IBAN: &str = "CH9300762011623852957";
    const QRR: &str = "210000000003139471430009017";
    const RF: &str = "RF18539007547034";
    for (iban, currency, amount, kind, reference, message, expected) in [
        (QR_IBAN, "CHF", "", "QRR", QRR, "", Status::Swiss),
        (IBAN, "EUR", "25.50", "SCOR", RF, "", Status::Swiss),
        (IBAN, "CHF", "", "NON", "", "Invoice 42", Status::Swiss),
        (QR_IBAN, "EUR", "", "QRR", QRR, "", Status::Unsupported),
        (
            QR_IBAN,
            "CHF",
            "",
            "QRR",
            "210000000003139471430009018",
            "",
            Status::Invalid,
        ),
        (IBAN, "CHF", "", "QRR", QRR, "", Status::Invalid),
        (QR_IBAN, "CHF", "", "NON", "", "", Status::Invalid),
        (
            IBAN,
            "CHF",
            "",
            "SCOR",
            "RF19539007547034",
            "",
            Status::Invalid,
        ),
        (
            IBAN,
            "CHF",
            "0.00",
            "NON",
            "",
            "DO NOT USE FOR PAYMENT",
            Status::Notification,
        ),
        (IBAN, "CHF", "0.00", "NON", "", "", Status::Invalid),
        (IBAN, "CHF", "1.0", "NON", "", "", Status::Invalid),
    ] {
        let payload = swiss_fixture(iban, currency, amount, kind, reference, message);
        let instruction = observe(Some(payload.as_bytes()));
        assert_eq!(
            instruction.qr_code.unwrap().status,
            expected,
            "{kind} {reference} {amount}"
        );
        if expected == Status::Swiss {
            assert_eq!(instruction.qr["payee"].raw, "Example AG");
            assert_eq!(instruction.qr["iban"].raw, iban);
            assert_eq!(instruction.qr["currency"].raw, currency);
            assert_eq!(
                instruction.qr.get("amount").map(|c| c.raw.as_str()),
                (!amount.is_empty()).then_some(amount)
            );
            assert_eq!(
                instruction.qr.get("reference").map(|c| c.raw.as_str()),
                (!reference.is_empty()).then_some(reference)
            );
        } else {
            assert!(instruction.qr.is_empty());
        }
    }
}

#[test]
fn qr_pixels_survive_rotation_degradation_and_swiss_cross() -> anyhow::Result<()> {
    for (bytes, status, currency) in [
        (
            include_bytes!("../../tests/fixtures/payment-slips/qr-rotated.png").as_slice(),
            qr::Status::Epc,
            "EUR",
        ),
        (
            include_bytes!("../../tests/fixtures/payment-slips/qr-degraded.jpg").as_slice(),
            qr::Status::Epc,
            "EUR",
        ),
        (
            include_bytes!("../../tests/fixtures/payment-slips/swiss-qr.png").as_slice(),
            qr::Status::Swiss,
            "CHF",
        ),
    ] {
        let codes = qr::decode_image(bytes, 1)?;
        assert_eq!(codes.len(), 1);
        assert_eq!(codes[0].qr_code.as_ref().unwrap().status, status);
        assert_eq!(codes[0].qr["currency"].raw, currency);
    }
    let damaged = qr::decode_image(
        include_bytes!("../../tests/fixtures/payment-slips/qr-unreadable.png"),
        1,
    )?;
    assert_eq!(damaged.len(), 1);
    assert_eq!(
        damaged[0].qr_code.as_ref().unwrap().status,
        qr::Status::Unreadable
    );
    assert!(damaged[0].qr.is_empty());
    Ok(())
}

#[tokio::test]
async fn local_scan_reads_multiple_codes_alongside_native_pdf_text() -> anyhow::Result<()> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let pdf = include_bytes!("../../tests/fixtures/payment-slips/qr-multiple.pdf");
    let extracted = crate::pdf_text::extract(pdf, &worker::tools(), &Default::default()).await;
    assert!(extracted.text.contains("Rechnung Nr. TEST-001"));
    assert_eq!(extracted.ocr_pages, 0);
    let analysis = worker::analyze(
        pdf,
        &Settings::default(),
        None,
        |_| panic!("unexpected OCR operation"),
        &|| panic!("unexpected OCR permission check"),
        &|_| panic!("unexpected OCR page reservation"),
    )
    .await?;
    assert_eq!(analysis.instructions.len(), 3);
    for (kind, expected) in [
        (qr::Status::Epc, "BCD"),
        (qr::Status::Swiss, "SPC"),
        (qr::Status::Unrelated, "https://example.invalid/invoice"),
    ] {
        let matched: Vec<_> = analysis
            .instructions
            .iter()
            .filter(|i| i.qr_code.as_ref().unwrap().status == kind)
            .collect();
        assert_eq!(matched.len(), 1);
        let observation = matched[0].qr_code.as_ref().unwrap();
        assert_eq!(observation.evidence.page, 1);
        assert_eq!(observation.evidence.region, matched[0].evidence.region);
        let payload = STANDARD.decode(observation.payload_base64.as_ref().unwrap())?;
        assert!(payload.starts_with(expected.as_bytes()));
        assert_eq!(matched[0].qr.is_empty(), kind == qr::Status::Unrelated);
    }
    let mut bounds: Vec<_> = analysis
        .instructions
        .iter()
        .map(|i| i.evidence.region.unwrap())
        .collect();
    bounds.sort_by(|a, b| a[0].total_cmp(&b[0]));
    assert!(bounds.windows(2).all(|pair| pair[0][2] < pair[1][0]));
    Ok(())
}

#[tokio::test]
async fn provider_permission_failure_preserves_local_qr() -> anyhow::Result<()> {
    let img = include_bytes!("../../tests/fixtures/payment-slips/epc-qr.png");
    let pdf = crate::scan::image_to_pdf(img)?;
    let settings = Settings {
        enabled: true,
        provider: Provider::Docling,
        docling_endpoint: "http://localhost:5001".into(),
        docling_version: "test".into(),
        ..Default::default()
    };
    let analysis = worker::analyze(
        &pdf,
        &settings,
        None,
        |_| panic!("unexpected OCR operation"),
        &|| anyhow::bail!("test permission denied"),
        &|_| panic!("unexpected OCR page reservation"),
    )
    .await?;
    assert!(analysis.partial);
    assert!(analysis
        .warnings
        .iter()
        .any(|w| w.contains("test permission denied")));
    assert_eq!(analysis.instructions[0].qr["amount"].raw, "15.00");
    Ok(())
}

#[test]
fn qr_iban_national_format_is_required_in_addition_to_checksum() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    for (iban, expected) in [
        ("AT611904300234573201", qr::Status::Epc),
        ("AT25190430023457320", qr::Status::Invalid),
        ("AT87A904300234573201", qr::Status::Invalid),
    ] {
        assert_eq!(
            normalize("iban", iban).is_some(),
            expected == qr::Status::Epc,
            "{iban}"
        );
        let payload = format!("BCD\n002\n1\nSCT\n\nExample\n{iban}");
        let instruction = observe(Some(payload.as_bytes()));
        let code = instruction.qr_code.unwrap();
        assert_eq!(code.status, expected, "{iban}");
        assert_eq!(
            code.payload_base64,
            Some(STANDARD.encode(payload.as_bytes()))
        );
        assert_eq!(
            instruction.qr.contains_key("iban"),
            expected == qr::Status::Epc
        );
        if expected == qr::Status::Invalid {
            assert!(instruction.qr.is_empty());
        }
    }
    for iban in ["at611904300234573201", "AT61 1904 3002 3457 3201"] {
        let payload = format!("BCD\n002\n1\nSCT\n\nExample\n{iban}");
        assert!(qr::parse_epc(payload.as_bytes(), 1).is_err());
    }
}

#[test]
fn swiss_qr_keeps_payment_fields_when_optional_suffix_is_malformed() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let core = swiss_fixture(
        "CH9300762011623852957",
        "CHF",
        "15.00",
        "NON",
        "",
        "Invoice 42",
    );
    let mut overlong_procedure = b"\n\n".to_vec();
    overlong_procedure.extend(std::iter::repeat_n(b'X', 101));
    for suffix in [overlong_procedure.as_slice(), b"\n\xff"] {
        let payload = [core.as_bytes(), suffix].concat();
        let instruction = observe(Some(&payload));
        let code = instruction.qr_code.unwrap();
        assert_eq!(code.status, qr::Status::Swiss);
        assert_eq!(
            STANDARD.decode(code.payload_base64.unwrap()).unwrap(),
            payload
        );
        assert_eq!(instruction.qr["amount"].raw, "15.00");
        assert!(instruction
            .warnings
            .iter()
            .any(|w| w.contains("malformed additional data")));
    }

    let payload = core.replace('\n', "\r\n") + "\r\n//S1/10/42";
    let instruction = observe(Some(payload.as_bytes()));
    assert_eq!(instruction.qr_code.unwrap().status, qr::Status::Swiss);
    assert!(instruction.warnings.is_empty());
    let bad_payment_data = core.replace("15.00", "invalid") + "\n//S1/10/42";
    let instruction = observe(Some(bad_payment_data.as_bytes()));
    assert_eq!(instruction.qr_code.unwrap().status, qr::Status::Invalid);
    assert!(instruction.qr.is_empty());
}

#[tokio::test]
async fn local_qr_retry_preserves_cached_printed_evidence() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = crate::store::Store::open(dir.path())?;
    let org = store.org("").id;
    let settings = Settings::default();
    let fingerprint = settings.fingerprint();
    let pdf = include_bytes!("../../tests/fixtures/payment-slips/conflict.pdf");
    let doc = serde_json::from_value(
        json!({"id":"retry","org_id":org,"type":"invoice","date":"","provider":"scan","pdf_file":"","created_at":"2026-12-01T00:00:00Z"}),
    )?;
    let doc = store.add_document(doc, pdf).unwrap();

    let mut previous = provider::parse_response(
        &serde_json::from_str(include_str!(
            "../../tests/fixtures/payment-slips/standalone.json"
        ))?,
        1,
    )?;
    previous.pages = 2;
    previous.classification = "attached_slip".into();
    let slip = &mut previous.instructions[0];
    slip.evidence.page = 2;
    slip.printed.insert(
        "amount".into(),
        Candidate::printed("value", "12,30", "Betrag: 12,30", 2),
    );
    slip.qr
        .insert("amount".into(), Candidate::decoded("amount", "27.00", 2));
    previous
        .instructions
        .push(observe(Some(b"https://example.invalid/old")));
    store.save_payment_analysis(&org, &doc.pdf_sha256, &fingerprint, &previous)?;

    let local = worker::analyze(
        pdf,
        &settings,
        None,
        |_| panic!("unexpected OCR operation"),
        &|| panic!("unexpected OCR permission check"),
        &|_| panic!("unexpected OCR page reservation"),
    )
    .await?;
    // Repeated retries retain the one printed source and replace the old QR observations.
    for _ in 0..2 {
        store.queue_payment(&org, &doc.pdf_sha256, &fingerprint, true)?;
        store.save_payment_analysis(&org, &doc.pdf_sha256, &fingerprint, &local)?;
        let cached = store
            .payment_job(&org, &doc.pdf_sha256, &fingerprint)?
            .unwrap()
            .analysis
            .unwrap();
        assert_eq!(cached.classification, "attached_slip");
        assert_eq!(cached.instructions.len(), 1);
        let source = &cached.instructions[0];
        assert_eq!(source.printed["amount"].raw, "12,30");
        assert_eq!(source.qr["amount"].raw, "15.00");
        assert_eq!(source.comparison("amount"), "conflict");
        assert!(cached
            .warnings
            .iter()
            .any(|w| w.contains("cached printed OCR")));
    }
    store.save_payment_analysis(&org, &doc.pdf_sha256, "different-provider", &local)?;
    let uncached = store
        .payment_job(&org, &doc.pdf_sha256, "different-provider")?
        .unwrap()
        .analysis
        .unwrap();
    assert!(uncached.instructions.iter().all(|i| i.printed.is_empty()));
    Ok(())
}

#[test]
fn qr_location_is_only_a_crop_hint_and_evidence_uses_the_detected_position() -> anyhow::Result<()> {
    use image::{DynamicImage, GrayImage, ImageFormat, Luma};
    use std::io::Cursor;
    let qr_image = image::load_from_memory(include_bytes!(
        "../../tests/fixtures/payment-slips/epc-qr.png"
    ))?
    .into_luma8();
    let mut page = GrayImage::from_pixel(1000, 1000, Luma([255]));
    image::imageops::replace(&mut page, &qr_image, 500, 140);
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::ImageLuma8(page).write_to(&mut bytes, ImageFormat::Png)?;
    let hint = qr::Location {
        page: 1,
        region: [0.50, 0.14, 0.92, 0.56],
    };
    let result = qr::decode_locations(bytes.get_ref(), 1, std::slice::from_ref(&hint), vec![])?;
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].qr_code.as_ref().unwrap().status, qr::Status::Epc);
    let detected = result[0].evidence.region.unwrap();
    assert!(detected[0] >= 0.50 && detected[1] >= 0.14);
    assert_ne!(detected, hint.region);
    let bad_hint = qr::Location {
        page: 1,
        region: [0.01, 0.01, 0.08, 0.08],
    };
    assert!(qr::decode_locations(bytes.get_ref(), 1, &[bad_hint], vec![])?.is_empty());
    assert_eq!(
        qr::decode_locations(bytes.get_ref(), 1, &[hint], result)?.len(),
        1
    );
    Ok(())
}

#[test]
fn structured_append_fragment_is_inspectable_without_payment_candidates() -> anyhow::Result<()> {
    let grid = include_bytes!("../../tests/fixtures/payment-slips/qr-structured-append.png");
    let payload = b"BCD\n002\n1\nSCT\n\nExample\nAT611904300234573201";
    assert!(!qr::parse_epc(payload, 1)?.is_empty());
    let codes = qr::decode_image(grid, 1)?;
    assert_eq!(codes.len(), 1);
    let code = codes[0].qr_code.as_ref().unwrap();
    assert_eq!(code.status, qr::Status::Unsupported);
    assert_eq!(
        code.payload_base64,
        Some(base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            payload
        ))
    );
    assert!(codes[0].qr.is_empty());
    Ok(())
}

#[tokio::test]
async fn broad_qr_hint_recovers_a_payment_code_beside_an_existing_url() -> anyhow::Result<()> {
    let pdf = include_bytes!("../../tests/fixtures/payment-slips/qr-multiple.pdf");
    let page = qr::render_page(pdf, 1).await?;
    let mut codes = qr::decode_image(&page, 1)?;
    codes.retain(|code| {
        code.qr_code
            .as_ref()
            .is_some_and(|code| code.status == qr::Status::Unrelated)
    });
    assert_eq!(codes.len(), 1);
    let hint = qr::Location {
        page: 1,
        region: [0.02, 0.39, 0.98, 0.65],
    };
    let [x1, y1, x2, y2] = codes[0].evidence.region.unwrap();
    assert!((hint.region[0]..=hint.region[2]).contains(&((x1 + x2) / 2.0)));
    assert!((hint.region[1]..=hint.region[3]).contains(&((y1 + y2) / 2.0)));
    qr::refine_locations(pdf, vec![hint], &mut codes).await;
    assert_eq!(
        codes
            .iter()
            .filter(|code| code
                .qr_code
                .as_ref()
                .is_some_and(|code| code.status == qr::Status::Epc))
            .count(),
        1
    );
    assert_eq!(
        codes
            .iter()
            .filter(|code| code
                .qr_code
                .as_ref()
                .is_some_and(|code| code.status == qr::Status::Unrelated))
            .count(),
        1
    );
    Ok(())
}
