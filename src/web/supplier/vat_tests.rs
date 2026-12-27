//! Lookups with the synthetic version 2 package, which stands in for a shared VAT service.
use super::*;
use crate::plugin_store::wasm_archive::test_archive;
use axum::http::Request;
use tower::ServiceExt;

const VAT_WASM: &[u8] = include_bytes!("../../../tests/fixtures/plugins/synthetic-vat.wasm");
const EVERY_FIELD: [&str; 5] = [
    "legal_name",
    "street",
    "postal_code",
    "city",
    "company_type",
];

struct Fixture {
    _directory: tempfile::TempDir,
    store: Arc<crate::store::Store>,
    router: Router,
    org: String,
    plugin: String,
}

impl Fixture {
    async fn new() -> anyhow::Result<Self> {
        let directory = tempfile::tempdir()?;
        let packages = directory.path().join("packages");
        std::fs::create_dir(&packages)?;
        let definition = serde_json::from_str(include_str!(
            "../../../tests/fixtures/plugins/synthetic-vat.json"
        ))?;
        std::fs::write(
            packages.join("vat.zip"),
            test_archive(&definition, VAT_WASM),
        )?;
        let store = Arc::new(crate::store::Store::open(directory.path())?);
        let org = store.org("").id;
        let mut other = store.org("");
        other.id = "other".into();
        other.vat_number = "ATU00000098".into();
        store.update(|state| {
            state.organizations[0].vat_number = "AT U00000099".into();
            state.organizations.push(other);
        });
        for (id, owner, date) in [
            ("invoice", org.as_str(), "2025-03-01"),
            ("second", org.as_str(), "2026-01-31"),
            ("other-invoice", "other", "2025-03-01"),
        ] {
            let doc = serde_json::from_value(json!({
                "id": id, "org_id": owner, "type": "invoice", "date": date, "provider": "scan",
                "pdf_file": "", "status": "pending", "created_at": Utc::now(),
            }))?;
            store
                .add_document(doc, format!("%PDF-1.7 {id}").as_bytes())
                .unwrap();
        }
        let (app, _) = App::new(store.clone(), true);
        let mut fixture = Self {
            _directory: directory,
            store,
            router: router_with_credentials(app, None, None),
            org,
            plugin: String::new(),
        };
        let org = fixture.org.clone();
        let source = json!({"name": "Test", "source_type": "local", "location": packages});
        let source = fixture
            .ok(&org, "POST", "/api/plugin-sources", source)
            .await;
        let install = json!({"source": source["id"], "file": "vat.zip"});
        let plugin = fixture
            .ok(&org, "POST", "/api/plugins/install", install)
            .await;
        fixture.plugin = plugin["id"].as_str().unwrap().into();
        Ok(fixture)
    }

    async fn call(&self, org: &str, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("X-Org", org)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, body)
    }

    async fn ok(&self, org: &str, method: &str, path: &str, body: Value) -> Value {
        let (status, reply) = self.call(org, method, path, body).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        reply
    }

    async fn configure(&self, org: &str, approved: Value) -> (StatusCode, Value) {
        let providers = self
            .ok(org, "GET", "/api/supplier-providers", Value::Null)
            .await;
        let body = json!({"enabled": true, "allow_transient_evidence": true,
            "package_revision": providers[0]["package_revision"], "approved_fields": approved});
        let path = format!("/api/supplier-providers/{}", self.plugin);
        self.call(org, "PUT", &path, body).await
    }

    async fn activate(&self, org: &str) {
        let approved = json!({"match_fields": EVERY_FIELD, "requester_vat": true});
        let (status, reply) = self.configure(org, approved).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
    }

    async fn check(&self, doc: &str, country: &str, number: &str, change: Value) -> Value {
        let mut seller = json!({"jurisdiction": country, "legal_name": "Example Comercio S.L.",
            "street": "Calle Ejemplo 1", "postal_code": "28001", "locality": "Madrid",
            "company_type": "ES-3",
            "identifier": {"namespace": "synthetic-vat", "value": number}});
        let mut change = change;
        let refresh = change
            .as_object_mut()
            .and_then(|change| change.remove("refresh"))
            .unwrap_or(json!(false));
        if let Some(change) = change.as_object() {
            seller.as_object_mut().unwrap().extend(change.clone());
        }
        let org = if doc == "other-invoice" {
            "other"
        } else {
            &self.org
        };
        let body = json!({"provider_id": self.plugin, "refresh": refresh, "seller": seller,
            "request_id": uuid::Uuid::new_v4().to_string()});
        self.ok(
            org,
            "POST",
            &format!("/api/documents/{doc}/supplier-lookup"),
            body,
        )
        .await
    }

    fn operations(&self) -> i64 {
        self.count("SELECT count(*) FROM supplier_operations")
    }

    fn count(&self, sql: &str) -> i64 {
        let db = self.store.db.lock().unwrap();
        db.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    /// Let the limits per minute pass.
    fn wait_a_minute(&self) {
        let db = self.store.db.lock().unwrap();
        for table in ["supplier_operations", "supplier_server_usage"] {
            let sql = format!("UPDATE {table} SET started_at = started_at - 61");
            db.execute(&sql, []).unwrap();
        }
    }
}

