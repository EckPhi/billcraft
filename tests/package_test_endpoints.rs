//! Drive a real server that has `BILLCRAFT_TEST_ENDPOINTS` set. Only builds with the
//! `package-test` feature may follow it.
mod common;
use common::{command, Server, PASSWORD};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const VARIABLE: &str = "BILLCRAFT_TEST_ENDPOINTS";
const PDF: &[u8] = b"%PDF-1.7\npackage test";

/// Records requests as "METHOD path credential" and sends the same reply to each.
struct Service {
    origin: String,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Service {
    async fn start(reply: &'static str) -> Self {
        Self::start_slow(reply, std::time::Duration::ZERO).await
    }

    async fn start_slow(reply: &'static str, delay: std::time::Duration) -> Self {
        let seen = Arc::new(Mutex::new(vec![]));
        let log = seen.clone();
        let app = axum::Router::new().fallback(move |request: axum::extract::Request| {
            let (parts, body) = request.into_parts();
            let log = log.clone();
            async move {
                axum::body::to_bytes(body, 1 << 20).await.unwrap();
                let headers = &parts.headers;
                let credential = headers.get("authorization").or(headers.get("x-api-key"));
                log.lock().unwrap().push(format!(
                    "{} {} {}",
                    parts.method,
                    parts.uri,
                    credential.map_or("", |value| value.to_str().unwrap())
                ));
                tokio::time::sleep(delay).await;
                reply
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { origin, seen }
    }

    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

struct Session {
    server: Server,
    http: reqwest::Client,
    cookie: String,
}

impl Session {
    async fn start(endpoints: Value) -> Self {
        let mut cmd = command();
        cmd.env(VARIABLE, endpoints.to_string());
        let server = Server::start_with_command("serve", "127.0.0.1", 0, cmd);
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let login = http
            .post(format!("{}/api/login", server.url))
            .json(&json!({"password": PASSWORD}))
            .send()
            .await
            .unwrap();
        let cookie = login.headers()["set-cookie"].to_str().unwrap();
        let cookie = cookie.split(';').next().unwrap().to_owned();
        Self {
            server,
            http,
            cookie,
        }
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> (u16, Value) {
        let response = request.header("cookie", &self.cookie).send().await.unwrap();
        (
            response.status().as_u16(),
            response.json().await.unwrap_or(Value::Null),
        )
    }

    async fn call(&self, method: &str, path: &str, body: Value) -> Value {
        let url = format!("{}{path}", self.server.url);
        let request = self.http.request(method.parse().unwrap(), url).json(&body);
        let (status, reply) = self.send(request).await;
        assert_eq!(status, 200, "{method} {path}: {reply}");
        reply
    }

    async fn install(&self, folder: &Path, file: &str) -> String {
        let source = json!({"name": "Built packages", "source_type": "local", "location": folder});
        let source = self.call("POST", "/api/plugin-sources", source).await;
        let request = json!({"source": source["id"], "file": file});
        let plugin = self.call("POST", "/api/plugins/install", request).await;
        plugin["id"].as_str().unwrap().to_owned()
    }

    async fn add_document(&self) -> String {
        let file = reqwest::multipart::Part::bytes(PDF).file_name("INV-1.pdf");
        let form = reqwest::multipart::Form::new().part("file", file);
        let url = format!("{}/api/documents/upload", self.server.url);
        let (_, added) = self.send(self.http.post(url).multipart(form)).await;
        assert_eq!(added["added"], 1, "{added}");
        // An export has to wait until the PDF text is checked for signs of a credit note.
        for _ in 0..200 {
            let document = self.documents().await[0].clone();
            if document["type_check"]["state"] != "waiting" {
                return document["id"].as_str().unwrap().to_owned();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("The text of the document was not read");
    }

    async fn documents(&self) -> Value {
        self.call("GET", "/api/documents", Value::Null).await
    }

    /// Export the only document and return its record.
    async fn deliver(&self, kind: &str, fields: Value) -> Value {
        let destination = json!({"type": kind, "fields": fields});
        let destination = self.call("POST", "/api/destinations", destination).await;
        let id = destination["id"].as_str().unwrap();
        let export = json!({"ids": [self.add_document().await], "destination_id": id});
        let report = self
            .call("POST", "/api/documents/export", export.clone())
            .await;
        if let Some(confirmation) = report["confirmation"].as_str() {
            let mut export = export;
            export["confirmation"] = json!(confirmation);
            self.call("POST", "/api/documents/export", export).await;
        }
        for _ in 0..100 {
            let record = self.documents().await[0]["exports"][id].clone();
            if matches!(record["status"].as_str(), Some("completed" | "failed")) {
                return record;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("No export result: {report}");
    }
}

fn exporters() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugins/exporters")
}

#[cfg(not(feature = "package-test"))]
#[tokio::test]
async fn a_normal_build_ignores_test_endpoints() {
    let configured = Service::start("\"task-1\"").await;
    let other = Service::start("\"redirected\"").await;
    let session = Session::start(json!({&configured.origin: other.origin})).await;
    session
        .install(&exporters(), "billcraft-paperless.zip")
        .await;
    let fields = json!({"url": configured.origin, "apiToken": "made-up"});
    let record = session.deliver("billcraft-paperless", fields).await;
    assert_eq!(record["reference"], "task-1", "{record}");
    assert_eq!(configured.seen().len(), 1);
    assert!(other.seen().is_empty());
}

#[cfg(feature = "package-test")]
mod redirected {
    use super::*;

    #[tokio::test]
    async fn an_unmodified_exporter_reaches_the_test_service() {
        let lexware = Service::start(r#"{"id":"voucher-42"}"#).await;
        let session = Session::start(json!({"https://api.lexware.io": lexware.origin})).await;
        session.install(&exporters(), "billcraft-lexware.zip").await;
        let record = session
            .deliver("billcraft-lexware", json!({"apiKey": "made-up"}))
            .await;
        assert_eq!(record["reference"], "voucher-42", "{record}");
        assert_eq!(
            lexware.seen(),
            [
                "POST /v1/vouchers Bearer made-up",
                "POST /v1/vouchers/voucher-42/files Bearer made-up",
            ]
        );
    }

    #[tokio::test]
    async fn an_exporter_request_to_another_address_is_refused() {
        let session = Session::start(json!({})).await;
        session.install(&exporters(), "billcraft-lexware.zip").await;
        let record = session
            .deliver("billcraft-lexware", json!({"apiKey": "made-up"}))
            .await;
        assert_eq!(record["status"], "failed");
        assert!(
            record["error"].as_str().unwrap().contains(VARIABLE),
            "{record}"
        );
    }

    #[tokio::test]
    async fn an_email_to_another_server_is_refused() {
        let session = Session::start(json!({})).await;
        let smtp = json!({"host": "smtp.example.test", "from": "sender@example.test"});
        let mut settings = session.call("GET", "/api/settings", Value::Null).await;
        settings["smtp"] = smtp;
        session.call("PUT", "/api/settings", settings).await;
        let fields = json!({"recipientEmail": "books@example.test"});
        let record = session.deliver("billcraft-email", fields).await;
        assert_eq!(record["status"], "failed");
        assert!(
            record["error"].as_str().unwrap().contains(VARIABLE),
            "{record}"
        );
    }

    /// A provider that returns the service's reply as its evidence.
    fn supplier_package(folder: &Path, requires_credential: bool) {
        let capabilities = json!({
            "jurisdiction": "AT",
            "identifiers": [{"namespace": "register", "requires_holder": false}],
            "name_and_locality": false,
            "policy": {"timeout_ms": 2000, "requests_per_minute": 6, "retention": "transient",
                "charge": null, "requires_credential": requires_credential},
        });
        write_supplier_package(folder, 1, capabilities);
    }

    fn write_supplier_package(folder: &Path, contract_version: u64, capabilities: Value) {
        let text = capabilities.to_string();
        let module = wat::parse_str(format!(
            r#"(module
              (import "billcraft_supplier_v1" "https_request"
                (func $request (param i32 i32 i32 i32 i32 i32) (result i32)))
              (memory (export "memory") 3)
              (data (i32.const 0) "lookup")
              (data (i32.const 16) "{}")
              (func (export "alloc") (param i32) (result i32) i32.const 4096)
              (func (export "invoke") (param i32 i32 i32) (result i64)
                local.get 0
                i32.eqz
                if (result i64)
                  i64.const {}
                else
                  i32.const 0 i32.const 6 local.get 1 local.get 2 i32.const 65536 i32.const 65536
                  call $request
                  i64.extend_i32_u
                  i64.const {}
                  i64.or
                end))"#,
            text.replace('"', "\\\""),
            (16_u64 << 32) | text.len() as u64,
            65536_u64 << 32,
        ))
        .unwrap();
        let digest = digest(&module);
        let manifest = json!({
            "id": "test-register", "name": "Test register", "version": "1.0.0",
            "kind": "supplier-data-provider", "schemaVersion": 2,
            "contractVersion": contract_version, "minBillCraftVersion": "2.9.0",
            "wasmAbiVersion": 1, "capabilities": capabilities,
            "hostCapability": {"kind": "https_endpoints", "endpoints": [{
                "name": "lookup", "url": "https://registry.example/search", "method": "POST",
                "content_type": "application/json"}]},
            "wasm": {"sha256": digest},
        });
        write_package(&folder.join("test-register.zip"), &manifest, module);
    }

    fn digest(module: &[u8]) -> String {
        use sha2::Digest;
        let digest = sha2::Sha256::digest(module);
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn write_package(path: &Path, manifest: &Value, module: Vec<u8>) {
        use std::io::Write;
        let mut archive = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (name, bytes) in [
            ("manifest.json", manifest.to_string().into_bytes()),
            ("plugin.wasm", module),
        ] {
            archive.start_file(name, options).unwrap();
            archive.write_all(&bytes).unwrap();
        }
        archive.finish().unwrap();
    }

    /// An ERP adapter whose health check passes on the reply of its only request.
    fn financial_package(folder: &Path) {
        let module = wat::parse_str(
            r#"(module
              (import "billcraft_financial_v1" "call"
                (func $call (param i32 i32 i32 i32) (result i32)))
              (memory (export "memory") 1)
              (data (i32.const 16000) "{\22endpoint\22:\22health\22}")
              (data (i32.const 17000) "{\22status\22:\22unsupported\22}")
              (data (i32.const 18000) "{\22status\22:\22ok\22,\22data\22:{\22operation\22:\22capabilities\22,\22data\22:[]}}")
              (func (export "alloc") (param i32) (result i32) i32.const 0)
              (func (export "invoke") (param i32 i32) (result i64)
                local.get 1 i32.const 18 i32.sub i32.load8_u i32.const 115 i32.eq
                if i64.const 77309411328061 return end
                i32.const 16000 i32.const 21 i32.const 20000 i32.const 4096 call $call drop
                i64.const 73014444032024))"#,
        )
        .unwrap();
        let digest = digest(&module);
        let manifest = json!({
            "id": "test-erp", "name": "Test ERP", "version": "1.0.0",
            "kind": "financial-integration", "schemaVersion": 1, "contractVersion": 1,
            "wasmAbiVersion": 1, "wasm": {"sha256": digest}, "authorization": "token",
            "endpoints": [{"name": "health", "operation": "health", "method": "GET", "path": "/api/health"}],
        });
        write_package(&folder.join("test-erp.zip"), &manifest, module);
    }

    /// Set up the connection and return the result of its test.
    async fn erp_test(endpoints: Value) -> Value {
        const PATH: &str = "/api/erp-connection";
        let folder = tempfile::tempdir().unwrap();
        financial_package(folder.path());
        let session = Session::start(endpoints).await;
        session.install(folder.path(), "test-erp.zip").await;
        let settings = json!({"revision": null, "package": "test-erp",
            "origin": "https://erp.example", "company": "Example"});
        let saved = session.call("PUT", PATH, settings).await;
        let credential =
            json!({"revision": saved["connection"]["revision"], "credential": "made-up"});
        let saved = session
            .call("PUT", &format!("{PATH}/credential"), credential)
            .await;
        let approval = json!({"enabled": true, "revision": saved["connection"]["revision"],
            "package_revision": saved["adapters"][0]["package_revision"]});
        let enabled = session
            .call("PUT", &format!("{PATH}/enabled"), approval)
            .await;
        let revision = json!({"revision": enabled["connection"]["revision"]});
        let tested = session
            .call("POST", &format!("{PATH}/test"), revision)
            .await;
        tested["connection"]["last_test"]["outcome"].clone()
    }

    #[tokio::test]
    async fn an_erp_adapter_reaches_only_the_test_service() {
        let erp = Service::start("{}").await;
        let outcome = erp_test(json!({"https://erp.example": erp.origin})).await;
        assert_eq!(outcome, "connected");
        assert_eq!(erp.seen(), ["GET /api/health token made-up"]);
        assert_eq!(erp_test(json!({})).await, "unreachable");
    }

    async fn supplier_lookup(endpoints: Value, key: Option<&str>) -> Value {
        let folder = tempfile::tempdir().unwrap();
        supplier_package(folder.path(), key.is_some());
        let seller =
            json!({"jurisdiction": "AT", "identifier": {"namespace": "register", "value": "1"}});
        lookup_with(folder.path(), endpoints, key, seller).await
    }

    async fn lookup_with(
        folder: &Path,
        endpoints: Value,
        key: Option<&str>,
        seller: Value,
    ) -> Value {
        lookups_with(folder, endpoints, key, seller, 1)
            .await
            .remove(0)
    }

    async fn lookups_with(
        folder: &Path,
        endpoints: Value,
        key: Option<&str>,
        seller: Value,
        count: usize,
    ) -> Vec<Value> {
        let session = Session::start(endpoints).await;
        let plugin = session.install(folder, "test-register.zip").await;
        let providers = session
            .call("GET", "/api/supplier-providers", Value::Null)
            .await;
        let provider = providers.as_array().unwrap().iter();
        let provider = provider.clone().find(|p| p["id"] == plugin).unwrap();
        let approval = json!({"enabled": true, "allow_transient_evidence": true,
            "monthly_limit": null, "package_revision": provider["package_revision"]});
        let path = format!("/api/supplier-providers/{plugin}");
        if let Some(key) = key {
            let credential =
                json!({"credential": key, "package_revision": provider["package_revision"]});
            session
                .call("PUT", &format!("{path}/credential"), credential)
                .await;
        }
        session.call("PUT", &path, approval).await;
        let document = session.add_document().await;
        let pending = json!({"ids": [document], "status": "pending"});
        session.call("POST", "/api/documents/status", pending).await;
        let path = format!("/api/documents/{document}/supplier-lookup");
        let mut replies = Vec::new();
        for _ in 0..count {
            let request_id = uuid::Uuid::new_v4().to_string();
            let lookup = json!({"provider_id": plugin, "request_id": request_id, "seller": seller});
            replies.push(session.call("POST", &path, lookup).await);
        }
        replies
    }

    #[tokio::test]
    async fn an_unmodified_supplier_reaches_the_test_service() {
        let registry = Service::start(
            r#"{"status":"no_result","candidates":[],"vat":null,"retry_after_seconds":null}"#,
        )
        .await;
        let reply =
            supplier_lookup(json!({"https://registry.example": registry.origin}), None).await;
        assert_eq!(registry.seen(), ["POST /search "], "{reply}");
        assert!(reply.to_string().contains("no_result"), "{reply}");
    }

    #[tokio::test]
    async fn a_supplier_request_uses_the_api_key_from_the_settings() {
        let registry = Service::start(
            r#"{"status":"no_result","candidates":[],"vat":null,"retry_after_seconds":null}"#,
        )
        .await;
        let endpoints = json!({"https://registry.example": registry.origin});
        let reply = supplier_lookup(endpoints, Some("made-up")).await;
        assert_eq!(registry.seen(), ["POST /search made-up"], "{reply}");
        assert!(reply.to_string().contains("no_result"), "{reply}");
    }

    /// Looks up a VAT number at a service that answers after `delay`.
    async fn slow_vat_lookup(timeout_ms: u64, delay: std::time::Duration) -> Value {
        let service = Service::start_slow(
            r#"{"status":"checked","candidates":[],"retry_after_seconds":null,"vat":{
                "validity":"valid","checked_at":"2026-12-27T00:00:00Z","request_reference":null,
                "respondent_observations":[],"retention":"transient","registration":{
                    "source":"Test","jurisdiction":"DK","namespace":"vat","id":"DK00000017",
                    "kind":"vat_registration"}}}"#,
            delay,
        )
        .await;
        let folder = tempfile::tempdir().unwrap();
        let capabilities = json!({
            "jurisdictions": ["AT", "DK"],
            "identifiers": [{"namespace": "vat", "requires_holder": false, "format": "vat"}],
            "name_and_locality": false,
            "policy": {"timeout_ms": timeout_ms, "requests_per_minute": 6,
                "retention": "transient", "charge": null, "requires_credential": false},
        });
        write_supplier_package(folder.path(), 2, capabilities);
        let seller = json!({"jurisdiction": "DK",
            "identifier": {"namespace": "vat", "value": "DK 00 00 00 17"}});
        let endpoints = json!({"https://registry.example": service.origin});
        let reply = lookup_with(folder.path(), endpoints, None, seller).await;
        assert_eq!(service.seen(), ["POST /search "], "{reply}");
        reply
    }

    #[tokio::test]
    async fn a_slow_vat_service_can_answer_after_the_first_versions_limit() {
        let reply = slow_vat_lookup(15_000, std::time::Duration::from_millis(2_500)).await;
        assert_eq!(reply["vat"]["validity"], "valid", "{reply}");
    }

    #[tokio::test]
    async fn a_vat_service_that_times_out_is_unavailable() {
        let reply = slow_vat_lookup(300, std::time::Duration::from_secs(30)).await;
        assert_eq!(reply["status"], "unavailable", "{reply}");
        assert_eq!(reply["vat"], Value::Null, "{reply}");
    }

    #[tokio::test]
    async fn only_submitted_requests_use_the_retry_limit() {
        let service = Service::start("not evidence").await;
        let folder = tempfile::tempdir().unwrap();
        let capabilities = json!({
            "jurisdictions": ["DK"],
            "identifiers": [{"namespace": "vat", "requires_holder": false, "format": "vat"}],
            "name_and_locality": false,
            "policy": {"timeout_ms": 2000, "requests_per_minute": 6,
                "repeat_limit": {"lookups": 1, "seconds": 86400},
                "retention": "transient", "charge": null, "requires_credential": false},
        });
        write_supplier_package(folder.path(), 2, capabilities);
        let seller = json!({"jurisdiction": "DK",
            "identifier": {"namespace": "vat", "value": "DK00000017"}});

        let endpoints = json!({"https://registry.example": service.origin});
        let replies = lookups_with(folder.path(), endpoints, None, seller.clone(), 2).await;
        assert_eq!(replies[0]["status"], "service_error", "{replies:?}");
        assert_eq!(replies[1]["reason"], "retry_limit", "{replies:?}");
        assert_eq!(service.seen().len(), 1);

        // BillCraft refuses to connect here, so the service never sees a request.
        let endpoints = json!({"https://elsewhere.example": service.origin});
        let replies = lookups_with(folder.path(), endpoints, None, seller, 2).await;
        assert!(
            replies.iter().all(|r| r["status"] == "service_error"),
            "{replies:?}"
        );
        assert_eq!(service.seen().len(), 1);
    }

    #[test]
    fn the_server_does_not_start_with_invalid_test_endpoints() {
        for endpoints in [
            r#"{"https://api.lexware.io":"http://192.168.1.2:8080"}"#,
            "not json",
        ] {
            let data = tempfile::tempdir().unwrap();
            let output = command()
                .args(["serve", "--host", "127.0.0.1", "--port", "0"])
                .env("BC_DATA_DIR", data.path())
                .env("BC_VNC", "0")
                .env(VARIABLE, endpoints)
                .output()
                .unwrap();
            assert!(!output.status.success());
            assert!(String::from_utf8_lossy(&output.stderr).contains(VARIABLE));
        }
    }
}
