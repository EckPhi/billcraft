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
    let config = json!({"enabled":true,"region":"eu","key_env":"BC_MISTRAL_EXAMPLE"});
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
    assert_eq!(value["model"], crate::payment::MODEL);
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
    let response=router.clone().oneshot(req("PUT","/api/payment-ocr",&org,json!({"enabled":true,"provider":"google","region":"us","key_env":"BC_GOOGLE_COMPANY","google_project":"project-123","google_processor":"abc","google_version":"pretrained-ocr-v2.1-2024-08-07","azure_endpoint":"https://user:fixture-secret@not-azure.invalid"}))).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let settings = body(response).await;
    assert_eq!(settings["provider"], "google");
    assert_eq!(settings["azure_endpoint"], "");
    assert!(!settings.to_string().contains("fixture-secret"));
    assert_eq!(
        store.read(|s| s.documents[0].payment_review.as_ref().unwrap().fields["amount"].clone()),
        Some("12.30".into())
    );
    assert!(store.pending_payments()?.is_empty());
    Ok(())
}