fn assessments(reply: &Value) -> Vec<(&str, &str)> {
    let matches = reply["vat"]["matches"].as_array().unwrap();
    matches
        .iter()
        .map(|item| {
            (
                item["field"].as_str().unwrap(),
                item["assessment"].as_str().unwrap(),
            )
        })
        .collect()
}

#[tokio::test]
async fn supplier_vat_rejects_one_detail_without_affecting_the_others() -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    f.activate(&f.org).await;
    let before = f.store.read(|state| serde_json::to_value(state).unwrap());
    let reply = f
        .check(
            "invoice",
            "ES",
            "ESB-00 000000",
            json!({"legal_name": "Invented S.L."}),
        )
        .await;
    assert_eq!(reply["vat"]["validity"], "valid", "{reply}");
    assert_eq!(
        reply["submitted_vat_number"],
        json!({"printed": "ESB-00 000000", "submitted": "ESB00000000"})
    );
    // The invoice is from 2025, and the result says it describes the lookup date.
    assert_eq!(reply["vat"]["as_of_lookup_date"], true);
    assert_eq!(
        assessments(&reply),
        [
            ("legal_name", "conflicting"),
            ("street", "matching"),
            ("postal_code", "matching"),
            ("city", "matching"),
            ("company_type", "matching"),
        ]
    );
    let echoed = &reply["vat"]["respondent_observations"][0];
    assert_eq!(echoed["origin"], "echoed");
    assert_eq!(echoed["assessment"], "inconclusive");
    assert_eq!(reply["vat"]["request_reference"], "SYNTHETIC-ATU00000099");
    let after = f.store.read(|state| serde_json::to_value(state).unwrap());
    assert_eq!(before, after, "a lookup changes nothing");
    Ok(())
}

#[tokio::test]
async fn supplier_vat_validity_never_verifies_a_name() -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    f.activate(&f.org).await;
    let name = |name| json!({"legal_name": name});
    for (country, number, seller, assessment) in [
        ("AT", "ATU00000017", "Example Register GmbH", "matching"),
        ("FR", "FR00000000017", "Example Registre", "review"),
        // Greece returns a placeholder here.
        ("GR", "GR000000017", "Example", "inconclusive"),
    ] {
        let reply = f.check("invoice", country, number, name(seller)).await;
        assert_eq!(reply["vat"]["validity"], "valid", "{reply}");
        assert_eq!(reply["vat"]["matches"], json!([]));
        let observed = &reply["vat"]["respondent_observations"][0]["assessment"];
        assert_eq!(observed, assessment, "{country}");
    }
    let germany = f.check("invoice", "DE", "DE000000017", json!({})).await;
    assert_eq!(germany["vat"]["validity"], "valid");
    assert_eq!(germany["vat"]["respondent_observations"], json!([]));

    let invalid = f.check("invoice", "ES", "ESB00000001", json!({})).await;
    assert_eq!(invalid["vat"]["validity"], "invalid");
    assert!(assessments(&invalid)
        .iter()
        .all(|(_, assessment)| *assessment == "inconclusive"));
    // A number the service cannot read is not an invalid number.
    let rejected = f.check("invoice", "AT", "ATU17", json!({})).await;
    assert_eq!(rejected["status"], "not_checked");
    assert_eq!(rejected["vat"], Value::Null);
    let foreign = f.check("invoice", "PL", "PL0000000017", json!({})).await;
    assert_eq!(foreign["reason"], "unsupported_jurisdiction");
    Ok(())
}

