use super::*;
use serde_json::json;

use super::plugin::testing::{self, analyze, AZURE, GOOGLE, MISTRAL};

fn settings(value: Value) -> Settings {
    serde_json::from_value(value).unwrap()
}

fn azure() -> Value {
    json!({"provider":"azure","enabled":true,"key_env":"BC_AZURE_TEST","azure_endpoint":"https://test.cognitiveservices.azure.com","azure_tier":"f0"})
}

fn google() -> Value {
    json!({"provider":"google","enabled":true,"region":"eu","key_env":"BC_GOOGLE_TEST","google_project":"project-123","google_processor":"abcdef123","google_version":"v1"})
}

/// These were calculated before the providers became plugins. With other ones, BillCraft would
/// lose the saved analyses and send every PDF again.
#[test]
fn former_settings_keep_their_values_and_the_identity_of_their_analyses() {
    let mistral = json!({"enabled":true,"region":"eu","key_env":"BC_MISTRAL_EXAMPLE"});
    let mut selected = mistral.clone();
    selected["mistral_template"] = json!(["items.quantity"]);
    let docling = json!({"provider":"docling","enabled":true,"docling_endpoint":"http://localhost:5001","docling_version":"1.2"});
    for (former, plugin, values, fingerprint) in [
        (mistral, MISTRAL, json!({"region": "eu"}), "payment-v2:mistral-ocr-4-1:eu:BC_MISTRAL_EXAMPLE"),
        (selected, MISTRAL, json!({"region": "eu"}), "payment-v2:mistral-ocr-4-1:bee5b128e4a4be300a6025d538c77aeaa6e8a3c3d5d9ccbd21483996358488ff"),
        (azure(), AZURE, json!({"endpoint": "https://test.cognitiveservices.azure.com", "tier": "f0"}), "payment-v2:azure:prebuilt-layout:2024-11-30:4775e0e12f919d086a7fa04f10090516e69ae085dfabbfef346a32d95c3d8726"),
        (google(), GOOGLE, json!({"region": "eu", "project": "project-123", "processor": "abcdef123", "version": "v1"}), "payment-v2:google:document-ocr:v1:776a28c73f23af499919b2432a2595207db2452b13e70a7646582f68829a94d7"),
        (docling, testing::DOCLING, json!({"endpoint": "http://localhost:5001", "version": "1.2"}), "payment-v2:docling:1.2::a0c8850c98edbb127ab7d724b2eee2f6fd3ecea53af490aab99c1b5a1d75e67e"),
    ] {
        let converted = settings(former);
        assert_eq!(converted.plugin, plugin);
        assert_eq!(json!(converted.values), values);
        assert_eq!(converted.fingerprint(), fingerprint, "{plugin}");
        // They are saved in the new form.
        let saved = json!(converted);
        assert!(saved.get("provider").is_none());
        assert_eq!(settings(saved), converted);
    }
    // Without a tier, the limits of the free one applied.
    let mut without = azure();
    without["azure_tier"] = json!("");
    assert_eq!(settings(without), settings(azure()));
    assert_eq!(settings(json!({})), Settings::default());
    assert!(serde_json::from_value::<Settings>(json!({"unknown": 1})).is_err());
}

#[test]
fn other_plugins_have_identities_of_their_own() {
    let settings = |region: &str| {
        settings(json!({"enabled": true, "plugin": "new-ocr", "values": {"region": region}}))
    };
    assert_ne!(settings("eu").fingerprint(), settings("us").fingerprint());
    let mut off = settings("eu");
    off.enabled = false;
    off.approved_address = "https://ocr.example".into();
    off.monthly_page_limit = Some(1);
    assert_eq!(off.fingerprint(), settings("eu").fingerprint());
}

#[test]
fn settings_are_scoped_and_validated_and_have_limits() -> anyhow::Result<()> {
    let azure = testing::setup(azure());
    azure.validate()?;
    let check = |setup: &Setup, pages, bytes| {
        let plugin = setup.installed().unwrap();
        plugin
            .definition
            .check_document(&setup.settings, pages, bytes)
    };
    assert!(check(&azure, 3, 100).is_err());
    assert!(check(&azure, 1, 5_000_000).is_err());
    assert!(check(&azure, 2, 100).is_ok());
    let mut standard = azure.clone();
    standard.settings.values.insert("tier".into(), "s0".into());
    assert!(check(&standard, 20, 20 << 20).is_ok());
    let mut other = azure.clone();
    other.settings.key_env = "BC_MISTRAL_TEST".into();
    assert!(other.validate().is_err());
    let mut google = testing::setup(google());
    google.validate()?;
    assert!(check(&google, 16, 100).is_err());
    assert!(check(&google, 15, 100).is_ok());
    // Nothing is sent to an address that nobody approved.
    let mut unapproved = google.clone();
    unapproved.settings.approved_address.clear();
    assert!(unapproved.approval_required() && unapproved.waits());
    assert!(unapproved.validate().is_err());
    // PDFs wait for a new key if the saved one does not work any more.
    let mut key_lost = google.clone();
    assert!(!key_lost.waits());
    key_lost.saved_key = key::SavedKey::Unusable;
    assert!(key_lost.waits());
    google.settings.values.remove("project");
    assert!(google.validate().is_err());
    // Without its plugin, nothing is sent, but the settings are fine.
    let missing = Setup::new(azure.settings.clone(), &[]);
    assert!(missing.plugin_missing() && !missing.credentials_configured());
    assert!(!missing.approval_required());
    Ok(())
}

