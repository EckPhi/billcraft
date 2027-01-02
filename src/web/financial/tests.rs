use super::*;
use crate::financial::transport::test_service;
use crate::plugin_store::wasm_archive::{test_archive, test_digest};
use crate::store::Store;
use axum::http::Request;
use futures_util::StreamExt;
use std::time::Duration;
use tower::ServiceExt;

mod expiry;
mod mapping;

const SECRET: &str = "marker-key:marker-secret";
const PATH: &str = "/api/erp-connection";
const CAPABILITIES: &str = r#"{"status":"ok","data":{"operation":"capabilities","data":["health","upsert_invoice","lookup_invoice_write"]}}"#;
const HEALTH: &str = r#"{"status":"ok","data":{"operation":"health","data":{"state":"ready","provider_version":"Mock ERP 15","observed_at":"2026-12-28T10:00:00Z"}}}"#;

/// An adapter with fixed answers. It calls the ERP for the operation `asks`, if any. For `health`
/// it passes on an error of that call, and for `capabilities` it ignores the result.
fn adapter(version: &str, health: &str, asks: &str) -> (Value, Vec<u8>) {
    let encode = |text: &str| text.replace('"', "\\22");
    let request = format!(r#"{{"endpoint":"{asks}"}}"#);
    let packed = |ptr: u64, text: &str| (ptr << 32) | text.len() as u64;
    let call = format!(
        "i32.const 16000 i32.const {} i32.const 20000 i32.const 4096 call $call local.set 2",
        request.len()
    );
    let exchange = format!(
        "{call} i32.const 20011 i32.load8_u i32.const 101 i32.eq
         if i64.const {} local.get 2 i64.extend_i32_u i64.or return end",
        20000_u64 << 32
    );
    // The operation's fourth letter from the end tells `capabilities` from the others.
    let module = wat::parse_str(format!(
        r#"(module
          (import "billcraft_financial_v1" "call" (func $call (param i32 i32 i32 i32) (result i32)))
          (memory (export "memory") 1)
          (data (i32.const 8192) "{}") (data (i32.const 12000) "{}") (data (i32.const 16000) "{}")
          (func (export "alloc") (param i32) (result i32) i32.const 0)
          (func (export "invoke") (param i32 i32) (result i64) (local i32)
            local.get 1 i32.const 21 i32.sub i32.load8_u i32.const 116 i32.eq
            if {} i64.const {} return end
            {}
            i64.const {}))"#,
        encode(CAPABILITIES),
        encode(health),
        encode(&request),
        if asks == "capabilities" { &call } else { "" },
        packed(8192, CAPABILITIES),
        if asks == "health" { &exchange } else { "" },
        packed(12000, health),
    ))
    .unwrap();
    let definition = json!({
        "kind": "financial-integration", "id": "mock-erp", "name": "Mock ERP", "version": version,
        "schemaVersion": 1, "contractVersion": 1, "wasmAbiVersion": 1,
        "authorization": "token", "wasm": test_digest(&module),
        "endpoints": [
            {"name": "health", "operation": "health", "method": "GET", "path": "/api/health"},
            {"name": "capabilities", "operation": "capabilities", "method": "GET", "path": "/api/capabilities"},
        ],
    });
    (definition, module)
}

type Answer = Arc<dyn Fn() -> Response + Send + Sync>;

/// Records the path and credential of each request.
struct Erp {
    origin: String,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Erp {
    async fn start(answer: Answer, delay: Duration) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let service = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let requests = seen.clone();
        let router = Router::new().fallback(move |request: Request<Body>| {
            let credential = request.headers()[header::AUTHORIZATION].to_str().unwrap();
            let entry = format!("{} {} {credential}", request.method(), request.uri());
            requests.lock().unwrap().push(entry);
            let answer = answer.clone();
            async move {
                tokio::time::sleep(delay).await;
                answer()
            }
        });
        tokio::spawn(async move { axum::serve(listener, router).await });
        Self {
            origin: address(&service),
            seen,
        }
    }

    async fn answering(status: u16) -> Self {
        let answer = move || (StatusCode::from_u16(status).unwrap(), "{}").into_response();
        Self::start(Arc::new(answer), Duration::ZERO).await
    }

