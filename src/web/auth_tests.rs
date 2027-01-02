use super::*;
use axum::http::Request;
use tower::ServiceExt;

#[tokio::test]
async fn upload_bearer_cannot_read_settings_on_an_open_server() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let (app, _) = App::new(store, true);
    let router = router_with_credentials(app, None, Some("upload-secret".into()));
    let response = router
        .oneshot(
            Request::builder()
                .uri("/api/settings")
                .header(header::AUTHORIZATION, "Bearer upload-secret")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    Ok(())
}

#[tokio::test]
async fn credentials_are_scoped_revocable_and_bound_to_one_organization() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let org = store.org("").id;
    let (meta, secret) = store.create_api_credential("reader", &org, vec!["read".into()])?;
    let token = format!("Bearer {}", secret.expose());
    let (app, _) = App::new(store.clone(), true);
    let router = router_with_credentials(app, Some("password".into()), None);
    for (path, method, selected_org, expected) in [
        ("/api/documents", "GET", org.as_str(), StatusCode::OK),
        ("/api/run", "GET", "", StatusCode::OK),
        ("/api/settings", "GET", "", StatusCode::FORBIDDEN),
        ("/api/run", "POST", "", StatusCode::FORBIDDEN),
        (
            "/api/documents",
            "GET",
            "another-org",
            StatusCode::FORBIDDEN,
        ),
        ("/api/credentials", "GET", "", StatusCode::FORBIDDEN),
    ] {
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header(header::AUTHORIZATION, &token)
                    .header("X-Org", selected_org)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), expected, "{method} {path}");
    }
    assert!(store.revoke_api_credential(&meta.id, None)?);
    let response = router
        .oneshot(
            Request::builder()
                .uri("/api/documents")
                .header(header::AUTHORIZATION, token)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    Ok(())
}

async fn body_json(response: Response) -> anyhow::Result<Value> {
    Ok(serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 1 << 20).await?,
    )?)
}

#[tokio::test]
async fn object_ids_batches_and_run_details_cannot_cross_organizations() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let own = store.org("").id;
    let mut foreign = store.org("");
    foreign.id = "foreign-org".into();
    foreign.name = "Foreign".into();
    let foreign_id = foreign.id.clone();
    store.update(|s| s.organizations.push(foreign));
    for (id, org) in [
        ("own-doc", own.as_str()),
        ("foreign-doc", foreign_id.as_str()),
    ] {
        let doc = serde_json::from_value(
            json!({"id": id, "org_id": org, "type": "invoice", "date": "2026-11-17", "vendor": id, "provider": "scan", "pdf_file": "", "created_at": "2026-11-17T12:00:00Z"}),
        )?;
        store
            .store_document(doc, format!("%PDF-1.7\n{id}").as_bytes())
            .map_err(|_| anyhow::anyhow!("fixture intake failed"))?;
    }
    let integration: Integration = serde_json::from_value(
        json!({"id": "foreign-integration", "org_id": foreign_id, "name": "Foreign integration", "kind": "plugin", "created_at": "2026-11-17T12:00:00Z"}),
    )?;
    let make_run = |id: &str, org: &str| -> anyhow::Result<RunRecord> {
        Ok(serde_json::from_value(
            json!({"id": id, "org_id": org, "started_at": "2026-11-17T12:00:00Z", "mode": "ready", "trigger": "manual", "new_documents": 0, "items": []}),
        )?)
    };
    store.update(|s| {
        s.integrations.push(integration);
        s.runs = vec![
            make_run("global-run", "").unwrap(),
            make_run("foreign-run", &foreign_id).unwrap(),
            make_run("own-run", &own).unwrap(),
        ];
    });
    let (_, secret) =
        store.create_api_credential("robot", &own, vec!["read".into(), "collect".into()])?;
    let token = format!("Bearer {}", secret.expose());
    let (app, _) = App::new(store.clone(), true);
    *app.current.lock().unwrap() = Some(make_run("active-foreign", &foreign_id)?);
    let router = router_with_credentials(app.clone(), Some("password".into()), None);
    for (method, path, body, expected) in [
        (
            "GET",
            "/api/documents/foreign-doc/pdf",
            "",
            StatusCode::NOT_FOUND,
        ),
        ("GET", "/api/documents/own-doc/pdf", "", StatusCode::OK),
        (
            "GET",
            "/api/documents/zip?ids=own-doc,foreign-doc",
            "",
            StatusCode::NOT_FOUND,
        ),
        (
            "POST",
            "/api/documents/zip",
            r#"{"ids":["own-doc","foreign-doc"]}"#,
            StatusCode::NOT_FOUND,
        ),
        (
            "POST",
            "/api/integrations/foreign-integration/run",
            "",
            StatusCode::NOT_FOUND,
        ),
        (
            "POST",
            "/api/run",
            r#"{"only":["foreign-integration"]}"#,
            StatusCode::NOT_FOUND,
        ),
        ("POST", "/api/run/stop", "", StatusCode::NOT_FOUND),
    ] {
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header(header::AUTHORIZATION, &token)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body))?,
            )
            .await?;
        assert_eq!(response.status(), expected, "{method} {path}");
    }
    assert!(!app.stopping());
    for path in [
        "/api/documents",
        "/api/integrations",
        "/api/runs",
        "/api/run",
    ] {
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .header(header::AUTHORIZATION, &token)
                    .body(Body::empty())?,
            )
            .await?;
        let body = body_json(response).await?;
        let text = body.to_string();
        assert!(!text.contains("foreign"), "{path}: {text}");
        assert!(!text.contains("global-run"));
        if path == "/api/run" {
            assert_eq!(body["run"]["id"], "own-run");
            assert_eq!(body["running"], false);
        }
    }
    let mut own_run = make_run("active-own", &own)?;
    own_run.items.push(serde_json::from_value(json!({"integration_id": "own", "org_name": "own", "name": "own", "status": "running", "reason": "private-secret", "found": 0, "new": 0, "log": ["private-secret"]}))?);
    *app.current.lock().unwrap() = Some(own_run);
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/run")
                .header(header::AUTHORIZATION, &token)
                .body(Body::empty())?,
        )
        .await?;
    assert!(!body_json(response)
        .await?
        .to_string()
        .contains("private-secret"));
    let response = router
        .oneshot(
            Request::post("/api/run/stop")
                .header(header::AUTHORIZATION, &token)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(app.stopping());
    Ok(())
}

