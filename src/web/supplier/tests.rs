use super::*;
use crate::plugin_store::wasm_archive::{self, test_archive, test_digest};

const TRADE_WASM: &[u8] = include_bytes!("../../../tests/fixtures/plugins/synthetic-trade.wasm");
const COMPANY_WASM: &[u8] =
    include_bytes!("../../../tests/fixtures/plugins/synthetic-company.wasm");
use axum::http::Request;
use tower::ServiceExt;

pub(super) async fn call(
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

pub(super) struct Fixture {
    _directory: tempfile::TempDir,
    pub(super) store: Arc<crate::store::Store>,
    pub(super) router: Router,
    pub(super) org: String,
    pub(super) trade: String,
    pub(super) company: String,
}

impl Fixture {
    pub(super) async fn new() -> anyhow::Result<Self> {
        let definition = serde_json::from_str(include_str!(
            "../../../tests/fixtures/plugins/synthetic-company.json"
        ))?;
        Self::with_company(&definition, COMPANY_WASM).await
    }

    pub(super) async fn with_company(company: &Value, bytes: &[u8]) -> anyhow::Result<Self> {
        let directory = tempfile::tempdir()?;
        let source_folder = directory.path().join("packages");
        std::fs::create_dir(&source_folder)?;
        let trade = serde_json::from_str(include_str!(
            "../../../tests/fixtures/plugins/synthetic-trade.json"
        ))?;
        for (file, body) in [
            ("synthetic-trade.zip", test_archive(&trade, TRADE_WASM)),
            ("synthetic-company.zip", test_archive(company, bytes)),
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
        for file in ["synthetic-trade.zip", "synthetic-company.zip"] {
            let mut request = json!({"source":source["id"], "file":file});
            let path = "/api/plugins/install";
            let (mut status, mut plugin) = call(&router, &org, "POST", path, request.clone()).await;
            if company.get("terms").is_some() && file == "synthetic-company.zip" {
                assert_eq!(status, StatusCode::CONFLICT, "{plugin}");
                request["accept_terms"] = json!(true);
                request["package_revision"] = plugin["terms_review"]["package_revision"].clone();
                (status, plugin) = call(&router, &org, "POST", path, request).await;
            }
            assert_eq!(status, StatusCode::OK, "{plugin}");
            installed.push(plugin["id"].as_str().unwrap().to_owned());
        }
        store.update(|state| state.copy_plugins(&org, "other"));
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

    pub(super) async fn activate(&self, plugin: &str, limit: Option<i64>) -> StatusCode {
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
    let f = Fixture::new().await?;
    let mut definition: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/plugins/synthetic-company.json"
    ))?;
    let mut module = COMPANY_WASM.to_vec();
    module.extend_from_slice(b"\0\x05\x04cold"); // Unique valid module, intentionally uncached.
    definition["wasm"] = test_digest(&module);
    f.store.update(|state| {
        let entry = state
            .plugins
            .iter_mut()
            .find(|entry| entry.id == f.company)
            .unwrap();
        entry.definition = definition;
        entry.wasm_module = module.into();
    });
    assert_eq!(f.activate(&f.company, Some(2)).await, StatusCode::OK);
    let lookup = request(
        &f.company,
        json!({
            "jurisdiction": "AT", "identifier": {"namespace": "synthetic-company", "value": "0017"}
        }),
    );
    let _permits = crate::supplier::wasm::VALIDATIONS.acquire_many(2).await?;
    {
        let mut pending = std::pin::pin!(f.lookup(&f.org, "invoice", lookup));
        assert!(futures_util::poll!(&mut pending).is_pending());
    }
    let operations: i64 = f.store.db.lock().unwrap().query_row(
        "SELECT count(*) FROM supplier_operations",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(operations, 0);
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
    // The charge of one organization does not hold up the plugin of another one.
    let (status, _) = call(&f.router, "other", "DELETE", &plugin_route, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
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
        json!({"source":source, "file":"synthetic-company.zip"}),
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
                adapter.capabilities().policy.into(),
                &storage::Target::default(),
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
        .navigate(&format!("{url}/#/settings/plugins"))
        .await?;
    let trade_row = r#"[...document.querySelectorAll('.plugin-row')].find(row => row.textContent.includes('Synthetic trade register'))"#;
    let set_up =
        format!("[...({trade_row})?.querySelectorAll('a') ?? []].find(link => link.textContent === 'Set up')");
    wait_for(&browser, &format!("!!({set_up})")).await?;
    browser.eval(&format!("({set_up}).click()")).await?;
    let trade_settings = "document.querySelector('.plugin-setup')";
    wait_for(
        &browser,
        &format!("!!({trade_settings})?.querySelector('input[type=checkbox]')"),
    )
    .await?;
    browser.eval(&format!(r#"
        (() => {{
            const row = {trade_settings};
            row.querySelector('input[type=checkbox]').click();
            [...row.querySelectorAll('button')].find(button => button.textContent === 'Turn on').click();
        }})()
    "#)).await?;
    wait_for(
        &browser,
        &format!("({trade_settings}).textContent.includes('The provider is on')"),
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
    let f = Fixture::new().await?;
    assert_eq!(f.activate(&f.trade, None).await, StatusCode::OK);
    let initial_activation = f.revision(&f.trade).await;
    let route = format!("/api/plugins/{}", f.trade);
    let artifact = f._directory.path().join("packages/synthetic-trade.zip");
    let wasm_archive::Package {
        mut definition,
        mut module,
    } = wasm_archive::Package::from_archive(&std::fs::read(&artifact)?)?;
    let (_, entries) = call(&f.router, &f.org, "GET", "/api/plugins", Value::Null).await;
    assert!(entries
        .as_array()
        .unwrap()
        .iter()
        .all(|entry| entry.get("wasm_module").is_none()));

    module.extend_from_slice(b"\0\x02\x01x"); // A custom section changes the module revision.
    definition["wasm"] = test_digest(&module);
    std::fs::write(&artifact, test_archive(&definition, &module))?;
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
    std::fs::write(&artifact, test_archive(&definition, &module))?;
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
    definition["wasm"] = test_digest(&module);
    std::fs::write(&artifact, test_archive(&definition, &module))?;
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
    assert!(updated.get("wasm_module").is_none());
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
    let file = folder.join("synthetic-company.zip");
    let original = wasm_archive::Package::from_archive(&std::fs::read(&file)?)?.definition;
    let mut invalid = original.clone();
    invalid["wasmAbiVersion"] = json!(999);
    std::fs::write(
        folder.join("unsupported.zip"),
        test_archive(&invalid, COMPANY_WASM),
    )?;
    std::fs::write(
        folder.join("wrong-digest.zip"),
        test_archive(&original, b"\0asm\x01\0\0\0"),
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
    assert!(error("unsupported.zip").contains("ABI version"));
    assert!(error("wrong-digest.zip").contains("digest mismatch"));

    let mut updated = original;
    updated["version"] = json!("2.1.0");
    updated["hostCapability"] = json!({
        "kind":"https", "lookup":"https://registry.example/search", "reconcile":"https://registry.example/status"
    });
    std::fs::write(&file, test_archive(&updated, COMPANY_WASM))?;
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
    let plugin = plugin_store::save(&f.store, &f.store.org("").id, None, definition.clone())?;
    let mut edited = definition.clone();
    edited["name"] = json!("Edited company");
    plugin_store::save(&f.store, &f.store.org("").id, Some(&plugin.id), edited)?;
    assert_eq!(f.activate(&plugin.id, Some(4)).await, StatusCode::OK);
    let revision = f.revision(&plugin.id).await;

    let (_, reply) = f.lookup(&f.org, "invoice", request(&plugin.id, json!({
        "jurisdiction": "AT", "identifier": {"namespace": "synthetic-company", "value": "TIMEOUT"}
    }))).await;
    assert_eq!(reply["reason"], "charge_pending");

    let edit_error = plugin_store::save(
        &f.store,
        &f.store.org("").id,
        Some(&plugin.id),
        definition.clone(),
    )
    .unwrap_err();
    let reset_error =
        plugin_store::reset(&f.store, &f.store.org("").id, &plugin.id, None).unwrap_err();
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
        plugin_store::reset(&f.store, &f.store.org("").id, &plugin.id, None)?.definition,
        definition
    );
    Ok(())
}

#[tokio::test]
async fn supplier_recovers_charge_when_guest_cannot_request_status() -> anyhow::Result<()> {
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
    definition["wasm"] = test_digest(&module);
    let f = Fixture::with_company(&definition, &module).await?;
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

/// A provider whose key goes to one named endpoint. Its lookups never reach the network.
fn api_key_provider() -> anyhow::Result<(Value, Vec<u8>)> {
    let mut definition: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/plugins/synthetic-company.json"
    ))?;
    definition["id"] = json!("api-key-register");
    definition["name"] = json!("API key register");
    definition["capabilities"]["policy"]["charge"] = Value::Null;
    definition["hostCapability"] = json!({"kind":"https_endpoints", "endpoints":[{
        "name":"lookup", "url":"https://registry.example/search", "method":"POST",
        "content_type":"application/xml"}]});
    let capabilities = serde_json::to_string(&definition["capabilities"])?;
    let module = wat::parse_str(format!(
        r#"(module
            (import "billcraft_supplier_v1" "https_request"
                (func (param i32 i32 i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 1024) "{}")
            (func (export "alloc") (param i32) (result i32) i32.const 4096)
            (func (export "invoke") (param i32 i32 i32) (result i64)
                local.get 0 if unreachable end i64.const {}))"#,
        capabilities.replace('"', "\\22"),
        (1024_u64 << 32) | capabilities.len() as u64
    ))?;
    definition["wasm"] = test_digest(&module);
    Ok((definition, module))
}

impl Fixture {
    async fn provider(&self, org: &str) -> Value {
        let (_, providers) = call(
            &self.router,
            org,
            "GET",
            "/api/supplier-providers",
            Value::Null,
        )
        .await;
        let mut providers = providers.as_array().unwrap().iter();
        providers.find(|p| p["id"] == self.company).unwrap().clone()
    }

    async fn save_key(&self, org: &str, key: Value) -> (StatusCode, Value) {
        let body = json!({"package_revision":self.revision(&self.company).await, "credential":key});
        let path = format!("/api/supplier-providers/{}/credential", self.company);
        call(&self.router, org, "PUT", &path, body).await
    }

    fn saved_keys(&self) -> i64 {
        let db = self.store.db.lock().unwrap();
        db.query_row("SELECT count(*) FROM supplier_credentials", [], |row| {
            row.get(0)
        })
        .unwrap()
    }
}

#[tokio::test]
async fn supplier_api_key_is_saved_per_organization_and_never_returned() -> anyhow::Result<()> {
    let (definition, module) = api_key_provider()?;
    let f = Fixture::with_company(&definition, &module).await?;
    let provider = f.provider(&f.org).await;
    assert_eq!(provider["accepts_credential"], true);
    assert_eq!(provider["credential_source"], Value::Null);
    assert_eq!(f.activate(&f.company, None).await, StatusCode::BAD_REQUEST);

    for invalid in ["", "  ", "line\nbreak", &"x".repeat(4097)] {
        let (status, _) = f.save_key(&f.org, json!(invalid)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let (status, saved) = f.save_key(&f.org, json!(" test-key ")).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["credential_source"], "saved");
    assert!(!saved.to_string().contains("test-key"));
    assert!(!f.provider(&f.org).await.to_string().contains("test-key"));
    assert_eq!(
        f.provider("other").await["credential_source"],
        Value::Null,
        "keys are not shared between organizations"
    );

    assert_eq!(f.activate(&f.company, None).await, StatusCode::OK);
    assert_eq!(f.provider(&f.org).await["active"], true);
    let (status, removed) = f.save_key(&f.org, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(removed["active"], false);
    let lookup = request(
        &f.company,
        json!({"jurisdiction":"AT", "identifier":{"namespace":"synthetic-company","value":"0017"}}),
    );
    let (_, reply) = f.lookup(&f.org, "invoice", lookup).await;
    assert_eq!(reply["reason"], "credential_scope_required");
    Ok(())
}

#[tokio::test]
async fn supplier_api_key_is_bound_to_the_reviewed_endpoint() -> anyhow::Result<()> {
    let (definition, module) = api_key_provider()?;
    let f = Fixture::with_company(&definition, &module).await?;
    let old = f.revision(&f.company).await;
    assert_eq!(
        f.save_key(&f.org, json!("test-key")).await.0,
        StatusCode::OK
    );
    f.store.update(|state| {
        let plugin = state.plugins.iter_mut().find(|p| p.id == f.company);
        plugin.unwrap().definition["hostCapability"]["endpoints"][0]["url"] =
            json!("https://other.example/search");
    });
    assert_eq!(f.provider(&f.org).await["credential_source"], Value::Null);
    assert_eq!(f.activate(&f.company, None).await, StatusCode::BAD_REQUEST);
    let path = format!("/api/supplier-providers/{}/credential", f.company);
    let stale = json!({"package_revision":old, "credential":"test-key"});
    let (status, _) = call(&f.router, &f.org, "PUT", &path, stale).await;
    assert_eq!(status, StatusCode::CONFLICT);

    assert_eq!(f.provider(&f.org).await["credential_outdated"], true);
    f.store.update(|state| {
        let plugin = state.plugins.iter_mut().find(|p| p.id == f.company);
        plugin.unwrap().definition["capabilities"]["policy"]["requires_credential"] = json!(false);
    });
    let provider = f.provider(&f.org).await;
    assert_eq!(provider["accepts_credential"], false);
    assert_eq!(provider["credential_outdated"], true);
    let (status, removed) = f.save_key(&f.org, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{removed}");
    assert_eq!(removed["credential_outdated"], false);
    assert_eq!(f.saved_keys(), 0);
    Ok(())
}

#[tokio::test]
async fn supplier_api_key_survives_an_incomplete_request_and_a_pending_charge() -> anyhow::Result<()>
{
    let (definition, module) = api_key_provider()?;
    let f = Fixture::with_company(&definition, &module).await?;
    f.save_key(&f.org, json!("test-key")).await;
    let path = format!("/api/supplier-providers/{}/credential", f.company);
    let missing = json!({"package_revision":f.revision(&f.company).await});
    let (status, _) = call(&f.router, &f.org, "PUT", &path, missing).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(f.saved_keys(), 1);

    f.store.db.lock().unwrap().execute(
        "INSERT INTO supplier_operations (org_id, adapter, request_id, operation_key, started_at,
         period, currency, reserved, state)
         VALUES (?1, 'api-key-register', 'r', 'o', 0, '2026-12', 'EUR', 2, 'uncertain')",
        [&f.org],
    )?;
    let (status, _) = f.save_key(&f.org, Value::Null).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let path = format!("/api/plugins/{}", f.company);
    let (status, _) = call(&f.router, &f.org, "DELETE", &path, Value::Null).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(f.saved_keys(), 1);
    Ok(())
}

#[tokio::test]
async fn supplier_api_key_is_deleted_with_its_plugin_or_organization() -> anyhow::Result<()> {
    let (definition, module) = api_key_provider()?;
    let f = Fixture::with_company(&definition, &module).await?;
    for org in [f.org.as_str(), "other"] {
        assert_eq!(f.save_key(org, json!("test-key")).await.0, StatusCode::OK);
    }
    assert_eq!(f.saved_keys(), 2);
    let (status, _) = call(&f.router, &f.org, "DELETE", "/api/orgs/other", Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(f.saved_keys(), 1);
    let entries = f.store.read(|state| state.plugins.clone());
    let missing = || async {
        let (_, state) = call(&f.router, &f.org, "GET", "/api/state", Value::Null).await;
        state["missingPlugins"].as_array().unwrap().len()
    };
    assert_eq!(f.activate(&f.company, None).await, StatusCode::OK);
    f.store.update(|state| state.plugins.clear());
    assert_eq!(missing().await, 1);
    f.store.update(|state| state.plugins = entries);
    let path = format!("/api/plugins/{}", f.company);
    let (status, _) = call(&f.router, &f.org, "DELETE", &path, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    // A deleted plugin is not in use any more.
    assert_eq!(missing().await, 0);
    assert_eq!(f.saved_keys(), 0);
    Ok(())
}

#[tokio::test]
async fn supplier_without_a_credential_rejects_one() -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    for plugin in [&f.trade, &f.company] {
        let body = json!({"package_revision":f.revision(plugin).await, "credential":"test-key"});
        let path = format!("/api/supplier-providers/{plugin}/credential");
        let (status, _) = call(&f.router, &f.org, "PUT", &path, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    Ok(())
}

const NOTICE: &str =
    "Automated lookups need an account.\n<img src=x onerror=\"window.injected=true\">";

fn with_terms(definition: &Value) -> Value {
    let mut definition = definition.clone();
    definition["minBillCraftVersion"] = json!("2.9.0");
    definition["terms"] = json!({"url":"https://registry.example/terms?lang=en#use",
        "notice":NOTICE, "checkedOn":"2026-12-20"});
    definition
}

impl Fixture {
    /// The company provider declares terms and the trade provider does not.
    async fn with_terms() -> anyhow::Result<Self> {
        let company = serde_json::from_str(include_str!(
            "../../../tests/fixtures/plugins/synthetic-company.json"
        ))?;
        Self::with_company(&with_terms(&company), COMPANY_WASM).await
    }

    async fn configure(&self, org: &str, change: Value) -> (StatusCode, Value) {
        let mut body = json!({"enabled":true, "allow_transient_evidence":true, "monthly_limit":6,
            "package_revision":self.revision(&self.company).await});
        body.as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        let path = format!("/api/supplier-providers/{}", self.company);
        call(&self.router, org, "PUT", &path, body).await
    }

    fn acceptances(&self) -> Vec<(String, String, String)> {
        let db = self.store.db.lock().unwrap();
        let mut query = db
            .prepare(
                "SELECT org_id, package_revision, terms FROM supplier_terms_acceptances
                 ORDER BY accepted_at",
            )
            .unwrap();
        let rows = query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap();
        rows.map(Result::unwrap).collect()
    }

    async fn company_lookup(&self, org: &str, doc: &str) -> Value {
        let seller =
            json!({"jurisdiction":"AT", "legal_name":"Example Register GmbH", "locality":"Linz"});
        self.lookup(org, doc, request(&self.company, seller))
            .await
            .1
    }
}

#[tokio::test]
async fn supplier_terms_must_be_accepted_to_activate() -> anyhow::Result<()> {
    let f = Fixture::with_terms().await?;
    let provider = f.provider(&f.org).await;
    assert_eq!(provider["terms"]["notice"], NOTICE);
    assert_eq!(provider["terms_accepted_at"], Value::Null);

    for change in [json!({}), json!({"accept_terms":false})] {
        let (status, error) = f.configure(&f.org, change).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(error.to_string().contains("service terms"), "{error}");
    }
    // A request that fails for another reason records no acceptance.
    for change in [
        json!({"accept_terms":true, "monthly_limit":1}),
        json!({"accept_terms":true, "allow_transient_evidence":false}),
        json!({"accept_terms":true, "package_revision":"old"}),
        json!({"accept_terms":true, "enabled":false}),
    ] {
        f.configure(&f.org, change).await;
    }
    assert!(f.acceptances().is_empty());
    assert_eq!(f.provider(&f.org).await["active"], false);
    assert_eq!(
        f.company_lookup(&f.org, "invoice").await["reason"],
        "provider_inactive"
    );

    let (status, provider) = f.configure(&f.org, json!({"accept_terms":true})).await;
    assert_eq!(status, StatusCode::OK, "{provider}");
    assert_eq!(provider["active"], true);
    assert!(provider["terms_accepted_at"].is_string());
    let [(org, revision, terms)] = &f.acceptances()[..] else {
        panic!("expected one acceptance");
    };
    assert_eq!(
        (org, json!(revision)),
        (&f.org, f.revision(&f.company).await)
    );
    assert_eq!(serde_json::from_str::<Value>(terms)?, provider["terms"]);
    assert_eq!(
        f.company_lookup(&f.org, "invoice").await["status"],
        "ambiguous"
    );

    // An active provider keeps its acceptance. Activating it again needs a new one.
    let (status, _) = f.configure(&f.org, json!({"monthly_limit":8})).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = f.configure(&f.org, json!({"enabled":false})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(f.acceptances().len(), 1);
    let (status, _) = f.configure(&f.org, json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Providers without terms activate as before.
    assert_eq!(f.activate(&f.trade, None).await, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn supplier_terms_are_accepted_and_deleted_per_organization() -> anyhow::Result<()> {
    let f = Fixture::with_terms().await?;
    let accept = || json!({"accept_terms":true});
    assert_eq!(f.configure(&f.org, accept()).await.0, StatusCode::OK);
    assert_eq!(f.provider("other").await["terms_accepted_at"], Value::Null);
    assert_eq!(
        f.configure("other", json!({})).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        f.company_lookup("other", "other-invoice").await["reason"],
        "provider_inactive"
    );
    assert_eq!(f.configure("other", accept()).await.0, StatusCode::OK);
    assert_eq!(f.acceptances().len(), 2);

    let (status, _) = call(&f.router, &f.org, "DELETE", "/api/orgs/other", Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(f.acceptances().len(), 1);
    let path = format!("/api/plugins/{}", f.company);
    let (status, _) = call(&f.router, &f.org, "DELETE", &path, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert!(f.acceptances().is_empty());
    Ok(())
}

#[tokio::test]
async fn supplier_updates_block_lookups_until_their_terms_are_accepted() -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    let (status, _) = f.configure(&f.org, json!({})).await;
    assert_eq!(status, StatusCode::OK, "the installed version has no terms");
    let artifact = f._directory.path().join("packages/synthetic-company.zip");
    let package = wasm_archive::Package::from_archive(&std::fs::read(&artifact)?)?;
    let route = format!("/api/plugins/{}", f.company);

    // The other organization has the same plugin and keeps its version and approval.
    let (status, _) = f.configure("other", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let other = f.provider("other").await;
    assert_eq!(other["active"], true);

    // The first update adds terms. The second keeps them.
    for version in ["99.0.0", "99.0.1"] {
        let mut definition = with_terms(&package.definition);
        definition["version"] = json!(version);
        std::fs::write(&artifact, test_archive(&definition, &package.module))?;
        let preview = format!("{route}/preview?operation=update");
        let (_, preview) = call(&f.router, &f.org, "GET", &preview, Value::Null).await;
        let body = json!({"version":version, "token":preview["token"]});
        let (status, updated) =
            call(&f.router, &f.org, "POST", &format!("{route}/update"), body).await;
        assert_eq!(status, StatusCode::OK, "{updated}");

        assert_eq!(f.provider("other").await, other);
        assert_eq!(f.provider(&f.org).await["active"], false);
        assert_eq!(
            f.company_lookup(&f.org, "invoice").await["reason"],
            "provider_inactive"
        );
        let (status, _) = f.configure(&f.org, json!({})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = f.configure(&f.org, json!({"accept_terms":true})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            f.company_lookup(&f.org, "invoice").await["status"],
            "ambiguous"
        );
    }
    assert_eq!(f.acceptances().len(), 2);
    Ok(())
}

/// BillCraft 2.8.0 ignores terms, so its activations have no acceptance.
#[tokio::test]
async fn supplier_activation_without_a_recorded_acceptance_is_inactive() -> anyhow::Result<()> {
    let f = Fixture::with_terms().await?;
    let (status, _) = f.configure(&f.org, json!({"accept_terms":true})).await;
    assert_eq!(status, StatusCode::OK);
    f.store
        .db
        .lock()
        .unwrap()
        .execute("DELETE FROM supplier_terms_acceptances", [])?;

    assert_eq!(f.provider(&f.org).await["active"], false);
    assert_eq!(
        f.company_lookup(&f.org, "invoice").await["reason"],
        "provider_inactive"
    );
    let (status, _) = f.configure(&f.org, json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = f.configure(&f.org, json!({"accept_terms":true})).await;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn supplier_terms_dialog_works_with_the_keyboard() -> anyhow::Result<()> {
    use std::time::Duration;
    async fn wait_for(browser: &crate::cdp::Browser, expression: &str) -> anyhow::Result<()> {
        crate::cdp::with_timeout(expression, Duration::from_secs(12), async {
            while browser.eval(expression).await? != true {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Ok(())
        })
        .await
    }
    async fn focused(browser: &crate::cdp::Browser) -> anyhow::Result<Value> {
        browser
            .eval("document.activeElement.getAttribute('aria-label') || document.activeElement.textContent")
            .await
    }

    let f = Fixture::with_terms().await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let router = f.router.clone();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let browser =
        crate::cdp::Browser::launch(&f._directory.path().join("browser"), true, None, None).await?;
    browser
        .navigate(&format!("{url}/#/settings/plugin/{}", f.company))
        .await?;
    let name = f.provider(&f.org).await["name"]
        .as_str()
        .unwrap()
        .to_owned();
    let row = "document.querySelector('.plugin-setup')";
    let activate = format!(
        "[...({row})?.querySelectorAll('button') ?? []].find(button => button.textContent === 'Turn on')"
    );
    wait_for(&browser, &format!("!!({activate})")).await?;
    browser
        .eval(&format!(
            "({row}).querySelector('[aria-label=\"Monthly cap\"]').value = 6"
        ))
        .await?;
    browser.eval(&format!("({activate}).focus()")).await?;

    // The evidence approval comes first.
    browser.press_key("Enter").await?;
    wait_for(
        &browser,
        &format!(
            "({row}).querySelector('[role=status]').textContent.includes('in invoice review')"
        ),
    )
    .await?;
    assert_eq!(
        browser.eval("!document.querySelector('dialog')").await?,
        true
    );
    browser
        .eval(&format!(
            "({row}).querySelector('input[type=checkbox]').click()"
        ))
        .await?;

    let title = format!("Service terms for {name}");
    let confirmation = "I have read the terms, and they permit our setup and use";
    browser.press_key("Enter").await?;
    wait_for(&browser, "!!document.querySelector('dialog[open]')").await?;
    assert_eq!(focused(&browser).await?, title.as_str());
    let shown = browser
        .eval("({ notice: document.querySelector('.terms-notice').textContent, injected: !!window.injected || !!document.querySelector('dialog img'), link: document.querySelector('dialog a').href, ticked: document.querySelector('dialog input').checked, disabled: document.querySelector('dialog .primary').disabled })")
        .await?;
    assert_eq!(
        shown,
        json!({"notice":NOTICE, "injected":false, "link":"https://registry.example/terms?lang=en#use",
            "ticked":false, "disabled":true})
    );
    // The disabled button is skipped and focus stays in the dialog.
    for label in [
        "https://registry.example/terms?lang=en#use",
        confirmation,
        "Cancel",
        "https://registry.example/terms?lang=en#use",
    ] {
        browser.press_key("Tab").await?;
        assert_eq!(focused(&browser).await?, label);
    }
    browser.press_key("Escape").await?;
    wait_for(&browser, "!document.querySelector('dialog')").await?;
    assert_eq!(focused(&browser).await?, "Turn on");
    assert!(f.acceptances().is_empty());

    browser.press_key("Enter").await?;
    wait_for(&browser, "!!document.querySelector('dialog[open]')").await?;
    browser.press_key("Tab").await?;
    browser.press_key("Tab").await?;
    for kind in ["keyDown", "keyUp"] {
        let mut space = json!({"type":kind, "key":" ", "code":"Space", "windowsVirtualKeyCode":32});
        if kind == "keyDown" {
            space["text"] = json!(" ");
        }
        browser.call("Input.dispatchKeyEvent", space).await?;
    }
    browser.press_key("Tab").await?;
    browser.press_key("Tab").await?;
    assert_eq!(focused(&browser).await?, "Accept and turn on");

    // Ticking the box again cannot submit twice while the first request is pending.
    browser
        .eval("window.fetchOriginal = fetch; window.requests = 0; window.fetch = () => { requests++; return new Promise((_, reject) => { window.dropRequest = () => reject(new Error('Connection lost')); }); }; true")
        .await?;
    browser.press_key("Enter").await?;
    wait_for(&browser, "requests === 1").await?;
    let pending = browser
        .eval("(() => { const box = document.querySelector('dialog input'), button = document.querySelector('dialog .primary'); box.click(); box.click(); button.click(); return { ticked: box.checked, disabled: button.disabled, requests }; })()")
        .await?;
    assert_eq!(
        pending,
        json!({"ticked":true, "disabled":true, "requests":1})
    );

    // A failure is shown in the dialog, which stays open.
    browser.eval("dropRequest(); true").await?;
    wait_for(
        &browser,
        "document.querySelector('dialog[open] [role=alert]')?.textContent === 'Connection lost'",
    )
    .await?;
    browser
        .eval("window.fetch = window.fetchOriginal; document.querySelector('dialog .primary').focus(); true")
        .await?;
    browser.press_key("Enter").await?;
    wait_for(&browser, "!document.querySelector('dialog')").await?;
    assert_eq!(focused(&browser).await?, "The provider is on");
    assert_eq!(f.acceptances().len(), 1);
    Ok(())
}
