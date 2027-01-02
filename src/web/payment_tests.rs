use super::*;
use axum::http::Request;
use tower::ServiceExt;

async fn setup() -> anyhow::Result<(tempfile::TempDir, Arc<crate::store::Store>, Router, String)> {
    let dir = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(dir.path())?);
    let org = store.org("").id;
    let mut other = store.org("");
    other.id = "other".into();
    store.update(|s| s.organizations.push(other));
    for (id, org) in [("mine", org.as_str()), ("theirs", "other")] {
        let doc = serde_json::from_value(
            json!({"id":id,"org_id":org,"type":"invoice","date":"","provider":"scan","pdf_file":"","created_at":"2026-12-01T00:00:00Z"}),
        )?;
        store
            .add_document(doc, format!("%PDF-1.7 {id}").as_bytes())
            .unwrap();
    }
    crate::payment::plugin::testing::install(&store);
    let (app, _) = App::new(store.clone(), true);
    Ok((dir, store, router_with_credentials(app, None, None), org))
}
fn req(method: &str, path: &str, org: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .header("X-Org", org)
        .header("Content-Type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}
async fn body(response: Response) -> Value {
    serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap(),
    )
    .unwrap()
}
#[tokio::test]
async fn mistral_schema_preview_uses_draft_fields_and_includes_qr_locations() -> anyhow::Result<()>
{
    let (_dir, store, router, org) = setup().await?;
    let result = router
        .clone()
        .oneshot(req(
            "POST",
            "/api/payment-ocr/template-schema",
            &org,
            json!({"plugin": "billcraft-mistral-ocr", "template":["invoice_details.due_date"]}),
        ))
        .await?;
    assert_eq!(result.status(), StatusCode::OK);
    let schema = body(result).await;
    assert_eq!(schema["properties"]["qr_locations"]["type"], "array");
    assert_eq!(
        schema["properties"]["invoice_detail"]["properties"]["invoice_details"]["required"],
        json!(["due_date"])
    );
    assert!(store.org(&org).payment_ocr.template.is_none());
    let invalid = router
        .oneshot(req(
            "POST",
            "/api/payment-ocr/template-schema",
            &org,
            json!({"plugin": "billcraft-mistral-ocr", "template":["unknown"]}),
        ))
        .await?;
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    Ok(())
}

#[tokio::test]
async fn review_requires_current_revision_and_never_changes_export_state() -> anyhow::Result<()> {
    let (_dir, store, router, org) = setup().await?;
    let before = store.read(|s| s.documents[0].clone());
    let response = router
        .clone()
        .oneshot(req("GET", "/api/documents/mine/payment", &org, json!({})))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body(response).await["status"], "disabled");
    let response = router
        .clone()
        .oneshot(req(
            "PATCH",
            "/api/documents/mine/payment-review",
            &org,
            json!({"revision":0,"fields":{"amount":"12.30","reference":null}}),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let response = router
        .clone()
        .oneshot(req(
            "PATCH",
            "/api/documents/mine/payment-review",
            &org,
            json!({"revision":0,"fields":{"amount":"99.00"}}),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let after = store.read(|s| s.documents[0].clone());
    assert_eq!(before.status, after.status);
    assert_eq!(before.exports, after.exports);
    assert_eq!(before.exported_at, after.exported_at);
    assert_eq!(before.amount, after.amount);
    assert_eq!(before.tags, after.tags);
    assert_eq!(
        after.payment_review.unwrap().fields["amount"].as_deref(),
        Some("12.30")
    );
    Ok(())
}
#[tokio::test]
async fn payment_routes_enforce_organization_and_bearer_boundaries() -> anyhow::Result<()> {
    let (_dir, store, router, org) = setup().await?;
    let (_, reader) = store.create_api_credential("reader", &org, vec!["read".into()])?;
    for (method, suffix) in [
        ("GET", "payment"),
        ("POST", "payment/analyze"),
        ("PATCH", "payment-review"),
        ("GET", "payment/pages/1"),
        ("GET", "payment/pages/1/boxes"),
        ("GET", "payment/pages/1/place?quote=IBAN"),
    ] {
        let response = router
            .clone()
            .oneshot(req(
                method,
                &format!("/api/documents/theirs/{suffix}"),
                &org,
                json!({"revision":0,"fields":{}}),
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{suffix}");
        let mut request = req(
            method,
            &format!("/api/documents/mine/{suffix}"),
            &org,
            json!({"revision":0,"fields":{}}),
        );
        request.headers_mut().insert(
            header::AUTHORIZATION,
            format!("Bearer {}", reader.expose()).parse()?,
        );
        let response = router.clone().oneshot(request).await?;
        if method != "GET" {
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
        } else {
            assert_ne!(response.status(), StatusCode::FORBIDDEN);
        }
    }
    Ok(())
}
#[tokio::test]
async fn settings_are_opt_in_and_only_credential_references_are_stored() -> anyhow::Result<()> {
    let (_dir, store, router, org) = setup().await?;
    let config = json!({"enabled":true,"region":"eu","key_env":"BC_MISTRAL_EXAMPLE",
        "address": "https://api.eu.mistral.ai/v1/ocr"});
    let response = router
        .clone()
        .oneshot(req("PUT", "/api/payment-ocr", &org, config))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(store.read(|s| s.organizations[0].payment_ocr.enabled));
    assert!(
        store.pending_payments()?.is_empty(),
        "enabling must not upload existing archive"
    );
    let response = router
        .clone()
        .oneshot(req(
            "PUT",
            "/api/payment-ocr",
            &org,
            json!({"enabled":true,"region":"https://attacker.invalid","key_env":"SECRET"}),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = router
        .clone()
        .oneshot(req("GET", "/api/payment-ocr", &org, json!({})))
        .await?;
    let value = body(response).await;
    assert!(value.get("api_key").is_none());
    assert_eq!(value["plugin"], "billcraft-mistral-ocr");
    Ok(())
}

#[tokio::test]
async fn manual_fields_work_without_analysis_and_review_snapshots_stay_out_of_lists(
) -> anyhow::Result<()> {
    let (_dir, _store, router, org) = setup().await?;
    let response = router
        .clone()
        .oneshot(req(
            "PATCH",
            "/api/documents/mine/payment-review",
            &org,
            json!({"revision":0,"fields":{"payee":"Manual"},"adoptions":{}}),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    for path in ["/api/documents", "/api/invoices"] {
        let response = router
            .clone()
            .oneshot(req("GET", path, &org, json!({})))
            .await?;
        let list = body(response).await;
        let docs = list
            .as_array()
            .unwrap_or_else(|| list["docs"].as_array().unwrap());
        assert!(docs.iter().all(|d| d.get("payment_review").is_none()));
    }
    Ok(())
}

#[tokio::test]
async fn provider_settings_drop_inactive_fields_and_preserve_manual_review() -> anyhow::Result<()> {
    let (_dir, store, router, org) = setup().await?;
    store.patch_payment_review(
        &org,
        "mine",
        0,
        &json!({"fields":{"amount":"12.30","reference":null}}),
    )?;
    let response=router.clone().oneshot(req("PUT","/api/payment-ocr",&org,json!({"enabled":true,"provider":"google","region":"us","address":"https://us-documentai.googleapis.com","key_env":"BC_GOOGLE_COMPANY","google_project":"project-123","google_processor":"abc","google_version":"pretrained-ocr-v2.1-2024-08-07","azure_endpoint":"https://user:fixture-secret@not-azure.invalid"}))).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let settings = body(response).await;
    assert_eq!(settings["plugin"], "billcraft-google-ocr");
    assert_eq!(settings["values"]["project"], "project-123");
    assert!(!settings.to_string().contains("fixture-secret"));
    assert_eq!(
        store.read(|s| s.documents[0].payment_review.as_ref().unwrap().fields["amount"].clone()),
        Some("12.30".into())
    );
    assert!(store.pending_payments()?.is_empty());
    Ok(())
}

#[tokio::test]
async fn monthly_page_cap_is_persistent_and_does_not_change_cache_identity() -> anyhow::Result<()> {
    let (dir, store, router, org) = setup().await?;
    let response = router.clone().oneshot(req("PUT", "/api/payment-ocr", &org,
        json!({"enabled":true,"provider":"docling","docling_endpoint":"http://localhost:5001","docling_version":"test-1","monthly_page_limit":3}))).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let config = store.read(|s| s.organizations[0].payment_ocr.clone());
    let hash = store.read(|s| {
        s.documents
            .iter()
            .find(|d| d.id == "mine")
            .unwrap()
            .pdf_sha256
            .clone()
    });
    let job = crate::payment::storage::PendingJob {
        org: org.clone(),
        hash,
        file: String::new(),
        fingerprint: config.fingerprint(),
        operation: None,
    };
    store.reserve_payment_pages_at(&job, 2, "2026-12")?;
    assert!(store.reserve_payment_pages_at(&job, 2, "2026-12").is_err());
    store.reserve_payment_pages_at(&job, 1, "2026-12")?;
    assert!(store.reserve_payment_pages_at(&job, 1, "2026-12").is_err());
    store.reserve_payment_pages_at(&job, 3, "2027-01")?;
    // Pages of an upload that is stopped because of another key do not count.
    let mut replaced = store.ocr_setup(&org)?.unwrap();
    replaced.saved_key = crate::payment::key::SavedKey::Usable("old".into());
    let counted = || store.read(|s| s.organizations[0].ocr_page_usage.clone());
    let before = counted();
    let stopped = store.reserve_payment_pages(&job, 1, &replaced);
    assert!(stopped.unwrap_err().to_string().contains("plugin changed"));
    assert_eq!(counted(), before);
    let mut changed = config.clone();
    changed.monthly_page_limit = Some(0);
    assert_eq!(config.fingerprint(), changed.fingerprint());
    store.update(|s| s.organizations[0].payment_ocr = changed);
    assert!(store.reserve_payment_pages_at(&job, 1, "2027-02").is_err());
    assert_eq!(
        store.read(|s| s.organizations[0].ocr_page_usage["2026-12"]),
        3
    );
    drop(router);
    drop(store);
    let reopened = crate::store::Store::open(dir.path())?;
    assert_eq!(
        reopened.read(|s| s.organizations[0].ocr_page_usage["2027-01"]),
        3
    );
    Ok(())
}

#[tokio::test]
async fn monthly_page_reservation_is_atomic_and_rolls_back_on_storage_failure() -> anyhow::Result<()>
{
    let (_dir, store, _router, org) = setup().await?;
    store.update(|s| {
        s.organizations[0].payment_ocr = serde_json::from_value(json!({
            "enabled": true, "plugin": "billcraft-docling-ocr", "monthly_page_limit": 1,
            "values": {"endpoint": "http://localhost:5001", "version": "test"},
            "approved_address": "http://localhost:5001",
        }))
        .unwrap();
    });
    let before = store.read(|s| serde_json::to_value(&s.documents).unwrap());
    let make_job = || crate::payment::storage::PendingJob {
        org: org.clone(),
        hash: store.read(|s| {
            s.documents
                .iter()
                .find(|d| d.id == "mine")
                .unwrap()
                .pdf_sha256
                .clone()
        }),
        file: String::new(),
        fingerprint: store.read(|s| s.organizations[0].payment_ocr.fingerprint()),
        operation: None,
    };
    store.db.lock().unwrap().execute_batch("CREATE TRIGGER reject_quota BEFORE UPDATE ON app_state BEGIN SELECT RAISE(ABORT,'quota write failed'); END;")?;
    assert!(store
        .reserve_payment_pages_at(&make_job(), 1, "2026-12")
        .is_err());
    assert!(store.read(|s| s.organizations[0].ocr_page_usage.is_empty()));
    store
        .db
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_quota")?;
    let a = make_job();
    let b = make_job();
    let sa = store.clone();
    let sb = store.clone();
    let first = std::thread::spawn(move || sa.reserve_payment_pages_at(&a, 1, "2026-12"));
    let second = std::thread::spawn(move || sb.reserve_payment_pages_at(&b, 1, "2026-12"));
    assert_eq!(
        [first.join().unwrap(), second.join().unwrap()]
            .iter()
            .filter(|r| r.is_ok())
            .count(),
        1
    );
    assert_eq!(
        store.read(|s| serde_json::to_value(&s.documents).unwrap()),
        before
    );
    let response = _router
        .clone()
        .oneshot(req("GET", "/api/payment-ocr", &org, json!({})))
        .await?;
    let value = body(response).await;
    assert_eq!(value["monthly_page_limit"], 1);
    assert_eq!(value["key_configured"], true);
    let response = _router
        .oneshot(req(
            "PUT",
            "/api/payment-ocr",
            &org,
            json!({"pages_used":0}),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    Ok(())
}

#[tokio::test]
async fn keyless_docling_can_analyze_and_older_clients_preserve_caps() -> anyhow::Result<()> {
    let (_dir, _store, router, org) = setup().await?;
    let config = json!({"enabled":true,"provider":"docling","docling_endpoint":"http://localhost:5001","docling_version":"test","monthly_page_limit":500});
    let response = router
        .clone()
        .oneshot(req("PUT", "/api/payment-ocr", &org, config.clone()))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let response = router
        .clone()
        .oneshot(req("GET", "/api/documents/mine/payment", &org, json!({})))
        .await?;
    assert_eq!(body(response).await["status"], "not_analyzed");
    let response = router
        .clone()
        .oneshot(req(
            "POST",
            "/api/documents/mine/payment/analyze",
            &org,
            json!({}),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body(response).await["status"], "queued");
    let mut omitted = config.clone();
    omitted
        .as_object_mut()
        .unwrap()
        .remove("monthly_page_limit");
    let response = router
        .clone()
        .oneshot(req("PUT", "/api/payment-ocr", &org, omitted))
        .await?;
    assert_eq!(body(response).await["monthly_page_limit"], 500);
    let mut unlimited = config;
    unlimited["monthly_page_limit"] = Value::Null;
    let response = router
        .oneshot(req("PUT", "/api/payment-ocr", &org, unlimited))
        .await?;
    assert!(body(response).await["monthly_page_limit"].is_null());
    Ok(())
}

#[tokio::test]
async fn inbox_image_upload_supports_local_qr_review_without_ocr() -> anyhow::Result<()> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let (_dir, store, router, org) = setup().await?;
    let image = include_bytes!("../../tests/fixtures/payment-slips/qr-degraded.jpg");
    let mut multipart =
        b"--scan\r\nContent-Disposition: form-data; name=\"file\"; filename=\"invoice.jpg\"\r\nContent-Type: image/jpeg\r\n\r\n".to_vec();
    multipart.extend_from_slice(image);
    multipart.extend_from_slice(b"\r\n--scan--\r\n");
    let response = router
        .clone()
        .oneshot(
            Request::post("/api/documents/upload?mode=scan")
                .header("X-Org", &org)
                .header("Content-Type", "multipart/form-data; boundary=scan")
                .body(Body::from(multipart))?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let upload = body(response).await;
    assert_eq!(upload["status"], "pending");
    assert_eq!(upload["export_queued"], false);
    let id = upload["id"].as_str().unwrap();
    let payment = format!("/api/documents/{id}/payment");
    let response = router
        .clone()
        .oneshot(req("POST", &format!("{payment}/analyze"), &org, json!({})))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let task = tokio::spawn(crate::payment::worker::worker(store.clone()));
    let result = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let response = router
                .clone()
                .oneshot(req("GET", &payment, &org, json!({})))
                .await
                .unwrap();
            let review = body(response).await;
            if matches!(review["status"].as_str(), Some("completed" | "failed")) {
                break review;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    task.abort();
    let result = result?;
    assert_eq!(result["status"], "completed", "{result}");
    let instruction = &result["analysis"]["instructions"][0];
    assert_eq!(instruction["qr_code"]["status"], "epc");
    assert_eq!(instruction["qr_code"]["evidence"]["page"], 1);
    assert_eq!(
        STANDARD.decode(instruction["qr_code"]["payload_base64"].as_str().unwrap())?,
        b"BCD\n002\n1\nSCT\n\nExample\nAT611904300234573201\nEUR15.00\n\n\nTEST-001"
    );
    let preview = router
        .clone()
        .oneshot(req("GET", &format!("{payment}/pages/1"), &org, json!({})))
        .await?;
    assert_eq!(preview.status(), StatusCode::OK);
    for (page, status) in [(1, StatusCode::OK), (99, StatusCode::NOT_FOUND)] {
        let path = format!("{payment}/pages/{page}/boxes");
        let response = router
            .clone()
            .oneshot(req("GET", &path, &org, json!({})))
            .await?;
        assert_eq!(response.status(), status);
        if status == StatusCode::OK {
            let read = body(response).await;
            assert_eq!(read["page"], 1);
            assert!(read["boxes"].is_array(), "{read}");
        }
    }
    let response = router
        .oneshot(req(
            "PATCH",
            &format!("/api/documents/{id}/payment-review"),
            &org,
            json!({
                "revision": 0, "fields": {"amount": "15.00"},
                "adoptions": {"amount": {"instruction_id": instruction["id"], "source": "qr"}},
            }),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let review = body(response).await;
    assert_eq!(
        review["sources"]["amount"]["qr_code"],
        instruction["qr_code"]
    );
    store.read(|s| {
        let document = s.documents.iter().find(|doc| doc.id == id).unwrap();
        assert_eq!(document.status, DocStatus::Pending);
        assert!(document.exports.is_empty());
        assert_eq!(document.amount, None);
    });
    Ok(())
}

#[tokio::test]
async fn local_invoice_and_qr_conflict_keeps_both_sources_adoptable() -> anyhow::Result<()> {
    use crate::{
        payment::{qr, Analysis},
        pdf_text::{Extraction, TextStatus},
    };

    let (dir, store, router, org) = setup().await?;
    let hash = store.read(|s| s.documents[0].pdf_sha256.clone());
    store.save_text(
        &org,
        &hash,
        &Extraction {
            status: TextStatus::Extracted,
            text: "Invoice number: A-1\u{c}Due date: 2026-12-30\nAmount to pay: 12.30 EUR".into(),
            pages: 2,
            ocr_pages: 1,
            ocr_text_pages: vec![2],
            e_invoice: None,
            unread_pages: 0,
            missing_tool: false,
            error: None,
        },
    )?;
    let fingerprint = store.org(&org).payment_ocr.fingerprint();
    store.save_payment_analysis(
        &org,
        &hash,
        &fingerprint,
        &Analysis {
            detailed_invoice: Default::default(),
            qr_locations: Vec::new(),
            invoice: Default::default(),
            classification: "ordinary_invoice".into(),
            pages: 2,
            partial: false,
            model: "local-qr".into(),
            warnings: vec![],
            instructions: qr::decode_image(
                include_bytes!("../../tests/fixtures/payment-slips/epc-qr.png"),
                2,
            )?,
        },
    )?;
    let get = || req("GET", "/api/documents/mine/payment", &org, json!({}));
    // Simulate a cache row from before page-level provenance was recorded.
    store.db.lock().unwrap().execute_batch(
        "ALTER TABLE document_text DROP COLUMN ocr_text_pages; PRAGMA user_version=6;",
    )?;
    let (db, _) = crate::database::open(dir.path(), crate::secrets::Keys::None)?;
    let cached = crate::database::pdf_text(&db, &org, &hash)?;
    let crate::pdf_text::PdfText::Read(mut cached) = cached else {
        anyhow::bail!("Expected cached PDF text after schema upgrade");
    };
    assert_eq!(cached.ocr_pages, 1);
    assert!(cached.ocr_text_pages.is_empty());
    let legacy = body(router.clone().oneshot(get()).await?).await;
    assert_ne!(legacy["analysis"]["instructions"][0]["printed_ocr"], true);
    assert_eq!(
        legacy["analysis"]["instructions"][0]["printed"]["amount"]["evidence"]["page"],
        2
    );
    cached.ocr_text_pages = vec![2];
    store.save_text(&org, &hash, &cached)?;

    let shown = body(router.clone().oneshot(get()).await?).await;
    assert_eq!(
        shown["analysis"]["instructions"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        shown["invoice_suggestions"]["invoice_id"]["evidence"]["page"],
        1
    );
    assert_ne!(shown["invoice_suggestions"]["invoice_id"]["ocr"], true);
    assert_eq!(
        shown["invoice_detail_suggestions"]["details"]["fields"]["due_date"]["ocr"],
        true
    );
    assert_eq!(shown["analysis"]["instructions"][0]["printed_ocr"], true);
    let id = shown["analysis"]["instructions"][0]["id"].as_str().unwrap();
    assert_eq!(shown["comparisons"][id]["amount"], "conflict");
    let result = router.clone().oneshot(req(
        "PATCH", "/api/documents/mine/payment-review", &org,
        json!({"revision":0,"fields":{"amount":"12.30"},"adoptions":{"amount":{"instruction_id":id,"source":"printed"}}}),
    )).await?;
    assert_eq!(result.status(), StatusCode::OK);
    let reviewed = body(router.oneshot(get()).await?).await;
    assert_eq!(reviewed["source_stale"], false);
    assert_eq!(reviewed["review"]["sources"]["amount"]["printed_ocr"], true);
    assert_eq!(reviewed["review"]["source_kinds"]["amount"], "printed");
    Ok(())
}

#[tokio::test]
async fn review_rejects_malformed_manual_fields_atomically() -> anyhow::Result<()> {
    let (_dir, store, router, org) = setup().await?;
    for (field, raw) in [
        ("iban", "AT25190430023457320"),
        ("iban", "AT87A904300234573201"),
        ("amount", ".123,45"),
        ("amount", "1234.567,89"),
    ] {
        let response = router
            .clone()
            .oneshot(req(
                "PATCH",
                "/api/documents/mine/payment-review",
                &org,
                json!({"revision":0,"fields":{"payee":"Example",(field):raw}}),
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{field} {raw}");
        assert_eq!(body(response).await["error"], format!("Invalid {field}"));
        assert!(store.read(|s| s.documents[0].payment_review.is_none()));
    }
    Ok(())
}

#[tokio::test]
async fn cached_invalid_suggestions_and_legacy_review_survive_upgrade() -> anyhow::Result<()> {
    use crate::payment::{Analysis, Candidate, Instruction, Review};

    let (_dir, store, router, org) = setup().await?;
    let hash = store.read(|s| s.documents[0].pdf_sha256.clone());
    let fingerprint = store.org(&org).payment_ocr.fingerprint();
    let mut source = Instruction::new(1, "Zahlungsanweisung".into());
    for (field, raw, value) in [
        ("iban", "AT25190430023457320", "AT25190430023457320"),
        ("amount", ".123,45", "123.45"),
    ] {
        let mut candidate = Candidate::printed("value", raw, raw, 1);
        candidate.value = Some(value.into());
        candidate.evidence.region = Some([0.1, 0.2, 0.3, 0.4]);
        source.printed.insert(field.into(), candidate);
    }
    source.printed.insert(
        "reference".into(),
        Candidate::printed("blank", "", "Reference", 1),
    );
    source
        .qr
        .insert("amount".into(), Candidate::decoded("amount", "123.45", 1));
    source.bind_identity();
    store.save_payment_analysis(
        &org,
        &hash,
        &fingerprint,
        &Analysis {
            detailed_invoice: Default::default(),
            qr_locations: Vec::new(),
            invoice: Default::default(),
            classification: "standalone_slip".into(),
            pages: 1,
            partial: false,
            model: "fixture".into(),
            instructions: vec![source.clone()],
            warnings: vec![],
        },
    )?;
    let legacy = Review {
        revision: 1,
        fields: [
            ("iban".into(), Some("AT25190430023457320".into())),
            ("amount".into(), Some("123.45".into())),
            ("reference".into(), None),
        ]
        .into(),
        sources: [
            ("iban".into(), source.clone()),
            ("amount".into(), source.clone()),
        ]
        .into(),
        source_kinds: [
            ("iban".into(), "printed".into()),
            ("amount".into(), "printed".into()),
        ]
        .into(),
        fingerprint,
        ..Review::default()
    };
    store.update_documents(|s| s.documents[0].payment_review = Some(legacy.clone()))?;

    let response = router
        .clone()
        .oneshot(req("GET", "/api/documents/mine/payment", &org, json!({})))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let response = body(response).await;
    assert_eq!(response["review"], serde_json::to_value(&legacy)?);
    assert_eq!(response["source_stale"], false);
    let displayed = &response["analysis"]["instructions"][0];
    assert_eq!(displayed["id"], source.id);
    for field in ["iban", "amount"] {
        let original = &source.printed[field];
        assert_eq!(
            displayed["printed"][field],
            json!({
                "state":"invalid","value":null,"raw":original.raw,"evidence":original.evidence,
            })
        );
    }
    assert_eq!(displayed["printed"]["reference"]["state"], "blank");
    assert_eq!(displayed["qr"]["amount"]["value"], "123.45");
    assert_eq!(response["comparisons"][&source.id]["iban"], "unavailable");
    assert_eq!(response["comparisons"][&source.id]["amount"], "qr_only");

    let patch = |payload| req("PATCH", "/api/documents/mine/payment-review", &org, payload);
    for raw in [".123,45", "123.45"] {
        let response = router
            .clone()
            .oneshot(patch(json!({
                "revision":1,"fields":{"amount":raw},
                "adoptions":{"amount":{"instruction_id":source.id,"source":"printed"}}
            })))
            .await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{raw}");
    }
    let response = router
        .clone()
        .oneshot(patch(json!({
            "revision":1,"fields":{"payee":"Example"}
        })))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let review: Review = serde_json::from_value(body(response).await)?;
    let mut expected = legacy;
    expected.revision += 1;
    expected.manual_fields.insert("payee".into());
    expected
        .fields
        .insert("payee".into(), Some("Example".into()));
    assert_eq!(review, expected);

    let response = router
        .clone()
        .oneshot(patch(json!({
            "revision":2,"fields":{"iban":"at61 1904 3002 3457 3201","amount":null}
        })))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let review: Review = serde_json::from_value(body(response).await)?;
    assert_eq!(
        review.fields["iban"].as_deref(),
        Some("at61 1904 3002 3457 3201")
    );
    assert_eq!(review.fields["amount"], None);
    assert_eq!(review.fields["reference"], None);
    assert!(review.sources.is_empty());
    assert!(review.source_kinds.is_empty());

    let response = router
        .oneshot(patch(json!({
            "revision":3,"fields":{"amount":"123,45"},
            "adoptions":{"amount":{"instruction_id":source.id,"source":"qr"}}
        })))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let review: Review = serde_json::from_value(body(response).await)?;
    assert_eq!(review.source_kinds["amount"], "qr");
    assert_eq!(review.sources["amount"], source);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium and Poppler; run explicitly in browser CI"]
async fn inbox_qr_inspection_shows_the_exact_decoded_payload() -> anyhow::Result<()> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use std::time::Duration;

    async fn wait_for(browser: &crate::cdp::Browser, expression: &str) -> anyhow::Result<()> {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                if browser.eval(expression).await? == true {
                    return Ok::<(), anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .map_err(|_| anyhow::anyhow!("Timed out waiting for: {expression}"))?
    }

    let dir = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(dir.path())?);
    crate::payment::plugin::testing::install(&store);
    let (app, _rx) = App::new(store.clone(), true);
    let router = router_with_credentials(app, None, None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/#/inbox", listener.local_addr()?);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    tokio::spawn(crate::payment::worker::worker(store.clone()));

    let browser =
        crate::cdp::Browser::launch(&dir.path().join("browser"), true, None, None).await?;
    browser.navigate(&url).await?;
    wait_for(
        &browser,
        "!!document.querySelector('main input[type=file]')",
    )
    .await?;
    let document = browser.call("DOM.getDocument", json!({})).await?;
    let input = browser
        .call(
            "DOM.querySelector",
            json!({"nodeId": document["root"]["nodeId"], "selector": "main input[type=file]"}),
        )
        .await?;
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/payment-slips/conflict.pdf");
    browser
        .call(
            "DOM.setFileInputFiles",
            json!({"nodeId": input["nodeId"], "files": [fixture]}),
        )
        .await?;

    wait_for(
        &browser,
        "document.querySelector('.vendor-block')?.textContent.includes('Manual upload') === true",
    )
    .await?;
    browser
        .eval("document.querySelector('.vendor-block .row').click()")
        .await?;
    wait_for(&browser, "document.querySelector('.inbox-review')?.textContent.includes('Hosted OCR is off') === true").await?;
    browser.eval("[...document.querySelectorAll('.inbox-review button')].find(button => button.textContent === 'Analyze payment details').click()").await?;

    let id = store.read(|s| s.documents[0].id.clone());
    let payment = serde_json::to_string(&format!("/api/documents/{id}/payment"))?;
    wait_for(
        &browser,
        &format!("api('GET', {payment}).then(data => data.analysis?.instructions.some(i => i.qr_code?.status === 'epc') === true)"),
    )
    .await?;
    let evidence = browser
        .eval(&format!("api('GET', {payment}).then(data => data.analysis.instructions.find(i => i.qr_code?.status === 'epc').qr_code)"))
        .await?;
    assert_eq!(evidence["evidence"]["page"], 2);
    let expected = "BCD\n002\n1\nSCT\n\nExample\nAT611904300234573201\nEUR15.00\n\n\nTEST-001";
    let base64 = STANDARD.encode(expected);
    assert_eq!(evidence["payload_base64"], base64);
    browser.eval("[...document.querySelectorAll('.inbox-review button')].find(button => button.textContent === 'Refresh evidence').click()").await?;
    let inspect = "[...document.querySelectorAll('.inbox-review button')].find(button => button.textContent === 'Inspect QR · page 2')";
    wait_for(&browser, &format!("!!{inspect}")).await?;
    browser
        .eval("document.querySelectorAll('.review-fold, .pay-edit').forEach(part => { part.open = true; })")
        .await?;
    browser.eval(&format!("{inspect}.focus()")).await?;
    browser.press_key("Enter").await?;
    assert_eq!(
        browser.eval("document.activeElement.textContent").await?,
        "Payment source · page 2"
    );
    assert_eq!(
        browser
            .eval("document.activeElement.closest('dialog[open]').getAttribute('aria-label')")
            .await?,
        "Payment source · page 2"
    );
    for label in ["Open original PDF", "Close", "Open original PDF"] {
        browser.press_key("Tab").await?;
        assert_eq!(
            browser.eval("document.activeElement.textContent").await?,
            label
        );
    }
    wait_for(
        &browser,
        "document.querySelector('.payment-source img')?.naturalWidth > 0",
    )
    .await?;

    let shown = browser
        .eval(
            r#"({
        text: document.querySelector('.payment-qr-text').textContent,
        base64: document.querySelector('.payment-qr-base64').textContent,
        whitespace: getComputedStyle(document.querySelector('.payment-qr-text')).whiteSpace,
        page: document.querySelector('.payment-source img').alt,
        highlighted: document.querySelector('.payment-region')?.getBoundingClientRect().width > 0,
        original: document.querySelector('.modal a').hash
    })"#,
        )
        .await?;
    assert_eq!(shown["text"], expected);
    assert_eq!(shown["base64"], base64);
    assert_eq!(shown["whitespace"], "pre-wrap");
    assert_eq!(shown["page"], "Original source page 2");
    assert_eq!(shown["highlighted"], true);
    assert_eq!(shown["original"], "#page=2");
    browser.press_key("Escape").await?;
    wait_for(&browser, "!document.querySelector('dialog[open]')").await?;
    assert_eq!(
        browser
            .eval(&format!("document.activeElement === {inspect}"))
            .await?,
        true
    );

    browser
        .eval("document.querySelector('button[aria-label=\"Use QR Amount to pay\"]').click()")
        .await?;
    browser
        .eval("[...document.querySelectorAll('.inbox-review button')].find(button => button.textContent === 'Save').click()")
        .await?;
    wait_for(
        &browser,
        &format!("api('GET', {payment}).then(data => data.review.fields.amount === '15.00')"),
    )
    .await?;
    // A different OCR cache identity leaves the saved QR snapshot as the only evidence.
    browser
        .eval(
            r#"api('GET', '/api/payment-ocr').then(config => api('PUT', '/api/payment-ocr', {
        enabled: false, provider: 'mistral', region: config.region === 'eu' ? 'global' : 'eu'
    }))"#,
        )
        .await?;
    let stale = browser.eval(&format!("api('GET', {payment})")).await?;
    assert_eq!(stale["source_stale"], true);
    assert!(stale["analysis"].is_null());
    browser
        .eval("[...document.querySelectorAll('.inbox-review button')].find(button => button.textContent === 'Refresh evidence').click()")
        .await?;
    let saved = "[...document.querySelectorAll('.inbox-review button')].find(button => button.textContent === 'Saved Amount to pay evidence · page 2')";
    wait_for(&browser, &format!("!!{saved}")).await?;
    browser.eval(&format!("{saved}.click()")).await?;
    wait_for(
        &browser,
        "document.querySelector('.payment-source img')?.naturalWidth > 0",
    )
    .await?;
    assert_eq!(
        browser
            .eval("document.querySelector('.payment-qr-base64').textContent")
            .await?,
        base64
    );
    assert_eq!(
        browser
            .eval("document.querySelector('.payment-qr-text').textContent")
            .await?,
        expected
    );
    assert_eq!(
        browser
            .eval("document.querySelector('.payment-region')?.getBoundingClientRect().width > 0")
            .await?,
        true
    );
    browser.close().await;
    Ok(())
}

#[tokio::test]
async fn detailed_invoice_patch_preserves_clears_and_exact_decimals() -> anyhow::Result<()> {
    let (dir, _, router, org) = setup().await?;
    let patch = |payload| req("PATCH", "/api/documents/mine", &org, payload);
    let response = router
        .clone()
        .oneshot(patch(json!({"invoice_details": {
            "fields": {"due_date": null, "total": "41.1234567890123456789"},
            "items": [],
            "tax_breakdown": [{"rate": "20", "tax_amount": "5"}, {"rate": "10", "tax_amount": "1"}]
        }})))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let invalid = router
        .clone()
        .oneshot(patch(json!({"note": "unsaved", "invoice_details": {
            "fields": {"due_date": "2026-02-31"}
        }})))
        .await?;
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    let selected = router
        .oneshot(req("GET", "/api/documents/mine/payment", &org, Value::Null))
        .await?;
    let details = body(selected).await["invoice_details"].clone();
    assert_eq!(details["fields"]["total"], "41.1234567890123456789");
    assert_eq!(details["fields"].get("due_date"), Some(&Value::Null));
    assert_eq!(details["items"], json!([]));
    assert_eq!(details["tax_breakdown"].as_array().unwrap().len(), 2);
    let reopened = crate::store::Store::open(dir.path())?;
    reopened.read(|s| {
        let doc = s.documents.iter().find(|doc| doc.id == "mine").unwrap();
        assert_eq!(doc.note, "");
        assert_eq!(
            serde_json::to_value(doc).unwrap()["invoice_details"],
            details
        );
    });
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium and Poppler; run explicitly in browser CI"]
async fn detailed_invoice_review_saves_and_reopens_in_browser() -> anyhow::Result<()> {
    use std::time::Duration;

    let dir = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(dir.path())?);
    crate::payment::plugin::testing::install(&store);
    let (app, _rx) = App::new(store.clone(), true);
    let router = router_with_credentials(app, None, None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/#/inbox", listener.local_addr()?);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    tokio::spawn(crate::pdf_text::worker(store.clone()));

    let browser =
        crate::cdp::Browser::launch(&dir.path().join("browser"), true, None, None).await?;
    async fn wait_for(browser: &crate::cdp::Browser, expression: &str) -> anyhow::Result<()> {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                if browser.eval(expression).await? == true {
                    return Ok::<(), anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .map_err(|_| anyhow::anyhow!("Timed out waiting for: {expression}"))?
    }
    // The list is only next to the review on a wide screen.
    browser
        .call(
            "Emulation.setDeviceMetricsOverride",
            json!({"width": 1440, "height": 900, "deviceScaleFactor": 1, "mobile": false}),
        )
        .await?;
    browser.navigate(&url).await?;
    wait_for(
        &browser,
        "!!document.querySelector('main input[type=file]')",
    )
    .await?;
    let document = browser.call("DOM.getDocument", json!({})).await?;
    let input = browser
        .call(
            "DOM.querySelector",
            json!({"nodeId": document["root"]["nodeId"], "selector": "main input[type=file]"}),
        )
        .await?;
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/payment-slips/detailed-invoice.pdf");
    browser
        .call(
            "DOM.setFileInputFiles",
            json!({"nodeId": input["nodeId"], "files": [fixture]}),
        )
        .await?;
    wait_for(&browser, "!!document.querySelector('.vendor-block .row')").await?;
    // Give the list enough rows to scroll without uploading additional PDFs.
    browser
        .eval(
            r#"(() => {
        const [invoice] = S.docs;
        const copies = Array.from({length: 32}, (_, i) => ({...invoice, id: "inbox-test-" + i}));
        S.docs = [...copies.slice(0, 16), invoice, ...copies.slice(16)];
        render();
        const open = document.querySelectorAll('.inbox-open')[16];
        open.scrollIntoView({block: "center"});
        open.focus({preventScroll: true});
        window.inboxListTop = document.querySelector('.inbox-list').scrollTop;
    })()"#,
        )
        .await?;
    browser.press_key("Enter").await?;
    wait_for(&browser, r#"document.activeElement.matches('.inbox-back') &&
        window.inboxListTop > 0 && document.querySelector('.inbox-list').scrollTop === window.inboxListTop"#).await?;
    let wheel = async |selector: &str, delta_y: i32| -> anyhow::Result<()> {
        let rect = browser
            .eval(&format!(
                "document.querySelector({}).getBoundingClientRect().toJSON()",
                serde_json::to_string(selector)?
            ))
            .await?;
        browser
            .call(
                "Input.dispatchMouseEvent",
                json!({
                    "type": "mouseWheel", "x": rect["left"].as_f64().unwrap() + 8.0,
                    "y": rect["bottom"].as_f64().unwrap() - 24.0, "deltaX": 0, "deltaY": delta_y
                }),
            )
            .await?;
        Ok(())
    };
    // The form grows when the values from the invoice arrive, and that moves the scroll position.
    wait_for(
        &browser,
        "!!document.querySelector('.inbox-review .vendor-update')",
    )
    .await?;
    browser
        .eval(
            r#"(() => {
        document.querySelectorAll('.review-fold, .pay-edit').forEach(part => { part.open = true; });
        const pane = document.querySelector('.inbox-review .review-scroll');
        pane.scrollTop = pane.scrollHeight;
        window.inboxReviewTop = pane.scrollTop;
    })()"#,
        )
        .await?;
    wheel(".inbox-review .review-scroll", -300).await?;
    wait_for(
        &browser,
        r#"document.querySelector('.inbox-review .review-scroll').scrollTop < window.inboxReviewTop &&
        document.querySelector('.inbox-list').scrollTop === window.inboxListTop"#,
    )
    .await?;
    browser
        .eval("window.inboxReviewTop = document.querySelector('.inbox-review .review-scroll').scrollTop")
        .await?;
    wheel(".inbox-list", 200).await?;
    wait_for(
        &browser,
        r#"document.querySelector('.inbox-list').scrollTop > window.inboxListTop &&
        document.querySelector('.inbox-review .review-scroll').scrollTop === window.inboxReviewTop"#,
    )
    .await?;
    browser
        .eval("window.inboxListTop = document.querySelector('.inbox-list').scrollTop")
        .await?;
    browser
        .call(
            "Emulation.setDeviceMetricsOverride",
            json!({"width": 390, "height": 720, "deviceScaleFactor": 1, "mobile": false}),
        )
        .await?;
    wait_for(
        &browser,
        r#"document.querySelector('.inbox-list').clientHeight === 0 &&
        document.querySelector('.inbox-review .pane').clientWidth > 300"#,
    )
    .await?;
    browser
        .eval(
            r#"(() => {
        const note = document.querySelector('.inbox-review textarea[placeholder="Add a note..."]');
        note.value = "Keep this Inbox draft";
        note.dispatchEvent(new Event('input'));
    })()"#,
        )
        .await?;
    browser.press_key("Enter").await?;
    wait_for(
        &browser,
        r#"!document.querySelector('.inbox-review') &&
        document.activeElement.matches('.inbox-open[aria-current="true"]') &&
        document.querySelector('.inbox-list').scrollTop === window.inboxListTop"#,
    )
    .await?;
    assert_eq!(
        browser
            .eval(r#"(() => {
            const row = document.activeElement.closest('.inbox-row');
            [...row.querySelectorAll('button')].find(button => button.textContent === "Accept").click();
            return document.body.textContent.includes('Open the invoice and save its details before accepting.');
        })()"#)
            .await?,
        true
    );
    browser.press_key("Enter").await?;
    wait_for(&browser, "document.activeElement.matches('.inbox-back')").await?;
    assert_eq!(
        browser
            .eval(r#"document.querySelector('.inbox-review textarea[placeholder="Add a note..."]').value"#)
            .await?,
        "Keep this Inbox draft"
    );
    browser
        .call(
            "Emulation.setDeviceMetricsOverride",
            json!({"width": 1440, "height": 900, "deviceScaleFactor": 1, "mobile": false}),
        )
        .await?;
    browser.eval("reload('docs').then(() => render())").await?;
    wait_for(
        &browser,
        r#"document.querySelector('[aria-label="Bank name 2"]')?.value === "Example Bank B""#,
    )
    .await?;
    assert_eq!(
        browser
            .eval(r#"document.querySelector('[aria-label="Outstanding balance"]').value"#)
            .await?,
        "40"
    );
    assert_eq!(
        browser
            .eval(r#"document.querySelector('[aria-label="Rate (%) 2"]').value"#)
            .await?,
        "10"
    );
    browser
        .eval(r#"document.querySelector('[aria-label="Source for Account 1, page 1"]').click()"#)
        .await?;
    wait_for(
        &browser,
        "document.querySelector('.viewer-page img')?.naturalWidth > 0 && document.querySelector('.viewer-status').textContent.startsWith('Page 1')",
    )
    .await?;
    browser.press_key("Escape").await?;

    browser.eval(r#"(() => {
        for (const [label, value] of [["Due date", ""], ["Unit price 2", "10.00000000000000001"]]) {
            const input = document.querySelector(`[aria-label="${label}"]`);
            input.value = value;
            input.dispatchEvent(new Event('input'));
        }
        const pane = document.querySelector('.inbox-review .review-scroll');
        pane.scrollTop = pane.scrollHeight - pane.clientHeight - 200;
        window.inboxPaneBeforeSave = pane;
        window.inboxTopBeforeSave = pane.scrollTop;
        [...document.querySelectorAll('.pane button')].find(button => button.textContent === "Save").click();
    })()"#).await?;
    wait_for(&browser, r#"[...document.querySelectorAll('.inbox-review button')].some(button => button.textContent === "Accept") &&
        document.querySelector('[aria-label="Unit price 2"]')?.value === "10.00000000000000001" &&
        api("GET", "/api/documents").then(docs => api("GET", `/api/documents/${docs[0].id}/payment`))
           .then(data => data.invoice_details?.fields?.due_date === null && data.invoice_details.items[1].unit_price === "10.00000000000000001")"#).await?;
    wait_for(
        &browser,
        r#"(() => {
            const pane = document.querySelector('.inbox-review .review-scroll');
            return pane !== window.inboxPaneBeforeSave && window.inboxTopBeforeSave > 1000 &&
                pane.scrollTop === window.inboxTopBeforeSave &&
                pane.querySelector('[aria-label="Payment reference 2"]')?.value === "EXAMPLE-B";
        })()"#,
    )
    .await?;
    browser.eval(r#"[...document.querySelectorAll('.inbox-review button')].find(button => button.textContent === "Accept").click()"#).await?;
    wait_for(&browser, "!document.querySelector('.vendor-block')").await?;
    browser.eval("location.hash = '#/invoices'").await?;
    wait_for(&browser, "!!document.querySelector('.inv-row')").await?;
    browser
        .eval("document.querySelector('.inv-row').click(); document.querySelector('.invoice-edit').click()")
        .await?;
    wait_for(&browser, r#"document.querySelector('[aria-label="Unit price 2"]')?.value === "10.00000000000000001""#).await?;
    assert_eq!(
        browser
            .eval(r#"document.querySelector('[aria-label="Due date"]').value"#)
            .await?,
        ""
    );
    assert_eq!(
        browser
            .eval(r#"document.querySelector('[aria-label="Payment reference 2"]').value"#)
            .await?,
        "EXAMPLE-B"
    );
    browser.eval(r#"api("PUT", "/api/payment-ocr", {
        provider: "mistral", region: "eu", mistral_template: ["invoice_details.due_date", "invoice_details.issue_date"]
    }).then(() => render())"#).await?;
    wait_for(
        &browser,
        r#"(() => {
        const all = [...document.querySelectorAll('.invoice-window .review-scroll input[type="date"]')];
        // BillCraft reads the service period and the cash discount itself, so the template does not hide them.
        const service = (input) => !!input.getAttribute("aria-label")?.startsWith("Service");
        const discount = (input) => input.getAttribute("aria-label") === "Cash discount until";
        const dates = all.filter((input) => !service(input) && !discount(input));
        return all.some(service) && all.some(discount) && dates.length === 2 && dates[0].getAttribute("aria-label") === "Due date"
            && dates[0].closest(".grid2") === dates[1].closest(".grid2");
    })()"#,
    )
    .await?;
    browser
        .eval(
            r#"api("PUT", "/api/payment-ocr", {
        provider: "mistral", region: "eu", mistral_template: null
    }).then(() => render())"#,
        )
        .await?;
    wait_for(&browser, r#"document.querySelector('[aria-label="Unit price 2"]')?.value === "10.00000000000000001""#).await?;

    Ok(())
}

#[tokio::test]
async fn e_invoice_values_come_first_and_keep_their_source() -> anyhow::Result<()> {
    use crate::pdf_text::{Extraction, TextStatus};
    let (_dir, store, router, org) = setup().await?;
    let hash = store.read(|s| s.documents[0].pdf_sha256.clone());
    let xml = std::fs::read("tests/fixtures/einvoice/ubl-invoice.xml")?;
    store.update(|s| s.documents[0].status = crate::model::DocStatus::Pending);
    store.save_text(
        &org,
        &hash,
        &Extraction {
            status: TextStatus::Extracted,
            text: "Invoice number: A\nInvoice total: EUR 99.00".into(),
            pages: 1,
            ocr_pages: 0,
            ocr_text_pages: Vec::new(),
            e_invoice: Some(crate::einvoice::Reading::of(&xml)),
            unread_pages: 0,
            missing_tool: false,
            error: None,
        },
    )?;
    let get = || req("GET", "/api/documents/mine/payment", &org, Value::Null);
    let data = body(router.clone().oneshot(get()).await?).await;
    assert_eq!(data["e_invoice"]["matches"], false);
    assert_eq!(data["invoice_suggestions"]["invoice_id"]["value"], "INV-77");
    assert_eq!(data["invoice_suggestions"]["invoice_id"]["e_invoice"], true);
    let details = &data["invoice_detail_suggestions"]["details"];
    assert_eq!(details["fields"]["total"]["value"], "120.00");
    assert_eq!(details["fields"]["due_date"]["value"], "2026-12-15");
    assert_eq!(
        details["accounts"][0]["iban"]["value"],
        "AT611904300234573201"
    );

    let patch = |number: &str| {
        let value = json!({"invoice_id": number,
            "invoice_field_sources": {"invoice_id": {"kind": "e_invoice", "page": 1}}});
        req("PATCH", "/api/documents/mine", &org, value)
    };
    assert_ne!(
        router.clone().oneshot(patch("B")).await?.status(),
        StatusCode::OK
    );
    assert_eq!(
        router.clone().oneshot(patch("INV-77")).await?.status(),
        StatusCode::OK
    );
    let data = body(router.oneshot(get()).await?).await;
    assert_eq!(
        data["invoice_field_sources"]["invoice_id"]["kind"],
        "e_invoice"
    );
    Ok(())
}

#[tokio::test]
async fn ambiguous_invoice_total_is_omitted_from_live_and_cached_suggestions() -> anyhow::Result<()>
{
    use crate::{
        payment::{invoice::Suggestion, Analysis, Evidence},
        pdf_text::{Extraction, TextStatus},
    };
    let (_dir, store, router, org) = setup().await?;
    let hash = store.read(|s| s.documents[0].pdf_sha256.clone());
    let quote = "Invoice total: EUR 1.234";
    store.save_text(
        &org,
        &hash,
        &Extraction {
            status: TextStatus::Extracted,
            text: format!("Invoice number: A\n{quote}"),
            pages: 1,
            ocr_pages: 0,
            ocr_text_pages: Vec::new(),
            e_invoice: None,
            unread_pages: 0,
            missing_tool: false,
            error: None,
        },
    )?;
    let get = || req("GET", "/api/documents/mine/payment", &org, Value::Null);
    let response = body(router.clone().oneshot(get()).await?).await;
    assert!(response["invoice_suggestions"].get("amount").is_none());
    store.save_payment_analysis(
        &org,
        &hash,
        &store.org(&org).payment_ocr.fingerprint(),
        &Analysis {
            classification: "ordinary_invoice".into(),
            pages: 1,
            partial: false,
            model: "fixture".into(),
            instructions: vec![],
            warnings: vec![],
            detailed_invoice: Default::default(),
            qr_locations: Vec::new(),
            invoice: [(
                "amount".into(),
                Suggestion {
                    remembered: false,
                    ocr: false,
                    e_invoice: false,
                    value: "1234".into(),
                    evidence: Evidence {
                        page: 1,
                        quote: quote.into(),
                        region: None,
                    },
                },
            )]
            .into(),
        },
    )?;
    let response = body(router.oneshot(get()).await?).await;
    assert!(response["invoice_suggestions"].get("amount").is_none());
    Ok(())
}

/// Two organizations in a data folder with an encryption key, and a server with a password.
async fn protected(
    keys: &str,
) -> anyhow::Result<(tempfile::TempDir, Arc<crate::store::Store>, Router, String)> {
    let dir = tempfile::tempdir()?;
    let vault = crate::secrets::Vault::from_lines(keys)?;
    let keys = crate::secrets::Keys::Same(Arc::new(vault));
    let store = Arc::new(crate::store::Store::open_with(dir.path(), keys)?);
    let mut other = store.org("");
    other.id = "other".into();
    store.update(|s| s.organizations.push(other));
    crate::payment::plugin::testing::install(&store);
    let (app, _) = App::new(store.clone(), true);
    let router = router_with_credentials(app, Some("password".into()), None);
    let cookie = administrator(&router, "password").await;
    Ok((dir, store, router, cookie))
}

const KEY: &str = "1111111111111111111111111111111111111111111111111111111111111111";

async fn signed_in(
    router: &Router,
    cookie: &str,
    method: &str,
    path: &str,
    org: &str,
    body: Value,
) -> (StatusCode, Value) {
    let mut request = req(method, path, org, body);
    let cookie = cookie.split(';').next().unwrap().parse().unwrap();
    request.headers_mut().insert(header::COOKIE, cookie);
    let response = router.clone().oneshot(request).await.unwrap();
    (response.status(), self::body(response).await)
}

fn mistral(region: &str) -> Value {
    json!({"enabled": true, "provider": "mistral", "region": region, "key_env": "BC_MISTRAL_NOT_SET",
        "address": crate::payment::plugin::testing::package("billcraft-mistral-ocr").definition.addresses()[region]})
}

#[tokio::test]
async fn a_saved_ocr_key_belongs_to_one_organization_and_address() -> anyhow::Result<()> {
    let (dir, store, router, cookie) = protected(KEY).await?;
    let org = store.org("").id;
    let path = "/api/payment-ocr";
    let call = |method, path, org, body| signed_in(&router, &cookie, method, path, org, body);
    let (_, settings) = call("PUT", path, &org, mistral("eu")).await;
    assert_eq!(settings["key_configured"], false);
    assert_eq!(settings["key_problem"], Value::Null);
    let fingerprint = store.org(&org).payment_ocr.fingerprint();

    let mut with_key = mistral("eu");
    with_key["key"] = json!("  find-me-ocr ");
    with_key["address"] = json!("https://elsewhere.example");
    let (status, _) = call("PUT", path, &org, with_key.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    with_key["address"] =
        settings["plugins"]["billcraft-mistral-ocr"]["address"]["values"]["eu"].clone();
    let (status, saved) = call("PUT", path, &org, with_key).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["key_configured"], true);
    assert_eq!(saved["key_source"], "saved");
    assert!(!saved.to_string().contains("find-me"));
    let key = |org: &str| store.ocr_setup(org).unwrap().unwrap().key();
    assert_eq!(key(&org).as_deref(), Some("find-me-ocr"));
    // The PDFs that were already read stay so.
    assert_eq!(store.org(&org).payment_ocr.fingerprint(), fingerprint);
    for entry in std::fs::read_dir(dir.path())?.flatten() {
        // Neither has contents, and Windows lets nobody read them while they are locked.
        let name = entry.file_name().to_string_lossy().into_owned();
        let locked = name == ".billcraft.lock" || name.ends_with("-shm");
        if entry.path().is_file() && !locked {
            let data = std::fs::read(entry.path())?;
            assert!(!data.windows(7).any(|part| part == b"find-me"));
        }
    }

    let (_, other) = call("PUT", path, "other", mistral("eu")).await;
    assert_eq!(other["key_configured"], false);
    assert_eq!(other["saved_keys"], json!({}));
    assert_eq!(key("other"), None);

    // A running analysis stops, and a restored backup does not use another account.
    let running = store.ocr_setup(&org)?.unwrap();
    assert!(store.ocr_setup_unchanged(&org, &running).is_ok());
    let mut replaced = mistral("eu");
    replaced["key"] = json!("another");
    call("PUT", path, &org, replaced).await;
    assert!(store.ocr_setup_unchanged(&org, &running).is_err());
    let contents =
        serde_json::from_value(json!({"documents": true, "settings": true, "credentials": true}))?;
    let file = crate::archive::backup_file(&store, dir.path(), contents)?;
    let target = tempfile::tempdir()?;
    let target = target.path().join("restored");
    crate::archive::restore_with(
        file.path(),
        &target,
        crate::secrets::Keys::Same(store.read(|state| state.secrets.vault.clone())),
    )?;
    let restored = crate::store::Store::open(&target)?;
    assert!(!restored.org(&org).payment_ocr.enabled);
    assert!(restored.org("other").payment_ocr.enabled);
    drop(restored);

    // The key stays for its address, but it is not used for another one.
    let (_, moved) = call("PUT", path, &org, mistral("global")).await;
    assert_eq!(moved["key_configured"], false);
    assert_eq!(
        moved["saved_keys"]["billcraft-mistral-ocr"]["readable"],
        true
    );
    assert_eq!(key(&org), None);
    let (_, back) = call("PUT", path, &org, mistral("eu")).await;
    assert_eq!(back["key_source"], "saved");

    let remove = "/api/payment-ocr/key/billcraft-mistral-ocr";
    call("DELETE", remove, "other", Value::Null).await;
    assert!(key(&org).is_some());
    let (_, removed) = call("DELETE", remove, &org, Value::Null).await;
    assert_eq!(removed["key_source"], Value::Null);
    assert_eq!(key(&org), None);
    Ok(())
}

#[tokio::test]
async fn an_update_with_another_ocr_address_needs_a_new_approval() -> anyhow::Result<()> {
    let (dir, store, router, cookie) = protected(KEY).await?;
    let org = store.org("").id;
    let path = "/api/payment-ocr";
    let call = |method, body| signed_in(&router, &cookie, method, path, &org, body);
    let mut settings = mistral("eu");
    settings["key"] = json!("secret");
    call("PUT", settings.clone()).await;
    // As if this version had another address than the one that the person allowed.
    store.update(|state| {
        state.organizations[0].payment_ocr.approved_address = "https://old.example/ocr".into();
    });
    let (_, changed) = call("GET", Value::Null).await;
    assert_eq!(changed["approval_required"], true);
    assert_eq!(changed["key_configured"], false);
    assert_eq!(store.ocr_setup(&org)?.unwrap().key(), None);
    settings.as_object_mut().unwrap().remove("key");
    settings["approved_address"] = json!("https://old.example/ocr");
    // A client that does not show the address cannot approve it, also not in another way.
    settings.as_object_mut().unwrap().remove("address");
    let (status, _) = call("PUT", settings.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    settings["region"] = json!("global");
    let (status, _) = call("PUT", settings.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    settings["region"] = json!("eu");
    settings["enabled"] = json!(false);
    let (status, _) = call("PUT", settings.clone()).await;
    assert_eq!(status, StatusCode::OK);
    settings["enabled"] = json!(true);
    let (status, _) = call("PUT", settings.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    settings["address"] =
        changed["plugins"]["billcraft-mistral-ocr"]["address"]["values"]["eu"].clone();
    let (_, approved) = call("PUT", settings).await;
    assert_eq!(approved["approval_required"], false);
    assert_eq!(approved["key_configured"], true);
    // The allowed address stays allowed while it is off. A draft never turns anything off,
    // and a page that shows older settings changes nothing.
    let mut later = mistral("eu");
    later.as_object_mut().unwrap().remove("address");
    let shown = call("GET", Value::Null).await.1["revision"].clone();
    let none = Value::Null;
    for (enabled, draft, revision, expected) in [
        (false, true, &none, StatusCode::CONFLICT),
        (true, false, &shown, StatusCode::OK),
        (false, false, &none, StatusCode::OK),
        (true, false, &shown, StatusCode::CONFLICT),
        (false, true, &none, StatusCode::OK),
        (true, false, &none, StatusCode::OK),
    ] {
        later["enabled"] = json!(enabled);
        later["draft"] = json!(draft);
        later["revision"] = revision.clone();
        assert_eq!(call("PUT", later.clone()).await.0, expected);
    }

    // Settings from before addresses were approved keep working.
    store.update(|state| {
        state.organizations[0].payment_ocr.approved_address.clear();
    });
    drop(router);
    let vault = store.read(|state| state.secrets.vault.clone());
    let store = Arc::into_inner(store);
    drop(store);
    let store = crate::store::Store::open_with(dir.path(), crate::secrets::Keys::Same(vault))?;
    let settings = store.ocr_setup(&org)?.unwrap();
    assert_eq!(
        Some(settings.settings.approved_address.clone()),
        settings.address()
    );
    assert_eq!(settings.key().as_deref(), Some("secret"));
    Ok(())
}

/// After the update that moved the providers to plugins, or after a backup was restored.
#[tokio::test]
async fn pdfs_wait_while_the_ocr_plugin_is_not_installed() -> anyhow::Result<()> {
    let (_dir, store, router, cookie) = protected(KEY).await?;
    let org = store.org("").id;
    let path = "/api/payment-ocr";
    let call = |method, path, body| signed_in(&router, &cookie, method, path, &org, body);
    let mut settings = mistral("eu");
    settings["key"] = json!("secret");
    call("PUT", path, settings).await;
    let installed = store.read(|state| state.plugins.clone());
    store.update(|state| {
        state
            .plugins
            .retain(|plugin| plugin.id != "billcraft-mistral-ocr")
    });

    let doc = serde_json::from_value(
        json!({"id":"new","org_id":org,"type":"invoice","date":"","provider":"scan","pdf_file":"","created_at":"2026-12-01T00:00:00Z"}),
    )?;
    let doc = store.add_document(doc, b"%PDF-1.7 new").unwrap();
    store.schedule_payment_intake(&doc)?;
    assert!(store.pending_payments()?.is_empty());
    let (_, state) = call("GET", "/api/state", Value::Null).await;
    let missing =
        json!([{"kind": "ocr", "id": "billcraft-mistral-ocr", "used_by": [], "needed": true}]);
    assert_eq!(state["missingPlugins"], missing);
    let (_, shown) = call("GET", path, Value::Null).await;
    assert_eq!(shown["plugin_missing"], true);
    assert_eq!(shown["values"]["region"], "eu");
    assert_eq!(
        shown["saved_keys"]["billcraft-mistral-ocr"]["readable"],
        true
    );
    assert_eq!(shown["approval_required"], false);

    // Nothing but the switch can change without the plugin.
    let other = json!({"enabled": false, "plugin": "billcraft-mistral-ocr", "values": {"region": "global"}});
    let (status, off) = call("PUT", path, other).await;
    assert_eq!((status, &off["enabled"]), (StatusCode::OK, &json!(false)));
    assert_eq!(off["values"]["region"], "eu");
    let (status, _) = call("PUT", path, mistral("eu")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    store.update(|state| state.organizations[0].payment_ocr.enabled = true);

    store.update(|state| state.plugins = installed);
    assert_eq!(store.pending_payments()?.len(), 1);
    let setup = store.ocr_setup(&org)?.unwrap();
    assert_eq!(setup.key().as_deref(), Some("secret"));
    // An update can remove a saved choice, and a page can show settings that somebody changed.
    store.update(|state| {
        let ocr = &mut state.organizations[0].payment_ocr;
        ocr.values.insert("region".into(), "removed".into());
        ocr.monthly_page_limit = Some(7);
    });
    let off = json!({"enabled": false, "plugin": "billcraft-mistral-ocr"});
    let (status, off) = call("PUT", path, off).await;
    assert_eq!((status, &off["enabled"]), (StatusCode::OK, &json!(false)));
    assert_eq!(off["monthly_page_limit"], 7);
    assert_eq!(off["values"]["region"], "removed");
    store.update(|state| {
        let ocr = &mut state.organizations[0].payment_ocr;
        ocr.values.insert("region".into(), "eu".into());
        ocr.enabled = true;
    });
    // Deleting the plugin removes its keys, like those of other plugins.
    crate::plugin_store::delete(&store, &store.org("").id, "billcraft-mistral-ocr")?;
    let (_, deleted) = call("GET", path, Value::Null).await;
    assert_eq!(deleted["saved_keys"], json!({}));
    assert_eq!(deleted["enabled"], true);

    // After a new installation, the PDFs also wait for the new key.
    store.update(|state| {
        state.plugins = Default::default();
        state.install_everywhere(crate::payment::plugin::testing::entry(
            crate::payment::plugin::testing::MISTRAL,
        ))
    });
    assert!(store.pending_payments()?.is_empty());
    let (_, waiting) = call("GET", "/api/documents/new/payment", Value::Null).await;
    assert_eq!(waiting["status"], "setup_needed");
    // Saving something else does not end that.
    call("PUT", path, mistral("eu")).await;
    assert!(store.pending_payments()?.is_empty());
    // A job that started right before that does not end without the provider.
    let fingerprint = || store.read(|state| state.organizations[0].payment_ocr.fingerprint());
    let job = crate::payment::storage::PendingJob {
        org: org.clone(),
        hash: doc.pdf_sha256.clone(),
        file: String::new(),
        fingerprint: fingerprint(),
        operation: None,
    };
    let before = store.ocr_setup(&org)?;
    assert!(store.claim_payment(&job)?);
    store.finish_payment(&job, &before, false, Err(anyhow::anyhow!("no key")))?;
    assert!(store.claim_payment(&job)?);
    // With other settings, the PDFs continue under their new identity.
    let mut settings = mistral("global");
    settings["key"] = json!("another");
    call("PUT", path, settings).await;
    assert!(store.pending_payments()?.is_empty());
    store.finish_payment(&job, &before, false, Err(anyhow::anyhow!("no key")))?;
    let pending = store.pending_payments()?;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].fingerprint, fingerprint());
    assert_ne!(pending[0].fingerprint, job.fingerprint);
    // An earlier failure with the other settings does not end the wait.
    let fail = |fingerprint: &str, error: &str| {
        store.db.lock().unwrap().execute(
            "INSERT OR REPLACE INTO payment_analysis (org_id, pdf_sha256, fingerprint, status, error, unsent, updated_at)
             VALUES (?1, ?2, ?3, 'failed', ?4, 1, '')",
            [&org, &doc.pdf_sha256, fingerprint, error],
        )
    };
    // Neither does a result without the provider. Without the mark, the entry stays.
    let merged = |status: &str, model: Option<&str>, unsent: bool| -> anyhow::Result<String> {
        let db = store.db.lock().unwrap();
        db.execute("DELETE FROM payment_analysis", [])?;
        let result = model.map(|model| json!({ "model": model }).to_string());
        for (fingerprint, status, result, unsent) in [
            ("new", status, result, unsent),
            ("old", "queued", None, true),
        ] {
            db.execute(
                "INSERT INTO payment_analysis (org_id, pdf_sha256, fingerprint, status, result, unsent, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, '')",
                rusqlite::params![org, doc.pdf_sha256, fingerprint, status, result, unsent],
            )?;
        }
        crate::payment::storage::carry_payments(&db, &org, "old", "new")?;
        let rows = "SELECT group_concat(fingerprint || ' ' || status) FROM payment_analysis";
        Ok(db.query_row(rows, [], |row| row.get(0))?)
    };
    for (status, model, unsent, expected) in [
        ("failed", None, true, "new queued"),
        ("failed", None, false, "new failed"),
        ("completed", Some("local-qr"), true, "new queued"),
        ("completed", Some("local-qr"), false, "new completed"),
    ] {
        assert_eq!(merged(status, model, unsent)?, expected);
    }
    store.db.lock().unwrap().execute(
        "UPDATE payment_analysis SET fingerprint = ?1, result = NULL, status = 'queued', unsent = 1",
        [fingerprint()],
    )?;
    fail(&job.fingerprint, "Unreachable")?;
    // The key is for the other address, so the PDFs wait again.
    call("PUT", path, mistral("eu")).await;
    assert!(store.pending_payments()?.is_empty());
    let mut settings = mistral("eu");
    settings["key"] = json!("another");
    call("PUT", path, settings).await;
    let pending = store.pending_payments()?;
    assert_eq!(pending[0].fingerprint, job.fingerprint);
    // With an unchanged setup, the failure stays.
    let before = store.ocr_setup(&org)?;
    assert!(store.claim_payment(&job)?);
    let unsent = || {
        let db = store.db.lock().unwrap();
        db.query_row("SELECT unsent FROM payment_analysis", [], |row| {
            row.get::<_, bool>(0)
        })
    };
    store.finish_payment(&job, &before, false, Err(anyhow::anyhow!("Unreachable")))?;
    assert!(unsent()?);
    assert!(store.pending_payments()?.is_empty());
    // Once the PDF was sent, no later attempt sets the mark again.
    for sent in [true, false] {
        store.queue_payment(&org, &doc.pdf_sha256, &job.fingerprint, true)?;
        assert!(store.claim_payment(&job)?);
        if sent {
            store.reserve_payment_pages(&job, 1, before.as_ref().unwrap())?;
        }
        let error = anyhow::anyhow!("Unreachable");
        store.finish_payment(&job, &before, sent, Err(error))?;
        assert!(!unsent()?);
    }

    // Neither does a change to other settings and back while a repeated attempt waits.
    store.queue_payment(&org, &doc.pdf_sha256, &job.fingerprint, true)?;
    let rows = || -> anyhow::Result<String> {
        let rows = "SELECT group_concat(fingerprint || ' ' || status || ' ' || unsent, ',' ORDER BY fingerprint = 'other')
             FROM payment_analysis";
        let db = store.db.lock().unwrap();
        Ok(db.query_row(rows, [], |row| row.get(0))?)
    };
    let own = &job.fingerprint;
    for (from, to, expected) in [
        (
            own.as_str(),
            "other",
            format!("{own} failed 0,other queued 1"),
        ),
        ("other", own.as_str(), format!("{own} failed 0")),
    ] {
        crate::payment::storage::carry_payments(&store.db.lock().unwrap(), &org, from, to)?;
        assert_eq!(rows()?, expected);
    }

    // The plugin is only deleted together with its keys.
    store.db.lock().unwrap().execute_batch(
        "CREATE TEMP TRIGGER keep BEFORE DELETE ON ocr_keys BEGIN SELECT RAISE(ABORT, 'test'); END",
    )?;
    assert!(
        crate::plugin_store::delete(&store, &store.org("").id, "billcraft-mistral-ocr").is_err()
    );
    let setup = store.ocr_setup(&org)?.unwrap();
    assert_eq!(setup.key().as_deref(), Some("another"));
    assert!(!setup.settings.key_removed);
    Ok(())
}

#[tokio::test]
async fn ocr_keys_need_a_password_an_encryption_key_and_a_valid_value() -> anyhow::Result<()> {
    let (_dir, store, router, org) = setup().await?;
    let mut settings = mistral("eu");
    settings["key"] = json!("secret");
    let response = router
        .oneshot(req("PUT", "/api/payment-ocr", &org, settings.clone()))
        .await?;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let message = body(response).await;
    assert!(message["error"].as_str().unwrap().contains("BC_PASSWORD"));
    assert!(!store.org(&org).payment_ocr.enabled);

    let (app, _) = App::new(store.clone(), true);
    let router = router_with_credentials(app, Some("password".into()), None);
    let cookie = administrator(&router, "password").await;
    let path = "/api/payment-ocr";
    let (status, message) = signed_in(&router, &cookie, "PUT", path, &org, settings).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let message = message["error"].as_str().unwrap();
    assert!(message.contains("BC_SECRET_KEY_FILE"));

    let (_dir, store, router, cookie) = protected(KEY).await?;
    let org = store.org("").id;
    for (provider, key) in [
        ("mistral", json!("two words")),
        ("mistral", json!("")),
        ("mistral", json!(5)),
        // Entering a path must not make BillCraft read a file of the server.
        ("google", json!("/etc/hostname")),
        ("google", json!("{}")),
        (
            "google",
            json!(json!({"type": "service_account", "client_email": "me@project.iam.gserviceaccount.com",
                "private_key": "-----BEGIN PRIVATE KEY-----\ncut off"}).to_string()),
        ),
    ] {
        let settings = json!({"provider": provider, "region": "eu", "key": key});
        let (status, _) = signed_in(&router, &cookie, "PUT", path, &org, settings).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{provider}");
    }
    Ok(())
}

#[tokio::test]
async fn mistral_template_validates_saves_and_resets_per_organization() -> anyhow::Result<()> {
    let (_dir, _, router, org) = setup().await?;
    let put = |body| req("PUT", "/api/payment-ocr", &org, body);
    let get = |org| req("GET", "/api/payment-ocr", org, Value::Null);
    let selected = json!(["items.quantity", "invoice_details.due_date"]);
    let settings = body(
        router
            .clone()
            .oneshot(put(json!({"mistral_template": selected})))
            .await?,
    )
    .await;
    assert_eq!(settings["template"], selected);
    assert!(settings["template_fields"]
        .as_array()
        .unwrap()
        .iter()
        .any(|field| field[0] == "items.unit_price"));

    let invalid = router
        .clone()
        .oneshot(put(
            json!({"mistral_template": ["items.quantity", "items.quantity"]}),
        ))
        .await?;
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    let payment = body(
        router
            .clone()
            .oneshot(req("GET", "/api/documents/mine/payment", &org, Value::Null))
            .await?,
    )
    .await;
    assert_eq!(payment["template"], selected);
    let other = body(router.clone().oneshot(get("other")).await?).await;
    assert!(other["template"].is_null());

    let switched = body(
        router
            .clone()
            .oneshot(put(json!({"provider":"azure"})))
            .await?,
    )
    .await;
    assert_eq!(switched["template"], selected);
    let payment = body(
        router
            .clone()
            .oneshot(req("GET", "/api/documents/mine/payment", &org, Value::Null))
            .await?,
    )
    .await;
    assert!(payment["template"].is_null());

    let reset = body(
        router
            .oneshot(put(json!({"mistral_template": null})))
            .await?,
    )
    .await;
    assert!(reset["template"].is_null());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium and Poppler; run explicitly in browser CI"]
async fn field_sources_survive_review_and_acceptance() -> anyhow::Result<()> {
    use crate::payment::{invoice::Suggestion, Analysis, Candidate, Evidence, Instruction};
    use std::time::Duration;

    let dir = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(dir.path())?);
    let org = store.org("").id;
    let doc = store.add_document(
        serde_json::from_value(json!({
            "id": "sources-inbox", "org_id": org, "type": "invoice", "date": "2026-12-01", "vendor": "Acme",
            "vendor_id": "acme", "amount": 12.3, "currency": "EUR",
            "provider": "scan", "pdf_file": "", "status": "pending", "created_at": "2026-12-01T00:00:00Z",
        }))?,
        include_bytes!("../../tests/fixtures/payment-slips/conflict.pdf"),
    ).ok_or_else(|| anyhow::anyhow!("Could not store the Inbox invoice fixture"))?;
    let fingerprint = store.org(&org).payment_ocr.fingerprint();
    let mut instruction = Instruction::new(1, "Payment slip".into());
    instruction.printed.insert(
        "amount".into(),
        Candidate::printed("value", "12.30", "Amount to pay: 12.30", 1),
    );
    instruction
        .qr
        .insert("amount".into(), Candidate::decoded("amount", "15.00", 2));
    instruction.bind_identity();
    let suggestion = |value: &str| Suggestion {
        remembered: false,
        value: value.into(),
        evidence: Evidence {
            page: 1,
            quote: format!("Invoice number: {value}"),
            region: None,
        },
        ocr: true,
        e_invoice: false,
    };
    let mut analysis: Analysis = serde_json::from_value(json!({
        "classification": "attached_slip",
        "pages": 2,
        "partial": false,
        "model": crate::payment::MODEL,
        "invoice": { "invoice_id": suggestion("007") },
        "instructions": [instruction],
        "warnings": [],
    }))?;
    store.save_payment_analysis(&org, &doc.pdf_sha256, &fingerprint, &analysis)?;

    let (app, _rx) = App::new(store.clone(), true);
    let router = router_with_credentials(app, None, None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/#/inbox", listener.local_addr()?);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let browser =
        crate::cdp::Browser::launch(&dir.path().join("browser"), true, None, None).await?;
    let wait = async |expression: &str| -> anyhow::Result<()> {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                if browser.eval(expression).await? == true {
                    return Ok::<(), anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .map_err(|_| anyhow::anyhow!("Timed out waiting for: {expression}"))?
    };
    browser.navigate(&url).await?;
    wait("!!document.querySelector('.inbox-open')").await?;
    browser.eval(r#"(() => {
        window.input = label => document.querySelector(`.pane input[aria-label="${label}"]`);
        window.source = label => input(label)?.closest('.field').querySelector('[data-field-source]')?.textContent;
        window.button = label => [...document.querySelectorAll('.pane button')].find(button => button.textContent === label);
        document.querySelector('.inbox-open').click();
    })()"#).await?;
    wait(
        r#"input('Invoice ID')?.value === '007' && source('Invoice ID') === 'OCR' &&
        !!document.querySelector('[aria-label="Source for Invoice ID, page 1"]') &&
        !source('Invoice total')"#,
    )
    .await?;
    wait(
        r#"['OCR', 'QR'].every((kind, index) => {
        const candidate = document.querySelector(`[aria-label="Use ${kind} Amount to pay"]`);
        return candidate?.textContent === `Use ${kind}` &&
            [...candidate.closest('td').querySelectorAll('button')].some(button =>
                button.textContent === `Page ${index + 1}`);
    })"#,
    )
    .await?;
    browser
        .eval(r#"document.querySelector('[aria-label="Use QR Amount to pay"]').click()"#)
        .await?;
    wait(r#"input('Your Amount to pay')?.value === '15.00' &&
        source('Your Amount to pay') === 'QR' &&
        [...document.querySelectorAll('.payment-selection')].some(marker =>
          marker.textContent === 'Selected' && marker.parentElement.textContent.includes('Use QR')) &&
        !!document.querySelector('[aria-label="Source for Amount to pay, page 2"]')"#).await?;
    analysis
        .invoice
        .insert("invoice_id".into(), suggestion("099"));
    store.save_payment_analysis(&org, &doc.pdf_sha256, &fingerprint, &analysis)?;
    browser.eval("button('Refresh evidence').click()").await?;
    wait(
        r#"!!document.querySelector('[aria-label="Use OCR value 099 for Invoice ID"]') && source('Invoice ID') === 'OCR' &&
        input('Invoice ID').value === '007' && input('Your Amount to pay').value === '15.00' &&
        source('Your Amount to pay') === 'QR'"#,
    )
    .await?;
    browser.eval("button('Save').click()").await?;
    wait(r#"document.querySelector('.pane [role="alert"]:not([hidden])')?.textContent.includes('The extraction source for Invoice ID changed.')"#).await?;
    assert_eq!(
        store.read(|state| state.documents[0].invoice_id.clone()),
        doc.invoice_id
    );
    browser
        .eval("input('Invoice ID').dispatchEvent(new Event('input'))")
        .await?;
    wait("input('Invoice ID').value === '007' && source('Invoice ID') === 'Manual'").await?;

    browser.eval("button('Analyze again').click()").await?;
    wait(r#"document.querySelector('.inbox-review').textContent.includes('Payment analysis queued.') &&
        source('Invoice ID') === 'Manual' && input('Invoice ID').value === '007'"#).await?;
    analysis
        .invoice
        .insert("invoice_id".into(), suggestion("101"));
    store.save_payment_analysis(&org, &doc.pdf_sha256, &fingerprint, &analysis)?;
    browser.eval("button('Refresh evidence').click()").await?;
    wait(
        r#"!!document.querySelector('[aria-label="Use OCR value 101 for Invoice ID"]') && source('Invoice ID') === 'Manual' &&
        input('Invoice ID').value === '007' && source('Your Amount to pay') === 'QR'"#,
    )
    .await?;
    assert_eq!(
        store.read(|state| state.documents[0].invoice_id.clone()),
        doc.invoice_id
    );
    browser.eval("button('Save').click()").await?;
    wait("S.docs.find(doc => doc.id === 'sources-inbox')?.invoice_id === '007' && source('Invoice ID') === 'Manual'").await?;

    // Nobody said yet how it is paid, so Accept does nothing but say so.
    browser.eval("button('Accept').click()").await?;
    wait(r#"document.querySelector('.required-note').textContent === 'Missing: How it is paid'"#)
        .await?;
    browser
        .eval(
            r#"(() => {
            const method = document.querySelector('.is-missing select');
            method.value = 'transfer';
            method.dispatchEvent(new Event('input', { bubbles: true }));
            button('Accept').click();
        })()"#,
        )
        .await?;
    wait("S.docs.some(doc => doc.id === 'sources-inbox' && doc.status === 'accepted')").await?;
    browser.eval("location.hash = '#/invoices'").await?;
    wait("!!document.querySelector('.inv-row .v')").await?;
    browser
        .eval("document.querySelector('.inv-row .v').click()")
        .await?;
    // The accepted invoice has no form until somebody opens the window with it.
    wait(
        r#"document.querySelector('.invoice-head')?.textContent.includes('007') &&
        document.querySelector('.invoice-facts') && !document.querySelector('.pane input[type=text]')"#,
    )
    .await?;
    browser
        .eval("document.querySelector('.invoice-edit').click()")
        .await?;
    wait(
        r#"!!document.querySelector('.invoice-window') && document.getElementById('root').inert &&
        input('Invoice ID')?.value === '007' && source('Invoice ID') === 'Manual' &&
        input('Your Amount to pay')?.value === '15.00' && source('Your Amount to pay') === 'QR' &&
        !!document.querySelector('[aria-label="Source for Amount to pay, page 2"]') &&
        !!button('Saved Amount to pay evidence · page 2')"#,
    )
    .await?;
    // A value of the document that is chosen here keeps its source as in the Inbox.
    browser
        .eval(r#"document.querySelector('[aria-label="Use OCR value 101 for Invoice ID"]').click(); button('Save').click()"#)
        .await?;
    wait(
        r#"!document.querySelector('.invoice-window') && !document.getElementById('root').inert &&
        document.querySelector('.invoice-head')?.textContent.includes('101')"#,
    )
    .await?;
    browser
        .eval("document.querySelector('.invoice-edit').click()")
        .await?;
    wait("input('Invoice ID')?.value === '101' && source('Invoice ID') === 'OCR'").await?;

    // The sign-in must not be behind the window, and the changes are still there after it.
    browser
        .eval(
            "input('Invoice ID').value = '102'; input('Invoice ID').dispatchEvent(new Event('input')); showLogin()",
        )
        .await?;
    wait(
        r#"!document.querySelector('.invoice-window') && !document.getElementById('root').inert &&
        !!document.querySelector('.login')"#,
    )
    .await?;
    browser.eval("loginVisible = false; render()").await?;
    wait("input('Invoice ID')?.value === '102'").await?;

    // Another vendor or tag can take the invoice out of the filtered list, but not out of the window.
    browser
        .eval("S.ui.search = 'nothing has this'; render()")
        .await?;
    wait("!document.querySelector('.inv-row') && invoiceResults.data?.total === 0").await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    wait("input('Invoice ID')?.value === '102'").await?;
    browser.eval("button('Close').click()").await?;
    wait(
        r#"!document.querySelector('.invoice-window') &&
        document.getElementById('toasts').textContent.includes('has changes that are not saved')"#,
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn invoice_field_sources_follow_saved_values_and_require_ocr_evidence() -> anyhow::Result<()>
{
    use crate::payment::MODEL;

    let (_dir, store, router, org) = setup().await?;
    let hash = store.update_documents(|state| {
        let doc = state
            .documents
            .iter_mut()
            .find(|doc| doc.id == "mine")
            .unwrap();
        doc.status = DocStatus::Pending;
        doc.currency = Some("EUR".into());
        doc.pdf_sha256.clone()
    })?;
    let fingerprint = store.org(&org).payment_ocr.fingerprint();
    store.save_payment_analysis(
        &org,
        &hash,
        &fingerprint,
        &serde_json::from_value(json!({
            "classification": "ordinary_invoice",
            "pages": 2,
            "partial": false,
            "model": MODEL,
            "instructions": [],
            "warnings": [],
            "invoice": {
                "invoice_id": {
                    "value": "0042",
                    "ocr": true,
                    "evidence": { "page": 2, "quote": "Invoice number: 0042" },
                },
            },
        }))?,
    )?;
    let get = || req("GET", "/api/documents/mine/payment", &org, json!({}));
    let patch = |payload| req("PATCH", "/api/documents/mine", &org, payload);

    let response = router
        .clone()
        .oneshot(patch(json!({
            "invoice_id": "0042",
            "note": "unsaved",
            "invoice_field_sources": { "invoice_id": { "kind": "ocr", "page": 1 } },
        })))
        .await?;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    store.read(|state| {
        let doc = state.documents.iter().find(|doc| doc.id == "mine").unwrap();
        assert_ne!(doc.invoice_id, "0042");
        assert_ne!(doc.note, "unsaved");
        assert!(!doc
            .metadata
            .contains_key(crate::payment::invoice::FIELD_SOURCES));
    });

    for (payload, expected) in [
        (
            json!({"invoice_id":"0042","invoice_field_sources":{"invoice_id":{"kind":"ocr","page":2}}}),
            json!({"kind":"ocr","page":2}),
        ),
        (
            json!({"invoice_id":"0042","invoice_field_sources":{"invoice_id":{"kind":"manual"}}}),
            json!({"kind":"manual"}),
        ),
        (json!({"invoice_id":"0043"}), Value::Null),
    ] {
        let response = router.clone().oneshot(patch(payload)).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let review = body(router.clone().oneshot(get()).await?).await;
        assert_eq!(review["invoice_field_sources"]["invoice_id"], expected);
        assert!(review["invoice_field_sources"]["currency"].is_null());
    }
    Ok(())
}

#[tokio::test]
async fn a_service_period_is_saved_as_a_pair_and_listed_for_clients() -> anyhow::Result<()> {
    let (_dir, store, router, org) = setup().await?;
    let patch = |details: Value| {
        let payload =
            json!({"note": "changed", "vendor": "New vendor", "invoice_details": details});
        router
            .clone()
            .oneshot(req("PATCH", "/api/documents/mine", &org, payload))
    };
    let known = || {
        store.read(|state| {
            let doc = state.documents.iter().find(|doc| doc.id == "mine").unwrap();
            let listed = super::safe_document(doc);
            assert!(listed.get("invoice_details").is_none());
            let items = json!([{"from": "2026-11-01", "through": "2026-11-01"}]);
            let rows = doc.invoice_details.items.is_some();
            assert_eq!(
                listed["item_service_periods"],
                if rows { items } else { json!([]) }
            );
            (listed["service_period"].clone(), doc.note.clone())
        })
    };
    let fields = |fields: Value| json!({"fields": fields});
    let bad = [
        fields(json!({"service_start": "2026-11-01"})),
        fields(json!({"service_start": "2026-11-30", "service_end": "2026-11-01"})),
        fields(json!({"service_start": "01.11.2026", "service_end": "2026-11-30"})),
        json!({"items": [{"description": "Power", "service_end": "2026-11-30"}]}),
        json!({"items": [{"service_start": "2026-11-31", "service_end": "2026-12-01"}]}),
    ];
    for details in &bad {
        assert_eq!(
            patch(details.clone()).await?.status(),
            StatusCode::BAD_REQUEST,
            "{details}"
        );
        assert_eq!(known().0, Value::Null);
        assert_ne!(known().1, "changed");
    }

    store.read(|state| assert!(state.vendors.iter().all(|v| v.name != "New vendor")));

    let days = json!({"service_start": "2025-12-15", "service_end": "2026-12-14"});
    let row =
        json!({"description": "Power", "service_start": "2026-11-01", "service_end": "2026-11-01"});
    let details = json!({"fields": days, "items": [row]});
    assert_eq!(patch(details).await?.status(), StatusCode::OK);
    let period = json!({"from": "2025-12-15", "through": "2026-12-14"});
    assert_eq!(known().0, period);

    // One date can change alone, if the result is still a period.
    let end = |date: Value| patch(fields(json!({"service_end": date})));
    assert_eq!(end(Value::Null).await?.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        end(json!("2025-12-14")).await?.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(known().0, period);
    assert_eq!(end(json!("2025-12-31")).await?.status(), StatusCode::OK);
    assert_eq!(known().0["through"], "2025-12-31");

    let cleared = fields(json!({"service_start": null, "service_end": null}));
    assert_eq!(patch(cleared).await?.status(), StatusCode::OK);
    assert_eq!(known().0, Value::Null);
    store.read(|state| {
        let doc = state.documents.iter().find(|doc| doc.id == "mine").unwrap();
        let saved = serde_json::to_value(&doc.invoice_details).unwrap();
        // The empty value stays, so a later analysis does not fill it again.
        assert_eq!(
            saved["fields"],
            json!({"service_start": null, "service_end": null})
        );
        assert_eq!(saved["items"][0]["service_end"], "2026-11-01");
    });
    Ok(())
}

#[tokio::test]
async fn a_key_is_only_tested_at_the_shown_address_and_within_the_limit() -> anyhow::Result<()> {
    let (_dir, store, router, cookie) = protected(KEY).await?;
    let org = store.org("").id;
    let before = json!(store.org(&org).payment_ocr);
    let test = |extra: Value| {
        let mut body = mistral("eu");
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let path = "/api/payment-ocr/test";
        signed_in(&router, &cookie, "POST", path, &org, body)
    };
    let elsewhere = json!({"key": "marker-key", "address": "https://elsewhere.example"});
    assert_eq!(test(elsewhere).await.0, StatusCode::CONFLICT);
    let (status, reply) = test(json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(reply.to_string().contains("is missing"), "{reply}");
    let (status, reply) = test(json!({"key": "marker-key", "monthly_page_limit": 0})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(reply.to_string().contains("limit is reached"), "{reply}");
    assert!(!reply.to_string().contains("marker-key"));
    assert!(store.org(&org).ocr_page_usage.is_empty());
    assert_eq!(json!(store.org(&org).payment_ocr), before);
    store.count_ocr_test(&org, Some(1))?;
    assert!(store.count_ocr_test(&org, Some(1)).is_err());
    // Another tab can have lowered the saved limit.
    store.update(|state| state.organizations[0].payment_ocr.monthly_page_limit = Some(1));
    assert!(store.count_ocr_test(&org, None).is_err());
    assert!(store.count_ocr_test(&org, Some(5)).is_err());
    Ok(())
}

#[ignore = "requires Chromium and Poppler; run explicitly in browser CI"]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inbox_values_are_picked_from_the_page_by_click_and_drag() -> anyhow::Result<()> {
    use std::time::Duration;

    let dir = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(dir.path())?);
    let org = store.org("").id;
    let doc = store
        .add_document(
            serde_json::from_value(json!({
                "id": "pick-inbox", "org_id": org, "type": "invoice", "date": "",
                "provider": "scan", "pdf_file": "", "status": "pending", "created_at": "2026-12-01T00:00:00Z",
            }))?,
            include_bytes!("../../tests/fixtures/payment-slips/conflict.pdf"),
        )
        .ok_or_else(|| anyhow::anyhow!("Could not store the Inbox invoice fixture"))?;
    // The pages can be shown once the text of the PDF is read.
    let analysis = serde_json::from_value(json!({
        "classification": "ordinary_invoice", "pages": 2, "partial": false,
        "model": crate::payment::MODEL, "instructions": [], "warnings": [],
    }))?;
    let fingerprint = store.org(&org).payment_ocr.fingerprint();
    store.save_payment_analysis(&org, &doc.pdf_sha256, &fingerprint, &analysis)?;

    let (app, _rx) = App::new(store.clone(), true);
    let router = router_with_credentials(app, None, None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/#/inbox", listener.local_addr()?);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let browser =
        crate::cdp::Browser::launch(&dir.path().join("browser"), true, None, None).await?;
    let wait = async |expression: &str| -> anyhow::Result<()> {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                if browser.eval(expression).await? == true {
                    return Ok::<(), anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .map_err(|_| anyhow::anyhow!("Timed out waiting for: {expression}"))?
    };
    // The middle of an element, for a real mouse.
    let middle = async |element: &str| -> anyhow::Result<(f64, f64)> {
        let place = browser
            .eval(&format!("(() => {{ const r = {element}.getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; }})()"))
            .await?;
        Ok((place[0].as_f64().unwrap(), place[1].as_f64().unwrap()))
    };
    let click = async |element: &str| -> anyhow::Result<()> {
        let (x, y) = middle(element).await?;
        browser.mouse_click(x, y).await
    };
    let mouse = async |kind: &str, x: f64, y: f64| -> anyhow::Result<()> {
        browser
            .call(
                "Input.dispatchMouseEvent",
                json!({"type": kind, "x": x, "y": y, "button": "left", "buttons": 1, "clickCount": 1}),
            )
            .await?;
        Ok(())
    };
    browser.navigate(&url).await?;
    wait("!!document.querySelector('.inbox-open')").await?;
    browser
        .eval(
            r#"(() => {
        window.box = text => [...document.querySelectorAll('.value-box')].find(box => box.getAttribute('aria-label').startsWith(text));
        window.input = name => document.querySelector(`.review-form [data-field="${name}"] input`);
        window.status = () => document.querySelector('.viewer-status').textContent;
        document.querySelector('.inbox-open').click();
    })()"#,
        )
        .await?;
    wait("!!window.box('TEST-001') && !!window.box('999,00')").await?;

    // Click the field, then the value.
    click("input('amount')").await?;
    wait("document.querySelector('.viewer-status').textContent === 'Click the value for Invoice total on the page.'").await?;
    click("box('999,00')").await?;
    wait("Number(input('amount').value) === 999 && box('999,00').classList.contains('used')")
        .await?;

    // Drag a value onto a field.
    let (x, y) = middle("box('TEST-001')").await?;
    let (to_x, to_y) = middle("input('invoice_id')").await?;
    mouse("mouseMoved", x, y).await?;
    mouse("mousePressed", x, y).await?;
    mouse("mouseMoved", x + 20., y + 20.).await?;
    mouse("mouseMoved", to_x, to_y).await?;
    wait("!!input('invoice_id').closest('.pick-over.pick-fits') && !!input('date').closest('.pick-no')").await?;
    mouse("mouseReleased", to_x, to_y).await?;
    wait("input('invoice_id').value === 'TEST-001' && !document.querySelector('.pick-ghost, .pick-fits, .menu')").await?;

    // A value of the wrong kind changes nothing.
    click("input('date')").await?;
    click("box('TEST-001')").await?;
    wait("input('date').value === '' && document.querySelector('.viewer-status').textContent.includes('is not a date')").await?;

    // Choose the field for a value, and take it back.
    browser.eval("document.activeElement.blur()").await?;
    browser
        .eval("document.querySelectorAll('.viewer-page')[1].scrollIntoView()")
        .await?;
    wait("!!box('AT61')").await?;
    browser
        .eval("box('AT61').scrollIntoView({ block: 'center' })")
        .await?;
    click("box('AT61')").await?;
    wait("!!document.querySelector('.menu .mi')").await?;
    browser.eval("[...document.querySelectorAll('.menu .mi')].find(item => item.textContent.startsWith('IBAN')).click()").await?;
    wait("input('pay_iban').value === 'AT611904300234573201'").await?;
    browser.eval("[...document.querySelectorAll('.viewer-tools button')].find(button => button.textContent === 'Undo').click()").await?;
    wait("input('pay_iban').value === ''").await?;

    // The picked values are saved as entered by a person.
    browser.eval("[...document.querySelectorAll('.review-form button')].find(button => button.textContent === 'Save').click()").await?;
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let doc = store.read(|s| s.documents[0].clone());
            if doc.invoice_id == "TEST-001" && doc.amount == Some(999.) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_new_invoice_starts_with_the_usual_way_of_its_vendor() -> anyhow::Result<()> {
    let (_dir, store, router, org) = setup().await?;
    let hash = store.read(|s| s.documents[0].pdf_sha256.clone());
    let ask = |method: &'static str, path: &str, value: Value| {
        let request = router.clone().oneshot(req(method, path, &org, value));
        async move {
            let response = request.await.unwrap();
            let status = response.status();
            (status, body(response).await)
        }
    };
    let (_, vendor) = ask(
        "POST",
        "/api/vendors",
        json!({"name": "Stadtwerke", "usual_payment": "direct_debit"}),
    )
    .await;
    assert_eq!(vendor["usual_payment"], "direct_debit");
    let id = vendor["id"].as_str().unwrap().to_owned();
    store.update(|s| {
        s.documents[0].status = crate::model::DocStatus::Pending;
        s.documents[0].vendor_id = Some(id.clone());
    });
    let (mine, payment) = ("/api/documents/mine", "/api/documents/mine/payment");
    // Nobody knows yet what the document says.
    let (_, data) = ask("GET", payment, Value::Null).await;
    assert_eq!(data["usual_payment"], Value::Null);
    assert_eq!(data["text_pending"], true);
    let save = |text: &str| {
        let text = crate::pdf_text::Extraction {
            status: crate::pdf_text::TextStatus::Extracted,
            text: text.into(),
            pages: 1,
            ocr_pages: 0,
            ocr_text_pages: Vec::new(),
            e_invoice: None,
            unread_pages: 0,
            missing_tool: false,
            error: None,
        };
        store.save_text(&org, &hash, &text)
    };
    let suggested = |data: &Value| {
        data["invoice_detail_suggestions"]["details"]["fields"]["payment_method"].clone()
    };

    save("Invoice number: A\nIBAN: AT61 1904 3002 3457 3201\nBitte überweisen Sie den Betrag.")?;
    let (_, data) = ask("GET", payment, Value::Null).await;
    assert_eq!(suggested(&data), Value::Null);
    assert_eq!(
        data["usual_payment"],
        json!({"method": "direct_debit", "state": "differs", "document": "transfer", "words": "Bitte überweisen"})
    );

    save("Invoice number: A\nIBAN: AT61 1904 3002 3457 3201")?;
    let (_, data) = ask("GET", payment, Value::Null).await;
    assert_eq!(
        suggested(&data),
        json!({"value": "direct_debit", "vendor": true})
    );
    assert_eq!(data["usual_payment"]["state"], "used");

    let change = |value: &str| {
        json!({"invoice_details": {"fields": {"payment_method": value}},
            "invoice_field_sources": {"fields.payment_method": {"kind": "vendor"}}})
    };
    let kind = || {
        store.read(|s| {
            s.documents[0].metadata["invoice_field_sources"]["fields.payment_method"]["kind"]
                .clone()
        })
    };
    assert_eq!(
        ask("PATCH", mine, change("direct_debit")).await.0,
        StatusCode::OK
    );
    assert_eq!(kind(), "vendor");

    // The usual way of another vendor does not stay with the invoice, but a choice does.
    let (_, other) = ask(
        "POST",
        "/api/vendors",
        json!({"name": "Hosting", "usual_payment": "paid"}),
    )
    .await;
    let move_to = |from: &str, to: &str| json!({"action": "select", "previous_vendor_id": from, "vendor_id": to});
    let assign = "/api/documents/mine/vendor";
    let other = other["id"].as_str().unwrap();
    assert_eq!(
        ask("PATCH", assign, move_to(&id, other)).await.0,
        StatusCode::OK
    );
    let (_, data) = ask("GET", payment, Value::Null).await;
    assert_eq!(suggested(&data)["value"], "paid");
    let chosen = json!({"invoice_details": {"fields": {"payment_method": "direct_debit"}}});
    assert_eq!(ask("PATCH", mine, chosen).await.0, StatusCode::OK);
    assert_eq!(
        ask("PATCH", assign, move_to(other, &id)).await.0,
        StatusCode::OK
    );

    // A saved invoice keeps its choice, whatever the vendor gets later.
    let vendor_path = format!("/api/vendors/{id}");
    let edit = json!({"usual_payment": "paid", "expected": {"usual_payment": "direct_debit"}});
    assert_eq!(
        ask("PATCH", &vendor_path, edit.clone()).await.0,
        StatusCode::OK
    );
    assert_eq!(
        ask("PATCH", &vendor_path, edit).await.0,
        StatusCode::CONFLICT
    );
    let (_, data) = ask("GET", payment, Value::Null).await;
    assert_eq!(data["usual_payment"], Value::Null);
    assert_eq!(
        data["invoice_details"]["fields"]["payment_method"],
        "direct_debit"
    );
    // A value that is not the vendor's counts as chosen by the person.
    assert_eq!(
        ask("PATCH", mine, change("transfer")).await.0,
        StatusCode::OK
    );
    assert_eq!(kind(), "manual");
    // So does an empty choice that a person saved.
    let open = json!({"invoice_details": {"fields": {"payment_method": null}}});
    assert_eq!(ask("PATCH", mine, open).await.0, StatusCode::OK);
    let (_, data) = ask("GET", payment, Value::Null).await;
    assert_eq!(data["usual_payment"], Value::Null);

    let wrong = json!({"usual_payment": "cash"});
    assert_eq!(
        ask("PATCH", &vendor_path, wrong).await.0,
        StatusCode::BAD_REQUEST
    );
    let none = json!({"usual_payment": "", "expected": {"usual_payment": "paid"}});
    assert_eq!(ask("PATCH", &vendor_path, none).await.0, StatusCode::OK);
    assert_eq!(store.read(|s| s.vendors[0].usual_payment), None);
    Ok(())
}
