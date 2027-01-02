//! What people with a right to plugins, and keys, may do with them.
use super::access_tests::Server;
use super::*;
use crate::plugin_store::wasm_archive::test_archive;
use axum::http::Request;
use tower::ServiceExt;

const COMPANY_WASM: &[u8] = include_bytes!("../../tests/fixtures/plugins/synthetic-company.wasm");
const OK: StatusCode = StatusCode::OK;
const FORBIDDEN: StatusCode = StatusCode::FORBIDDEN;

fn collector(version: &str) -> Value {
    json!({
        "id": "shop", "name": "Shop", "version": version, "homepage": "https://shop.example.com",
        "startUrl": "https://shop.example.com/private-step", "checkAuth": [], "startAuth": [], "getDocuments": [],
    })
}

struct Fixture {
    server: Server,
    folder: tempfile::TempDir,
    source: String,
}

impl Fixture {
    /// A source with a collector, and a collector that somebody wrote in the first organization.
    fn new() -> Self {
        let server = Server::new(Some("server"));
        let folder = tempfile::tempdir().unwrap();
        let input = json!({"name": "Packages", "source_type": "local", "location": folder.path()});
        let input = serde_json::from_value(input).unwrap();
        let source = crate::plugin_store::add_source(&server.app.store, input).unwrap();
        let mut written = collector("1");
        written["id"] = json!("written");
        crate::plugin_store::save(&server.app.store, "first", None, written).unwrap();
        let fixture = Self {
            server,
            folder,
            source: source.id,
        };
        fixture.publish("1");
        fixture
    }

    fn publish(&self, version: &str) {
        self.publish_as(collector(version));
    }

    fn publish_as(&self, definition: Value) {
        let text = definition.to_string();
        std::fs::write(self.folder.path().join("shop.json"), text).unwrap();
    }

    fn install(&self) -> Value {
        json!({"source": self.source, "file": "shop.json"})
    }

    async fn with_key(
        &self,
        key: &str,
        method: &str,
        path: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {key}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("X-Org", "first")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.server.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 22).await;
        let body = serde_json::from_slice(&bytes.unwrap()).unwrap_or_default();
        (status, body)
    }
}

