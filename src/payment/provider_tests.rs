use super::*;
use serde_json::json;

#[test]
fn old_mistral_settings_keep_their_provider_and_cache_identity() -> anyhow::Result<()> {
    let settings: Settings = serde_json::from_value(
        json!({"enabled":true,"region":"eu","key_env":"BC_MISTRAL_EXAMPLE"}),
    )?;
    assert_eq!(settings.provider, Provider::Mistral);
    assert_eq!(
        settings.fingerprint(),
        format!("{VERSION}:{MODEL}:eu:BC_MISTRAL_EXAMPLE")
    );
    Ok(())
}
#[test]
fn provider_config_is_scoped_validated_and_has_preflight_limits() -> anyhow::Result<()> {
    let azure: Settings = serde_json::from_value(
        json!({"provider":"azure","enabled":true,"key_env":"BC_AZURE_TEST","azure_endpoint":"https://test.cognitiveservices.azure.com","azure_tier":"f0"}),
    )?;
    azure.validate()?;
    assert!(azure.validate_document(3, 100).is_err());
    assert!(azure.validate_document(1, 5_000_000).is_err());
    assert!(azure.validate_document(2, 100).is_ok());
    let mut malicious = azure.clone();
    malicious.azure_endpoint = "https://test.cognitiveservices.azure.com.evil.invalid".into();
    assert!(malicious.validate().is_err());
    malicious = azure.clone();
    malicious.key_env = "BC_MISTRAL_TEST".into();
    assert!(malicious.validate().is_err());
    let google: Settings = serde_json::from_value(
        json!({"provider":"google","enabled":true,"region":"eu","key_env":"BC_GOOGLE_TEST","google_project":"project-123","google_processor":"abcdef123","google_version":"v1"}),
    )?;
    google.validate()?;
    assert_ne!(azure.fingerprint(), google.fingerprint());
    assert!(google.validate_document(16, 100).is_err());
    assert!(google.validate_document(15, 100).is_ok());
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
    let azure = json!({"analyzeResult":{"pages":[{"pageNumber":1,"width":10,"height":20,"lines":[{"content":"Zahlungsanweisung","polygon":[1,2,9,2,9,3,1,3]},{"content":"Betrag: 12,30","polygon":[1,4,9,4,9,5,1,5]}]}]}});
    let a = azure::parse_response(&azure, 1)?;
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
    let g = google::parse_response(&google, 1, "google:test".into())?;
    assert_eq!(
        g.instructions[0].printed["amount"].value.as_deref(),
        Some("12.30")
    );
    assert_eq!(
        azure::parse_response(&azure, 2)?.classification,
        "uncertain"
    );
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
    )?;
    let printed = &result.instructions[0].printed;
    assert_eq!(printed["reference"].state, "unreadable");
    assert!(printed["reference"].value.is_none());
    assert_eq!(printed["amount"].value.as_deref(), Some("12.30"));
    Ok(())
}

#[test]
fn real_google_version_ids_allow_periods_but_not_paths() -> anyhow::Result<()> {
    let mut settings: Settings = serde_json::from_value(
        json!({"provider":"google","enabled":true,"region":"eu","key_env":"BC_GOOGLE_TEST","google_project":"project-123","google_processor":"abc","google_version":"pretrained-ocr-v2.1-2024-08-07"}),
    )?;
    settings.validate()?;
    for value in [".", "..", "../v1", "v1?secret", "v1/other"] {
        settings.google_version = value.into();
        assert!(settings.validate().is_err());
    }
    Ok(())
}

#[test]
fn inactive_config_and_enable_toggle_do_not_change_provider_cache_identity() -> anyhow::Result<()> {
    let mut a: Settings = serde_json::from_value(
        json!({"provider":"azure","enabled":true,"key_env":"BC_AZURE_TEST","azure_endpoint":"https://test.cognitiveservices.azure.com/","azure_tier":"f0"}),
    )?;
    let fingerprint = a.fingerprint();
    a.enabled = false;
    a.google_project = "unrelated".into();
    a.region = "us".into();
    a.azure_endpoint.pop();
    assert_eq!(a.fingerprint(), fingerprint);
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
    let result = layout::analyze(vec![page], 1, "test".into())?;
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
        s.organizations[0].payment_ocr = Settings {
            enabled: true,
            region: "eu".into(),
            key_env: "BC_MISTRAL_EXAMPLE".into(),
            ..Default::default()
        }
    });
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
        assert_eq!(version, 10);
        let count: u32 = db.query_row(
            "SELECT count(*) FROM pragma_table_info('payment_analysis') WHERE name='operation'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(count, 1);
    }
    Ok(())
}