#[test]
fn layout_models_detect_only_forms_and_keep_blank_amounts_and_references() {
    use layout::{Line, Page};
    let page = |number, lines: &[&str]| Page {
        number,
        lines: lines
            .iter()
            .map(|text| Line {
                text: text.to_string(),
                region: None,
            })
            .collect(),
    };
    let a = layout::analyze(
        vec![
            page(1, &["Rechnung Nr. A", "Rechnungsbetrag: EUR 999,00"]),
            page(
                2,
                &[
                    "Zahlungsanweisung",
                    "Empfänger: Example",
                    "IBAN: AT61 1904 3002 3457 3201",
                    "Betrag:",
                    "Zahlungsreferenz: 001234",
                ],
            ),
        ],
        2,
        "fixture".into(),
        false,
    )
    .unwrap();
    assert_eq!(a.classification, "attached_slip");
    assert_eq!(a.instructions[0].printed["amount"].state, "blank");
    assert_eq!(
        a.instructions[0].printed["reference"].value.as_deref(),
        Some("001234")
    );
    assert_eq!(a.instructions[0].evidence.page, 2);
    let a = layout::analyze(
        vec![page(
            1,
            &[
                "Zahlungsanweisung",
                "Betrag: EUR 12,30",
                "Empfänger: Example",
            ],
        )],
        1,
        "fixture".into(),
        false,
    )
    .unwrap();
    assert_eq!(a.classification, "standalone_slip");
    assert_eq!(
        a.instructions[0].printed["amount"].value.as_deref(),
        Some("12.30")
    );
    assert_eq!(
        a.instructions[0].printed["currency"].value.as_deref(),
        Some("EUR")
    );
    let a = layout::analyze(
        vec![page(1, &["Invoice No A", "IBAN: AT611904300234573201"])],
        1,
        "fixture".into(),
        false,
    )
    .unwrap();
    assert_eq!(a.classification, "ordinary_invoice");
    assert_eq!(a.instructions.len(), 1);
    assert!(a.instructions[0].invoice_text);
    assert_eq!(a.instructions[0].printed["iban"].state, "value");
}
#[test]
fn layout_keeps_invalid_values_with_printed_evidence() -> anyhow::Result<()> {
    for (field, label, raw) in [
        ("iban", "IBAN", "AT25190430023457320"),
        ("iban", "IBAN", "AT87A904300234573201"),
        ("amount", "Betrag", ".123,45"),
        ("amount", "Betrag", "1234.567,89"),
    ] {
        let quote = format!("{label}: {raw}");
        let region = Some([0.1, 0.2, 0.4, 0.3]);
        let analysis = layout::analyze(
            vec![layout::Page {
                number: 1,
                lines: vec![
                    layout::Line {
                        text: "Zahlungsanweisung".into(),
                        region: None,
                    },
                    layout::Line {
                        text: quote.clone(),
                        region,
                    },
                ],
            }],
            1,
            "fixture".into(),
            false,
        )?;
        let candidate = &analysis.instructions[0].printed[field];
        assert_eq!(candidate.state, "invalid", "{raw}");
        assert_eq!(candidate.value, None);
        assert_eq!(candidate.raw, raw);
        assert_eq!(candidate.evidence.quote, quote);
        assert_eq!(candidate.evidence.page, 1);
        assert_eq!(candidate.evidence.region, region);
    }
    Ok(())
}