#[tokio::test]
async fn supplier_optional_fields_are_approved_per_activation() -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    let undeclared = json!({"match_fields": ["legal_name"], "future": true});
    assert_eq!(
        f.configure(&f.org, undeclared).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let only_name = json!({"match_fields": ["legal_name"], "requester_vat": false});
    let (_, provider) = f.configure(&f.org, only_name.clone()).await;
    assert_eq!(provider["approved_fields"], only_name);
    let reply = f.check("invoice", "ES", "ESB00000000", json!({})).await;
    assert_eq!(assessments(&reply), [("legal_name", "matching")]);
    assert_eq!(reply["vat"]["request_reference"], Value::Null);

    // An activation from an older release has no approval for its new revision.
    f.store.db.lock().unwrap().execute(
        "UPDATE supplier_activations SET revision = 'older-release'",
        [],
    )?;
    let reply = f.check("invoice", "ES", "ESB00000000", json!({})).await;
    assert_eq!(assessments(&reply), []);

    f.activate(&f.org).await;
    f.store
        .update(|state| state.organizations[0].vat_number = "00000099".into());
    let reply = f.check("invoice", "ES", "ESB00000000", json!({})).await;
    assert_eq!(reply["reason"], "requester_vat_required");
    let (status, reply) = f.configure(&f.org, json!({"requester_vat": true})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");

    let approvals = || f.count("SELECT count(*) FROM supplier_field_approvals");
    f.activate("other").await;
    assert_eq!(approvals(), 2);
    let path = format!("/api/orgs/{}", f.org);
    f.ok("other", "DELETE", &path, Value::Null).await;
    assert_eq!(approvals(), 1);
    let path = format!("/api/plugins/{}", f.plugin);
    f.ok("other", "DELETE", &path, Value::Null).await;
    assert_eq!(approvals(), 0);
    Ok(())
}

#[tokio::test]
async fn supplier_vat_results_are_reused_only_by_their_organization() -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    f.activate(&f.org).await;
    f.activate("other").await;
    let name = json!({"legal_name": "Example Register GmbH"});
    let first = f.check("invoice", "AT", "ATU00000017", name.clone()).await;
    assert_eq!(first["reused"], false);
    // Another invoice and another print of the same number, compared with its own seller name.
    let second = f
        .check(
            "second",
            "AT",
            "ATU 0000 0017",
            json!({"legal_name": "Another GmbH"}),
        )
        .await;
    assert_eq!(second["reused"], true, "{second}");
    assert_eq!(second["vat"]["checked_at"], first["vat"]["checked_at"]);
    assert_eq!(second["submitted_vat_number"]["printed"], "ATU 0000 0017");
    let assessment = |reply: &Value| {
        reply["vat"]["respondent_observations"][0]["assessment"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(
        [assessment(&first), assessment(&second)],
        ["matching", "review"]
    );
    assert_eq!(f.operations(), 1);

    let other = f
        .check("other-invoice", "AT", "ATU00000017", name.clone())
        .await;
    assert_eq!(other["reused"], false);
    let again = json!({"refresh": true});
    let refreshed = f.check("invoice", "AT", "ATU00000017", again).await;
    assert_eq!(refreshed["reused"], false);
    assert_eq!(f.operations(), 3);

    // Changed settings and deleted organizations or plugins clear their results.
    assert_eq!(f.store.supplier_results.len(), 2);
    f.activate(&f.org).await;
    assert_eq!(f.store.supplier_results.len(), 1);
    let (status, _) = f
        .call(&f.org, "DELETE", "/api/orgs/other", Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(f.store.supplier_results.len(), 0);
    f.check("invoice", "AT", "ATU00000017", name).await;
    assert_eq!(f.store.supplier_results.len(), 1);
    let path = format!("/api/plugins/{}", f.plugin);
    f.ok(&f.org, "DELETE", &path, Value::Null).await;
    assert_eq!(f.store.supplier_results.len(), 0);
    Ok(())
}

#[tokio::test]
async fn supplier_vat_limits_repeats_for_each_organization() -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    f.activate(&f.org).await;
    f.activate("other").await;
    // Changed details are still checks of the same number.
    for name in ["First", "Second", "Third"] {
        let reply = f
            .check("invoice", "ES", "ESB00000000", json!({"legal_name": name}))
            .await;
        assert_eq!(reply["status"], "checked");
    }
    let fourth = json!({"legal_name": "Fourth"});
    let blocked = f.check("invoice", "ES", "ES-B00000000", fourth).await;
    assert_eq!(blocked["reason"], "repeat_limit");
    assert_eq!(blocked["submitted"], false);
    let recent = json!({"legal_name": "Third"});
    let reused = f.check("invoice", "ES", "ESB00000000", recent).await;
    assert_eq!(reused["reused"], true);
    // The other organization learns nothing about those checks.
    let other = f
        .check("other-invoice", "ES", "ESB00000000", json!({}))
        .await;
    assert_eq!(other["status"], "checked");
    let stored: String = {
        let db = f.store.db.lock().unwrap();
        db.query_row(
            "SELECT group_concat(quote(repeat_key)) FROM supplier_operations",
            [],
            |row| row.get(0),
        )?
    };
    assert!(!stored.contains("00000000"), "{stored}");

    Ok(())
}

#[tokio::test]
async fn supplier_vat_limits_retries_without_an_answer() -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    f.activate(&f.org).await;
    for (country, number, status) in [
        ("DE", "DEERROR", "service_error"),
        ("AT", "ATU17", "not_checked"),
    ] {
        for _ in 0..3 {
            let failed = f.check("invoice", country, number, json!({})).await;
            assert_eq!(failed["status"], status);
        }
        let blocked = f.check("invoice", country, number, json!({})).await;
        assert_eq!(blocked["reason"], "retry_limit", "{blocked}");
        assert_eq!(blocked["submitted"], false);
    }
    // The pause after failures is shorter than the one after answers.
    f.store.db.lock().unwrap().execute(
        "UPDATE supplier_operations SET started_at = started_at - 3600",
        [],
    )?;
    let failed = f.check("invoice", "DE", "DEERROR", json!({})).await;
    assert_eq!(failed["status"], "service_error");
    Ok(())
}

#[tokio::test]
async fn supplier_vat_throttling_and_outages_pause_the_shared_service() -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    f.activate(&f.org).await;
    f.activate("other").await;
    let throttled = f.check("invoice", "DK", "DK00000017", json!({})).await;
    assert_eq!(throttled["status"], "unavailable");
    assert_eq!(throttled["retry_after_seconds"], 30);
    assert_eq!(throttled["vat"], Value::Null);
    for doc in ["invoice", "other-invoice"] {
        let paused = f.check(doc, "DK", "DK00000018", json!({})).await;
        assert_eq!(paused["reason"], "provider_cooldown");
        assert_eq!(paused["submitted"], false);
    }
    let elsewhere = f.check("invoice", "AT", "ATU00000017", json!({})).await;
    assert_eq!(elsewhere["status"], "checked");

    let outage = f.check("other-invoice", "DE", "DEOUTAGE", json!({})).await;
    assert_eq!(outage["status"], "unavailable");
    let paused = f.check("invoice", "FR", "FR00000000017", json!({})).await;
    assert_eq!(paused["reason"], "provider_cooldown");
    // A recent result needs no request, so it stays available.
    let recent = f.check("second", "AT", "ATU00000017", json!({})).await;
    assert_eq!(recent["reused"], true);
    f.store
        .db
        .lock()
        .unwrap()
        .execute("UPDATE supplier_cooldowns SET until = 0", [])?;
    let resumed = f.check("invoice", "FR", "FR00000000017", json!({})).await;
    assert_eq!(resumed["status"], "checked");
    Ok(())
}