#[tokio::test]
async fn credential_management_requires_an_actual_admin_session_and_custom_header(
) -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let org = store.org("").id;
    let (app, _) = App::new(store.clone(), true);
    let router = router_with_credentials(app, Some("password".into()), None);
    let cookie = administrator(&router, "password").await;
    let create = || {
        Request::post("/api/credentials")
            .header(header::COOKIE, &cookie)
            .header(header::CONTENT_TYPE, "application/json")
    };
    let payload = json!({"label": "ci", "org_id": org, "scopes": ["upload"]}).to_string();
    let denied = router
        .clone()
        .oneshot(create().body(Body::from(payload.clone()))?)
        .await?;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    let created = router
        .clone()
        .oneshot(
            create()
                .header("X-BillCraft-Admin", "1")
                .body(Body::from(payload))?,
        )
        .await?;
    assert_eq!(created.status(), StatusCode::OK);
    assert_eq!(created.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        created.headers()[header::CONTENT_TYPE],
        "application/octet-stream"
    );
    let secret = String::from_utf8(
        axum::body::to_bytes(created.into_body(), 4096)
            .await?
            .to_vec(),
    )?;
    assert!(store.authenticate_api(&secret)?.is_some());
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/credentials")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())?,
        )
        .await?;
    let list = body_json(response).await?;
    assert!(!list.to_string().contains(&secret));
    assert!(!list.to_string().contains("digest"));
    let id = list[0]["id"].as_str().unwrap();
    let response = router
        .oneshot(
            Request::delete(format!("/api/credentials/{id}"))
                .header(header::COOKIE, &cookie)
                .header("X-BillCraft-Admin", "1")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(store.authenticate_api(&secret)?.is_none());
    let (app, _) = App::new(store, true);
    let open = router_with_credentials(app, None, None);
    let response = open
        .oneshot(
            Request::builder()
                .uri("/api/credentials")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test]
async fn upload_tokens_cannot_collect_or_read_and_invalid_bearers_never_fall_back(
) -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let org = store.org("").id;
    let (_, upload) = store.create_api_credential("upload", &org, vec!["upload".into()])?;
    let (_, collect) = store.create_api_credential("collect", &org, vec!["collect".into()])?;
    let (app, _) = App::new(store, true);
    let router = router_with_credentials(app, None, Some("legacy-upload".into()));
    for token in [upload.expose(), "legacy-upload"] {
        for (method, path, expected) in [
            ("GET", "/api/documents", StatusCode::FORBIDDEN),
            ("POST", "/api/run", StatusCode::FORBIDDEN),
            (
                "POST",
                "/api/documents/upload?mode=scan",
                StatusCode::BAD_REQUEST,
            ),
        ] {
            let response = router
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(path)
                        .header(header::AUTHORIZATION, format!("Bearer {token}"))
                        .body(Body::empty())?,
                )
                .await?;
            assert_eq!(response.status(), expected);
        }
        let response = router
            .clone()
            .oneshot(
                Request::post("/api/documents/upload")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .header("X-Org", "unknown")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(
            response.status(),
            if token == "legacy-upload" {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::FORBIDDEN
            }
        );
    }
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/run")
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", collect.expose()),
                )
                .body(Body::empty())?,
        )
        .await?;
    // Collectors may follow their own (sanitised, org-limited) runs.
    assert_eq!(response.status(), StatusCode::OK);
    // Basic is not a BillCraft credential (it carries no scope), so on this open server it is
    // treated like a request without credentials; only bearers are checked strictly.
    for authorization in [
        "Bearer revoked-or-invalid",
        "bearer revoked-or-invalid",
        "Bearer ",
    ] {
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/documents")
                    .header(header::AUTHORIZATION, authorization)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    Ok(())
}