#[tokio::test]
async fn an_editor_with_the_right_manages_plugins_of_their_organizations() {
    let fixture = Fixture::new();
    let server = &fixture.server;
    for (name, rights) in [
        ("Changes", vec!["plugins:change"]),
        ("Reads", vec!["plugins:read"]),
        ("Editor", vec![]),
    ] {
        server.add_with_rights(name, "editor", &["first"], &rights);
    }
    let changes = server.sign_in("Changes").await;
    let reads = server.sign_in("Reads").await;
    let editor = server.sign_in("Editor").await;
    let send = async |cookie: &str, method: &str, path: &str, body: Value| {
        let answer = server.send(cookie, method, path, Some("first"), body).await;
        (answer.status, answer.body)
    };
    let state = server.get(&changes, "/api/state").await.body;
    assert_eq!(state["rights"], json!(["plugins:read", "plugins:change"]));

    // Nobody but administrators sees where a source is.
    let folder = fixture.folder.path().to_str().unwrap();
    let catalog = format!("/api/plugins/catalog?source={}", fixture.source);
    for path in ["/api/plugin-sources", &catalog, "/api/plugins/pending"] {
        assert_eq!(send(&editor, "GET", path, Value::Null).await.0, FORBIDDEN);
        let (status, found) = send(&reads, "GET", path, Value::Null).await;
        assert_eq!(status, OK, "{path}: {found}");
        assert!(!found.to_string().contains(folder), "{path}: {found}");
    }

    let install = fixture.install();
    for cookie in [&reads, &editor] {
        let (status, _) = send(cookie, "POST", "/api/plugins/install", install.clone()).await;
        assert_eq!(status, FORBIDDEN);
    }
    let path = "/api/plugins/install";
    let other = server.send(&changes, "POST", path, Some("second"), install.clone());
    assert_ne!(other.await.status, OK);
    let (status, installed) = send(&changes, "POST", path, install).await;
    assert_eq!(status, OK, "{installed}");
    assert_eq!(installed["managed"], true);
    let shop = format!("/api/plugins/{}", installed["id"].as_str().unwrap());

    let listed = send(&reads, "GET", "/api/plugins", Value::Null).await.1;
    let find = |id: &str| {
        let mut all = listed.as_array().unwrap().iter();
        all.find(|plugin| plugin["definition"]["id"] == id).unwrap()
    };
    assert_eq!(find("shop")["version"], "1");
    assert_eq!(find("written")["managed"], false);
    assert!(!listed.to_string().contains("private-step"));
    assert!(!listed.to_string().contains(folder));
    let plain = send(&editor, "GET", "/api/plugins", Value::Null).await.1;
    assert!(plain[0].get("version").is_none());

    fixture.publish("2");
    assert_eq!(
        send(&changes, "POST", &format!("{shop}/check"), Value::Null)
            .await
            .0,
        OK
    );
    let pending = send(&changes, "GET", "/api/plugins/pending", Value::Null);
    assert_eq!(pending.await.1["updates"].as_array().unwrap().len(), 1);
    let preview = format!("{shop}/preview?operation=update");
    let (_, preview) = send(&changes, "GET", &preview, Value::Null).await;
    let update = json!({"version": preview["version"], "token": preview["token"]});
    let (status, updated) = send(&changes, "POST", &format!("{shop}/update"), update).await;
    assert_eq!(status, OK, "{updated}");
    assert_eq!(updated["version"], "2");

    // What somebody wrote or edited stays with administrators.
    let written = format!("/api/plugins/{}", find("written")["id"].as_str().unwrap());
    let reset = format!("{shop}/reset");
    let copy = format!("{shop}/copy");
    let definition = json!({"definition": collector("3")});
    for (method, path, body) in [
        ("DELETE", written.as_str(), Value::Null),
        ("POST", "/api/plugins", definition.clone()),
        ("PUT", &shop, definition.clone()),
        ("POST", &reset, Value::Null),
        ("POST", &copy, json!({"organization": "second"})),
        ("POST", "/api/plugins/import", json!({"url": "https://x"})),
        ("POST", "/api/plugin-sources", json!({})),
        ("PUT", "/api/supplier-providers/x", json!({})),
        ("PUT", "/api/payment-ocr", json!({})),
        ("PUT", "/api/erp-connection", json!({})),
    ] {
        let (status, _) = send(&changes, method, path, body).await;
        assert_eq!(status, FORBIDDEN, "{method} {path}");
    }
    let edited = collector("2 edited");
    let id = installed["id"].as_str().unwrap();
    crate::plugin_store::save(&server.app.store, "first", Some(id), edited).unwrap();
    let preview = format!("{shop}/preview?operation=update");
    let pending = send(&changes, "GET", "/api/plugins/pending", Value::Null);
    assert_eq!(pending.await.1["updates"], json!([]));
    for (method, path) in [("GET", preview.as_str()), ("DELETE", &shop)] {
        let (status, _) = send(&changes, method, path, Value::Null).await;
        assert_eq!(status, FORBIDDEN, "{method} {path}");
    }
    crate::plugin_store::reset(&server.app.store, "first", id, None).unwrap();
    for cookie in [&reads, &editor] {
        assert_eq!(
            send(cookie, "DELETE", &shop, Value::Null).await.0,
            FORBIDDEN
        );
    }
    assert_eq!(send(&changes, "DELETE", &shop, Value::Null).await.0, OK);
}

#[tokio::test]
async fn a_key_installs_plugins_but_accepts_nothing_for_a_person() {
    let fixture = Fixture::new();
    let server = &fixture.server;
    let definition = plugin_source_tests::company_with_terms();
    let package = test_archive(&definition, COMPANY_WASM);
    std::fs::write(fixture.folder.path().join("company.zip"), package).unwrap();
    server.add_with_rights("Advanced", "editor", &["first"], &["plugins:approve"]);
    let owner = server.sign_in("Advanced").await;
    let create = async |scopes: &[&str]| {
        let input = json!({"label": "Robot", "org_id": "first", "scopes": scopes});
        let request = Request::post("/api/account/keys")
            .header(header::COOKIE, &owner)
            .header(header::CONTENT_TYPE, "application/json")
            .header("X-BillCraft-Admin", "1")
            .body(Body::from(input.to_string()))
            .unwrap();
        let response = server.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let secret = axum::body::to_bytes(response.into_body(), 4096).await;
        (status, String::from_utf8(secret.unwrap().to_vec()).unwrap())
    };
    for scope in ["plugins:approve", "plugins:develop"] {
        assert_ne!(create(&[scope]).await.0, OK, "{scope}");
    }
    let (_, key) = create(&["plugins:change"]).await;
    let (_, reads) = create(&["plugins:read"]).await;
    let install = fixture.install();
    let path = "/api/plugins/install";
    let off = fixture.with_key(&key, "POST", path, install.clone()).await;
    assert_eq!(off.0, FORBIDDEN, "The server does not allow it yet");
    let allow = |s: &mut crate::model::State| s.settings.programs_manage_settings = true;
    server.app.store.update(allow);

    let refused = fixture.with_key(&reads, "POST", path, install.clone());
    assert_eq!(refused.await.0, FORBIDDEN);
    let (status, installed) = fixture.with_key(&key, "POST", path, install).await;
    assert_eq!(status, OK, "{installed}");
    let list = fixture.with_key(&reads, "GET", "/api/plugins", Value::Null);
    let list = list.await.1;
    assert!(list.to_string().contains("\"managed\":true"), "{list}");

    let company = json!({"source": fixture.source, "file": "company.zip"});
    let mut accepted = company.clone();
    accepted["accept_terms"] = json!(true);
    for body in [company, accepted] {
        let (status, answer) = fixture.with_key(&key, "POST", path, body).await;
        assert_eq!(status, FORBIDDEN, "{answer}");
        assert!(answer.to_string().contains("only a person"), "{answer}");
    }
    for (method, path) in [
        ("GET", "/api/erp-connection"),
        ("GET", "/api/payment-ocr"),
        ("PUT", "/api/supplier-providers/x"),
        ("PUT", "/api/erp-connection/enabled"),
        ("GET", "/api/plugins/pending"),
        ("POST", "/api/plugins/import"),
        ("POST", "/api/plugins"),
    ] {
        let (status, _) = fixture.with_key(&key, method, path, json!({})).await;
        assert_eq!(status, FORBIDDEN, "{method} {path}");
    }
    let shop = format!("/api/plugins/{}", installed["id"].as_str().unwrap());
    let deleted = fixture.with_key(&key, "DELETE", &shop, Value::Null).await;
    assert_eq!(deleted.0, OK);
}

