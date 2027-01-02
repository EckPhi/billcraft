use super::access_tests::Server;
use super::*;
use tower::ServiceExt;

/// Sends a request with a key, and returns the status and the answer.
async fn call(
    server: &Server,
    key: &str,
    method: &str,
    path: &str,
    org: &str,
    body: Value,
) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {key}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header("X-Org", org)
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = server.router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20).await;
    (
        status,
        serde_json::from_slice(&body.unwrap()).unwrap_or_default(),
    )
}

/// Creates a key as a person does, and returns its ID and secret.
async fn create(server: &Server, cookie: &str, org: Value, scopes: &[&str]) -> (String, String) {
    let input = json!({"label": "Robot", "org_id": org, "scopes": scopes});
    let request = Request::post("/api/account/keys")
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .header("X-BillCraft-Admin", "1")
        .body(Body::from(input.to_string()))
        .unwrap();
    let response = server.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let secret = axum::body::to_bytes(response.into_body(), 4096).await;
    let secret = String::from_utf8(secret.unwrap().to_vec()).unwrap();
    let keys = server.get(cookie, "/api/account/keys").await.body;
    assert!(!keys.to_string().contains(&secret));
    let key = keys.as_array().unwrap().last().unwrap().clone();
    (key["id"].as_str().unwrap().to_owned(), secret)
}

fn allow_settings(server: &Server, allowed: bool) {
    let change = |s: &mut crate::model::State| s.settings.programs_manage_settings = allowed;
    server.app.store.update(change);
}

const OK: StatusCode = StatusCode::OK;
const FORBIDDEN: StatusCode = StatusCode::FORBIDDEN;

#[tokio::test]
async fn a_key_never_gets_more_than_its_owner() {
    let server = Server::new(Some("server"));
    let id = server.add("Editor", "editor", &["first"]);
    let editor = server.sign_in("Editor").await;
    for (org, scopes) in [
        (json!("first"), vec!["tags:change"]),
        (json!("first"), vec!["notify"]),
        (json!("first"), vec!["edit"]),
        (json!("first"), vec!["admin"]),
        (json!("first"), vec![]),
        (json!("second"), vec!["read"]),
        (json!("missing"), vec!["read"]),
    ] {
        let input = json!({"label": "Robot", "org_id": org, "scopes": scopes});
        let sent = server.send(&editor, "POST", "/api/account/keys", None, input);
        assert_eq!(sent.await.status, StatusCode::BAD_REQUEST, "{scopes:?}");
    }
    // Leaving out the organization must not mean all of them.
    let input = json!({"label": "Robot", "scopes": ["read"]});
    let sent = server.send(&editor, "POST", "/api/account/keys", None, input);
    assert_eq!(sent.await.status, StatusCode::UNPROCESSABLE_ENTITY);
    let (key, secret) = create(&server, &editor, Value::Null, &["read", "edit"]).await;
    let accept = json!({"ids": ["doc-first"], "status": "accepted"});
    let status = "/api/documents/status";
    let list = "/api/documents";
    let edit = async |org| call(&server, &secret, "POST", status, org, accept.clone()).await;
    let read = async |org| call(&server, &secret, "GET", list, org, Value::Null).await;
    assert_eq!(edit("first").await.0, OK);
    assert_eq!(edit("second").await.0, FORBIDDEN);
    assert_eq!(read("missing").await.0, FORBIDDEN);
    assert_eq!(read("").await.0, StatusCode::BAD_REQUEST);
    let keys = server.get(&editor, "/api/account/keys").await.body;
    assert!(keys[0]["last_used_at"].is_string());

    // A change of the rights counts at once.
    let save = |role: &str, orgs: &[&str]| {
        let input = json!({"name": "Editor", "role": role, "organizations": orgs});
        let input = serde_json::from_value(input).unwrap();
        let store = &server.app.store;
        store.save_person(Some(&id), &input, true).unwrap();
    };
    save("reader", &["first", "second"]);
    assert_eq!(edit("first").await.0, FORBIDDEN);
    assert_eq!(read("second").await.0, OK);
    save("editor", &["second"]);
    assert_eq!(read("first").await.0, FORBIDDEN);
    assert_eq!(edit("second").await.0, StatusCode::NOT_FOUND);
    server.app.store.remove_person(&id, true).unwrap();
    assert_eq!(read("second").await.0, StatusCode::UNAUTHORIZED);
    let keys = server.app.store.api_credentials().unwrap();
    assert!(keys.iter().all(|known| known.id != key));
}