#[tokio::test]
async fn managed_upload_reuses_scan_intake_auto_export_and_duplicate_handling() -> anyhow::Result<()>
{
    let directory = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let org = store.org("").id;
    let (_, secret) = store.create_api_credential("scanner", &org, vec!["upload".into()])?;
    let (app, _rx) = App::new(store.clone(), true);
    let router = router_with_credentials(app, Some("password".into()), None);
    let multipart = concat!("--boundary\r\nContent-Disposition: form-data; name=\"file\"; filename=\"scan.pdf\"\r\nContent-Type: application/pdf\r\n\r\n%PDF-1.7\nminimal\r\n",
        "--boundary\r\nContent-Disposition: form-data; name=\"metadata\"\r\n\r\n{\"vendor\":\"Example\",\"invoice_id\":\"I-1\",\"date\":\"2026-11-17\",\"amount\":12,\"currency\":\"EUR\"}\r\n--boundary--\r\n");
    let request = || {
        Request::post("/api/documents/upload?mode=scan&auto_export=true")
            .header(header::AUTHORIZATION, format!("Bearer {}", secret.expose()))
            .header(
                header::CONTENT_TYPE,
                "multipart/form-data; boundary=boundary",
            )
            .body(Body::from(multipart))
    };
    let response = router.clone().oneshot(request()?).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let first = body_json(response).await?;
    assert_eq!(first["status"], "accepted");
    // It goes on once its text shows no signs of a credit note.
    assert_eq!(first["export"], "held_for_text");
    assert_eq!(first["export_queued"], false);
    assert_eq!(first["duplicate"], false);
    assert_eq!(store.read(|s| s.documents[0].org_id.clone()), org);
    let response = router.oneshot(request()?).await?;
    let duplicate = body_json(response).await?;
    assert_eq!(duplicate["id"], first["id"]);
    assert_eq!(duplicate["duplicate"], true);
    assert_eq!(duplicate["status"], "accepted");
    assert_eq!(store.read(|s| s.documents.len()), 1);
    Ok(())
}

#[tokio::test]
async fn deleting_the_bound_organization_during_body_extraction_never_collects_another_org(
) -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let mut bound = store.org("");
    bound.id = "bound-org".into();
    store.update(|s| s.organizations.push(bound));
    let (_, secret) =
        store.create_api_credential("collector", "bound-org", vec!["collect".into()])?;
    let (app, _) = App::new(store.clone(), true);
    let router = router_with_credentials(app.clone(), None, None);
    let deleting_store = store.clone();
    let stream = futures_util::stream::once(async move {
        deleting_store.update(|s| s.organizations.retain(|o| o.id != "bound-org"));
        Ok::<_, std::io::Error>(axum::body::Bytes::from_static(b"{}"))
    });
    let response = router
        .oneshot(
            Request::post("/api/run")
                .header(header::AUTHORIZATION, format!("Bearer {}", secret.expose()))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from_stream(stream))?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(app.current.lock().unwrap().is_none());
    Ok(())
}

