use super::*;
use axum::http::Request;
use tower::ServiceExt;

pub(super) struct Server {
    pub router: Router,
    pub app: Arc<App>,
    _directory: Option<tempfile::TempDir>,
}

pub(super) struct Answer {
    pub status: StatusCode,
    pub body: Value,
    pub cookie: Option<String>,
}

impl Server {
    /// Two organizations, "first" and "second", with one invoice and one integration each.
    pub fn new(password: Option<&str>) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(crate::store::Store::open(directory.path()).unwrap());
        store.update(|s| {
            s.organizations[0].id = "first".into();
            let mut second = s.organizations[0].clone();
            second.id = "second".into();
            second.name = "Second".into();
            s.organizations.push(second);
            for org in ["first", "second"] {
                let integration = json!({"id": format!("mail-{org}"), "org_id": org, "name": "Mail", "kind": "email", "created_at": "2026-11-17T12:00:00Z", "email": {"imap_server": "imap.example.com", "imap_port": 993, "tls": true, "password": "", "username": "someone"}});
                s.integrations
                    .push(serde_json::from_value(integration).unwrap());
            }
            s.destinations.push(serde_json::from_value(json!({"id": "folder", "org_id": "first", "type": "folder", "name": "Folder", "enabled": true, "fields": {"directoryPath": "/private/path"}, "created_at": "2026-11-17T12:00:00Z"})).unwrap());
        });
        for org in ["first", "second"] {
            let id = format!("doc-{org}");
            let doc = json!({"id": id, "org_id": org, "type": "invoice", "date": "2026-11-17", "vendor": "Shop", "provider": "scan", "pdf_file": "", "created_at": "2026-11-17T12:00:00Z"});
            let doc = serde_json::from_value(doc).unwrap();
            let bytes = format!("%PDF-1.7\n{id}");
            assert!(store.store_document(doc, bytes.as_bytes()).is_ok());
        }
        let (app, _) = App::new(store, true);
        let router = router_with_credentials(app.clone(), password.map(Into::into), None);
        Server {
            router,
            app,
            _directory: Some(directory),
        }
    }

    /// The data of another test.
    pub fn over(store: Arc<crate::store::Store>) -> Self {
        let (app, _) = App::new(store, true);
        Server {
            router: router_with_credentials(app.clone(), Some("server".into()), None),
            app,
            _directory: None,
        }
    }

    /// The same data after a restart with BC_PASSWORD_RESCUE.
    pub fn with_rescue(&self) -> Self {
        let app = self.app.clone();
        Server {
            router: router_with_rescue(app.clone(), Some("server".into()), true, None),
            app,
            _directory: None,
        }
    }

    pub fn add(&self, name: &str, role: &str, orgs: &[&str]) -> String {
        self.add_with_rights(name, role, orgs, &[])
    }

    pub fn add_with_rights(
        &self,
        name: &str,
        role: &str,
        orgs: &[&str],
        rights: &[&str],
    ) -> String {
        let input = json!({"name": name, "role": role, "organizations": orgs, "rights": rights, "password": "long enough"});
        let input = serde_json::from_value(input).unwrap();
        let person = self.app.store.save_person(None, &input, true).unwrap();
        person.id
    }

    pub async fn send(
        &self,
        cookie: &str,
        method: &str,
        path: &str,
        org: Option<&str>,
        body: Value,
    ) -> Answer {
        self.send_from(None, cookie, method, path, org, body).await
    }

    /// As a browser at this address.
    pub async fn send_from(
        &self,
        origin: Option<&str>,
        cookie: &str,
        method: &str,
        path: &str,
        org: Option<&str>,
        body: Value,
    ) -> Answer {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::COOKIE, cookie)
            .header(header::CONTENT_TYPE, "application/json")
            .header("X-BillCraft-Admin", "1");
        if let Some(org) = org {
            request = request.header("X-Org", org);
        }
        if let Some(origin) = origin {
            request = request.header(header::ORIGIN, origin);
        }
        let request = request.body(Body::from(body.to_string())).unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let cookie = response.headers().get(header::SET_COOKIE);
        let cookie = cookie.map(|cookie| cookie.to_str().unwrap());
        let cookie = cookie.map(|cookie| cookie.split(';').next().unwrap().to_owned());
        let body = axum::body::to_bytes(response.into_body(), 1 << 20).await;
        let body = serde_json::from_slice(&body.unwrap()).unwrap_or_default();
        Answer {
            status,
            body,
            cookie,
        }
    }

    async fn try_sign_in(&self, name: &str, password: &str) -> Answer {
        let body = json!({"name": name, "password": password});
        self.send("", "POST", "/api/login", None, body).await
    }

    /// Signs in and turns codes on, as administrators have to.
    pub async fn sign_in_secured(&self, name: &str) -> String {
        let cookie = self.sign_in(name).await;
        self.use_codes(&cookie).await;
        cookie
    }

    pub async fn sign_in(&self, name: &str) -> String {
        let password = if name.is_empty() {
            "server"
        } else {
            "long enough"
        };
        let answer = self.try_sign_in(name, password).await;
        assert_eq!(answer.status, StatusCode::OK, "{name}");
        answer.cookie.unwrap()
    }

    pub async fn get(&self, cookie: &str, path: &str) -> Answer {
        self.send(cookie, "GET", path, None, Value::Null).await
    }
}

