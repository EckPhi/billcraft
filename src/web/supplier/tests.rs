use super::*;
use axum::http::Request;
use tower::ServiceExt;

async fn call(
    router: &Router,
    org: &str,
    method: &str,
    path: &str,
    payload: Value,
) -> (StatusCode, Value) {
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header("X-Org", org)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

struct Fixture {
    _directory: tempfile::TempDir,
    store: Arc<crate::store::Store>,
    router: Router,
    org: String,
    trade: String,
    company: String,
}

impl Fixture {
    async fn new() -> anyhow::Result<Self> {
        Self::with_company(include_str!(
            "../../../tests/fixtures/plugins/synthetic-company.json"
        ))
        .await
    }

    async fn with_company(company: &str) -> anyhow::Result<Self> {
        let directory = tempfile::tempdir()?;
        let source_folder = directory.path().join("packages");
        std::fs::create_dir(&source_folder)?;
        for (file, body) in [
            (
                "synthetic-trade.json",
                include_str!("../../../tests/fixtures/plugins/synthetic-trade.json"),
            ),
            ("synthetic-company.json", company),
        ] {
            std::fs::write(source_folder.join(file), body)?;
        }
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        let org = store.org("").id;
        let mut other = store.org("");
        other.id = "other".into();
        store.update(|state| {
            state.organizations.push(other);
            state
                .vendors
                .push(crate::model::Vendor::new(&org, "Reviewed vendor"));
        });
        let (app, _) = App::new(store.clone(), true);
        let router = router_with_credentials(app, None, None);
        let (status, source) = call(
            &router,
            &org,
            "POST",
            "/api/plugin-sources",
            json!({"name":"Synthetic fixtures", "source_type":"local", "location":source_folder}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{source}");
        let mut installed = Vec::new();
        for file in ["synthetic-trade.json", "synthetic-company.json"] {
            let (status, plugin) = call(
                &router,
                &org,
                "POST",
                "/api/plugins/install",
                json!({
                    "source":source["id"], "file":file
                }),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{plugin}");
            installed.push(plugin["id"].as_str().unwrap().to_owned());
        }
        for (id, owner) in [
            ("invoice", org.as_str()),
            ("other-invoice", "other"),
            ("deleted", org.as_str()),
        ] {
            let doc = serde_json::from_value(json!({
                "id": id, "org_id": owner, "type":"invoice", "date":Utc::now().date_naive().to_string(),
                "provider":"scan", "pdf_file":"", "status":"pending", "created_at":Utc::now(),
                "deleted_at":(id == "deleted").then(Utc::now),
            }))?;
            store
                .add_document(doc, format!("%PDF-1.7 {id}").as_bytes())
                .unwrap();
        }
        let [trade, company] = installed.try_into().unwrap();
        Ok(Self {
            _directory: directory,
            store,
            router,
            org,
            trade,
            company,
        })
    }

    async fn revision(&self, plugin: &str) -> Value {
        let (status, providers) = call(
            &self.router,
            &self.org,
            "GET",
            "/api/supplier-providers",
            Value::Null,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        providers
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == plugin)
            .unwrap()["package_revision"]
            .clone()
    }

    async fn activate(&self, plugin: &str, limit: Option<i64>) -> StatusCode {
        self.activate_revision(plugin, limit, self.revision(plugin).await)
            .await
    }

    async fn activate_revision(
        &self,
        plugin: &str,
        limit: Option<i64>,
        revision: Value,
    ) -> StatusCode {
        call(
            &self.router,
            &self.org,
            "PUT",
            &format!("/api/supplier-providers/{plugin}"),
            json!({
                "enabled":true, "allow_transient_evidence":true, "monthly_limit":limit, "package_revision": revision,
            }),
        )
        .await
        .0
    }

    async fn lookup(&self, org: &str, doc: &str, request: Value) -> (StatusCode, Value) {
        call(
            &self.router,
            org,
            "POST",
            &format!("/api/documents/{doc}/supplier-lookup"),
            request,
        )
        .await
    }
}

fn request(provider: &str, seller: Value) -> Value {
    json!({ "provider_id": provider, "request_id": uuid::Uuid::new_v4().to_string(), "seller": seller })
}

fn trade_request(provider: &str, number: &str) -> Value {
    request(
        provider,
        json!({
            "jurisdiction":"AT", "identifier":{"namespace":"synthetic-trade", "value":number}, "legal_name":"Example Trade GmbH"
        }),
    )
}

#[tokio::test]
async fn supplier_cancelled_cold_lookup_does_not_reserve_spend() -> anyhow::Result<()> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use sha2::{Digest, Sha256};

    let f = Fixture::new().await?;
    let mut definition: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/plugins/synthetic-company.json"
    ))?;
    let mut module = STANDARD.decode(definition["wasm"]["base64"].as_str().unwrap())?;
    module.extend_from_slice(b"\0\x05\x04cold"); // Unique valid module, intentionally uncached.
    definition["wasm"]["base64"] = json!(STANDARD.encode(&module));
    definition["wasm"]["sha256"] = json!(format!("{:x}", Sha256::digest(&module)));
    f.store.update(|state| {
        let entry = state
            .plugins
            .iter_mut()
            .find(|entry| entry.id == f.company)
            .unwrap();
        entry.definition = definition.clone();
    });
    assert_eq!(f.activate(&f.company, Some(2)).await, StatusCode::OK);
    let lookup = request(
        &f.company,
        json!({
            "jurisdiction": "AT", "identifier": {"namespace": "synthetic-company", "value": "0017"}
        }),
    );
    let permits = crate::supplier::wasm::VALIDATIONS.acquire_many(2).await?;
    {
        let mut pending = std::pin::pin!(f.lookup(&f.org, "invoice", lookup.clone()));
        assert!(futures_util::poll!(&mut pending).is_pending());
    }
    let operations: i64 = f.store.db.lock().unwrap().query_row(
        "SELECT count(*) FROM supplier_operations",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(operations, 0);
    drop(permits);

    // Keep retry verification independent of cold compiler performance under CI load.
    let package = crate::supplier::wasm::Package::from_definition(&definition)?;
    tokio::task::spawn_blocking(move || package.module(&definition)).await??;
    let (_, reply) = f.lookup(&f.org, "invoice", lookup).await;
    assert_eq!(reply["status"], "candidates");
    Ok(())
}

#[tokio::test]
async fn supplier_packages_require_activation_and_keep_review_advisory() -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    let before = f
        .store
        .read(|s| json!({"vendors":s.vendors,"documents":s.documents}));
    let trade = trade_request(&f.trade, "0012");
    let (_, reply) = f.lookup(&f.org, "invoice", trade.clone()).await;
    assert_eq!(reply["reason"], "provider_inactive");
    assert_eq!(f.activate(&f.trade, None).await, StatusCode::OK);
    let (_, reply) = f.lookup(&f.org, "invoice", trade.clone()).await;
    assert_eq!(reply["status"], "candidates");
    assert_eq!(
        reply["candidates"][0]["record"]["kind"],
        "trade_registration"
    );
    assert_eq!(reply["candidates"][0]["record"]["id"], "0012");
    let (_, reply) = f.lookup(&f.org, "invoice", trade.clone()).await;
    assert_eq!(reply["reason"], "duplicate_request");
    let (_, reply) = f.lookup("other", "other-invoice", trade.clone()).await;
    assert_eq!(reply["reason"], "provider_inactive");
    for id in ["other-invoice", "deleted"] {
        assert_eq!(
            f.lookup(&f.org, id, trade.clone()).await.0,
            StatusCode::NOT_FOUND
        );
    }

    assert_eq!(
        f.activate(&f.company, Some(1)).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(f.activate(&f.company, Some(2)).await, StatusCode::OK);
    let company = request(
        &f.company,
        json!({"jurisdiction":"AT","legal_name":"Example Register GmbH","locality":"Linz"}),
    );
    let (_, reply) = f.lookup(&f.org, "invoice", company.clone()).await;
    assert_eq!(reply["status"], "ambiguous");
    assert_eq!(reply["candidates"].as_array().unwrap().len(), 2);
    assert_eq!(reply["candidates"][0]["record"]["kind"], "legal_entity");
    assert_eq!(
        reply["candidates"][0]["fields"][1]["assessment"],
        "inconclusive"
    );
    let (_, reply) = f
        .lookup(
            &f.org,
            "invoice",
            request(&f.company, company["seller"].clone()),
        )
        .await;
    assert_eq!(reply["reason"], "spend_limit");
    assert_eq!(
        before,
        f.store
            .read(|s| json!({"vendors":s.vendors,"documents":s.documents}))
    );
    Ok(())
}

#[tokio::test]
async fn supplier_timeout_reconciles_before_retry_and_outage_differs_from_no_result(
) -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    assert_eq!(f.activate(&f.trade, None).await, StatusCode::OK);
    for (number, expected) in [
        ("9876", "no_result"),
        ("ERROR", "service_error"),
        ("OUTAGE", "unavailable"),
    ] {
        let (_, reply) = f
            .lookup(&f.org, "invoice", trade_request(&f.trade, number))
            .await;
        assert_eq!(reply["status"], expected);
        assert!(reply["candidates"].as_array().unwrap().is_empty());
    }
    let (_, reply) = f
        .lookup(&f.org, "invoice", trade_request(&f.trade, "0012"))
        .await;
    assert_eq!(reply["reason"], "provider_cooldown");

    assert_eq!(f.activate(&f.company, Some(4)).await, StatusCode::OK);
    let company = |value| {
        request(
            &f.company,
            json!({
                "jurisdiction":"AT", "identifier":{"namespace":"synthetic-company", "value":value}
            }),
        )
    };
    let (_, response) = f.lookup(&f.org, "invoice", company("TIMEOUT")).await;
    assert_eq!(response["reason"], "charge_pending");
    let (_, response) = f.lookup(&f.org, "invoice", company("0017")).await;
    assert_eq!(response["reason"], "charge_pending");
    let plugin_route = format!("/api/plugins/{}", f.company);
    let (status, error) = call(&f.router, &f.org, "DELETE", &plugin_route, Value::Null).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert!(error
        .to_string()
        .contains("Reconcile pending supplier charges"));
    let activation_route = format!("/api/supplier-providers/{}", f.company);
    let (status, activation) = call(
        &f.router,
        &f.org,
        "PUT",
        &activation_route,
        json!({"enabled":false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{activation}");
    assert_eq!(activation["pending_charge"], true);
    let route = format!("/api/supplier-providers/{}/reconcile", f.company);
    let (_, other) = call(&f.router, "other", "POST", &route, Value::Null).await;
    assert_eq!(other["settled"], false);
    let (_, response) = call(&f.router, &f.org, "POST", &route, Value::Null).await;
    assert_eq!(response["settled"], true);
    assert_eq!(f.activate(&f.company, Some(4)).await, StatusCode::OK);
    let (_, response) = f.lookup(&f.org, "invoice", company("0017")).await;
    assert_eq!(response["status"], "candidates");
    let (_, response) = f.lookup(&f.org, "invoice", company("0017")).await;
    assert_eq!(response["reason"], "spend_limit");
    let source = f.store.read(|s| {
        s.plugins
            .iter()
            .find(|p| p.id == f.company)
            .unwrap()
            .source_category
            .clone()
    });
    let (status, _) = call(&f.router, &f.org, "DELETE", &plugin_route, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    let (status, reinstalled) = call(
        &f.router,
        &f.org,
        "POST",
        "/api/plugins/install",
        json!({"source":source, "file":"synthetic-company.json"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{reinstalled}");
    assert_eq!(reinstalled["id"], f.company);
    let (_, response) = f.lookup(&f.org, "invoice", company("0017")).await;
    assert_eq!(response["reason"], "provider_inactive");
    assert_eq!(f.activate(&f.company, Some(4)).await, StatusCode::OK);
    let (_, response) = f.lookup(&f.org, "invoice", company("0017")).await;
    assert_eq!(response["reason"], "spend_limit");
    Ok(())
}

#[tokio::test]
async fn supplier_scope_and_concurrent_spend_are_enforced() -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    assert_eq!(f.activate(&f.company, Some(2)).await, StatusCode::OK);
    let company = || {
        request(
            &f.company,
            json!({
                "jurisdiction":"AT", "identifier":{"namespace":"synthetic-company","value":"0017"}
            }),
        )
    };
    f.store.db.lock().unwrap().execute(
        "UPDATE supplier_activations SET credential_scope='wrong' WHERE org_id=?1 AND plugin_id=?2",
        rusqlite::params![f.org, f.company],
    )?;
    let (_, reply) = f.lookup(&f.org, "invoice", company()).await;
    assert_eq!(reply["reason"], "credential_scope_required");
    let operations: i64 = f.store.db.lock().unwrap().query_row(
        "SELECT count(*) FROM supplier_operations",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(operations, 0);
    assert_eq!(f.activate(&f.company, Some(2)).await, StatusCode::OK);
    let (a, b) = tokio::join!(
        f.lookup(&f.org, "invoice", company()),
        f.lookup(&f.org, "invoice", company())
    );
    let replies = [a.1, b.1];
    assert_eq!(
        replies
            .iter()
            .filter(|r| r["status"] == "candidates")
            .count(),
        1
    );
    assert_eq!(
        replies
            .iter()
            .filter(|r| r["reason"] == "spend_limit" || r["reason"] == "charge_pending")
            .count(),
        1
    );
    f.store.update(|state| {
        let plugin = state
            .plugins
            .iter_mut()
            .find(|p| p.id == f.company)
            .unwrap();
        plugin.definition["version"] = json!("2.1.0");
    });
    let (_, reply) = f.lookup(&f.org, "invoice", company()).await;
    assert_eq!(reply["reason"], "provider_inactive");
    Ok(())
}

#[tokio::test]
async fn supplier_reconciliation_without_a_provider_receipt_releases_reservation(
) -> anyhow::Result<()> {
    use crate::supplier::{storage, synthetic::Adapter};
    let f = Fixture::new().await?;
    assert_eq!(f.activate(&f.company, Some(2)).await, StatusCode::OK);
    let adapter = Adapter::Company;
    let scope = storage::Scope {
        org: &f.org,
        adapter: adapter.key(),
    };
    {
        let mut db = f.store.db.lock().unwrap();
        let tx = db.transaction()?;
        assert!(matches!(
            storage::reserve(
                &tx,
                &scope,
                "interrupted-before-dispatch",
                adapter.capabilities().policy,
                Some(2),
                Utc::now()
            )?,
            storage::Reservation::Ready(_)
        ));
        tx.commit()?;
        // Simulate recovery of a persisted reservation when the provider never received the request.
        db.execute_batch(storage::SCHEMA)?;
    }
    let route = format!("/api/supplier-providers/{}/reconcile", f.company);
    let (_, reply) = call(&f.router, &f.org, "POST", &route, Value::Null).await;
    assert_eq!(reply["settled"], true);
    let (_, reply) = f.lookup(&f.org, "invoice", request(&f.company, json!({
        "jurisdiction":"AT", "identifier":{"namespace":"synthetic-company","value":"0017"}
    }))).await;
    assert_eq!(reply["status"], "candidates");
    Ok(())
}

#[tokio::test]
async fn supplier_name_fallback_requires_an_empty_exact_lookup_and_preserves_id_evidence(
) -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    assert_eq!(f.activate(&f.company, Some(4)).await, StatusCode::OK);
    let seller = json!({
        "jurisdiction":"AT", "legal_name":"Example Register GmbH", "locality":"Linz",
        "identifier":{"namespace":"synthetic-company","value":"9999"}
    });
    let exact = request(&f.company, seller.clone());
    let mut fallback = request(&f.company, seller);
    fallback["fallback_after"] = exact["request_id"].clone();
    let (_, reply) = f.lookup(&f.org, "invoice", fallback.clone()).await;
    assert_eq!(reply["reason"], "identifier_lookup_required");
    let (_, reply) = f.lookup(&f.org, "invoice", exact).await;
    assert_eq!(reply["status"], "no_result");
    fallback["fallback_after"] = reply["name_fallback"].clone();
    assert!(fallback["fallback_after"].is_string());
    let mut corrected = fallback.clone();
    corrected["seller"]["identifier"]["value"] = json!("0017");
    let (_, reply) = f.lookup(&f.org, "invoice", corrected).await;
    assert_eq!(reply["reason"], "identifier_lookup_required");
    let (_, reply) = f.lookup(&f.org, "invoice", fallback).await;
    assert_eq!(reply["status"], "ambiguous");
    assert_eq!(reply["candidates"][0]["fields"][2]["field"], "identifier");
    assert_eq!(
        reply["candidates"][0]["fields"][2]["assessment"],
        "conflicting"
    );
    Ok(())
}

#[tokio::test]
async fn supplier_activation_rejects_a_package_changed_after_discovery() -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    let old = f.revision(&f.trade).await;
    f.store.update(|state| {
        let plugin = state.plugins.iter_mut().find(|p| p.id == f.trade).unwrap();
        plugin.definition["version"] = json!("2.1.0");
    });
    assert_eq!(
        f.activate_revision(&f.trade, None, old).await,
        StatusCode::CONFLICT
    );
    let (_, reply) = f
        .lookup(&f.org, "invoice", trade_request(&f.trade, "0012"))
        .await;
    assert_eq!(reply["reason"], "provider_inactive");
    assert_eq!(f.activate(&f.trade, None).await, StatusCode::OK);
    let (_, reply) = f
        .lookup(&f.org, "invoice", trade_request(&f.trade, "0012"))
        .await;
    assert_eq!(reply["status"], "candidates");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn supplier_review_shows_both_synthetic_providers_in_browser() -> anyhow::Result<()> {
    use std::time::Duration;
    async fn wait_for(browser: &crate::cdp::Browser, expression: &str) -> anyhow::Result<()> {
        crate::cdp::with_timeout(expression, Duration::from_secs(12), async {
            loop {
                if browser.eval(expression).await? == true {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
    }

    let f = Fixture::new().await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let router = f.router.clone();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let browser =
        crate::cdp::Browser::launch(&f._directory.path().join("browser"), true, None, None).await?;
    browser
        .navigate(&format!("{url}/#/settings/provider-plugins"))
        .await?;
    let trade_settings = r#"[...document.querySelectorAll('.plugin-row')].find(row => row.textContent.includes('Synthetic trade register'))"#;
    wait_for(&browser, &format!("!!({trade_settings})")).await?;
    browser
        .eval(&format!(
            "({trade_settings}).querySelector('summary').click()"
        ))
        .await?;
    wait_for(
        &browser,
        &format!("!!({trade_settings}).querySelector('input[type=checkbox]')"),
    )
    .await?;
    browser.eval(&format!(r#"
        (() => {{
            const row = {trade_settings};
            row.querySelector('input[type=checkbox]').click();
            [...row.querySelectorAll('button')].find(button => button.textContent === 'Activate').click();
        }})()
    "#)).await?;
    wait_for(
        &browser,
        &format!("({trade_settings}).textContent.includes('Active for this organization')"),
    )
    .await?;
    assert_eq!(f.activate(&f.company, Some(6)).await, StatusCode::OK);
    browser.navigate(&format!("{url}/#/inbox")).await?;
    wait_for(&browser, "!!document.querySelector('.inbox-open')").await?;
    browser
        .eval("document.querySelector('.inbox-open').click()")
        .await?;
    let panel = r#"[...document.querySelectorAll('details')].find(el => el.querySelector('summary')?.textContent === 'Supplier evidence')"#;
    wait_for(&browser, &format!("!!({panel})")).await?;
    browser
        .eval(&format!("({panel}).querySelector('summary').click()"))
        .await?;
    wait_for(
        &browser,
        &format!("!!({panel}).querySelector('[aria-label=\"Supplier provider\"]')"),
    )
    .await?;
    browser.eval(&format!(r#"
        (() => {{
            const panel = {panel};
            const selector = panel.querySelector('[aria-label="Supplier provider"]');
            selector.value = {};
            selector.dispatchEvent(new Event('change'));
            panel.querySelector('[aria-label="Seller identifier"]').value = '0012';
            panel.querySelector('[aria-label="Legal name or holder"]').value = 'Example Trade GmbH';
            [...panel.querySelectorAll('button')].find(button => button.textContent === 'Look up supplier').click();
        }})()
    "#, serde_json::to_string(&f.trade)?)).await?;
    wait_for(&browser, &format!("({panel}).textContent.includes('trade registration') && ({panel}).textContent.includes('matching')")).await?;
    browser
        .eval(
            r#"
        (() => {
            const fetchOriginal = window.fetch;
            window.fetch = async (...args) => {
                const response = await fetchOriginal(...args);
                if (String(args[0]).endsWith('/supplier-lookup')) {
                    window.fetch = fetchOriginal;
                    throw new Error('Supplier response deliberately dropped');
                }
                return response;
            };
        })()
    "#,
        )
        .await?;
    browser.eval(&format!(r#"
        (() => {{
            const panel = {panel};
            const selector = panel.querySelector('[aria-label="Supplier provider"]');
            selector.value = {};
            selector.dispatchEvent(new Event('change'));
            panel.querySelector('[aria-label="Legal name or holder"]').value = 'Example Register GmbH';
            panel.querySelector('[aria-label="Locality"]').value = 'Linz';
            [...panel.querySelectorAll('button')].find(button => button.textContent === 'Look up supplier').click();
        }})()
    "#, serde_json::to_string(&f.company)?)).await?;
    wait_for(
        &browser,
        &format!("({panel}).textContent.includes('Supplier response deliberately dropped')"),
    )
    .await?;
    let spent = || {
        f.store.db.lock().unwrap().query_row(
        "SELECT coalesce(sum(charged),0) FROM supplier_operations WHERE adapter='synthetic-company'",
        [], |row| row.get::<_, i64>(0),
    ).unwrap()
    };
    assert_eq!(spent(), 2);
    let click_lookup = format!("[...({panel}).querySelectorAll('button')].find(button => button.textContent === 'Look up supplier').click()");
    browser.eval(&click_lookup).await?;
    wait_for(
        &browser,
        &format!("({panel}).textContent.includes('This request was already submitted')"),
    )
    .await?;
    assert_eq!(spent(), 2);
    browser.eval(&click_lookup).await?;
    wait_for(
        &browser,
        &format!("({panel}).querySelectorAll('.vendor-lookup-result').length === 2"),
    )
    .await?;
    assert_eq!(spent(), 4);

    assert!(f.store.read(|s| s
        .documents
        .iter()
        .all(|doc| doc.status == DocStatus::Pending && doc.vendor_id.is_none())));
    Ok(())
}

#[tokio::test]
async fn supplier_wasm_store_update_pins_code_permissions_and_activation() -> anyhow::Result<()> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use sha2::{Digest, Sha256};

    let f = Fixture::new().await?;
    assert_eq!(f.activate(&f.trade, None).await, StatusCode::OK);
    let initial_activation = f.revision(&f.trade).await;
    let route = format!("/api/plugins/{}", f.trade);
    let artifact = f._directory.path().join("packages/synthetic-trade.json");
    let mut definition: Value = serde_json::from_slice(&std::fs::read(&artifact)?)?;
    let (_, entries) = call(&f.router, &f.org, "GET", "/api/plugins", Value::Null).await;
    assert!(entries
        .as_array()
        .unwrap()
        .iter()
        .all(|entry| entry["definition"]["wasm"]["base64"].is_null()));

    let mut module = STANDARD.decode(definition["wasm"]["base64"].as_str().unwrap())?;
    module.extend_from_slice(b"\0\x02\x01x"); // A custom section changes the module revision.
    definition["wasm"]["base64"] = json!(STANDARD.encode(&module));
    definition["wasm"]["sha256"] = json!(format!("{:x}", Sha256::digest(&module)));
    std::fs::write(&artifact, serde_json::to_vec(&definition)?)?;
    let (status, error) = call(
        &f.router,
        &f.org,
        "POST",
        &format!("{route}/check"),
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert!(error.to_string().contains("version bump"));

    definition["version"] = json!("2.1.0");
    std::fs::write(&artifact, serde_json::to_vec(&definition)?)?;
    let (status, update) = call(
        &f.router,
        &f.org,
        "POST",
        &format!("{route}/check"),
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{update}");
    assert_eq!(update["latest_version"], "2.1.0");
    let (status, first_preview) = call(
        &f.router,
        &f.org,
        "GET",
        &format!("{route}/preview?operation=update"),
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first_preview}");
    assert!(first_preview["diff"]
        .as_str()
        .unwrap()
        .contains("/wasm/sha256"));
    assert!(!first_preview["diff"].as_str().unwrap().contains("base64"));
    let (status, _) = call(
        &f.router,
        &f.org,
        "POST",
        &format!("{route}/update"),
        json!({"version":"2.1.0"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    module.extend_from_slice(b"\0\x02\x01y");
    definition["wasm"]["base64"] = json!(STANDARD.encode(&module));
    definition["wasm"]["sha256"] = json!(format!("{:x}", Sha256::digest(&module)));
    std::fs::write(&artifact, serde_json::to_vec(&definition)?)?;
    let (status, _) = call(
        &f.router,
        &f.org,
        "POST",
        &format!("{route}/update"),
        json!({"version":"2.1.0","token":first_preview["token"]}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, preview) = call(
        &f.router,
        &f.org,
        "GET",
        &format!("{route}/preview?operation=update"),
        Value::Null,
    )
    .await;
    let (status, updated) = call(
        &f.router,
        &f.org,
        "POST",
        &format!("{route}/update"),
        json!({"version":"2.1.0","token":preview["token"]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert!(updated["definition"]["wasm"]["base64"].is_null());
    assert_eq!(
        f.activate_revision(&f.trade, None, initial_activation)
            .await,
        StatusCode::CONFLICT
    );
    let (_, reply) = f
        .lookup(&f.org, "invoice", trade_request(&f.trade, "0012"))
        .await;
    assert_eq!(reply["reason"], "provider_inactive");
    assert_eq!(f.activate(&f.trade, None).await, StatusCode::OK);
    let (_, reply) = f
        .lookup(&f.org, "invoice", trade_request(&f.trade, "0012"))
        .await;
    assert_eq!(reply["status"], "candidates");
    Ok(())
}

#[tokio::test]
async fn supplier_wasm_store_reports_incompatible_artifacts_and_previews_permissions(
) -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    assert_eq!(f.activate(&f.company, Some(4)).await, StatusCode::OK);
    let folder = f._directory.path().join("packages");
    let file = folder.join("synthetic-company.json");
    let original: Value = serde_json::from_slice(&std::fs::read(&file)?)?;
    let mut invalid = original.clone();
    invalid["wasmAbiVersion"] = json!(999);
    std::fs::write(
        folder.join("unsupported.json"),
        serde_json::to_vec(&invalid)?,
    )?;
    invalid["wasmAbiVersion"] = json!(1);
    invalid["wasm"]["base64"] = json!("AGFzbQEAAAA=");
    std::fs::write(
        folder.join("wrong-digest.json"),
        serde_json::to_vec(&invalid)?,
    )?;
    let source = f.store.read(|s| {
        s.plugins
            .iter()
            .find(|p| p.id == f.company)
            .unwrap()
            .source_category
            .clone()
    });
    let (status, catalog) = call(
        &f.router,
        &f.org,
        "GET",
        &format!("/api/plugins/catalog?source={source}"),
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{catalog}");
    let rows = catalog["plugins"].as_array().unwrap();
    let error = |name| {
        rows.iter().find(|item| item["file"] == name).unwrap()["incompatibility"]
            .as_str()
            .unwrap()
    };
    assert!(error("unsupported.json").contains("ABI version"));
    assert!(error("wrong-digest.json").contains("digest mismatch"));

    let mut updated = original;
    updated["version"] = json!("2.1.0");
    updated["hostCapability"] = json!({
        "kind":"https", "lookup":"https://registry.example/search", "reconcile":"https://registry.example/status"
    });
    std::fs::write(&file, serde_json::to_vec(&updated)?)?;
    let route = format!("/api/plugins/{}", f.company);
    let (status, preview) = call(
        &f.router,
        &f.org,
        "GET",
        &format!("{route}/preview?operation=update"),
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    let diff = preview["diff"].as_str().unwrap();
    assert!(diff.contains("/hostCapability/lookup") && diff.contains("registry.example/status"));
    assert!(!diff.contains("/wasm/sha256"));
    let (status, result) = call(
        &f.router,
        &f.org,
        "POST",
        &format!("{route}/update"),
        json!({"version":"2.1.0","token":preview["token"]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    let (_, reply) = f.lookup(&f.org, "invoice", request(&f.company, json!({
        "jurisdiction":"AT","identifier":{"namespace":"synthetic-company","value":"0017"}
    }))).await;
    assert_eq!(reply["reason"], "provider_inactive");
    assert_eq!(
        f.activate(&f.company, Some(4)).await,
        StatusCode::BAD_REQUEST
    );
    Ok(())
}

#[tokio::test]
async fn supplier_legacy_charge_blocks_edit_and_reset_until_reconciled() -> anyhow::Result<()> {
    use crate::plugin_store;

    let f = Fixture::new().await?;
    let definition = json!({
        "id": "legacy-company", "kind": "supplier-data-provider", "name": "Legacy company",
        "version": "1.0.0", "schemaVersion": 1, "contractVersion": 1, "adapter": "synthetic-company"
    });
    let plugin = plugin_store::save(&f.store, None, definition.clone())?;
    let mut edited = definition.clone();
    edited["name"] = json!("Edited company");
    plugin_store::save(&f.store, Some(&plugin.id), edited)?;
    assert_eq!(f.activate(&plugin.id, Some(4)).await, StatusCode::OK);
    let revision = f.revision(&plugin.id).await;

    let (_, reply) = f.lookup(&f.org, "invoice", request(&plugin.id, json!({
        "jurisdiction": "AT", "identifier": {"namespace": "synthetic-company", "value": "TIMEOUT"}
    }))).await;
    assert_eq!(reply["reason"], "charge_pending");

    let edit_error =
        plugin_store::save(&f.store, Some(&plugin.id), definition.clone()).unwrap_err();
    let reset_error = plugin_store::reset(&f.store, &plugin.id, None).unwrap_err();
    for error in [edit_error, reset_error] {
        assert!(error
            .to_string()
            .contains("Reconcile pending supplier charges"));
    }
    assert_eq!(f.revision(&plugin.id).await, revision);

    let (_, reply) = call(
        &f.router,
        &f.org,
        "POST",
        &format!("/api/supplier-providers/{}/reconcile", plugin.id),
        Value::Null,
    )
    .await;
    assert_eq!(reply["settled"], true);
    assert_eq!(
        plugin_store::reset(&f.store, &plugin.id, None)?.definition,
        definition
    );
    Ok(())
}

#[tokio::test]
async fn supplier_recovers_charge_when_guest_cannot_request_status() -> anyhow::Result<()> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use sha2::{Digest, Sha256};

    let mut definition: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/plugins/synthetic-company.json"
    ))?;
    let capabilities = serde_json::to_string(&definition["capabilities"])?;
    let wat_capabilities = capabilities.replace('"', "\\22");
    let result = (1024_u64 << 32) | capabilities.len() as u64;
    let module = wat::parse_str(format!(
        r#"(module
            (import "billcraft_supplier_v1" "exchange" (func $exchange (param i32 i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 1024) "{wat_capabilities}")
            (func (export "alloc") (param i32) (result i32) i32.const 0)
            (func (export "invoke") (param $operation i32) (param i32 i32) (result i64)
                local.get $operation i32.eqz if
                    i64.const {result} return
                end
                local.get $operation i32.const 1 i32.eq if
                    i32.const 4096 i32.const 16 call $exchange drop
                end
                unreachable
            )
        )"#
    ))?;
    definition["wasm"] = json!({
        "base64": STANDARD.encode(&module), "sha256": format!("{:x}", Sha256::digest(&module))
    });
    let f = Fixture::with_company(&definition.to_string()).await?;
    assert_eq!(f.activate(&f.company, Some(2)).await, StatusCode::OK);
    let lookup = || {
        request(
            &f.company,
            json!({
                "jurisdiction": "AT", "identifier": {"namespace": "synthetic-company", "value": "0017"}
            }),
        )
    };
    let (_, reply) = f.lookup(&f.org, "invoice", lookup()).await;
    assert_eq!(reply["reason"], "charge_pending");

    let (_, reply) = call(
        &f.router,
        &f.org,
        "POST",
        &format!("/api/supplier-providers/{}/reconcile", f.company),
        Value::Null,
    )
    .await;
    assert_eq!(reply["settled"], true);
    let (_, reply) = f.lookup(&f.org, "invoice", lookup()).await;
    assert_eq!(reply["reason"], "spend_limit");
    Ok(())
}