#[tokio::test]
async fn bearer_invoice_lists_exclude_export_errors_references_and_provider_metadata(
) -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let org = store.org("").id;
    let doc: Document = serde_json::from_value(json!({
        "id": "invoice", "org_id": org, "type": "invoice", "date": "2026-11-17",
        "vendor": "Example", "provider": "scan", "status": "accepted", "pdf_file": "",
        "created_at": "2026-11-17T12:00:00Z", "metadata": {"provider_token": "provider-secret"},
        "exports": {"webhook": {"status": "failed", "timestamp": "2026-11-17T12:00:00Z", "error": "https://webhook.example?key=destination-secret", "reference": "destination-secret"}}
    }))?;
    store
        .store_document(doc, b"%PDF-1.7\nminimal")
        .map_err(|_| anyhow::anyhow!("fixture intake failed"))?;
    let (_, secret) = store.create_api_credential("reader", &org, vec!["read".into()])?;
    let (app, _) = App::new(store, true);
    let router = router_with_credentials(app, None, None);
    for path in ["/api/documents", "/api/invoices"] {
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .header(header::AUTHORIZATION, format!("Bearer {}", secret.expose()))
                    .body(Body::empty())?,
            )
            .await?;
        let value = body_json(response).await?;
        let text = value.to_string();
        assert!(text.contains("invoice"));
        assert!(!text.contains("destination-secret"), "{path}: {text}");
        assert!(!text.contains("provider-secret"), "{path}: {text}");
        // Tags are invoice data: automation sees assignments and their effective result.
        let doc = if path == "/api/documents" {
            &value[0]
        } else {
            &value["docs"][0]
        };
        for key in ["tags", "effective_tags", "missing_groups"] {
            assert!(doc.get(key).is_some(), "{path}: missing {key} in {doc}");
        }
        let browser = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .header("X-Org", &org)
                    .body(Body::empty())?,
            )
            .await?;
        assert!(body_json(browser)
            .await?
            .to_string()
            .contains("destination-secret"));
    }
    Ok(())
}

#[tokio::test]
async fn reader_accepts_ids_only_invoice_pages() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let org = store.org("").id;
    let (_, secret) = store.create_api_credential("reader", &org, vec!["read".into()])?;
    let (app, _) = App::new(store, true);
    let router = router_with_credentials(app, None, None);
    let response = router
        .oneshot(
            Request::builder()
                .uri("/api/invoices?ids_only=true")
                .header(header::AUTHORIZATION, format!("Bearer {}", secret.expose()))
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_json(response).await?, json!([]));
    Ok(())
}