#[tokio::test]
async fn supplier_vat_counts_requests_from_every_organization() -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    f.activate(&f.org).await;
    f.activate("other").await;
    for index in 0..12 {
        let doc = if index < 9 {
            "invoice"
        } else {
            "other-invoice"
        };
        let number = format!("ATU0000{index:04}");
        let reply = f.check(doc, "AT", &number, json!({})).await;
        assert_eq!(reply["status"], "checked", "{reply}");
    }
    // Neither organization reached its own limit of ten.
    for doc in ["invoice", "other-invoice"] {
        let reply = f.check(doc, "AT", "ATU00009999", json!({})).await;
        assert_eq!(reply["reason"], "quota_reached");
    }
    f.wait_a_minute();
    let reply = f.check("invoice", "AT", "ATU00009999", json!({})).await;
    assert_eq!(reply["status"], "checked");
    Ok(())
}

#[tokio::test]
async fn supplier_server_limit_outlives_a_deleted_organization() -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    f.activate(&f.org).await;
    f.activate("other").await;
    for index in 0..12 {
        let doc = if index < 2 {
            "invoice"
        } else {
            "other-invoice"
        };
        let number = format!("ATU0000{index:04}");
        let reply = f.check(doc, "AT", &number, json!({})).await;
        assert_eq!(reply["status"], "checked", "{reply}");
    }
    f.ok(&f.org, "DELETE", "/api/orgs/other", Value::Null).await;
    let reply = f.check("invoice", "AT", "ATU00009999", json!({})).await;
    assert_eq!(reply["reason"], "quota_reached", "{reply}");
    f.wait_a_minute();
    let reply = f.check("invoice", "AT", "ATU00009999", json!({})).await;
    assert_eq!(reply["status"], "checked");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn supplier_vat_review_works_in_browser() -> anyhow::Result<()> {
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
    let row = "document.querySelector('.plugin-row')";
    wait_for(&browser, &format!("!!{row}?.querySelector('summary')")).await?;
    browser
        .eval(&format!("{row}.querySelector('summary').click()"))
        .await?;
    wait_for(&browser, &format!("!!{row}.querySelector('fieldset')")).await?;
    // Nothing optional is approved in advance.
    assert_eq!(
        browser
            .eval(&format!(
                "{row}.querySelectorAll('input[type=checkbox]:checked').length"
            ))
            .await?,
        0
    );
    browser
        .eval(&format!(
            "[...{row}.querySelectorAll('input[type=checkbox]')].forEach(box => box.click());
             [...{row}.querySelectorAll('button')].find(b => b.textContent === 'Activate').click()"
        ))
        .await?;
    wait_for(
        &browser,
        &format!("{row}.textContent.includes('Active for this organization')"),
    )
    .await?;

    browser.navigate(&format!("{url}/#/inbox")).await?;
    wait_for(&browser, "!!document.querySelector('.inbox-open')").await?;
    browser
        .eval("document.querySelector('.inbox-open').click()")
        .await?;
    let panel = "[...document.querySelectorAll('details')].find(el => el.querySelector('summary')?.textContent === 'Supplier evidence')";
    wait_for(&browser, &format!("!!({panel})")).await?;
    browser
        .eval(&format!("({panel}).querySelector('summary').click()"))
        .await?;
    let input = |label: &str| format!("({panel}).querySelector('[aria-label=\"{label}\"]')");
    wait_for(&browser, &format!("!!{}", input("Seller country"))).await?;
    let street_visible = format!("{}.offsetParent !== null", input("Street and number"));
    assert_eq!(browser.eval(&street_visible).await?, false);
    browser
        .eval(&format!(
            "(() => {{ const country = {}; country.value = 'ES'; country.dispatchEvent(new Event('change')); }})()",
            input("Seller country")
        ))
        .await?;
    assert_eq!(browser.eval(&street_visible).await?, true);
    for (label, value) in [
        ("Seller identifier", "ESB-00 000000"),
        ("Legal name or holder", "Invented S.L."),
        ("Street and number", "Calle Ejemplo 1"),
    ] {
        browser
            .eval(&format!("{}.value = {}", input(label), json!(value)))
            .await?;
    }
    let click = |label: &str| {
        format!("[...({panel}).querySelectorAll('button')].find(b => b.textContent === '{label}').click()")
    };
    browser.eval(&click("Look up supplier")).await?;
    let shows = |text: &str| format!("({panel}).textContent.includes({})", json!(text));
    for text in [
        "VAT check · valid",
        "Printed as ESB-00 000000 · Checked as ESB00000000",
        "legal name · Invented S.L. · rejected by the source · conflicting",
        "street · Calle Ejemplo 1 · confirmed by the source · matching",
        "Request reference SYNTHETIC-ATU00000099",
        "applies to the lookup date, not the invoice date",
    ] {
        wait_for(&browser, &shows(text)).await?;
    }
    browser.eval(&click("Look up supplier")).await?;
    wait_for(&browser, &shows("result of an earlier lookup")).await?;
    assert_eq!(f.operations(), 1);
    browser.eval(&click("Check again")).await?;
    wait_for(
        &browser,
        &format!(
            "{} && !{}",
            shows("VAT check · valid"),
            shows("earlier lookup")
        ),
    )
    .await?;
    assert_eq!(f.operations(), 2);
    Ok(())
}