#[test]
fn azure_and_google_map_page_geometry_without_inventing_coverage() -> anyhow::Result<()> {
    let azure = json!({"status":"succeeded","analyzeResult":{"pages":[{"pageNumber":1,"width":10,"height":20,"lines":[{"content":"Zahlungsanweisung","polygon":[1,2,9,2,9,3,1,3]},{"content":"Betrag: 12,30","polygon":[1,4,9,4,9,5,1,5]}]}]}});
    let a = analyze(AZURE, &azure, 1)?;
    assert_eq!(
        a.instructions[0].evidence.region,
        Some([0.1, 0.1, 0.9, 0.15])
    );
    assert_eq!(
        a.instructions[0].printed["amount"].value.as_deref(),
        Some("12.30")
    );
    let text = "Zahlungsanweisung\nBetrag: 12,30\n";
    let google = json!({"document":{"text":text,"pages":[{"pageNumber":1,"lines":[{"layout":{"textAnchor":{"textSegments":[{"endIndex":"17"}]},"boundingPoly":{"normalizedVertices":[{"x":0.1,"y":0.1},{"x":0.9,"y":0.15}]}}},{"layout":{"textAnchor":{"textSegments":[{"startIndex":"17","endIndex":"31"}]}}}]}]}});
    let g = analyze(GOOGLE, &google, 1)?;
    assert_eq!(
        g.instructions[0].printed["amount"].value.as_deref(),
        Some("12.30")
    );
    assert_eq!(analyze(AZURE, &azure, 2)?.classification, "uncertain");
    Ok(())
}

#[test]
fn azure_operation_recovery_does_not_repeat_submission() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = crate::store::Store::open(dir.path())?;
    let org = store.org("").id;
    let doc = serde_json::from_value(
        json!({"id":"async","org_id":org,"type":"invoice","date":"","provider":"scan","pdf_file":"","created_at":"2026-12-01T00:00:00Z"}),
    )?;
    let doc = store.add_document(doc, b"%PDF-1.7 async").unwrap();
    store.queue_payment(&org, &doc.pdf_sha256, "azure", false)?;
    let job = store.pending_payments()?.pop().unwrap();
    assert!(store.claim_payment(&job)?);
    store.set_payment_operation(&job,"https://test.cognitiveservices.azure.com/documentintelligence/documentModels/prebuilt-layout/analyzeResults/operation?api-version=2024-11-30")?;
    store.recover_payments()?;
    let recovered = store.pending_payments()?.pop().unwrap();
    assert!(recovered.operation.unwrap().contains("operation"));
    Ok(())
}

#[test]
fn layout_abstains_when_multiple_forms_or_separate_values_have_no_geometry() -> anyhow::Result<()> {
    use layout::{Line, Page};
    let page = |lines: &[&str]| Page {
        number: 1,
        lines: lines
            .iter()
            .map(|s| Line {
                text: s.to_string(),
                region: None,
            })
            .collect(),
    };
    let a = layout::analyze(
        vec![page(&[
            "Zahlungsanweisung",
            "Empfänger:",
            "Someone",
            "Betrag: 12,30",
        ])],
        1,
        "test".into(),
        false,
    )?;
    assert_eq!(a.instructions[0].printed["payee"].state, "unreadable");
    let a = layout::analyze(
        vec![page(&[
            "Zahlungsanweisung",
            "Empfänger: A",
            "Zahlungsanweisung",
            "Betrag: 12,30",
        ])],
        1,
        "test".into(),
        false,
    )?;
    assert!(a
        .instructions
        .iter()
        .all(|i| i.printed.values().all(|v| v.value.is_none())));
    Ok(())
}

#[test]
fn layout_does_not_use_nearby_form_instructions_as_values() -> anyhow::Result<()> {
    let lines = [
        ("Zahlungsanweisung", [0.1, 0.1, 0.4, 0.14]),
        ("Zahlungsreferenz:", [0.1, 0.2, 0.4, 0.24]),
        ("Bitte dieses Feld freilassen", [0.1, 0.25, 0.5, 0.29]),
        ("Betrag: 12,30 EUR", [0.1, 0.31, 0.5, 0.35]),
    ]
    .map(|(text, region)| layout::Line {
        text: text.into(),
        region: Some(region),
    });
    let result = layout::analyze(
        vec![layout::Page {
            number: 1,
            lines: lines.into(),
        }],
        1,
        "fixture".into(),
        false,
    )?;
    let printed = &result.instructions[0].printed;
    assert_eq!(printed["reference"].state, "unreadable");
    assert!(printed["reference"].value.is_none());
    assert_eq!(printed["amount"].value.as_deref(), Some("12.30"));
    Ok(())
}

#[test]
fn invoice_boundary_after_slip_cannot_supply_a_payment_amount() -> anyhow::Result<()> {
    use layout::{Line, Page};
    let page = Page {
        number: 1,
        lines: [
            "Zahlungsanweisung",
            "Empfänger: Example",
            "Rechnung Nr. 12",
            "Betrag: 999,00",
        ]
        .iter()
        .map(|text| Line {
            text: text.to_string(),
            region: None,
        })
        .collect(),
    };
    let result = layout::analyze(vec![page], 1, "test".into(), false)?;
    assert_eq!(result.classification, "attached_slip");
    assert!(result.instructions[0].printed["amount"].value.is_none());
    Ok(())
}