    fn requests(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

/// A new ERP address that leads to a local service.
fn address(service: &str) -> String {
    let origin = format!("https://erp-{}.example.test", crate::model::new_id());
    test_service::register(&origin, service.parse().unwrap());
    origin
}

/// Whether the connection of this plugin is the current one, and its settings.
fn connection_of(overview: &Value, package: &str) -> (bool, Value) {
    let current = &overview["connection"];
    if current["package"] == package {
        return (true, current.clone());
    }
    let mut parked = overview["parked"].as_array().unwrap().iter();
    let found = parked.find(|saved| saved["package"] == package);
    (false, found.cloned().unwrap_or(Value::Null))
}

struct Fixture {
    directory: tempfile::TempDir,
    store: Arc<Store>,
    router: Router,
    org: String,
    source: String,
}

impl Fixture {
    async fn new() -> Self {
        let fixture = Self::without_adapter().await;
        fixture.publish(&adapter("1.0.0", HEALTH, "health"));
        fixture.install().await;
        fixture
    }

    async fn without_adapter() -> Self {
        let directory = tempfile::tempdir().unwrap();
        std::fs::create_dir(directory.path().join("packages")).unwrap();
        let store = Arc::new(Store::open(&directory.path().join("data")).unwrap());
        let mut other = store.org("");
        let org = other.id.clone();
        other.id = "other-org".into();
        store.update(|state| state.organizations.push(other));
        let (app, _) = App::new(store.clone(), true);
        let mut fixture = Self {
            router: router_with_credentials(app, None, None),
            source: String::new(),
            directory,
            store,
            org,
        };
        let folder = fixture.directory.path().join("packages");
        let source = json!({"name": "Packages", "source_type": "local", "location": folder});
        let (_, source) = fixture.call("POST", "/api/plugin-sources", source).await;
        fixture.source = source["id"].as_str().unwrap().into();
        fixture
    }

    fn publish(&self, (definition, module): &(Value, Vec<u8>)) {
        let file = self.directory.path().join("packages/erp.zip");
        std::fs::write(file, test_archive(definition, module)).unwrap();
    }

    async fn install(&self) {
        let body = json!({"source": self.source, "file": "erp.zip"});
        let (status, reply) = self.call("POST", "/api/plugins/install", body).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
    }

    async fn call(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        self.call_as(&self.org, method, path, body).await
    }

    /// No reply may ever contain the credential.
    async fn call_as(
        &self,
        org: &str,
        method: &str,
        path: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("X-Org", org)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 22).await;
        let text = String::from_utf8(bytes.unwrap().to_vec()).unwrap();
        assert!(!text.contains("marker-"), "{method} {path}: {text}");
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// Installs a second ERP plugin and saves a connection for it, without turning it on.
    async fn add_other_erp(&self, origin: &str) -> Value {
        let package = adapter("1.0.0", HEALTH, "health");
        self.add_erp(origin, package).await
    }

    async fn add_erp(&self, origin: &str, package: (Value, Vec<u8>)) -> Value {
        let (mut definition, module) = package;
        definition["id"] = json!("other-erp");
        definition["name"] = json!("Other ERP");
        let file = self.directory.path().join("packages/other.zip");
        std::fs::write(file, test_archive(&definition, &module)).unwrap();
        let body = json!({"source": self.source, "file": "other.zip"});
        let (status, reply) = self.call("POST", "/api/plugins/install", body).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        let body =
            json!({"revision": null, "package": "other-erp", "origin": origin, "company": "1"});
        let (status, reply) = self.call("PUT", PATH, body).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        let (_, saved) = connection_of(&reply, "other-erp");
        let body =
            json!({"revision": saved["revision"], "credential": "marker-other:marker-secret"});
        let (status, reply) = self
            .call("PUT", "/api/erp-connection/credential", body)
            .await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        reply
    }

    /// Turns on the connection of this plugin. The person agreed to turn `off` off for it.
    async fn turn_on(&self, package: &str, off: Value) -> (StatusCode, Value) {
        let overview = self.overview().await;
        let mut adapters = overview["adapters"].as_array().unwrap().iter();
        let adapter = adapters.find(|adapter| adapter["id"] == package).unwrap();
        let body = json!({
            "enabled": true, "revision": connection_of(&overview, package).1["revision"],
            "package_revision": adapter["package_revision"], "turns_off": off,
        });
        self.call("PUT", &format!("{PATH}/enabled"), body).await
    }

    async fn overview(&self) -> Value {
        self.call("GET", PATH, Value::Null).await.1
    }

    async fn save(&self, origin: &str, company: &str) -> (StatusCode, Value) {
        let revision = self.overview().await["connection"]["revision"].clone();
        let body = json!({"revision": revision, "package": "mock-erp", "origin": origin, "company": company});
        self.call("PUT", PATH, body).await
    }

    async fn save_credential(&self, credential: Value) -> (StatusCode, Value) {
        let revision = self.overview().await["connection"]["revision"].clone();
        let body = json!({"revision": revision, "credential": credential});
        self.call("PUT", &format!("{PATH}/credential"), body).await
    }

    async fn enable(&self) -> (StatusCode, Value) {
        let overview = self.overview().await;
        let body = json!({
            "enabled": true, "revision": overview["connection"]["revision"],
            "package_revision": overview["adapters"][0]["package_revision"],
        });
        self.call("PUT", &format!("{PATH}/enabled"), body).await
    }

    async fn test(&self) -> (StatusCode, Value) {
        let body = self.revision().await;
        self.call("POST", &format!("{PATH}/test"), body).await
    }

    async fn disable(&self) -> (StatusCode, Value) {
        let mut body = self.revision().await;
        body["enabled"] = json!(false);
        self.call("PUT", &format!("{PATH}/enabled"), body).await
    }

    async fn revision(&self) -> Value {
        json!({"revision": self.overview().await["connection"]["revision"]})
    }

    async fn connect(&self, origin: &str) -> Value {
        assert_eq!(self.save(origin, "Example GmbH").await.0, StatusCode::OK);
        assert_eq!(self.save_credential(json!(SECRET)).await.0, StatusCode::OK);
        let (status, overview) = self.enable().await;
        assert_eq!(status, StatusCode::OK, "{overview}");
        assert_eq!(overview["connection"]["status"], "enabled");
        overview
    }

    fn credentials(&self) -> i64 {
        let db = self.store.db.lock().unwrap();
        db.query_row("SELECT count(*) FROM erp_credentials", [], |row| row.get(0))
            .unwrap()
    }
}

#[tokio::test]
async fn a_connection_is_set_up_approved_and_tested() {
    let erp = Erp::answering(200).await;
    let fixture = Fixture::new().await;
    let overview = fixture.overview().await;
    assert_eq!(overview["connection"], Value::Null);
    let declared = &overview["adapters"][0];
    assert_eq!(declared["authorization"], "token");
    assert_eq!(declared["endpoints"][0]["path"], "/api/health");
    assert_eq!(declared["endpoints"][0]["method"], "GET");

    let (_, saved) = fixture.save(&erp.origin, "Example GmbH").await;
    assert_eq!(saved["connection"]["status"], "disabled");
    assert_eq!(saved["connection"]["credential_saved"], false);
    let (status, _) = fixture.enable().await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "enabled without a credential"
    );
    let (_, saved) = fixture.save_credential(json!(SECRET)).await;
    assert_eq!(saved["connection"]["credential_saved"], true);
    assert_eq!(fixture.enable().await.0, StatusCode::OK);
    assert_eq!(erp.requests(), 0);

    let (status, tested) = fixture.test().await;
    assert_eq!(status, StatusCode::OK, "{tested}");
    let result = &tested["connection"]["last_test"];
    assert_eq!(result["outcome"], "connected", "{result}");
    assert_eq!(result["health"]["state"], "ready");
    assert_eq!(result["health"]["provider_version"], "Mock ERP 15");
    assert_eq!(result["operations"].as_array().unwrap().len(), 3);
    assert_eq!(
        *erp.seen.lock().unwrap(),
        [format!("GET /api/health token {SECRET}")]
    );
    assert_eq!(fixture.overview().await, tested);

    let (status, removed) = fixture.call("DELETE", PATH, fixture.revision().await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(removed["connection"], Value::Null);
    assert_eq!(fixture.credentials(), 0);
}

#[tokio::test]
async fn failed_tests_name_their_cause() {
    for (status, outcome, requests) in [
        (401, "credential_rejected", 1),
        (403, "not_allowed", 1),
        (404, "endpoint_missing", 1),
        (302, "unexpected_response", 1),
        (429, "rate_limited", 3),
        (500, "erp_error", 3),
        (503, "erp_error", 3),
    ] {
        let erp = Erp::answering(status).await;
        let fixture = Fixture::new().await;
        fixture.connect(&erp.origin).await;
        let (code, tested) = fixture.test().await;
        assert_eq!(code, StatusCode::OK, "{tested}");
        let result = &tested["connection"]["last_test"];
        assert_eq!(result["outcome"], outcome, "{status}");
        assert_eq!(result["http_status"], status);
        assert_eq!(result["health"], Value::Null);
        // What the adapter supports is known even if the ERP is not available.
        assert_eq!(result["operations"].as_array().unwrap().len(), 3);
        assert_eq!(erp.requests(), requests, "{status}");
    }
}

#[tokio::test]
async fn a_slow_erp_times_out() {
    let answer = || StatusCode::OK.into_response();
    let erp = Erp::start(Arc::new(answer), Duration::from_secs(60)).await;
    let fixture = Fixture::new().await;
    fixture.connect(&erp.origin).await;
    let (_, tested) = fixture.test().await;
    assert_eq!(tested["connection"]["last_test"]["outcome"], "timed_out");
    assert_eq!(erp.requests(), 3);
}

#[tokio::test]
async fn an_unreachable_erp_is_not_a_rejected_credential() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let service = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let fixture = Fixture::new().await;
    fixture.connect(&address(&service)).await;
    let (_, tested) = fixture.test().await;
    let result = &tested["connection"]["last_test"];
    // Windows tries a refused connection again for two seconds, longer than the limit in tests.
    let outcome = if cfg!(windows) {
        "timed_out"
    } else {
        "unreachable"
    };
    assert_eq!(result["outcome"], outcome);
    assert_eq!(result["http_status"], Value::Null);
}

#[tokio::test]
async fn a_test_without_a_successful_request_proves_nothing() {
    let unsupported = r#"{"status":"unsupported"}"#;
    for (health, asks, outcome) in [
        (HEALTH, "", "not_verified"),
        (unsupported, "", "not_verified"),
        (unsupported, "health", "connected"),
        (
            r#"{"status":"error","data":"unavailable"}"#,
            "",
            "adapter_error",
        ),
        (
            r#"{"status":"error","data":"unauthorized"}"#,
            "health",
            "credential_rejected",
        ),
    ] {
        let erp = Erp::answering(200).await;
        let fixture = Fixture::without_adapter().await;
        fixture.publish(&adapter("1.0.0", health, asks));
        fixture.install().await;
        fixture.connect(&erp.origin).await;
        let (_, tested) = fixture.test().await;
        let result = &tested["connection"]["last_test"];
        assert_eq!(result["outcome"], outcome, "{health} {asks}");
    }
}

#[tokio::test]
async fn an_adapter_cannot_reveal_the_credential() {
    for revealed in [SECRET, "marker-secret", "v1 marker-key"] {
        let erp = Erp::answering(200).await;
        let fixture = Fixture::without_adapter().await;
        let health = HEALTH.replace("Mock ERP 15", revealed);
        fixture.publish(&adapter("1.0.0", &health, "health"));
        fixture.install().await;
        fixture.connect(&erp.origin).await;
        let (_, tested) = fixture.test().await;
        let result = &tested["connection"]["last_test"];
        assert_eq!(result["outcome"], "adapter_error");
        assert_eq!(result["health"], Value::Null);
    }
}

#[tokio::test]
async fn a_failure_before_a_successful_retry_is_not_the_cause() {
    let failed = Mutex::new(false);
    let answer = move || {
        let first = !std::mem::replace(&mut *failed.lock().unwrap(), true);
        let status = if first { 503 } else { 200 };
        StatusCode::from_u16(status).unwrap().into_response()
    };
    let erp = Erp::start(Arc::new(answer), Duration::ZERO).await;
    let fixture = Fixture::without_adapter().await;
    let rejected = r#"{"status":"error","data":"unauthorized"}"#;
    fixture.publish(&adapter("1.0.0", rejected, "health"));
    fixture.install().await;
    fixture.connect(&erp.origin).await;
    let (_, tested) = fixture.test().await;
    assert_eq!(erp.requests(), 2);
    let result = &tested["connection"]["last_test"];
    assert_eq!(result["outcome"], "credential_rejected");
}

#[tokio::test]
async fn an_error_is_not_explained_by_the_other_check() {
    for (health, outcome) in [
        // The adapter failed on its own, although the ERP was down for the first check.
        (
            r#"{"status":"error","data":"unauthorized"}"#,
            "adapter_error",
        ),
        // Without an error, the outage is the only thing known about the ERP.
        (r#"{"status":"unsupported"}"#, "erp_error"),
    ] {
        let erp = Erp::answering(503).await;
        let fixture = Fixture::without_adapter().await;
        fixture.publish(&adapter("1.0.0", health, "capabilities"));
        fixture.install().await;
        fixture.connect(&erp.origin).await;
        let (_, tested) = fixture.test().await;
        assert_eq!(erp.requests(), 3);
        let result = &tested["connection"]["last_test"];
        assert_eq!(result["outcome"], outcome, "{health}");
    }
}

#[tokio::test]
async fn a_response_that_stalls_or_is_unreadable_names_its_cause() {
    let stalled = || {
        let start = futures_util::stream::iter([Ok::<_, std::io::Error>("{")]);
        Response::new(Body::from_stream(
            start.chain(futures_util::stream::pending()),
        ))
    };
    let unreadable = || Response::new(Body::from(vec![0xff]));
    let answers: [(Answer, &str); 2] = [
        (Arc::new(stalled), "timed_out"),
        (Arc::new(unreadable), "unexpected_response"),
    ];
    for (answer, outcome) in answers {
        let erp = Erp::start(answer, Duration::ZERO).await;
        let fixture = Fixture::new().await;
        fixture.connect(&erp.origin).await;
        let (_, tested) = fixture.test().await;
        assert_eq!(tested["connection"]["last_test"]["outcome"], outcome);
        // Only a transfer that broke is worth another attempt.
        assert_eq!(erp.requests(), if outcome == "timed_out" { 3 } else { 1 });
    }
}

#[tokio::test]
async fn an_outdated_page_cannot_act_on_another_connection() {
    let erp = Erp::answering(200).await;
    let fixture = Fixture::new().await;
    let first = fixture.connect("https://erp.example.test").await;
    let current = fixture.connect(&erp.origin).await;
    let revision = &first["connection"]["revision"];
    let (test, enabled) = (format!("{PATH}/test"), format!("{PATH}/enabled"));
    for (method, path, body) in [
        ("DELETE", PATH, json!({"revision": revision})),
        ("POST", &test, json!({"revision": revision})),
        (
            "PUT",
            &enabled,
            json!({"enabled": false, "revision": revision}),
        ),
    ] {
        let (status, _) = fixture.call(method, path, body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{method} {path}");
    }
    assert_eq!(fixture.overview().await, current);
    assert_eq!(erp.requests(), 0);
}

#[tokio::test]
async fn an_approval_survives_a_restart() {
    let fixture = Fixture::new().await;
    fixture.connect("https://erp.example.test").await;
    let Fixture {
        directory,
        store,
        router,
        org,
        ..
    } = fixture;
    drop((store, router));
    let store = Store::open(&directory.path().join("data")).unwrap();
    let overview = service::overview(&store, &org).ok().unwrap();
    assert_eq!(json!(overview)["connection"]["status"], "enabled");
}

#[tokio::test]
async fn a_disabled_connection_never_reads_its_credential_or_calls_the_erp() {
    let erp = Erp::answering(200).await;
    let fixture = Fixture::new().await;
    fixture.connect(&erp.origin).await;
    let (_, disabled) = fixture.disable().await;
    assert_eq!(disabled["connection"]["status"], "disabled");
    assert_eq!(disabled["connection"]["credential_saved"], true);
    // Reading the credential would now fail with a storage error.
    let drop_table = "DROP TABLE erp_credentials";
    fixture
        .store
        .db
        .lock()
        .unwrap()
        .execute_batch(drop_table)
        .unwrap();
    let seen = json!({"revision": disabled["connection"]["revision"]});
    let (status, _) = fixture.call("POST", &format!("{PATH}/test"), seen).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(erp.requests(), 0);
}

#[tokio::test]
async fn disabling_stops_the_retries_of_a_running_test() {
    let fixture = Fixture::new().await;
    let (store, org) = (fixture.store.clone(), fixture.org.clone());
    let answer = move || {
        let overview = json!(service::overview(&store, &org).ok().unwrap());
        let revision = &overview["connection"]["revision"];
        let input = json!({"enabled": false, "revision": revision});
        let input = serde_json::from_value(input).unwrap();
        assert!(service::set_enabled(&store, &org, input).is_ok());
        StatusCode::SERVICE_UNAVAILABLE.into_response()
    };
    let erp = Erp::start(Arc::new(answer), Duration::ZERO).await;
    fixture.connect(&erp.origin).await;
    assert_eq!(fixture.test().await.0, StatusCode::CONFLICT);
    assert_eq!(erp.requests(), 1);
    let connection = &fixture.overview().await["connection"];
    assert_eq!(connection["status"], "disabled");
    assert_eq!(connection["last_test"], Value::Null);
}

#[tokio::test]
async fn a_package_update_needs_a_new_approval() {
    let erp = Erp::answering(200).await;
    let fixture = Fixture::new().await;
    let before = fixture.connect(&erp.origin).await;
    fixture.test().await;
    let store = &fixture.store;
    store.update(|state| state.copy_plugins(&fixture.org, "other-org"));
    let other = || store.read(|state| state.plugins.get("other-org", "mock-erp").cloned());
    let other_before = json!(other());
    fixture.publish(&adapter("1.1.0", HEALTH, "health"));
    fixture
        .call("POST", "/api/plugins/mock-erp/check", Value::Null)
        .await;
    let pending = "/api/plugins/pending";
    let (_, waiting) = fixture.call("GET", pending, Value::Null).await;
    assert_eq!(waiting["updates"][0]["id"], "mock-erp", "{waiting}");
    assert_eq!(waiting["updates"][0]["version"], "1.1.0");
    assert_eq!(waiting["updates"][0]["installed"], "1.0.0");
    assert_eq!(waiting["updates"][0]["edited"], false);
    assert_eq!(
        waiting["updates"][0]["plugin_kind"],
        "financial-integration"
    );
    assert_eq!(waiting["updates"][0]["kind"], "erp", "It is used");
    assert_eq!(waiting["updates"][0]["organization"]["id"], fixture.org);
    assert_eq!(waiting["steps"], json!([]));
    let (_, preview) = fixture
        .call(
            "GET",
            "/api/plugins/mock-erp/preview?operation=update",
            Value::Null,
        )
        .await;
    let update = json!({"version": "1.1.0", "token": preview["token"]});
    let (status, reply) = fixture
        .call("POST", "/api/plugins/mock-erp/update", update)
        .await;
    assert_eq!(status, StatusCode::OK, "{preview} {reply}");

    let after = fixture.overview().await;
    assert_eq!(after["connection"]["status"], "approval_required");
    assert_eq!(json!(other()), other_before, "It has its own copy");
    // The other organization does not use the ERP. Any organization shows the step.
    let (_, waiting) = fixture
        .call_as("other-org", "GET", pending, Value::Null)
        .await;
    assert_eq!(waiting["updates"], json!([]));
    assert_eq!(waiting["steps"].as_array().unwrap().len(), 1, "{waiting}");
    assert_eq!(waiting["steps"][0]["kind"], "erp");
    assert_eq!(waiting["steps"][0]["package"], "mock-erp");
    assert_eq!(waiting["steps"][0]["version"], "1.1.0");
    assert_eq!(waiting["steps"][0]["organization"]["id"], fixture.org);
    assert_eq!(after["connection"]["id"], before["connection"]["id"]);
    assert_eq!(after["connection"]["last_test"], Value::Null);
    assert_eq!(fixture.test().await.0, StatusCode::BAD_REQUEST);
    assert_eq!(erp.requests(), 1);
    // An approval of the endpoints shown before the update does not count.
    let stale = json!({
        "enabled": true, "revision": after["connection"]["revision"],
        "package_revision": before["adapters"][0]["package_revision"],
    });
    let (status, _) = fixture.call("PUT", &format!("{PATH}/enabled"), stale).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(fixture.enable().await.0, StatusCode::OK);
    let (_, waiting) = fixture.call("GET", pending, Value::Null).await;
    assert_eq!(waiting["steps"], json!([]));
    assert_eq!(fixture.test().await.0, StatusCode::OK);
}

#[tokio::test]
async fn who_may_approve_plugins_cannot_change_the_connection() {
    let erp = Erp::answering(200).await;
    let fixture = Fixture::new().await;
    fixture.connect(&erp.origin).await;
    let org: &str = &fixture.org;
    let server = super::super::access_tests::Server::over(fixture.store.clone());
    for (name, right) in [
        ("Changes", "plugins:change"),
        ("Approves", "plugins:approve"),
    ] {
        server.add_with_rights(name, "editor", &[org], &[right]);
    }
    let changes = server.sign_in("Changes").await;
    let approves = server.sign_in("Approves").await;
    let send = async |cookie: &str, method: &str, path: &str, body: Value| {
        let answer = server.send(cookie, method, path, Some(org), body).await;
        (answer.status, answer.body)
    };
    let enabled = format!("{PATH}/enabled");
    let (ok, no) = (StatusCode::OK, StatusCode::FORBIDDEN);

    fixture.publish(&adapter("1.1.0", HEALTH, "health"));
    let plugin = "/api/plugins/mock-erp";
    let check = format!("{plugin}/check");
    assert_eq!(send(&changes, "POST", &check, Value::Null).await.0, ok);
    let preview = format!("{plugin}/preview?operation=update");
    let (_, preview) = send(&changes, "GET", &preview, Value::Null).await;
    let update = json!({"version": "1.1.0", "token": preview["token"]});
    let (status, updated) = send(&changes, "POST", &format!("{plugin}/update"), update).await;
    assert_eq!(status, ok, "{updated}");
    assert_eq!(updated["version"], "1.1.0");
    assert!(updated.get("file_path").is_none());

    let (_, overview) = send(&changes, "GET", PATH, Value::Null).await;
    let connection = &overview["connection"];
    assert_eq!(connection["status"], "approval_required");
    let approval = |more: Value| {
        let mut body = json!({"enabled": true, "revision": connection["revision"], "package_revision": overview["adapters"][0]["package_revision"]});
        let more = more.as_object().unwrap().clone();
        body.as_object_mut().unwrap().extend(more);
        body
    };
    let good = approval(json!({}));
    assert_eq!(send(&changes, "PUT", &enabled, good.clone()).await.0, no);
    for more in [
        json!({"enabled": false}),
        json!({"copies": true}),
        json!({"turns_off": "another"}),
    ] {
        let (status, _) = send(&approves, "PUT", &enabled, approval(more.clone())).await;
        assert_eq!(status, no, "{more}");
    }
    for cookie in [&changes, &approves] {
        assert_eq!(send(cookie, "DELETE", plugin, Value::Null).await.0, no);
    }
    let (status, approved) = send(&approves, "PUT", &enabled, good).await;
    assert_eq!(status, ok, "{approved}");
    assert_eq!(approved["connection"]["status"], "enabled");

    // A connection that is off stays off.
    let server_side = service::EnabledInput {
        enabled: false,
        revision: approved["connection"]["revision"].as_str().unwrap().into(),
        package_revision: None,
        turns_off: None,
        copies: false,
    };
    assert!(service::set_enabled(&fixture.store, org, server_side).is_ok());
    let (_, overview) = send(&approves, "GET", PATH, Value::Null).await;
    let on = json!({"enabled": true, "revision": overview["connection"]["revision"], "package_revision": overview["adapters"][0]["package_revision"]});
    assert_eq!(send(&approves, "PUT", &enabled, on).await.0, no);
}

#[tokio::test]
async fn uninstalling_the_adapter_leaves_no_usable_connection() {
    let erp = Erp::answering(200).await;
    let fixture = Fixture::new().await;
    let before = fixture.connect(&erp.origin).await;
    let (status, _) = fixture
        .call("DELETE", "/api/plugins/mock-erp", Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fixture.credentials(), 0);
    assert_eq!(fixture.test().await.0, StatusCode::BAD_REQUEST);
    let missing = fixture.overview().await;
    assert_eq!(missing["connection"]["status"], "adapter_missing");
    assert_eq!(missing["connection"]["id"], before["connection"]["id"]);

    // The identical package does not restore the approval either.
    fixture.install().await;
    let restored = fixture.overview().await;
    assert_eq!(restored["connection"]["status"], "disabled");
    assert_eq!(restored["connection"]["credential_saved"], false);
    assert_ne!(
        restored["adapters"][0]["package_revision"],
        before["adapters"][0]["package_revision"]
    );
    assert_eq!(erp.requests(), 0);
}

#[tokio::test]
async fn another_erp_gets_a_new_connection_without_the_credential() {
    let fixture = Fixture::new().await;
    let before = fixture.connect("https://erp.example.test").await;
    let id = &before["connection"]["id"];
    // Saving the same settings changes nothing.
    let (_, same) = fixture
        .save(" https://erp.example.test/ ", "Example GmbH")
        .await;
    assert_eq!(same, before);
    let (_, company) = fixture.save("https://erp.example.test", "Other GmbH").await;
    assert_eq!(&company["connection"]["id"], id);
    assert_eq!(company["connection"]["status"], "disabled");
    assert_eq!(company["connection"]["credential_saved"], true);
    let (_, moved) = fixture.save("https://new.example.test", "Other GmbH").await;
    assert_ne!(&moved["connection"]["id"], id);
    assert_eq!(moved["connection"]["credential_saved"], false);
    assert_eq!(fixture.credentials(), 0);
}

#[tokio::test]
async fn each_erp_plugin_keeps_its_connection_and_only_one_is_on() {
    let (first, second) = (Erp::answering(200).await, Erp::answering(200).await);
    let fixture = Fixture::new().await;
    let before = fixture.connect(&first.origin).await["connection"].clone();
    let both = fixture.add_other_erp(&second.origin).await;
    assert_eq!(
        both["connection"], before,
        "setting up another ERP changes nothing"
    );
    let other = connection_of(&both, "other-erp").1;
    assert_eq!(
        (&other["status"], &other["credential_saved"]),
        (&json!("disabled"), &json!(true))
    );
    assert_eq!(fixture.credentials(), 2);

    // An outdated page does not know what it would turn off.
    for off in [Value::Null, other["id"].clone()] {
        let (status, _) = fixture.turn_on("other-erp", off).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
    assert_eq!(fixture.overview().await, both);
    let (status, switched) = fixture.turn_on("other-erp", before["id"].clone()).await;
    assert_eq!(status, StatusCode::OK, "{switched}");
    let (current, on) = connection_of(&switched, "other-erp");
    assert_eq!(
        (current, &on["id"], &on["status"]),
        (true, &other["id"], &json!("enabled"))
    );
    let (current, off) = connection_of(&switched, "mock-erp");
    assert!(!current);
    for key in ["id", "origin", "company", "credential_saved"] {
        assert_eq!(off[key], before[key], "{key}");
    }
    assert_eq!(off["status"], "disabled");
    assert_ne!(off["revision"], before["revision"]);
    assert_eq!(fixture.test().await.0, StatusCode::OK);
    assert_eq!(first.requests(), 0);
    assert!(second.requests() > 0);

    // Its settings can change meanwhile, and its saved key still works for a trial.
    let mut adapters = switched["adapters"].as_array().unwrap().iter();
    let adapter = adapters
        .find(|adapter| adapter["id"] == "mock-erp")
        .unwrap();
    let body = json!({
        "package": "mock-erp", "package_revision": adapter["package_revision"],
        "origin": first.origin, "company": "Example GmbH", "credential": null,
    });
    let (status, tried) = fixture.call("POST", &format!("{PATH}/try"), body).await;
    assert_eq!(
        (status, &tried["outcome"]),
        (StatusCode::OK, &json!("connected"))
    );
    assert!(first.seen.lock().unwrap()[0].ends_with(SECRET));
    let body = json!({"revision": off["revision"], "package": "mock-erp", "origin": first.origin, "company": "Next"});
    let (status, changed) = fixture.call("PUT", PATH, body).await;
    assert_eq!(status, StatusCode::OK, "{changed}");
    assert_eq!(
        changed["connection"],
        fixture.overview().await["connection"]
    );
    let off = connection_of(&changed, "mock-erp").1;
    assert_eq!(
        (&off["id"], &off["company"]),
        (&before["id"], &json!("Next"))
    );

    // Uninstalling and removing one of them leaves the other alone.
    let (status, _) = fixture
        .call("DELETE", "/api/plugins/mock-erp", Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fixture.credentials(), 1);
    let now = fixture.overview().await;
    assert_eq!(now["connection"]["status"], "enabled");
    assert_eq!(
        connection_of(&now, "mock-erp").1["status"],
        "adapter_missing"
    );
    let body = json!({"revision": connection_of(&now, "mock-erp").1["revision"]});
    let (status, left) = fixture.call("DELETE", PATH, body).await;
    assert_eq!((status, &left["parked"]), (StatusCode::OK, &json!([])));
    assert_eq!(left["connection"], now["connection"]);
}

#[tokio::test]
async fn a_plugin_that_is_no_longer_valid_does_not_hold_up_a_switch() {
    let fixture = Fixture::new().await;
    fixture.connect("https://erp.example.test").await;
    fixture.add_other_erp("https://other.example.test").await;
    fixture.store.update(|state| {
        let mut plugins = state.plugins.iter_mut();
        let plugin = plugins.find(|plugin| plugin.definition["id"] == "mock-erp");
        plugin.unwrap().definition["contractVersion"] = json!(99);
    });
    let overview = fixture.overview().await;
    assert_eq!(overview["connection"]["status"], "adapter_missing");
    let (status, reply) = fixture.turn_on("other-erp", Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
}

#[tokio::test]
async fn stale_and_invalid_settings_are_rejected() {
    let fixture = Fixture::new().await;
    for origin in [
        "",
        "erp.example.test",
        "http://erp.example.test",
        "https://user:pass@erp.example.test",
        "https://erp.example.test/odoo",
        "https://erp.example.test/?db=a",
    ] {
        let (status, _) = fixture.save(origin, "Example GmbH").await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{origin}");
    }
    let origin = "https://erp.example.test";
    assert_eq!(fixture.save(origin, " ").await.0, StatusCode::BAD_REQUEST);
    let stale = fixture.connect(origin).await["connection"]["revision"].clone();
    let (status, _) = fixture.save_credential(json!("marker-line\nbreak")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, removed) = fixture.save_credential(Value::Null).await;
    assert_eq!(removed["connection"]["status"], "disabled");
    for (path, body) in [
        (
            "",
            json!({"revision": stale, "package": "mock-erp", "origin": origin, "company": "x"}),
        ),
        (
            "",
            json!({"revision": null, "package": "mock-erp", "origin": origin, "company": "x"}),
        ),
        (
            "/credential",
            json!({"revision": stale, "credential": SECRET}),
        ),
        ("/enabled", json!({"enabled": true, "revision": stale})),
    ] {
        let (status, _) = fixture.call("PUT", &format!("{PATH}{path}"), body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{path}");
    }
}

#[tokio::test]
async fn connections_belong_to_one_organization() {
    let erp = Erp::answering(200).await;
    let fixture = Fixture::new().await;
    let own = fixture.connect(&erp.origin).await;
    let other = "other-org";
    let (_, overview) = fixture.call_as(other, "GET", PATH, Value::Null).await;
    assert_eq!(overview["connection"], Value::Null);
    let revision = &own["connection"]["revision"];
    let test = format!("{PATH}/test");
    let credential = format!("{PATH}/credential");
    let seen = json!({"revision": revision});
    let (status, _) = fixture.call_as(other, "POST", &test, seen.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let body = json!({"revision": revision, "credential": null});
    let (status, _) = fixture.call_as(other, "PUT", &credential, body).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = fixture.call_as(other, "DELETE", PATH, seen).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = fixture.call_as("unknown", "GET", PATH, Value::Null).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(fixture.overview().await, own);
    assert_eq!(erp.requests(), 0);

    let path = format!("/api/orgs/{}", fixture.org);
    let (status, _) = fixture.call_as(other, "DELETE", &path, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fixture.credentials(), 0);
    let db = fixture.store.db.lock().unwrap();
    let count = "SELECT count(*) FROM erp_connections";
    let left: i64 = db.query_row(count, [], |row| row.get(0)).unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn api_tokens_cannot_use_the_connection() {
    let fixture = Fixture::new().await;
    let scopes = ["read", "collect", "upload"].map(String::from).to_vec();
    let created = fixture
        .store
        .create_api_credential("robot", &fixture.org, scopes);
    let token = format!("Bearer {}", created.unwrap().1.expose());
    for (method, path) in [
        ("GET", PATH),
        ("PUT", PATH),
        ("DELETE", PATH),
        ("PUT", "/api/erp-connection/credential"),
        ("PUT", "/api/erp-connection/enabled"),
        ("POST", "/api/erp-connection/test"),
        ("GET", "/api/erp-mappings"),
        ("PUT", "/api/erp-mappings"),
        ("PUT", "/api/erp-mappings/exclusion"),
        ("POST", "/api/erp-mappings/search"),
        ("POST", "/api/erp-mappings/check"),
        ("POST", "/api/erp-preview"),
        ("PUT", "/api/erp-connection/unattended"),
        ("PUT", "/api/erp-connection/requests"),
        ("PUT", "/api/erp-connection/overview"),
        ("GET", "/api/erp-links"),
        ("POST", "/api/erp-links"),
        ("POST", "/api/erp-links/x"),
        ("GET", "/api/erp-sync"),
        ("POST", "/api/erp-sync/check"),
        ("POST", "/api/erp-backfill"),
        ("DELETE", "/api/erp-backfill"),
        ("POST", "/api/erp-backfill/send"),
    ] {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, &token)
            .body(Body::empty())
            .unwrap();
        let response = fixture.router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{method} {path}");
    }
}

#[tokio::test]
async fn backups_without_invoices_contain_neither_the_connection_nor_its_credential() {
    let fixture = Fixture::new().await;
    fixture.connect("https://erp-backup.example.test").await;
    let contents = crate::archive::Contents {
        documents: true,
        settings: true,
        credentials: true,
    };
    let folder = fixture.directory.path();
    let backup = crate::archive::backup_file(&fixture.store, folder, contents).unwrap();
    let mut zip = zip::ZipArchive::new(backup.reopen().unwrap()).unwrap();
    for index in 0..zip.len() {
        let mut text = Vec::new();
        std::io::Read::read_to_end(&mut zip.by_index(index).unwrap(), &mut text).unwrap();
        let text = String::from_utf8_lossy(&text);
        assert!(!text.contains("marker-") && !text.contains("erp-backup"));
    }
}

#[tokio::test]
async fn an_installation_without_the_tables_gains_them_and_keeps_its_settings() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::open(folder.path()).unwrap();
    let org = store.org("").id;
    let old = "DROP TABLE erp_connections; DROP TABLE erp_credentials; DROP TABLE erp_mappings;";
    store.db.lock().unwrap().execute_batch(old).unwrap();
    let before = store.read(|state| json!(state));
    drop(store);
    let store = Store::open(folder.path()).unwrap();
    assert_eq!(store.read(|state| json!(state)), before);
    assert!(service::overview(&store, &org).is_ok());
}

#[tokio::test]
async fn a_connection_is_tried_before_it_is_saved() {
    let erp = Erp::answering(200).await;
    let fixture = Fixture::new().await;
    let adapters = fixture.overview().await["adapters"].clone();
    let input = |origin: &str, credential: Value, revision: &Value| {
        json!({"package": "mock-erp", "package_revision": revision, "origin": origin,
            "company": "Example GmbH", "credential": credential})
    };
    let path = format!("{PATH}/try");
    let revision = &adapters[0]["package_revision"];
    let body = input(&erp.origin, json!(SECRET), revision);
    let (status, tried) = fixture.call("POST", &path, body).await;
    assert_eq!(status, StatusCode::OK, "{tried}");
    assert_eq!(tried["outcome"], "connected");
    assert_eq!(tried["health"]["provider_version"], "Mock ERP 15");
    assert_eq!(
        *erp.seen.lock().unwrap(),
        [format!("GET /api/health token {SECRET}")]
    );
    assert_eq!(fixture.overview().await["connection"], Value::Null);
    assert_eq!(fixture.credentials(), 0);

    // The person has to see the requests of this package, and enter a key.
    let outdated = input(&erp.origin, json!(SECRET), &json!("other"));
    let (status, _) = fixture.call("POST", &path, outdated).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let without = input(&erp.origin, Value::Null, revision);
    let (status, _) = fixture.call("POST", &path, without.clone()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // The saved key only goes to the address it was saved for.
    fixture.connect(&erp.origin).await;
    let (_, tried) = fixture.call("POST", &path, without).await;
    assert_eq!(tried["outcome"], "connected");
    let other = Erp::answering(200).await;
    let elsewhere = input(&other.origin, Value::Null, revision);
    let (status, _) = fixture.call("POST", &path, elsewhere).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(other.requests(), 0);

    let refused = Erp::answering(401).await;
    let body = input(&refused.origin, json!(SECRET), revision);
    let (_, tried) = fixture.call("POST", &path, body).await;
    assert_eq!(tried["outcome"], "credential_rejected");
}

#[tokio::test]
async fn a_tried_connection_cannot_reveal_the_credential() {
    let erp = Erp::answering(200).await;
    let fixture = Fixture::without_adapter().await;
    let health = HEALTH.replace("Mock ERP 15", SECRET);
    fixture.publish(&adapter("1.0.0", &health, "health"));
    fixture.install().await;
    let revision = fixture.overview().await["adapters"][0]["package_revision"].clone();
    let body = json!({"package": "mock-erp", "package_revision": revision, "origin": erp.origin,
        "company": "Example GmbH", "credential": SECRET});
    let (_, tried) = fixture.call("POST", &format!("{PATH}/try"), body).await;
    assert_eq!(tried["outcome"], "adapter_error");
    assert_eq!(tried["health"], Value::Null);
}

#[tokio::test]
async fn a_refused_company_is_not_a_rejected_credential() {
    for (body, outcome) in [
        (r#"{"error":"Text","code":"company"}"#, "company_refused"),
        (r#"{"error":"Text","code":"other"}"#, "not_allowed"),
        (r#"{"error":"company"}"#, "not_allowed"),
        ("<html>company</html>", "not_allowed"),
    ] {
        let answer = move || (StatusCode::FORBIDDEN, body).into_response();
        let erp = Erp::start(Arc::new(answer), Duration::ZERO).await;
        let fixture = Fixture::new().await;
        fixture.connect(&erp.origin).await;
        let (_, tested) = fixture.test().await;
        assert_eq!(tested["connection"]["last_test"]["outcome"], outcome);
    }
}

/// An adapter that lists these companies after a request with the given endpoint, if any.
fn company_adapter(found: &str, asks: &str) -> (Value, Vec<u8>) {
    let reply =
        format!(r#"{{"status":"ok","data":{{"operation":"list_companies","data":{found}}}}}"#);
    let (mut definition, module) = adapter("1.0.0", &reply, asks);
    definition["endpoints"][0]["operation"] = json!("list_companies");
    (definition, module)
}

#[tokio::test]
async fn the_companies_of_an_account_are_listed_before_anything_is_saved() {
    let erp = Erp::answering(200).await;
    let fixture = Fixture::without_adapter().await;
    let path = format!("{PATH}/companies");
    let two = r#"[{"id":"1","label":"First"},{"id":"3","label":"Third"}]"#;
    fixture.publish(&company_adapter(two, "health"));
    fixture.install().await;
    let revision = fixture.overview().await["adapters"][0]["package_revision"].clone();
    let body = |credential: Value| {
        json!({"package": "mock-erp", "package_revision": revision, "origin": erp.origin,
            "credential": credential})
    };
    let (status, _) = fixture.call("POST", &path, body(Value::Null)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(erp.requests(), 0);
    let (status, found) = fixture.call("POST", &path, body(json!(SECRET))).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(found, serde_json::from_str::<Value>(two).unwrap());
    assert_eq!(fixture.overview().await["connection"], Value::Null);
    assert_eq!(fixture.credentials(), 0);

    let mut outdated = body(json!(SECRET));
    outdated["package_revision"] = json!("other");
    let (status, _) = fixture.call("POST", &path, outdated).await;
    assert_eq!(status, StatusCode::CONFLICT);

    let refusing = Erp::answering(401).await;
    let mut refused = body(json!(SECRET));
    refused["origin"] = json!(refusing.origin);
    let (_, failure) = fixture.call("POST", &path, refused).await;
    assert_eq!(failure["outcome"], "credential_rejected");
}

#[tokio::test]
async fn an_unusable_list_of_companies_is_refused() {
    for (found, asks, outcome) in [
        // No request proves that the ERP said this.
        (r#"[{"id":"1","label":"First"}]"#, "", "unexpected_response"),
        (
            r#"[{"id":"1","label":"marker-secret"}]"#,
            "health",
            "adapter_error",
        ),
        (
            r#"[{"id":"1","label":"First"},{"id":"1","label":"Again"}]"#,
            "health",
            "adapter_error",
        ),
        (r#"[{"id":"","label":"First"}]"#, "health", "adapter_error"),
    ] {
        let erp = Erp::answering(200).await;
        let fixture = Fixture::without_adapter().await;
        fixture.publish(&company_adapter(found, asks));
        fixture.install().await;
        let revision = fixture.overview().await["adapters"][0]["package_revision"].clone();
        let body = json!({"package": "mock-erp", "package_revision": revision,
            "origin": erp.origin, "credential": SECRET});
        let (_, failure) = fixture
            .call("POST", &format!("{PATH}/companies"), body)
            .await;
        assert_eq!(failure["outcome"], outcome, "{found}");
    }
}