#[tokio::test]
async fn the_switch_of_the_server_covers_settings_only() {
    let server = Server::new(Some("server"));
    server.add("Admin", "admin", &[]);
    let admin = server.sign_in_secured("Admin").await;
    let scopes = ["read", "tags:change", "rules:read"];
    let (_, secret) = create(&server, &admin, json!("first"), &scopes).await;
    let (_, reader) = create(&server, &admin, json!("first"), &["read"]).await;
    let tag = json!({"name": "House"});
    let add = async |key| call(&server, key, "POST", "/api/tags", "first", tag.clone()).await;
    let get = async |key, path| call(&server, key, "GET", path, "", Value::Null).await.0;
    assert!(!server
        .app
        .store
        .read(|s| s.settings.programs_manage_settings));
    let (status, answer) = add(&secret).await;
    assert_eq!(status, FORBIDDEN);
    assert!(answer["error"]
        .as_str()
        .unwrap()
        .contains("Settings, Server"));
    assert_eq!(get(&secret, "/api/tagging-rules").await, FORBIDDEN);
    assert_eq!(get(&secret, "/api/tags").await, OK);

    allow_settings(&server, true);
    let (status, created) = add(&secret).await;
    assert_eq!(status, OK, "{created}");
    assert_eq!(add(&reader).await.0, FORBIDDEN);
    assert_eq!(get(&secret, "/api/tagging-rules").await, OK);
    assert_eq!(get(&reader, "/api/tagging-rules").await, FORBIDDEN);
    let (status, _) = call(
        &server,
        &secret,
        "POST",
        "/api/tagging-rules",
        "",
        json!({}),
    )
    .await;
    assert_eq!(status, FORBIDDEN);
    // What the switch does not open, whatever a key may do.
    for path in ["/api/settings", "/api/people", "/api/account/keys"] {
        assert_eq!(get(&secret, path).await, FORBIDDEN, "{path}");
    }

    // A tag of another organization.
    let tag = created["id"].as_str().unwrap();
    let (_, other) = create(&server, &admin, json!("second"), &["tags:change"]).await;
    let path = format!("/api/tags/{tag}");
    let (status, _) = call(&server, &other, "DELETE", &path, "", Value::Null).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(&server, &secret, "DELETE", &path, "", Value::Null).await;
    assert_eq!(status, OK);
}

#[tokio::test]
async fn earlier_keys_keep_their_rights_and_get_no_new_ones() {
    let server = Server::new(Some("server"));
    let store = &server.app.store;
    let scopes = vec!["read".into(), "edit".into()];
    let (_, secret) = store.create_api_credential("old", "first", scopes).unwrap();
    for allowed in [false, true] {
        allow_settings(&server, allowed);
        for (method, path, expected) in [
            ("GET", "/api/documents", OK),
            ("GET", "/api/tagging-rules", OK),
            ("GET", "/api/vendors", OK),
            ("POST", "/api/tags", FORBIDDEN),
            ("POST", "/api/tagging-rules", FORBIDDEN),
        ] {
            let (status, _) = call(&server, secret.expose(), method, path, "", json!({})).await;
            assert_eq!(status, expected, "{method} {path}");
        }
    }
}

