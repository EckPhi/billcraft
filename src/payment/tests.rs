use super::*;
use serde_json::json;

#[test]
fn exact_amounts_blanks_and_iban_validation() {
    assert_eq!(normalize("amount", "1.234,56"), Some("1234.56".into()));
    assert_eq!(normalize("amount", "12.3"), Some("12.30".into()));
    assert_eq!(normalize("amount", ""), None);
    assert_eq!(normalize("amount", "1.234"), None);
    assert_eq!(
        normalize("iban", "AT61 1904 3002 3457 3201"),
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
    let decoded = qr::decode_png(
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
    let decoded = qr::decode_png(&image, 2)?;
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
    worker::attach_codes(&mut analysis, decoded);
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
        qr::decode_png(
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