#[tokio::test]
async fn people_sign_in_with_their_name_beside_the_server_password() {
    let server = Server::new(Some("server"));
    let auth = server.get("", "/api/auth").await.body;
    assert_eq!(
        auth,
        json!({"required": true, "signedIn": false, "role": null, "people": false, "serverPassword": true, "passkeys": false, "needsAdministrator": false, "needsSecondStep": false})
    );
    // Clients that know no names, such as an older page, still sign in.
    let old = json!({"password": "server"});
    let old = server.send("", "POST", "/api/login", None, old).await;
    assert_eq!(old.status, StatusCode::OK);
    server.add("Ánna Editor", "editor", &["second"]);
    let auth = server.get("", "/api/auth").await.body;
    assert_eq!(auth["people"], true);
    for (name, password) in [
        ("Ánna Editor", "server"),
        ("Ánna Editor", ""),
        ("Nobody", "long enough"),
        ("", "long enough"),
        ("", ""),
    ] {
        let answer = server.try_sign_in(name, password).await;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{name}");
        assert_eq!(answer.cookie, None);
    }
    let cookie = server.sign_in(" ánna editor ").await;
    let state = server.get(&cookie, "/api/state").await.body;
    assert_eq!(state["person"]["name"], "Ánna Editor");
    assert_eq!(state["role"], "editor");
    // The server password alone shows nothing.
    let setup = server.sign_in("").await;
    let state = server.get(&setup, "/api/state").await;
    assert_eq!(state.status, StatusCode::FORBIDDEN);
    assert_eq!(state.body["needsAdministrator"], true);
}