#[tokio::test]
async fn an_update_to_other_websites_needs_somebody_who_may_approve() {
    let fixture = Fixture::new();
    let server = &fixture.server;
    let allow = |s: &mut crate::model::State| s.settings.programs_manage_settings = true;
    server.app.store.update(allow);
    server.add_with_rights("Changes", "editor", &["first"], &["plugins:change"]);
    server.add_with_rights("Approves", "editor", &["first"], &["plugins:approve"]);
    let changes = server.sign_in("Changes").await;
    let approves = server.sign_in("Approves").await;
    let send = async |cookie: &str, method: &str, path: &str, body: Value| {
        let answer = server.send(cookie, method, path, Some("first"), body).await;
        (answer.status, answer.body)
    };
    let path = "/api/plugins/install";
    let installed = send(&changes, "POST", path, fixture.install()).await.1;
    let shop = format!("/api/plugins/{}", installed["id"].as_str().unwrap());
    let mut next = collector("2");
    next["getDocuments"] =
        json!([{"action": "navigate", "url": "https://other.example.net/secret-step"}]);
    fixture.publish_as(next);

    let preview = format!("{shop}/preview?operation=update");
    let (status, preview) = send(&changes, "GET", &preview, Value::Null).await;
    assert_eq!(status, OK, "{preview}");
    assert_eq!(preview["new_sites"], json!(["other.example.net"]));
    assert!(!preview.to_string().contains("secret-step"), "{preview}");
    let update = format!("{shop}/update");
    let body = json!({"version": "2", "token": preview["token"]});
    let (status, refused) = send(&changes, "POST", &update, body.clone()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert!(
        refused.to_string().contains("other.example.net"),
        "{refused}"
    );
    let (status, updated) = send(&approves, "POST", &update, body).await;
    assert_eq!(status, OK, "{updated}");
    assert_eq!(updated["version"], "2");
}

#[tokio::test]
async fn only_administrators_choose_a_variable_of_the_server() {
    let server = Server::new(Some("server"));
    server.add_with_rights("Approves", "editor", &["first"], &["plugins:approve"]);
    let approves = server.sign_in("Approves").await;
    for (name, allowed) in [
        ("BC_MISTRAL_OTHER_COMPANY", false),
        ("BC_MISTRAL_API_KEY", true),
    ] {
        let body = json!({"enabled": false, "plugin": "billcraft-mistral-ocr", "values": {}, "key_env": name});
        for (method, path) in [
            ("PUT", "/api/payment-ocr"),
            ("POST", "/api/payment-ocr/test"),
        ] {
            let answer = server.send(&approves, method, path, Some("first"), body.clone());
            let answer = answer.await;
            assert_eq!(answer.status != FORBIDDEN, allowed, "{}", answer.body);
        }
    }
}

#[tokio::test]
async fn a_source_that_fails_does_not_tell_editors_where_it_is() {
    let fixture = Fixture::new();
    let server = &fixture.server;
    let location = "https://127.0.0.1:9/private/repo.git";
    let input = json!({"name": "Private", "source_type": "git", "location": location});
    let input = serde_json::from_value(input).unwrap();
    let source = crate::plugin_store::add_source(&server.app.store, input).unwrap();
    server.add_with_rights("Changes", "editor", &["first"], &["plugins:change"]);
    let changes = server.sign_in("Changes").await;
    let body = json!({"source": source.id, "file": "shop.json"});
    let path = "/api/plugins/install";
    let answer = server.send(&changes, "POST", path, Some("first"), body);
    let answer = answer.await;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST);
    assert!(
        !answer.body.to_string().contains("private"),
        "{}",
        answer.body
    );
}