#[tokio::test]
async fn proxy_basic_auth_and_stale_orgs_keep_browser_sessions_working() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let org = store.org("").id;
    let (app, _) = App::new(store.clone(), true);
    let router = router_with_credentials(app, Some("password".into()), None);
    let cookie = administrator(&router, "password").await;
    // A reverse proxy forwarding Basic credentials must not displace the session cookie,
    // and an organization deleted elsewhere falls back instead of breaking the interface.
    for (path, authorization) in [
        ("/api/state", "Basic dXNlcjpwYXNz"),
        ("/api/credentials", "Basic dXNlcjpwYXNz"),
    ] {
        let response = router
            .clone()
            .oneshot(
                Request::get(path)
                    .header(header::COOKIE, &cookie)
                    .header(header::AUTHORIZATION, authorization)
                    .header("X-Org", "deleted-org")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        if path == "/api/state" {
            assert_eq!(body_json(response).await?["orgId"], org);
        }
    }
    // Without a session, a Basic header alone is still not a sign-in.
    let response = router
        .clone()
        .oneshot(
            Request::get("/api/state")
                .header(header::AUTHORIZATION, "Basic dXNlcjpwYXNz")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    // Bearer requests stay strict about unknown organizations.
    let (_, secret) = store.create_api_credential("reader", &org, vec!["read".into()])?;
    let response = router
        .oneshot(
            Request::get("/api/documents")
                .header(header::AUTHORIZATION, format!("Bearer {}", secret.expose()))
                .header("X-Org", "deleted-org")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    Ok(())
}

#[tokio::test]
async fn bearer_scheme_is_case_insensitive_and_collectors_can_follow_runs() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let org = store.org("").id;
    let (_, secret) = store.create_api_credential("collector", &org, vec!["collect".into()])?;
    let (app, _) = App::new(store, true);
    let router = router_with_credentials(app, Some("password".into()), None);
    for (path, expected) in [
        ("/api/run", StatusCode::OK),
        ("/api/runs", StatusCode::OK),
        ("/api/invoices", StatusCode::FORBIDDEN),
        ("/api/documents", StatusCode::FORBIDDEN),
    ] {
        let response = router
            .clone()
            .oneshot(
                Request::get(path)
                    .header(header::AUTHORIZATION, format!("bearer {}", secret.expose()))
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), expected, "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn stale_session_orgs_never_create_data_or_runs_in_another_org() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let org = store.org("").id;
    let (app, _) = App::new(store.clone(), true);
    // Open server: requests are sessions without a bearer.
    let router = router_with_credentials(app, None, None);
    let send = |method: &str, uri: &str, org: Option<&str>, body: Value| {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(org) = org {
            request = request.header("X-Org", org);
        }
        let request = request.body(Body::from(body.to_string())).unwrap();
        router.clone().oneshot(request)
    };
    for (uri, body) in [
        ("/api/vendors", json!({"name": "Stale vendor"})),
        ("/api/tags", json!({"name": "stale-tag"})),
        ("/api/tag-groups", json!({"name": "Stale group"})),
        ("/api/run", json!({"mode": "ready"})),
    ] {
        let response = send("POST", uri, Some("deleted-org"), body).await?;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
    }
    store.read(|s| {
        assert!(s.vendors.iter().all(|v| v.name != "Stale vendor"));
        assert!(s.tags.iter().all(|t| t.name != "stale-tag"));
        assert!(s.tag_groups.iter().all(|g| g.name != "Stale group"));
    });
    // Reads still fall back so the interface can recover, and a missing header means the
    // first organization for writes too.
    let state = send("GET", "/api/state", Some("deleted-org"), Value::Null).await?;
    assert_eq!(body_json(state).await?["orgId"], org);
    let created = send(
        "POST",
        "/api/vendors",
        None,
        json!({"name": "Default vendor"}),
    )
    .await?;
    assert_eq!(created.status(), StatusCode::OK);
    assert!(store.read(|s| s
        .vendors
        .iter()
        .any(|v| v.name == "Default vendor" && v.org_id == org)));
    Ok(())
}

#[tokio::test]
async fn readers_can_resolve_tag_names_for_their_own_organization_only() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let org = store.org("").id;
    let mut other = store.org("");
    other.id = "other-org".into();
    other.name = "Other".into();
    store.update(|s| {
        s.organizations.push(other);
        crate::tags::create_tag(s, &org, "mine", None).unwrap();
        crate::tags::create_tag(s, "other-org", "theirs", None).unwrap();
    });
    let (_, reader) = store.create_api_credential("reader", &org, vec!["read".into()])?;
    let (_, collector) = store.create_api_credential("collector", &org, vec!["collect".into()])?;
    let (app, _) = App::new(store, true);
    let router = router_with_credentials(app, Some("password".into()), None);
    let get = |token: String, org: &str| {
        Request::get("/api/tags")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header("X-Org", org)
            .body(Body::empty())
            .unwrap()
    };
    let response = router
        .clone()
        .oneshot(get(reader.expose().into(), ""))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let text = body_json(response).await?.to_string();
    assert!(text.contains("mine") && !text.contains("theirs"), "{text}");
    let response = router
        .clone()
        .oneshot(get(reader.expose().into(), "other-org"))
        .await?;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = router.oneshot(get(collector.expose().into(), "")).await?;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    Ok(())
}

#[tokio::test]
async fn readers_get_pdf_text_of_their_own_organization_only() -> anyhow::Result<()> {
    use crate::pdf_text::{Extraction, TextStatus};
    let directory = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let org = store.org("").id;
    let mut other = store.org("");
    other.id = "other-org".into();
    store.update(|s| s.organizations.push(other));
    for (id, org, pdf) in [
        ("mine", org.as_str(), &b"%PDF-1.7 mine"[..]),
        ("waiting", org.as_str(), b"%PDF-1.7 waiting"),
        ("theirs", "other-org", b"%PDF-1.7 theirs"),
    ] {
        let doc: Document = serde_json::from_value(json!({
            "id": id, "org_id": org, "type": "invoice", "date": "2026-12-01",
            "provider": "local", "pdf_file": "", "created_at": "2026-12-01T00:00:00Z"
        }))?;
        let doc = store.add_document(doc, pdf).unwrap();
        if id != "waiting" {
            let read = Extraction {
                status: TextStatus::Extracted,
                text: format!("Text of {id}"),
                pages: 1,
                ocr_pages: 0,
                ocr_text_pages: Vec::new(),
                e_invoice: None,
                unread_pages: 0,
                missing_tool: false,
                error: None,
            };
            store.save_text(org, &doc.pdf_sha256, &read)?;
        }
    }
    let (_, reader) = store.create_api_credential("reader", &org, vec!["read".into()])?;
    let (_, collector) = store.create_api_credential("collector", &org, vec!["collect".into()])?;
    let (app, _) = App::new(store, true);
    let router = router_with_credentials(app, Some("password".into()), None);
    let get = |token: &str, id: &str| {
        Request::get(format!("/api/documents/{id}/text"))
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap()
    };
    let response = router.clone().oneshot(get(reader.expose(), "mine")).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await?;
    assert_eq!(body["status"], "extracted");
    assert_eq!(body["text"], "Text of mine");
    assert_eq!(body["pages"], 1);

    let response = router
        .clone()
        .oneshot(get(reader.expose(), "waiting"))
        .await?;
    assert_eq!(body_json(response).await?, json!({"status": "pending"}));

    let response = router
        .clone()
        .oneshot(get(reader.expose(), "theirs"))
        .await?;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = router.oneshot(get(collector.expose(), "mine")).await?;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    Ok(())
}

#[tokio::test]
async fn ids_only_reach_objects_of_the_selected_organization() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let own = store.org("").id;
    let mut other = store.org("");
    other.id = "other-org".into();
    other.name = "Other".into();
    store.update(|s| s.organizations.push(other));
    let doc = json!({"id": "doc", "org_id": "other-org", "type": "invoice", "date": "2026-11-17", "vendor": "Shop", "provider": "scan", "pdf_file": "", "created_at": "2026-11-17T12:00:00Z"});
    store
        .store_document(serde_json::from_value(doc)?, b"%PDF-1.7\ndoc")
        .map_err(|_| anyhow::anyhow!("fixture intake failed"))?;
    let integration = json!({"id": "mail", "org_id": "other-org", "name": "Mail", "kind": "email", "created_at": "2026-11-17T12:00:00Z"});
    let integration: Integration = serde_json::from_value(integration)?;
    let (group, tag) = store.update(|s| {
        s.integrations.push(integration);
        let group = crate::tags::create_group(s, "other-org", "Group", Default::default());
        let tag = crate::tags::create_tag(s, "other-org", "Tag", None);
        (group.unwrap().id, tag.unwrap().id)
    });
    let (app, _) = App::new(store.clone(), true);
    let router = router_with_credentials(app, None, None);
    let send = |method: &str, path: &str, org: &str, body: &Value| {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("X-Org", org)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let router = router.clone();
        async move { router.oneshot(request).await.unwrap().status() }
    };
    let ids = json!({"ids": ["doc"], "status": "ignored"});
    let tag_path = format!("/api/tags/{tag}");
    let group_path = format!("/api/tag-groups/{group}");
    let requests = [
        ("POST", "/api/documents/status", ids.clone()),
        ("POST", "/api/documents/delete", ids.clone()),
        ("POST", "/api/documents/restore", ids.clone()),
        ("PATCH", tag_path.as_str(), json!({"name": "Renamed"})),
        ("DELETE", tag_path.as_str(), Value::Null),
        ("PATCH", group_path.as_str(), json!({"name": "Renamed"})),
        ("DELETE", group_path.as_str(), Value::Null),
        (
            "PATCH",
            "/api/integrations/mail",
            json!({"name": "Renamed"}),
        ),
        (
            "POST",
            "/api/integrations/mail/read-again",
            json!({"since": ""}),
        ),
        ("POST", "/api/integrations/mail/forget-session", Value::Null),
        ("DELETE", "/api/integrations/mail", Value::Null),
        ("POST", "/api/documents/purge", ids),
    ];
    let doc = json!({"id": "own-doc", "org_id": own, "type": "invoice", "date": "2026-11-17", "vendor": "Shop", "provider": "scan", "pdf_file": "", "created_at": "2026-11-17T12:00:00Z"});
    store
        .store_document(serde_json::from_value(doc)?, b"%PDF-1.7\nown-doc")
        .map_err(|_| anyhow::anyhow!("fixture intake failed"))?;
    let before = store.read(|s| json!([s, s.documents]));
    for (method, path, body) in &requests {
        let status = send(method, path, &own, body).await;
        assert!(status.is_client_error(), "{method} {path}: {status}");
    }
    for path in ["run", "test-sign-in", "load-options"] {
        let path = format!("/api/integrations/mail/{path}");
        let status = send("POST", &path, &own, &Value::Null).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(store.read(|s| json!([s, s.documents])), before);
    // One invoice of another organization stops the whole batch, a deleted one does not.
    for (path, fields) in [("status", "ignored"), ("delete", ""), ("purge", "")] {
        let path = format!("/api/documents/{path}");
        let mixed = json!({"ids": ["own-doc", "doc"], "status": fields});
        let status = send("POST", &path, &own, &mixed).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(store.read(|s| json!([s, s.documents])), before);
    let gone = json!({"ids": ["own-doc", "gone"]});
    let status = send("POST", "/api/documents/purge", &own, &gone).await;
    assert_eq!(status, StatusCode::OK);
    // The same requests work in the organization that the objects belong to.
    for (method, path, body) in &requests {
        let status = send(method, path, "other-org", body).await;
        assert_eq!(status, StatusCode::OK, "{method} {path}");
        if path.starts_with("/api/documents/") {
            let doc = store.read(|s| s.documents.first().cloned());
            assert_eq!(doc.is_none(), path.ends_with("purge"), "{path}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn edit_and_erp_credentials_do_daily_work_only() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let org = store.org("").id;
    for alone in ["edit", "erp"] {
        let scopes = vec![alone.to_string()];
        assert!(store.create_api_credential("x", &org, scopes).is_err());
    }
    let token = |scopes: &[&str]| -> anyhow::Result<String> {
        let scopes = scopes.iter().map(|scope| scope.to_string()).collect();
        let (_, secret) = store.create_api_credential("robot", &org, scopes)?;
        Ok(format!("Bearer {}", secret.expose()))
    };
    let (read, edit, erp) = (
        token(&["read"])?,
        token(&["read", "edit"])?,
        token(&["read", "erp"])?,
    );
    let vendor = store.vendor_for(&org, "Acme", None).unwrap().id;
    store.update(|state| {
        let vendor = state.vendors.iter_mut().find(|v| v.id == vendor).unwrap();
        vendor.profile.iban = "AT611904300234573201".into();
    });
    let (app, _) = App::new(store.clone(), true);
    let router = router_with_credentials(app, Some("password".into()), None);
    let call = async |token: &str, method: &str, path: &str, body: Value| {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, token)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        (status, text)
    };
    let vendor_path = format!("/api/vendors/{vendor}");
    for (method, path, body, allowed) in [
        ("GET", "/api/vendors", Value::Null, &edit),
        ("GET", "/api/attention", Value::Null, &edit),
        ("PATCH", &*vendor_path, json!({"name": "Acme Ltd"}), &edit),
        (
            "POST",
            "/api/documents/status",
            json!({"ids": [], "status": "accepted"}),
            &edit,
        ),
        ("GET", "/api/erp-connections", Value::Null, &erp),
        ("GET", "/api/erp-states", Value::Null, &erp),
        ("GET", "/api/erp-mappings", Value::Null, &erp),
        ("GET", "/api/erp-sync", Value::Null, &erp),
    ] {
        for token in [&read, &edit, &erp] {
            let (status, text) = call(token, method, path, body.clone()).await;
            let expected = match token == allowed {
                true => StatusCode::OK,
                false => StatusCode::FORBIDDEN,
            };
            assert_eq!(status, expected, "{method} {path}: {text}");
        }
    }
    // What could redirect a payment or skip the review stays with people.
    for change in [
        json!({"iban": ""}),
        json!({"bic": "X"}),
        json!({"other_accounts": []}),
        json!({"expected": {"other_accounts": []}}),
        json!({"acceptance": "auto_accepted"}),
        json!({"sender_addresses": ["a@example.com"]}),
        json!({"price_notice": "off"}),
        json!({"remove_register_source": true}),
    ] {
        let (status, text) = call(&edit, "PATCH", &vendor_path, change.clone()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{change}: {text}");
    }
    let declined = json!({"auto_accept_declined": true});
    let (status, _) = call(&edit, "PATCH", &vendor_path, declined).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // With Auto Accept, the way of payment decides whether IBANs are compared.
    let accept = |acceptance| store.update(|state| state.vendors[0].acceptance = acceptance);
    let debit = json!({"usual_payment": "direct_debit"});
    for (acceptance, expected) in [
        (
            crate::model::Acceptance::AutoAccepted,
            StatusCode::FORBIDDEN,
        ),
        (crate::model::Acceptance::ManualReview, StatusCode::OK),
    ] {
        accept(acceptance);
        let (status, text) = call(&edit, "PATCH", &vendor_path, debit.clone()).await;
        assert_eq!(status, expected, "{text}");
    }
    let new = json!({"name": "New", "iban": "AT611904300234573201"});
    let (status, _) = call(&edit, "POST", "/api/vendors", new).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let accounts = json!({"invoice_details": {"accounts": []}});
    let (status, _) = call(&edit, "PATCH", "/api/documents/x", accounts).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let reviewed = json!({"invoice_ocr_reviewed": ["type"]});
    let (status, _) = call(&edit, "PATCH", "/api/documents/x", reviewed).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    store.update(|state| {
        let account = crate::model::BankAccount {
            iban: "DE89370400440532013000".into(),
            bic: String::new(),
        };
        state.vendors[0].profile.add_account(account);
    });
    let (_, vendors) = call(&edit, "GET", "/api/vendors", Value::Null).await;
    assert!(vendors.contains("Acme Ltd") && !vendors.contains("iban"));
    let stored = store.read(|state| state.vendors[0].profile.iban.clone());
    assert_eq!(stored, "AT611904300234573201");
    let hidden = json!({"issue": "overdue:x", "facts": "x", "action": "open"});
    let (status, _) = call(&edit, "POST", "/api/attention/decisions", hidden).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let absent = json!({"transfer": "t", "action": "confirm_absent"});
    let (status, _) = call(&erp, "POST", "/api/erp-transfers/x", absent).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    for (method, path) in [
        ("POST", "/api/documents/purge"),
        ("POST", "/api/documents/delete"),
        ("PUT", "/api/settings"),
        ("PUT", "/api/erp-mappings"),
        ("GET", "/api/erp-connection"),
        ("DELETE", &*vendor_path),
    ] {
        for token in [&edit, &erp] {
            let (status, _) = call(token, method, path, json!({})).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_program_cannot_accept_an_invoice_with_another_iban() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let org = store.org("").id;
    let vendor = store.vendor_for(&org, "Acme", None).unwrap().id;
    store.update_documents(|state| {
        for (id, vendor_id) in [("known", Some(vendor.clone())), ("other", None)] {
            let doc = json!({"id": id, "org_id": org, "type": "invoice", "date": "2026-12-01",
                "vendor": "Acme", "vendor_id": vendor_id, "provider": "local", "status": "pending",
                "created_at": Utc::now(), "pdf_file": format!("{id}.pdf"), "pdf_sha256": id});
            state.documents.push(serde_json::from_value(doc).unwrap());
        }
        state.vendors[0].profile.iban = "AT611904300234573201".into();
    })?;
    let scopes = vec!["read".into(), "edit".into()];
    let (_, secret) = store.create_api_credential("robot", &org, scopes)?;
    let (app, _) = App::new(store.clone(), true);
    let router = router_with_credentials(app, None, None);
    let accept = async |id: &str, token: Option<&str>| {
        let body = json!({"ids": [id], "status": "accepted", "incomplete": true});
        let mut request =
            Request::post("/api/documents/status").header(header::CONTENT_TYPE, "application/json");
        if let Some(token) = token {
            request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let request = request.body(Body::from(body.to_string())).unwrap();
        router.clone().oneshot(request).await.unwrap().status()
    };
    let token = Some(secret.expose());
    // The text is not read yet, so nobody knows which IBAN the document shows.
    assert_eq!(accept("known", token).await, StatusCode::CONFLICT);
    let doc = store.read(|state| state.documents[0].clone());
    let text = crate::pdf_text::Extraction {
        text: "IBAN DE89 3704 0044 0532 0130 00".into(),
        status: crate::pdf_text::TextStatus::Extracted,
        pages: 1,
        ocr_pages: 0,
        ocr_text_pages: vec![],
        e_invoice: None,
        unread_pages: 0,
        missing_tool: false,
        error: None,
    };
    store.save_text(&org, &doc.pdf_sha256, &text)?;
    assert_eq!(
        accept("known", token).await,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(accept("other", token).await, StatusCode::OK);
    let by_person = |index: usize| store.read(|state| state.documents[index].accepted_by_person);
    assert!(!by_person(1));
    // Naming the vendor later does not get around it.
    let text_of_other = store.read(|state| state.documents[1].pdf_sha256.clone());
    store.save_text(&org, &text_of_other, &text)?;
    let name_vendor = async || {
        let request = Request::patch("/api/documents/other")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Bearer {}", secret.expose()))
            .body(Body::from(json!({"vendor_id": vendor}).to_string()))
            .unwrap();
        router.clone().oneshot(request).await.unwrap().status()
    };
    assert_eq!(name_vendor().await, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(store.read(|state| state.documents[1].vendor_id.is_none()));
    // Nor does a question that came after accepting. Its answer no longer accepts the invoice.
    store.update_documents(|state| {
        for doc in &mut state.documents {
            doc.invoice_id = "2026-1234".into();
            (doc.amount, doc.currency) = (Some(120.0), Some("EUR".into()));
        }
        state.documents[1].status = crate::model::DocStatus::Pending;
        state.documents[1].same_invoice =
            Some(serde_json::from_value(json!({"with": ["known"], "accepted": true})).unwrap());
    })?;
    assert_eq!(name_vendor().await, StatusCode::OK);
    store.read(|state| {
        let doc = &state.documents[1];
        assert_eq!(doc.status, crate::model::DocStatus::Pending);
        assert!(doc.same_invoice.as_ref().is_none_or(|same| !same.accepted));
    });
    assert_eq!(accept("known", None).await, StatusCode::OK);
    assert!(by_person(0));
    // A program that accepts it again does not hide that a person did.
    store.update(|state| state.vendors[0].profile.iban.clear());
    assert_eq!(accept("known", token).await, StatusCode::OK);
    assert!(by_person(0));
    Ok(())
}