#[tokio::test]
async fn people_only_see_their_organizations() {
    let server = Server::new(Some("server"));
    server.add("Reader", "reader", &["second"]);
    let cookie = server.sign_in("Reader").await;
    // Without a choice, or with one that is not theirs, reading shows their own.
    for org in [None, Some("first"), Some("second")] {
        let get = |path| server.send(&cookie, "GET", path, org, Value::Null);
        let state = get("/api/state").await.body;
        assert_eq!(state["orgId"], "second");
        assert_eq!(state["organizations"].as_array().unwrap().len(), 1);
        let documents = get("/api/documents").await.body;
        assert_eq!(documents.as_array().unwrap().len(), 1);
        assert_eq!(documents[0]["id"], "doc-second");
    }
    let orgs = server.get(&cookie, "/api/orgs").await.body;
    assert_eq!(orgs.as_array().unwrap().len(), 1);
    assert_eq!(orgs[0]["id"], "second");
    let pdf = |org: &str| format!("/api/documents/doc-{org}/pdf");
    assert_eq!(
        server.get(&cookie, &pdf("second")).await.status,
        StatusCode::OK
    );
    for path in [pdf("first"), "/api/documents/doc-first/text".into()] {
        let answer = server.get(&cookie, &path).await;
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{path}");
    }
    let zip = json!({"ids": ["doc-first"]});
    let zip = server.send(&cookie, "POST", "/api/documents/zip", None, zip);
    assert_eq!(zip.await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_role_limits_what_a_person_can_do() {
    let server = Server::new(Some("server"));
    server.add("Reader", "reader", &["first"]);
    server.add("Editor", "editor", &["first"]);
    server.add("Admin", "admin", &[]);
    let reader = server.sign_in("Reader").await;
    let editor = server.sign_in("Editor").await;
    let admin = server.sign_in_secured("Admin").await;
    let accept = json!({"ids": ["doc-first"], "status": "accepted"});
    let theme = json!({"theme": "dark"});
    for (cookie, edits, manages) in [
        (&reader, false, false),
        (&editor, true, false),
        (&admin, true, true),
    ] {
        let expected = |allowed| match allowed {
            true => StatusCode::OK,
            false => StatusCode::FORBIDDEN,
        };
        let send = |method, path, body| server.send(cookie, method, path, Some("first"), body);
        let answer = send("POST", "/api/documents/status", accept.clone()).await;
        assert_eq!(answer.status, expected(edits));
        for (method, path, body) in [
            ("PUT", "/api/settings", theme.clone()),
            ("GET", "/api/people", Value::Null),
            ("GET", "/api/credentials", Value::Null),
            ("GET", "/api/plugin-sources", Value::Null),
        ] {
            let answer = send(method, path, body).await;
            assert_eq!(answer.status, expected(manages), "{method} {path}");
        }
        let settings = send("GET", "/api/settings", Value::Null).await.body;
        assert_eq!(settings.get("smtp").is_some(), manages);
        assert_eq!(settings.get("mcp").is_some(), manages);
        let integrations = send("GET", "/api/integrations", Value::Null).await.body;
        assert_eq!(integrations.as_array().unwrap().len(), 1);
        assert_eq!(integrations[0].get("email").is_some(), manages);
        let destinations = send("GET", "/api/destinations", Value::Null).await.body;
        assert_eq!(destinations[0]["name"], "Folder");
        assert_eq!(destinations[0].get("fields").is_some(), manages);
    }
    // An editor cannot write into an organization that they do not see.
    for (org, ids) in [("second", "doc-second"), ("first", "doc-second")] {
        let body = json!({"ids": [ids], "status": "ignored"});
        let path = "/api/documents/status";
        let answer = server.send(&editor, "POST", path, Some(org), body).await;
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{org}");
    }
}

#[tokio::test]
async fn runs_of_other_organizations_stay_hidden() {
    let server = Server::new(Some("server"));
    server.add("Editor", "editor", &["first"]);
    let editor = server.sign_in("Editor").await;
    let run = json!({"id": "run", "org_id": "second", "started_at": "2026-11-17T12:00:00Z", "mode": "ready", "trigger": "manual", "new_documents": 0, "items": []});
    let run: RunRecord = serde_json::from_value(run).unwrap();
    server.app.store.update(|s| s.runs = vec![run.clone()]);
    *server.app.current.lock().unwrap() = Some(run);
    let answer = server.get(&editor, "/api/run").await.body;
    assert_eq!(answer, json!({"run": null, "running": false}));
    assert_eq!(server.get(&editor, "/api/runs").await.body, json!([]));
    let stop = server.send(&editor, "POST", "/api/run/stop", None, Value::Null);
    assert_eq!(stop.await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_scheduled_run_shows_each_organization_its_own_part() {
    let server = Server::new(Some("server"));
    server.add("Editor", "editor", &["first"]);
    let editor = server.sign_in("Editor").await;
    let item = |org: &str, new: usize| json!({"integration_id": format!("mail-{org}"), "name": org, "status": "skipped", "reason": "Needs sign-in", "log": ["secret"], "found": 9, "new": new});
    let run = json!({"id": "run", "org_id": "", "started_at": "2026-11-17T12:00:00Z", "mode": "smart", "trigger": "schedule", "new_documents": 7, "items": [item("first", 2), item("second", 5)]});
    let run: RunRecord = serde_json::from_value(run).unwrap();
    server.app.store.update(|s| s.runs = vec![run.clone()]);
    let runs = server.get(&editor, "/api/runs").await.body;
    let latest = server.get(&editor, "/api/run").await.body;
    assert_eq!(latest["running"], false);
    *server.app.current.lock().unwrap() = Some(run);
    let current = server.get(&editor, "/api/run").await.body;
    assert_eq!(current["running"], true);
    for run in [&runs[0], &latest["run"], &current["run"]] {
        assert_eq!(run["new_documents"], 2);
        assert_eq!(run["items"].as_array().unwrap().len(), 1);
        assert_eq!(run["items"][0]["name"], "first");
        assert_eq!(run["items"][0]["reason"], "Needs sign-in");
        assert!(run["items"][0].get("log").is_none());
        // The page offers no stop button for a run of all organizations.
        assert_eq!(run["org_id"], "");
    }
    let stop = server.send(&editor, "POST", "/api/run/stop", None, Value::Null);
    assert_eq!(stop.await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn administrators_see_which_organization_waits_for_a_sign_in() {
    let server = Server::new(Some("server"));
    server.add("Admin", "admin", &[]);
    server.add("Editor", "editor", &["first"]);
    server.app.store.update(|s| {
        s.integrations[1].last_run.status = "needs_sign_in".into();
    });
    let admin = server.sign_in_secured("Admin").await;
    let orgs = server.get(&admin, "/api/orgs").await.body;
    let collector = |org: &str, waits: bool| json!([{"id": format!("mail-{org}"), "name": "Mail", "needs_sign_in": waits}]);
    assert_eq!(orgs[0]["collectors"], collector("first", false));
    assert_eq!(orgs[1]["collectors"], collector("second", true));
    let editor = server.sign_in("Editor").await;
    let orgs = server.get(&editor, "/api/orgs").await.body;
    assert_eq!(orgs.as_array().unwrap().len(), 1);
    assert!(orgs[0].get("collectors").is_none());
}

#[tokio::test]
async fn a_new_password_ends_the_other_sessions() {
    let server = Server::new(Some("server"));
    let id = server.add("Admin", "admin", &[]);
    let own = server.sign_in("Admin").await;
    let (_, _, codes) = server.use_codes(&own).await;
    let sign_in = async |password, code: &str| {
        let body = json!({"name": "Admin", "password": password, "code": code});
        let answer = server.send("", "POST", "/api/login", None, body).await;
        answer.cookie.unwrap()
    };
    let other = sign_in("long enough", &codes[0]).await;
    let path = format!("/api/people/{id}");
    let input = json!({"name": "Admin", "role": "admin", "password": "another password"});
    let changed = server.send(&own, "PATCH", &path, None, input).await;
    assert_eq!(changed.status, StatusCode::OK);
    assert!(changed.body.get("stamp").is_none());
    let status = |cookie| server.get(cookie, "/api/people");
    assert_eq!(status(&own).await.status, StatusCode::OK);
    assert_eq!(status(&other).await.status, StatusCode::UNAUTHORIZED);
    // A change without a new password keeps everyone signed in.
    let other = sign_in("another password", &codes[1]).await;
    let input = json!({"name": "Administrator", "role": "admin"});
    let changed = server.send(&own, "PATCH", &path, None, input).await;
    assert_eq!(changed.status, StatusCode::OK);
    assert_eq!(status(&other).await.status, StatusCode::OK);
}

#[tokio::test]
async fn plugins_say_little_to_people_without_the_settings() {
    let server = Server::new(Some("server"));
    server.add("Reader", "reader", &["first"]);
    server.app.store.update(|s| {
        let plugin = json!({"id": "shop", "name": "Shop", "homepage": "https://shop.example.com", "file_path": "/private/shop.json", "source_url": "https://private.example.com", "definition": {"id": "shop", "name": "Shop", "startUrl": "https://shop.example.com/private", "translations": {"de": {"A": "B"}}}, "updated_at": "2026-11-17T12:00:00Z"});
        s.install_everywhere(serde_json::from_value(plugin).unwrap());
    });
    let cookie = server.sign_in("Reader").await;
    let plugins = server.get(&cookie, "/api/plugins").await.body;
    let mut found = plugins.as_array().unwrap().iter();
    let shop = found.find(|plugin| plugin["id"] == "shop").unwrap();
    assert_eq!(shop["homepage"], "https://shop.example.com");
    assert_eq!(shop["definition"]["translations"]["de"]["A"], "B");
    assert!(!plugins.to_string().contains("private"), "{shop}");
}

#[tokio::test]
async fn the_browser_window_closes_when_an_administrator_loses_access() {
    let server = Server::new(Some("server"));
    let id = server.add("Admin", "admin", &[]);
    let cookie = server.sign_in("Admin").await;
    server.use_codes(&cookie).await;
    let web = Web {
        app: server.app.clone(),
        password_checks: tokio::sync::Semaphore::new(1),
        slowdown: Default::default(),
        sign_in_ceremonies: Default::default(),
        add_ceremonies: Default::default(),
        password: Some("server".into()),
        password_rescue: false,
        upload_token: None,
        notified: Default::default(),
    };
    let mut headers = HeaderMap::new();
    headers.insert(header::COOKIE, cookie.parse().unwrap());
    let left = || {
        let wait = std::time::Duration::from_millis(50);
        tokio::time::timeout(wait, administrator_left(&web, &headers))
    };
    assert!(left().await.is_err());
    let input = json!({"name": "Admin", "role": "reader"});
    let input = serde_json::from_value(input).unwrap();
    let store = &server.app.store;
    store.save_person(Some(&id), &input, true).unwrap();
    assert!(left().await.is_ok());
}

#[tokio::test]
async fn changes_to_a_person_count_at_once() {
    let server = Server::new(Some("server"));
    let id = server.add("Person", "editor", &["first"]);
    server.add("Admin", "admin", &[]);
    let admin = server.sign_in_secured("Admin").await;
    let cookie = server.sign_in("Person").await;
    let path = format!("/api/people/{id}");
    let change = |body: Value| server.send(&admin, "PATCH", &path, None, body);
    let input = json!({"name": "Person", "role": "reader", "organizations": ["second"]});
    assert_eq!(change(input).await.status, StatusCode::OK);
    let state = server.get(&cookie, "/api/state").await.body;
    assert_eq!(
        (&state["role"], &state["orgId"]),
        (&json!("reader"), &json!("second"))
    );
    // Without an organization, a person can only change their password.
    let input = json!({"name": "Person", "role": "reader"});
    assert_eq!(change(input).await.status, StatusCode::OK);
    let state = server.get(&cookie, "/api/state").await;
    assert_eq!(state.status, StatusCode::FORBIDDEN);
    let own = "/api/account/password";
    let wrong = json!({"current": "wrong", "new": "even longer than before"});
    let wrong = server.send(&cookie, "PUT", own, None, wrong).await;
    assert_eq!(wrong.status, StatusCode::FORBIDDEN);
    // A new password that is too short is not an attempt to guess the current one.
    for _ in 0..6 {
        let short = json!({"current": "long enough", "new": "short"});
        let short = server.send(&cookie, "PUT", own, None, short).await;
        assert_eq!(short.status, StatusCode::BAD_REQUEST);
    }
    let second_device = server.sign_in("Person").await;
    let language = |code| json!({ "language": code });
    let choose = |code| {
        server.send(
            &cookie,
            "PUT",
            "/api/account/language",
            None,
            language(code),
        )
    };
    assert_eq!(choose("de").await.status, StatusCode::OK);
    assert_eq!(choose("<b>").await.status, StatusCode::BAD_REQUEST);
    let saved = server.app.store.person(&id).unwrap().unwrap();
    assert_eq!(saved.language, "de");
    let guide = |version: &str| {
        let seen = json!({ "version": version });
        server.send(&cookie, "PUT", "/api/account/guide", None, seen)
    };
    assert_eq!(guide("2.17.0").await.status, StatusCode::OK);
    for wrong in ["", "2.17", "2.17.x", "2.17.0.1", "2..0"] {
        assert_eq!(guide(wrong).await.status, StatusCode::BAD_REQUEST);
    }
    let saved = server.app.store.person(&id).unwrap().unwrap();
    assert_eq!(saved.guide, "2.17.0");
    let new = json!({"current": "long enough", "new": "even longer than before"});
    let new = server.send(&cookie, "PUT", own, None, new).await;
    assert_eq!(new.status, StatusCode::OK);
    // Other devices are signed out, this one is not.
    let state = server.get(&second_device, "/api/state").await;
    assert_eq!(state.status, StatusCode::UNAUTHORIZED);
    let state = server.get(&cookie, "/api/state").await;
    assert_eq!(state.status, StatusCode::FORBIDDEN);
    let removed = server.send(&admin, "DELETE", &path, None, Value::Null);
    assert_eq!(removed.await.status, StatusCode::OK);
    let state = server.get(&cookie, "/api/state").await;
    assert_eq!(state.status, StatusCode::UNAUTHORIZED);
    let old = server
        .try_sign_in("Person", "even longer than before")
        .await;
    assert_eq!(old.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_server_with_people_never_opens_up() {
    // The server password was removed after people got access.
    let server = Server::new(None);
    let open = server.get("", "/api/state").await;
    assert_eq!(open.status, StatusCode::OK);
    // Nobody can be added while everyone can open the server.
    let input = json!({"name": "Admin", "role": "admin", "password": "long enough"});
    let added = server.send("", "POST", "/api/people", None, input).await;
    assert_eq!(added.status, StatusCode::UNAUTHORIZED);
    let id = server.add("Admin", "admin", &[]);
    assert_eq!(
        server.get("", "/api/state").await.status,
        StatusCode::UNAUTHORIZED
    );
    let empty = server.try_sign_in("", "").await;
    assert_eq!(empty.status, StatusCode::UNAUTHORIZED);
    let admin = server.sign_in_secured("Admin").await;
    // The last administrator has to stay.
    let path = format!("/api/people/{id}");
    let removed = server.send(&admin, "DELETE", &path, None, Value::Null);
    assert_eq!(removed.await.status, StatusCode::BAD_REQUEST);
    let input = json!({"name": "Admin", "role": "editor", "all_organizations": true});
    let changed = server.send(&admin, "PATCH", &path, None, input).await;
    assert_eq!(changed.status, StatusCode::BAD_REQUEST);
    let people = server.get(&admin, "/api/people").await.body;
    assert_eq!(people["server_password"], false);
    assert_eq!(people["people"][0]["role"], "admin");
    assert!(!people.to_string().contains("argon2"));
}

#[test]
fn names_and_passwords_are_checked() {
    let server = Server::new(Some("server"));
    let save = |input: Value| {
        let input = serde_json::from_value(input).unwrap();
        server.app.store.save_person(None, &input, true)
    };
    let person = |name: &str, password: &str, org: &str| {
        save(json!({"name": name, "role": "reader", "organizations": [org], "password": password}))
    };
    assert!(person("Anna", "long enough", "first").is_ok());
    assert!(person(" ANNA ", "long enough", "first").is_err());
    assert!(person(" ", "long enough", "first").is_err());
    assert!(person("Ben", "short", "first").is_err());
    assert!(person("Ben", "long enough", "unknown").is_err());
    assert!(save(json!({"name": "Ben", "role": "reader"})).is_err());
    assert_eq!(server.app.store.people().unwrap().len(), 1);
}

#[test]
fn people_of_an_earlier_version_have_no_language_yet_and_only_see_what_is_new() {
    let server = Server::new(None);
    let id = server.add("Person", "reader", &["first"]);
    let store = &server.app.store;
    let older = "ALTER TABLE people DROP COLUMN language;
        ALTER TABLE people DROP COLUMN guide;";
    store.db.lock().unwrap().execute_batch(older).unwrap();
    crate::database::open(&store.dir, crate::secrets::Keys::None).unwrap();
    let person = store.person(&id).unwrap().unwrap();
    assert_eq!((&*person.language, &*person.guide), ("", "2.16.0"));
    // New people still get the welcome guide.
    let id = server.add("New", "reader", &["first"]);
    assert_eq!(store.person(&id).unwrap().unwrap().guide, "");
}

#[tokio::test]
async fn an_editor_manages_the_settings_that_they_have_a_right_to() {
    let server = Server::new(Some("server"));
    let rights = ["tags:change", "mappings:read", "organizations:change"];
    let id = server.add_with_rights("Advanced", "editor", &["first"], &rights);
    server.add("Editor", "editor", &["first"]);
    server.add("Admin", "admin", &[]);
    let advanced = server.sign_in("Advanced").await;
    let editor = server.sign_in("Editor").await;
    let admin = server.sign_in_secured("Admin").await;
    let state = server.get(&advanced, "/api/state").await.body;
    assert_eq!(
        state["rights"],
        json!([
            "tags:change",
            "mappings:read",
            "organizations:read",
            "organizations:change"
        ])
    );
    let state = server.get(&editor, "/api/state").await.body;
    assert_eq!(state["rights"], json!([]));

    let (ok, no) = (StatusCode::OK, StatusCode::FORBIDDEN);
    let vat = json!({"vat_number": "ATU1"});
    for (method, path, body, with, without) in [
        ("POST", "/api/tags", json!({"name": "House"}), ok, no),
        (
            "POST",
            "/api/tagging-rules/order",
            json!({"ids": []}),
            no,
            no,
        ),
        ("GET", "/api/erp-sync", Value::Null, ok, no),
        (
            "POST",
            "/api/erp-sync/check",
            json!({"revision": "x"}),
            no,
            no,
        ),
        ("PATCH", "/api/orgs/first", vat.clone(), ok, no),
        (
            "PATCH",
            "/api/orgs/first",
            json!({"export_pattern": {}}),
            no,
            no,
        ),
        ("DELETE", "/api/orgs/first", Value::Null, no, no),
        ("PUT", "/api/settings", json!({"theme": "dark"}), no, no),
        ("GET", "/api/people", Value::Null, no, no),
        ("GET", "/api/backup", Value::Null, no, no),
        ("GET", "/api/erp-connection", Value::Null, no, no),
        (
            "POST",
            "/api/integrations",
            json!({"kind": "email"}),
            no,
            no,
        ),
    ] {
        let first = Some("first");
        let answer = server.send(&advanced, method, path, first, body.clone());
        assert_eq!(answer.await.status, with, "{method} {path}");
        let answer = server.send(&editor, method, path, first, body);
        assert_eq!(answer.await.status, without, "{method} {path}");
    }

    // Another organization stays closed, whatever the address says.
    for org in [None, Some("first")] {
        let other = server.send(&advanced, "PATCH", "/api/orgs/second", org, vat.clone());
        assert_eq!(other.await.status, StatusCode::BAD_REQUEST);
    }
    let orgs = server.app.store.read(|s| s.organizations.clone());
    assert_eq!((&*orgs[0].vat_number, &*orgs[1].vat_number), ("ATU1", ""));
    let seen = server.get(&advanced, "/api/orgs").await.body;
    assert_eq!(seen.as_array().unwrap().len(), 1);
    assert_eq!(seen[0]["vat_number"], "ATU1");
    assert!(seen[0].get("payment_ocr").is_none());
    assert!(seen[0].get("export_pattern").is_none());
    let seen = server.get(&editor, "/api/orgs").await.body;
    assert!(seen[0].get("vat_number").is_none());

    // Whoever adds an organization sees it. Others do not.
    let new = json!({"name": "New"});
    let new = server.send(&advanced, "POST", "/api/orgs", None, new).await;
    assert_eq!(new.status, ok);
    let count = async |cookie| {
        let orgs = server.get(cookie, "/api/orgs").await.body;
        orgs.as_array().unwrap().len()
    };
    assert_eq!(count(&advanced).await, 2);
    assert_eq!(count(&editor).await, 1);

    // Another role ends the rights, and they do not come back with the earlier role.
    let path = format!("/api/people/{id}");
    for role in ["reader", "editor"] {
        let given = if role == "reader" {
            json!(rights)
        } else {
            json!([])
        };
        let input =
            json!({"name": "Advanced", "role": role, "organizations": ["first"], "rights": given});
        let changed = server.send(&admin, "PATCH", &path, None, input).await;
        assert_eq!(changed.body["rights"], json!([]), "{role}");
        let tag = json!({"name": "Garden"});
        let refused = server.send(&advanced, "POST", "/api/tags", None, tag);
        assert_eq!(refused.await.status, no);
    }
    let input = json!({"name": "Advanced", "role": "editor", "organizations": ["first"], "rights": ["people:change"]});
    let changed = server.send(&admin, "PATCH", &path, None, input).await;
    assert_eq!(changed.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn an_editor_with_the_right_manages_integrations_of_their_organizations() {
    let server = Server::new(Some("server"));
    let run = |org: &str| json!({"id": org, "org_id": org, "started_at": "2026-11-17T12:00:00Z", "mode": "smart", "trigger": "manual", "new_documents": 0, "items": [{"integration_id": format!("mail-{org}"), "name": "Mail", "status": "done", "log": ["a line"], "found": 0, "new": 0}]});
    server.app.store.update(|s| {
        s.integrations[0].email.as_mut().unwrap().password = "hunter2".into();
        s.runs = ["second", "first"].map(|org| serde_json::from_value(run(org)).unwrap()).into();
        let plugin = json!({"id": "shop", "name": "Shop", "file_path": "/private/shop.json", "definition": {"id": "shop", "name": "Shop", "startUrl": "https://shop.example.com/private", "configSchema": {"year": {"title": "Year"}}}, "updated_at": "2026-11-17T12:00:00Z"});
        s.install_everywhere(serde_json::from_value(plugin).unwrap());
    });
    server.add_with_rights("Changes", "editor", &["first"], &["integrations:change"]);
    server.add_with_rights("Reads", "editor", &["first"], &["integrations:read"]);
    server.add("Editor", "editor", &["first"]);
    let changes = server.sign_in("Changes").await;
    let reads = server.sign_in("Reads").await;
    let editor = server.sign_in("Editor").await;

    for (cookie, shown) in [(&changes, true), (&reads, true), (&editor, false)] {
        let list = server.get(cookie, "/api/integrations").await.body;
        assert_eq!(list.as_array().unwrap().len(), 1);
        assert_eq!(list[0].get("email").is_some(), shown);
        assert!(!list.to_string().contains("hunter2"));
        let runs = server.get(cookie, "/api/runs").await.body;
        assert_eq!(runs.as_array().unwrap().len(), 1);
        assert_eq!(runs[0]["items"][0].get("log").is_some(), shown);
        let plugins = server.get(cookie, "/api/plugins").await.body;
        let mut found = plugins.as_array().unwrap().iter();
        let shop = found.find(|plugin| plugin["id"] == "shop").unwrap();
        assert_eq!(shop["definition"].get("configSchema").is_some(), shown);
        assert!(!plugins.to_string().contains("private"));
    }

    let (ok, bad) = (StatusCode::OK, StatusCode::BAD_REQUEST);
    let (no, missing) = (StatusCode::FORBIDDEN, StatusCode::NOT_FOUND);
    let name = json!({"name": "Post"});
    let (click, open) = (
        json!({"kind": "click"}),
        json!({"kind": "navigate", "text": "file:///"}),
    );
    let choice = json!({"prompt": "x", "cancel": true});
    for (method, path, body, expected) in [
        ("POST", "/api/integrations", json!({"kind": "email"}), ok),
        ("PATCH", "/api/integrations/mail-first", name.clone(), ok),
        ("PATCH", "/api/integrations/mail-second", name, missing),
        (
            "DELETE",
            "/api/integrations/mail-second",
            Value::Null,
            missing,
        ),
        (
            "POST",
            "/api/integrations/mail-second/test-sign-in",
            Value::Null,
            missing,
        ),
        (
            "POST",
            "/api/integrations/mail-second/choose",
            choice.clone(),
            missing,
        ),
        (
            "POST",
            "/api/integrations/mail-first/choose",
            choice,
            StatusCode::CONFLICT,
        ),
        ("GET", "/api/live/mail-second/screen", Value::Null, missing),
        (
            "POST",
            "/api/live/mail-second/input",
            click.clone(),
            missing,
        ),
        (
            "POST",
            "/api/live/mail-second/signed-in",
            Value::Null,
            missing,
        ),
        ("POST", "/api/live/mail-first/input", click, bad),
        ("POST", "/api/live/mail-first/input", open, no),
        ("POST", "/api/live/mail-first/signed-in", Value::Null, ok),
        ("GET", "/vnc/ws", Value::Null, no),
        ("GET", "/vnc/vnc_lite.html", Value::Null, no),
        ("GET", "/api/plugin-sources", Value::Null, no),
        ("DELETE", "/api/integrations/mail-first", Value::Null, ok),
    ] {
        for cookie in [&reads, &editor] {
            let answer = server.send(cookie, method, path, None, body.clone()).await;
            assert_eq!(answer.status, no, "{method} {path}");
        }
        let answer = server.send(&changes, method, path, None, body).await;
        assert_eq!(answer.status, expected, "{method} {path}");
    }
    // The selected organization makes no difference for another one.
    let path = "/api/integrations/mail-second";
    let other = server.send(&changes, "DELETE", path, Some("second"), Value::Null);
    assert_eq!(other.await.status, missing);
}

#[tokio::test]
async fn people_stay_signed_in_after_a_restart() {
    let server = Server::new(Some("server"));
    server.add("Reader", "reader", &["first"]);
    let cookie = server.sign_in("Reader").await;
    let setup = server.sign_in("").await;
    let restarted = server.with_rescue();
    let status = async |cookie| restarted.get(cookie, "/api/auth").await.body["signedIn"].clone();
    assert_eq!(status(&cookie).await, true);
    // The server password can be another one now.
    assert_eq!(status(&setup).await, false);
}

#[tokio::test]
async fn a_sign_in_ends_when_nobody_uses_it() {
    let server = Server::new(Some("server"));
    server.add("Reader", "reader", &["first"]);
    let works = async |stay: bool, unused: i64, days: i64| {
        let body = json!({"name": "Reader", "password": "long enough", "stay": stay});
        let answer = server.send("", "POST", "/api/login", None, body).await;
        server.app.store.age_sign_ins(unused, days);
        let state = server.get(&answer.cookie.unwrap(), "/api/state").await;
        state.status == StatusCode::OK
    };
    assert!(works(true, 89, 364).await);
    assert!(!works(true, 91, 91).await);
    assert!(!works(true, 0, 366).await);
    assert!(works(false, 0, 29).await);
    assert!(!works(false, 2, 2).await);
    assert!(!works(false, 0, 31).await);
}

#[tokio::test]
async fn only_staying_signed_in_outlives_the_browser() {
    let server = Server::new(Some("server"));
    server.add("Reader", "reader", &["first"]);
    for stay in [true, false] {
        let body = json!({"name": "Reader", "password": "long enough", "stay": stay});
        let request = Request::post("/api/login")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()));
        let response = server.router.clone().oneshot(request.unwrap()).await;
        let cookie = response.unwrap().headers()[header::SET_COOKIE].clone();
        assert_eq!(cookie.to_str().unwrap().contains("Max-Age"), stay);
    }
}

#[tokio::test]
async fn people_see_and_end_their_own_sign_ins() {
    let server = Server::new(Some("server"));
    server.add("Reader", "reader", &["first"]);
    let other = server.add("Other", "reader", &["first"]);
    let path = "/api/account/sign-ins";
    let [own, second, third] = [
        server.sign_in("Reader").await,
        server.sign_in("Reader").await,
        server.sign_in("Reader").await,
    ];
    let stranger = server.sign_in("Other").await;
    let list = server.get(&own, path).await.body;
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 3);
    assert_eq!(
        (&list[0]["current"], &list[1]["current"]),
        (&json!(true), &json!(false))
    );
    assert!(list[0].get("digest").is_none());
    let end = async |cookie, id: &Value| {
        let path = format!("{path}/{}", id.as_str().unwrap());
        let ended = server.send(cookie, "DELETE", &path, None, json!({})).await;
        assert_eq!(ended.status, StatusCode::OK);
    };
    let status = async |cookie| server.get(cookie, "/api/state").await.status;
    // Nobody ends the sign-in of someone else.
    end(&stranger, &list[0]["id"]).await;
    assert_eq!(status(&own).await, StatusCode::OK);
    let mine = server.get(&second, path).await.body[0]["id"].clone();
    end(&own, &mine).await;
    assert_eq!(status(&second).await, StatusCode::UNAUTHORIZED);
    assert_eq!(status(&third).await, StatusCode::OK);
    let ended = server.send(&own, "DELETE", path, None, json!({})).await;
    assert_eq!(ended.status, StatusCode::OK);
    assert_eq!(status(&third).await, StatusCode::UNAUTHORIZED);
    assert_eq!(status(&own).await, StatusCode::OK);
    assert_eq!(status(&stranger).await, StatusCode::OK);
    // Signing in again in the same browser replaces the sign-in, and removing a person ends theirs.
    let body = json!({"name": "Reader", "password": "long enough"});
    let again = server.send(&own, "POST", "/api/login", None, body).await;
    let list = server.get(&again.cookie.unwrap(), path).await.body;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert!(server.app.store.remove_person(&other, true).unwrap());
    assert_eq!(status(&stranger).await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn the_list_leaves_out_devices_without_the_second_step() {
    let server = Server::new(Some("server"));
    server.add("Admin", "admin", &[]);
    let own = server.sign_in("Admin").await;
    let id = server.app.store.people().unwrap()[0].id.clone();
    // Both only used the password so far.
    server.sign_in("Admin").await;
    let token = own.strip_prefix("ir_session=").unwrap();
    let list = || server.app.store.sign_ins(&id, token).unwrap();
    assert_eq!(list().len(), 2);
    server.add_passkey(&own).await;
    assert_eq!(list().len(), 1);
    assert!(list()[0].current);
}