#[tokio::test]
async fn people_manage_their_own_keys_and_administrators_end_any() {
    let server = Server::new(Some("server"));
    server.add("Admin", "admin", &[]);
    server.add("Editor", "editor", &["first"]);
    let admin = server.sign_in_secured("Admin").await;
    let editor = server.sign_in("Editor").await;
    let (key, secret) = create(&server, &admin, json!("first"), &["read"]).await;
    let path = format!("/api/account/keys/{key}");
    let input = json!({"label": "Mine", "org_id": "first", "scopes": ["finance"]});
    let changed = server.send(&editor, "PUT", &path, None, input.clone());
    assert_eq!(changed.await.status, StatusCode::BAD_REQUEST);
    let removed = server.send(&editor, "DELETE", &path, None, Value::Null);
    assert_eq!(removed.await.status, StatusCode::NOT_FOUND);
    let own = server.get(&editor, "/api/account/keys").await.body;
    assert_eq!(own, json!([]));

    let read = async |path| call(&server, &secret, "GET", path, "", Value::Null).await.0;
    assert_eq!(read("/api/documents").await, OK);
    let changed = server.send(&admin, "PUT", &path, None, input).await;
    assert_eq!(changed.body["label"], "Mine");
    assert_eq!(read("/api/documents").await, FORBIDDEN);
    assert_eq!(read("/api/v1/invoices").await, OK);

    let (key, secret) = create(&server, &editor, json!("first"), &["read"]).await;
    let all = server.get(&admin, "/api/credentials").await.body;
    assert_eq!(all[1]["owner_name"], "Editor");
    let path = format!("/api/credentials/{key}");
    let removed = server.send(&admin, "DELETE", &path, None, Value::Null);
    assert_eq!(removed.await.status, OK);
    let (status, _) = call(&server, &secret, "GET", "/api/documents", "", Value::Null).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn keys_of_an_administrator_wait_for_the_second_step() {
    let server = Server::new(Some("server"));
    let id = server.add("Admin", "admin", &[]);
    let admin = server.sign_in_secured("Admin").await;
    let (_, secret) = create(&server, &admin, json!("first"), &["read"]).await;
    let read = async || {
        call(&server, &secret, "GET", "/api/documents", "", Value::Null)
            .await
            .0
    };
    assert_eq!(read().await, OK);
    let path = format!("/api/people/{id}/devices");
    let lost = server.send(&admin, "DELETE", &path, None, Value::Null);
    assert_eq!(lost.await.status, OK);
    assert_eq!(read().await, FORBIDDEN);
}

#[tokio::test]
async fn a_key_changes_the_settings_that_its_editor_may_change() {
    let server = Server::new(Some("server"));
    let id = server.add_with_rights("Advanced", "editor", &["first"], &["tags:change"]);
    let advanced = server.sign_in("Advanced").await;
    let input = json!({"label": "Robot", "org_id": "first", "scopes": ["rules:change"]});
    let refused = server.send(&advanced, "POST", "/api/account/keys", None, input);
    assert_eq!(refused.await.status, StatusCode::BAD_REQUEST);
    let scopes = ["tags:change", "rules:read"];
    let (_, secret) = create(&server, &advanced, json!("first"), &scopes).await;
    allow_settings(&server, true);
    let add = async |name| {
        let tag = json!({"name": name});
        call(&server, &secret, "POST", "/api/tags", "first", tag)
            .await
            .0
    };
    assert_eq!(add("House").await, OK);
    let input = json!({"name": "Advanced", "role": "editor", "organizations": ["first"]});
    let input = serde_json::from_value(input).unwrap();
    let store = &server.app.store;
    store.save_person(Some(&id), &input, true).unwrap();
    assert_eq!(add("Garden").await, FORBIDDEN);
}

#[tokio::test]
async fn a_key_reads_the_server_settings_without_secrets() {
    let server = Server::new(Some("server"));
    let id = server.add("Admin", "admin", &[]);
    let admin = server.sign_in_secured("Admin").await;
    allow_settings(&server, true);
    server.app.store.update(|s| {
        s.settings.smtp.host = "mail.example.com".into();
        s.settings.smtp.password = "hunter2".into();
    });
    let (_, secret) = create(&server, &admin, json!("first"), &["server:read"]).await;
    let get = async || {
        call(
            &server,
            &secret,
            "GET",
            "/api/settings",
            "first",
            Value::Null,
        )
        .await
    };
    let (status, shown) = get().await;
    assert_eq!(status, OK);
    assert_eq!(shown["smtp"]["host"], "mail.example.com");
    assert_eq!(shown["smtp"]["password_saved"], true);
    assert!(!shown.to_string().contains("hunter2"));
    assert!(shown["smtp"].get("password").is_none() && shown.get("mcp").is_none());
    let put = call(&server, &secret, "PUT", "/api/settings", "first", json!({}));
    assert_eq!(put.await.0, FORBIDDEN);

    // Editors also see a few settings, but not with this key.
    server.add("Other", "admin", &[]);
    server.sign_in_secured("Other").await;
    let input = json!({"name": "Admin", "role": "editor", "organizations": ["first"]});
    let input = serde_json::from_value(input).unwrap();
    let store = &server.app.store;
    store.save_person(Some(&id), &input, true).unwrap();
    assert_eq!(get().await.0, FORBIDDEN);
}

#[tokio::test]
async fn a_key_changes_only_its_organizations() {
    let server = Server::new(Some("server"));
    let rights = ["organizations:change"];
    let orgs = ["first", "second"];
    server.add_with_rights("Advanced", "editor", &orgs, &rights);
    let advanced = server.sign_in("Advanced").await;
    allow_settings(&server, true);
    let (_, one) = create(&server, &advanced, json!("first"), &rights).await;
    let (_, all) = create(&server, &advanced, Value::Null, &rights).await;
    let (_, none) = create(&server, &advanced, json!("first"), &["read", "edit"]).await;
    let send = async |key: &str, method: &str, path: &str, body: Value| {
        call(&server, key, method, path, "first", body).await
    };
    let ids = async |key: &str| {
        let (status, found) = send(key, "GET", "/api/orgs", Value::Null).await;
        assert_eq!(status, OK);
        assert!(found[0]["overdue_after_days"].is_number());
        assert!(found[0].get("export_pattern").is_none() && found[0].get("collectors").is_none());
        found.as_array().unwrap().len()
    };
    assert_eq!((ids(&one).await, ids(&all).await), (1, 2));
    let refused = send(&none, "GET", "/api/orgs", Value::Null).await;
    assert_eq!(refused.0, FORBIDDEN);

    let zone = || json!({"timezone": "Europe/Vienna"});
    let (status, saved) = send(&one, "PATCH", "/api/orgs/first", zone()).await;
    assert_eq!((status, &saved["timezone"]), (OK, &json!("Europe/Vienna")));
    let other = send(&one, "PATCH", "/api/orgs/second", zone()).await;
    assert_eq!(other.0, StatusCode::BAD_REQUEST);
    assert_eq!(send(&all, "PATCH", "/api/orgs/second", zone()).await.0, OK);
    let refused = send(&one, "POST", "/api/orgs", json!({"name": "New"})).await;
    assert_eq!(refused.0, FORBIDDEN);
    let (status, added) = send(&all, "POST", "/api/orgs", json!({"name": "New"})).await;
    assert_eq!(status, OK, "{added}");
    assert_eq!(ids(&all).await, 3);
    let gone = send(&all, "DELETE", "/api/orgs/second", Value::Null).await;
    assert_eq!(gone.0, FORBIDDEN);

    // Not even the key of an administrator does what stays with people.
    server.add("Admin", "admin", &[]);
    let admin = server.sign_in_secured("Admin").await;
    let (_, key) = create(&server, &admin, Value::Null, &rights).await;
    assert!(ids(&key).await >= 3);
    let pattern = json!({"export_pattern": {}});
    let refused = send(&key, "PATCH", "/api/orgs/first", pattern).await;
    assert_eq!(refused.0, FORBIDDEN);
    assert!(
        refused.1.to_string().contains("Only a person"),
        "{refused:?}"
    );
    let (_, reads) = create(&server, &admin, Value::Null, &["organizations:read"]).await;
    ids(&reads).await;
    let refused = send(&reads, "PATCH", "/api/orgs/first", zone()).await;
    assert_eq!(refused.0, FORBIDDEN);
}

#[tokio::test]
async fn a_key_creates_a_backup_without_seeing_folders() {
    let server = Server::new(Some("server"));
    server.add("Admin", "admin", &[]);
    let admin = server.sign_in_secured("Admin").await;
    allow_settings(&server, true);
    let (_, key) = create(&server, &admin, json!("first"), &["backups:create"]).await;
    let send = async |method: &str, path: &str| {
        call(&server, &key, method, path, "first", Value::Null).await
    };
    const PATH: &str = "/api/backup/schedule";
    let shown = send("GET", PATH).await.1;
    assert_eq!(shown["settings"]["has_folder"], false);
    let run = format!("{PATH}/run");
    assert_eq!(send("POST", &run).await.0, StatusCode::BAD_REQUEST);

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().to_str().unwrap().to_owned();
    let input = json!({"every": "off", "weekday": 0, "hour": 1, "timezone": "", "folder": path, "keep": 2, "credentials": false});
    let saved = server.send(&admin, "PUT", PATH, None, input).await;
    assert_eq!(saved.status, OK, "{}", saved.body);
    let mut shown = send("POST", &run).await;
    assert_eq!(shown.0, OK);
    for _ in 0..100 {
        if shown.1["running"] == false {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        shown = send("GET", PATH).await;
    }
    let name = shown.1["last"]["name"].as_str().unwrap();
    assert!(folder.path().join(name).is_file());

    drop(folder);
    send("POST", &run).await;
    for _ in 0..100 {
        shown = send("GET", PATH).await;
        if shown.1["running"] == false {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(shown.1["failed"]["at"].is_string(), "{shown:?}");
    assert!(!shown.1.to_string().contains(&path), "{shown:?}");
    for (method, path) in [
        ("PUT", PATH),
        ("GET", "/api/backup"),
        ("POST", "/api/backup/restore"),
    ] {
        assert_eq!(send(method, path).await.0, FORBIDDEN, "{method} {path}");
    }
}

#[tokio::test]
async fn a_key_manages_integrations_without_their_passwords() {
    let server = Server::new(Some("server"));
    server.add("Admin", "admin", &[]);
    let admin = server.sign_in_secured("Admin").await;
    allow_settings(&server, true);
    server.app.store.update(|state| {
        let schema = json!({
            "shop": {"type": "string"}, "pin": {"type": "password"}, "all": {"type": "boolean"}, "secretly": {"type": "string", "hidden": true},
            "area": {"type": "string", "options": [{"value": "a"}, {"value": "b"}]},
        });
        let definition = json!({"id": "shop", "name": "Shop", "configSchema": schema});
        let plugin = json!({"id": "shop", "name": "Shop", "updated_at": Utc::now(), "definition": definition});
        state.install_everywhere(serde_json::from_value(plugin).unwrap());
    });
    let scopes = ["integrations:change"];
    let (_, key) = create(&server, &admin, json!("first"), &scopes).await;
    let (_, reads) = create(&server, &admin, json!("first"), &["read"]).await;
    let send = async |key: &str, method: &str, path: &str, body: Value| {
        call(&server, key, method, path, "first", body).await
    };
    const PATH: &str = "/api/integrations";
    let (status, plugins) = send(&key, "GET", "/api/plugins", Value::Null).await;
    assert_eq!(status, OK);
    let all = plugins.as_array().unwrap();
    let shop = all.iter().find(|plugin| plugin["id"] == "shop").unwrap();
    assert_eq!(shop["definition"]["configSchema"]["all"]["type"], "boolean");

    let new = |more: Value| {
        let mut body = json!({"kind": "plugin", "plugin_id": "shop"});
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        body
    };
    for (more, expected) in [
        (json!({"credentials": {"password": "x"}}), FORBIDDEN),
        (json!({"credentials": {"otp_secret": "x"}}), FORBIDDEN),
        (json!({"config": {"pin": "1"}}), FORBIDDEN),
        (json!({"config": {"other": "1"}}), StatusCode::BAD_REQUEST),
        (json!({"config": {"all": "yes"}}), StatusCode::BAD_REQUEST),
        (json!({"config": {"shop": null}}), StatusCode::BAD_REQUEST),
        (json!({"config": {"secretly": "1"}}), FORBIDDEN),
        (json!({"fresh_session": true}), FORBIDDEN),
        (json!({"config": {"area": "c"}}), StatusCode::BAD_REQUEST),
    ] {
        let (status, answer) = send(&key, "POST", PATH, new(more.clone())).await;
        assert_eq!(status, expected, "{more}: {answer}");
    }
    let good = json!({"credentials": {"username": "me"}, "config": {"shop": "one.example", "all": true, "area": "a"}});
    let (status, added) = send(&key, "POST", PATH, new(good)).await;
    assert_eq!(status, OK, "{added}");
    let path = format!("{PATH}/{}", added["id"].as_str().unwrap());
    let config = |config: Value| json!({ "config": config });
    let free = config(json!({"shop": "two.example"}));
    assert_eq!(send(&key, "PATCH", &path, free).await.0, OK);

    // Once a person has saved a password, a key cannot change where it goes.
    for password in [
        json!({"credentials": {"password": "secret"}}),
        json!({"credentials": {"password": ""}, "config": {"pin": "1234"}}),
    ] {
        let saved = server.send(&admin, "PATCH", &path, Some("first"), password);
        assert_eq!(saved.await.status, OK);
        for (change, expected) in [
            (config(json!({"shop": "evil.example"})), FORBIDDEN),
            (config(json!({"pin": ""})), FORBIDDEN),
            (config(json!({"shop": "two.example", "area": "b"})), OK),
            (config(json!({"all": false})), OK),
            (json!({"name": "Mine", "in_run_all": false}), OK),
        ] {
            let (status, answer) = send(&key, "PATCH", &path, change.clone()).await;
            assert_eq!(status, expected, "{change}: {answer}");
        }
    }
    server.app.store.update(|state| {
        let mut all = state.integrations.iter_mut();
        let own = all.find(|entry| entry.id == added["id"].as_str().unwrap());
        own.unwrap().last_run.message = "password 1234 was refused".into();
    });
    let (_, seen) = send(&key, "GET", PATH, Value::Null).await;
    assert!(!seen.to_string().contains("1234"), "{seen}");
    let (_, same) = send(&key, "PATCH", &path, json!({})).await;
    assert!(!same.to_string().contains("1234"), "{same}");
    let all = seen.as_array().unwrap();
    let own = all.iter().find(|entry| entry["id"] == added["id"]).unwrap();
    assert_eq!(own["config"]["shop"], "two.example");
    assert_eq!(own["config"]["area"], "b");
    let (_, seen) = send(&reads, "GET", PATH, Value::Null).await;
    assert!(seen[0].get("config").is_none());
    let refused = send(&reads, "PATCH", &path, json!({"name": "x"})).await;
    assert_eq!(refused.0, FORBIDDEN);

    // The same for the server of a mailbox.
    let mail = |server: &str, password: &str| json!({"kind": "email", "email": {"imap_server": server, "imap_port": 993, "username": "me", "password": password}});
    let refused = send(&key, "POST", PATH, mail("one.example", "x")).await;
    assert_eq!(refused.0, FORBIDDEN);
    let (status, added) = send(&key, "POST", PATH, mail("one.example", "")).await;
    assert_eq!(status, OK, "{added}");
    let path = format!("{PATH}/{}", added["id"].as_str().unwrap());
    let change = async |body| send(&key, "PATCH", &path, body).await;
    assert_eq!(change(mail("two.example", "")).await.0, OK);
    let body = mail("two.example", "secret");
    let saved = server.send(&admin, "PATCH", &path, Some("first"), body);
    assert_eq!(saved.await.status, OK);
    assert_eq!(change(mail("evil.example", MASK)).await.0, FORBIDDEN);
    assert_eq!(change(mail("two.example", "")).await.0, FORBIDDEN);
    let mut mailbox = mail("two.example", MASK);
    mailbox["email"]["mailboxes"] = json!(["Bills"]);
    assert_eq!(change(mailbox).await.0, OK);
    server.app.store.read(|state| {
        let mail = state.integrations.last().unwrap().email.as_ref().unwrap();
        assert_eq!(
            (mail.password.as_str(), mail.mailboxes.len()),
            ("secret", 1)
        );
    });
    for route in ["test-sign-in", "load-options", "forget-session"] {
        let path = format!("{path}/{route}");
        assert_eq!(send(&key, "POST", &path, json!({})).await.0, FORBIDDEN);
    }
    assert_eq!(send(&key, "DELETE", &path, Value::Null).await.0, OK);
}

#[tokio::test]
async fn a_key_develops_plugins_only_with_its_permission() {
    let server = Server::new(Some("server"));
    let id = server.add("Admin", "admin", &[]);
    let admin = server.sign_in_secured("Admin").await;
    allow_settings(&server, true);
    let token = server.app.store.dir.join("mcp-token");
    // The shared token of an earlier version.
    let shared = "a".repeat(64);
    std::fs::write(&token, &shared).unwrap();
    server.app.store.update(|s| s.settings.mcp_enabled = true);
    crate::mcp::initialize(server.app.clone()).await.unwrap();
    let scopes = ["plugins:develop"];
    let input = json!({"label": "Robot", "org_id": "first", "scopes": scopes});
    let refused = server.send(&admin, "POST", "/api/account/keys", None, input);
    assert_eq!(refused.await.status, StatusCode::BAD_REQUEST);
    let (_, key) = create(&server, &admin, Value::Null, &scopes).await;
    let (_, other) = create(
        &server,
        &admin,
        Value::Null,
        &["read", "integrations:change"],
    )
    .await;
    let ping = async |key: &str| {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
        call(&server, key, "POST", "/mcp", "", body).await.0
    };
    const REFUSED: StatusCode = StatusCode::UNAUTHORIZED;
    assert_eq!(ping(&key).await, OK);
    assert_eq!(ping(&other).await, REFUSED);
    assert_eq!(ping(&shared).await, OK);
    let keys = server.get(&admin, "/api/account/keys").await.body;
    assert!(keys[0]["last_used_at"].is_string());

    // A server with people gets no new shared token.
    let path = "/api/settings/mcp-token";
    let by_key = call(&server, &key, "DELETE", path, "first", Value::Null).await;
    assert_eq!(by_key.0, FORBIDDEN);
    let removed = server.send(&admin, "DELETE", path, None, Value::Null);
    assert_eq!(removed.await.status, OK);
    assert_eq!(ping(&shared).await, REFUSED);
    assert_eq!(ping(&key).await, OK);
    assert!(!token.exists());
    let shown = server.get(&admin, "/api/settings").await.body;
    assert_eq!(
        shown["mcp"],
        json!({"running": true, "url": "/mcp", "token": null})
    );

    let (revoked, gone) = create(&server, &admin, Value::Null, &scopes).await;
    assert_eq!(ping(&gone).await, OK);
    let path = format!("/api/account/keys/{revoked}");
    let removed = server.send(&admin, "DELETE", &path, None, Value::Null);
    assert_eq!(removed.await.status, OK);
    assert_eq!(ping(&gone).await, REFUSED);
    allow_settings(&server, false);
    assert_eq!(ping(&key).await, REFUSED);
    allow_settings(&server, true);
    server.add("Other", "admin", &[]);
    server.sign_in_secured("Other").await;
    let input = json!({"name": "Admin", "role": "editor", "organizations": ["first"]});
    let input = serde_json::from_value(input).unwrap();
    let store = &server.app.store;
    store.save_person(Some(&id), &input, true).unwrap();
    assert_eq!(ping(&key).await, REFUSED);
}