#[test]
fn upload_guard_rechecks_live_document_and_provider_opt_in() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = crate::store::Store::open(dir.path())?;
    let org = store.org("").id;
    store.update(|s| {
        s.organizations[0].payment_ocr = crate::payment::plugin::testing::setup(
            serde_json::json!({"enabled": true, "region": "eu"}),
        )
        .settings
    });
    testing::install(&store);
    let doc = serde_json::from_value(
        json!({"id":"guard","org_id":org,"type":"invoice","date":"","provider":"scan","pdf_file":"","created_at":"2026-12-01T00:00:00Z"}),
    )?;
    store.add_document(doc, b"%PDF-1.7 guard").unwrap();
    let job = store.pending_payments()?.pop().unwrap();
    store.payment_permitted(&job)?;
    store.update(|s| s.organizations[0].payment_ocr.enabled = false);
    assert!(store.payment_permitted(&job).is_err());
    store.update(|s| s.organizations[0].payment_ocr.enabled = true);
    store.update_documents(|s| s.documents[0].deleted_at = Some(chrono::Utc::now()))?;
    assert!(store.payment_permitted(&job).is_err());
    Ok(())
}
#[test]
fn schema_four_upgrade_adds_operation_state_without_losing_review() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    {
        let store = crate::store::Store::open(dir.path())?;
        let org = store.org("").id;
        let doc = serde_json::from_value(
            json!({"id":"migrated","org_id":org,"type":"invoice","date":"","provider":"scan","pdf_file":"","created_at":"2026-12-01T00:00:00Z"}),
        )?;
        store.add_document(doc, b"%PDF-1.7 migration").unwrap();
        store.patch_payment_review(
            &org,
            "migrated",
            0,
            &json!({"fields":{"amount":"12.30","reference":null}}),
        )?;
        store.db.lock().unwrap().execute_batch(
            "ALTER TABLE payment_analysis DROP COLUMN operation; PRAGMA user_version=4;",
        )?;
    }
    for _ in 0..2 {
        let store = crate::store::Store::open(dir.path())?;
        assert_eq!(
            store
                .read(|s| s.documents[0].payment_review.as_ref().unwrap().fields["amount"].clone()),
            Some("12.30".into())
        );
        let db = store.db.lock().unwrap();
        let version: u32 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        assert_eq!(version, 15);
        let count: u32 = db.query_row(
            "SELECT count(*) FROM pragma_table_info('payment_analysis') WHERE name='operation'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(count, 1);
    }
    Ok(())
}

#[test]
fn pages_without_blocks_are_read_line_by_line() {
    let read = |text: &str| {
        let reading = json!({"model": "text", "pages": [{"page": 1, "text": text}]});
        layout::interpret(serde_json::from_value(reading).unwrap(), 1).unwrap()
    };
    let slip = read("# Zahlungsanweisung\n\n**Empfänger:** Example\nIBAN: AT61 1904 3002 3457 3201\n\n| | |\n|---|---|\n| Betrag | EUR 12,30 |\n");
    assert_eq!(slip.classification, "standalone_slip");
    let value = |name: &str| slip.instructions[0].printed[name].value.as_deref();
    assert_eq!(value("payee"), Some("Example"));
    assert_eq!(value("iban"), Some("AT611904300234573201"));
    assert_eq!(value("amount"), Some("12.30"));
    // A table in which the values cannot be told apart, or a line that is too long.
    for unclear in [
        "| IBAN | Betrag | x |\n|---|---|---|\n| 1 | 2 | 3 |".to_owned(),
        "x".repeat(5000),
    ] {
        let read = read(&format!("Rechnung\n{unclear}"));
        assert!(read.partial && read.classification == "uncertain");
    }
}

#[test]
fn an_uncertain_answer_suggests_no_invoice_fields() {
    let read = |uncertain: bool| {
        let reading = json!({"model": "text", "uncertain": uncertain,
            "pages": [{"page": 1, "text": "Rechnung\nRechnungsnummer: 42"}]});
        layout::interpret(serde_json::from_value(reading).unwrap(), 1).unwrap()
    };
    assert_eq!(read(false).invoice["invoice_id"].value, "42");
    assert!(read(true).partial && read(true).invoice.is_empty());
    // The same for an answer with fields.
    let read = |uncertain: bool| {
        let item = json!({"raw": "42", "quote": "Rechnungsnummer: 42", "page": 1});
        let reading = json!({"model": "fields", "uncertain": uncertain,
            "pages": [{"page": 1, "text": "Rechnungsnummer: 42"}],
            "fields": {"classification": "ordinary_invoice", "instructions": [], "invoice": {"invoice_id": item}}});
        provider::interpret(&serde_json::from_value(reading).unwrap(), 1).unwrap()
    };
    assert_eq!(read(false).invoice["invoice_id"].value, "42");
    let uncertain = read(true);
    assert!(uncertain.partial && uncertain.invoice.is_empty());
    assert_eq!(uncertain.classification, "uncertain");
}
