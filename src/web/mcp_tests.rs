use super::*;
use tower::ServiceExt;

struct TestWeb {
    router: Router,
    origin: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for TestWeb {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve(router: Router) -> anyhow::Result<TestWeb> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let service = router.clone();
    let task = tokio::spawn(async move {
        axum::serve(listener, service).await.unwrap();
    });
    Ok(TestWeb {
        router,
        origin,
        task,
    })
}

#[tokio::test]
async fn mcp_requires_its_own_token_on_a_password_protected_web_server() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(dir.path())?);
    store.update(|s| s.settings.mcp_enabled = true);
    let (_, api_token) =
        store.create_api_credential("reader", &store.org("").id, vec!["read".into()])?;
    let (app, _rx) = App::new(store, true);
    crate::mcp::initialize(app.clone()).await?;
    let token = app.mcp.lock().await.status()["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let router = router_with_credentials(app, Some("password".into()), None);
    let web = serve(router.clone()).await?;
    let client = reqwest::Client::new();
    let endpoint = format!("{}/mcp", web.origin);
    let ping = json!({"jsonrpc":"2.0","id":1,"method":"ping"});
    assert_eq!(
        client
            .post(&endpoint)
            .bearer_auth(&token)
            .json(&ping)
            .send()
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .post(&endpoint)
            .bearer_auth(api_token.expose())
            .json(&ping)
            .send()
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let cookie = administrator(&router, "password").await;
    assert_eq!(
        client
            .post(&endpoint)
            .header(header::COOKIE, cookie)
            .json(&ping)
            .send()
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client
            .get(format!("{}/api/settings", web.origin))
            .bearer_auth(&token)
            .send()
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );
    // The smaller MCP body limit must survive merging into the web router's 100 MiB limit.
    assert_eq!(
        client
            .post(&endpoint)
            .bearer_auth(&token)
            .body(vec![b'x'; (2 << 20) + 1])
            .send()
            .await?
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    Ok(())
}

#[tokio::test]
async fn mcp_uses_main_server_route_and_returns_404_while_disabled() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(dir.path())?);
    let (app, _rx) = App::new(store, true);
    let router = serve(router_with_credentials(app, None, None)).await?;
    for method in ["POST", "GET", "DELETE"] {
        let response = router
            .router
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method(method)
                    .uri("/mcp")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    let (_, mut config) = settings(&router, None).await;
    config["mcp_enabled"] = json!(true);
    assert_eq!(settings(&router, Some(config)).await.0, StatusCode::OK);
    let (_, config) = settings(&router, None).await;
    let token = config["mcp"]["token"].as_str().unwrap();
    let response = router
        .router
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("Authorization", format!("Bearer {token}"))
                .body(Body::from(
                    json!({"jsonrpc":"2.0","id":1,"method":"ping"}).to_string(),
                ))?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    Ok(())
}

async fn settings(router: &TestWeb, body: Option<Value>) -> (StatusCode, Value) {
    let request = axum::http::Request::builder().uri("/api/settings");
    let request = match body {
        Some(body) => request
            .method("PUT")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        None => request.body(Body::empty()).unwrap(),
    };
    let response = router.router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    // The rejection of a malformed body is plain text.
    let mut value: Value = serde_json::from_slice(&bytes).unwrap_or_default();
    if let Some(path) = value["mcp"]["url"].as_str().filter(|p| p.starts_with('/')) {
        value["mcp"]["url"] = json!(format!("{}{}", router.origin, path));
    }
    (status, value)
}

#[tokio::test]
async fn mcp_is_opt_in_authenticated_and_stops_when_disabled() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(dir.path())?);
    let (app, _rx) = App::new(store, true);
    let router = serve(router_with_credentials(app, None, None)).await?;
    let (_, mut config) = settings(&router, None).await;
    assert_eq!(config["mcp_enabled"], false);
    assert_eq!(config["mcp"]["running"], false);
    assert!(config["mcp"]["token"].is_null());
    assert!(config.get("mcp_port").is_none());
    assert!(!dir.path().join("mcp-token").exists());
    config["mcp_enabled"] = json!(true);
    let response = settings(&router, Some(config)).await;
    assert_eq!(response.0, StatusCode::OK, "{}", response.1);
    let (_, mut config) = settings(&router, None).await;
    assert_eq!(config["mcp"]["running"], true);
    let url = config["mcp"]["url"].as_str().unwrap().to_owned();
    let token = config["mcp"]["token"].as_str().unwrap().to_owned();
    let client = reqwest::Client::new();
    let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1"}}});
    assert_eq!(
        client.post(&url).json(&init).send().await?.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client
            .post(&url)
            .bearer_auth(&token)
            .header("Origin", "https://evil.example")
            .json(&init)
            .send()
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    let response: Value = client
        .post(&url)
        .bearer_auth(&token)
        .json(&init)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(
        response["result"]["serverInfo"]["name"],
        "billcraft-plugins"
    );
    assert_eq!(
        client
            .post(&url)
            .bearer_auth(&token)
            .header("MCP-Protocol-Version", "invalid")
            .json(&init)
            .send()
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );
    let response: Value = client
        .post(&url)
        .bearer_auth(&token)
        .json(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
        .send()
        .await?
        .json()
        .await?;
    let names: Vec<_> = response["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(names.contains(&"browser_evaluate"));
    assert!(names.contains(&"plugin_save"));
    let response: Value = client.post(&url).bearer_auth(&token).json(&json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"browser_evaluate","arguments":{"integration_id":"missing","expression":"1+1"}}})).send().await?.json().await?;
    assert_eq!(response["result"]["isError"], true);
    assert_eq!(
        client.get(&url).bearer_auth(&token).send().await?.status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
    let notification = client
        .post(&url)
        .bearer_auth(&token)
        .json(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .send()
        .await?;
    assert_eq!(notification.status(), StatusCode::ACCEPTED);
    assert!(notification.bytes().await?.is_empty());
    // Saving unrelated settings keeps the current listener and client connection details.
    assert_eq!(
        settings(&router, Some(config.clone())).await.0,
        StatusCode::OK
    );
    assert_eq!(settings(&router, None).await.1["mcp"]["url"], url);
    config["mcp_enabled"] = json!(false);
    assert_eq!(settings(&router, Some(config)).await.0, StatusCode::OK);
    assert_eq!(settings(&router, None).await.1["mcp"]["running"], false);
    assert_eq!(
        client
            .post(&url)
            .bearer_auth(&token)
            .json(&init)
            .send()
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    assert!(client
        .get(format!("{}/healthz", router.origin))
        .send()
        .await?
        .status()
        .is_success());
    // Re-enabling retains the token and URL; no listener is restarted.
    let (_, mut config) = settings(&router, None).await;
    config["mcp_enabled"] = json!(true);
    assert_eq!(settings(&router, Some(config)).await.0, StatusCode::OK);
    let (_, config) = settings(&router, None).await;
    assert_eq!(config["mcp"]["token"], token);
    assert_eq!(config["mcp"]["url"], url);
    assert_eq!(
        client
            .post(&url)
            .bearer_auth(token)
            .json(&init)
            .send()
            .await?
            .status(),
        StatusCode::OK
    );
    Ok(())
}

async fn rpc(client: &reqwest::Client, config: &Value, name: &str, arguments: Value) -> Value {
    client.post(config["mcp"]["url"].as_str().unwrap())
        .bearer_auth(config["mcp"]["token"].as_str().unwrap())
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}}))
        .send().await.unwrap().json().await.unwrap()
}

fn tool_value(response: &Value) -> Value {
    assert_eq!(response["result"]["isError"], false, "{response}");
    serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn mcp_plugin_edits_are_validated_and_persisted() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(dir.path())?);
    let (app, _rx) = App::new(store.clone(), true);
    let router = serve(router_with_credentials(app.clone(), None, None)).await?;
    let (_, mut config) = settings(&router, None).await;
    config["mcp_enabled"] = json!(true);
    assert_eq!(settings(&router, Some(config)).await.0, StatusCode::OK);
    let (_, config) = settings(&router, None).await;
    let client = reqwest::Client::new();
    let invalid = rpc(
        &client,
        &config,
        "plugin_save",
        json!({"definition":{"id":"broken"}}),
    )
    .await;
    assert_eq!(invalid["result"]["isError"], true);
    assert!(!store.read(|s| s
        .plugins
        .iter()
        .any(|p| package::is_collector(&p.definition))));
    let mut definition = crate::plugin::example_plugin();
    let validate = |definition: Value| {
        rpc(
            &client,
            &config,
            "plugin_validate",
            json!({"definition":definition}),
        )
    };
    let valid = tool_value(&validate(definition.clone()).await);
    assert_eq!(valid["valid"], true);
    assert!(valid.get("warning").is_none());
    let mut reserved = definition.clone();
    reserved["id"] = json!("billcraft-email");
    let warned = tool_value(&validate(reserved).await);
    assert_eq!(warned["valid"], true);
    assert!(warned["warning"].as_str().unwrap().contains("is reserved"));
    let created = tool_value(
        &rpc(
            &client,
            &config,
            "plugin_save",
            json!({"definition":definition}),
        )
        .await,
    );
    let id = created["id"].as_str().unwrap();
    definition["name"] = json!("Fixed portal");
    tool_value(
        &rpc(
            &client,
            &config,
            "plugin_save",
            json!({"plugin_id":id,"definition":definition}),
        )
        .await,
    );
    let read = tool_value(&rpc(&client, &config, "plugin_get", json!({"plugin_id":id})).await);
    assert_eq!(read["definition"]["name"], "Fixed portal");
    assert_eq!(
        store.read(|s| s.plugins.iter().find(|p| p.id == id).unwrap().name.clone()),
        "Fixed portal"
    );
    *app.current.lock().unwrap() = Some(RunRecord {
        id: "active-run".into(),
        org_id: String::new(),
        started_at: Utc::now(),
        finished_at: None,
        mode: "force".into(),
        trigger: "manual".into(),
        new_documents: 0,
        items: vec![],
    });
    definition["name"] = json!("Unsafe edit during run");
    let blocked = rpc(
        &client,
        &config,
        "plugin_save",
        json!({"plugin_id":id,"definition":definition}),
    )
    .await;
    assert_eq!(blocked["result"]["isError"], true);
    assert_eq!(
        store.read(|s| s.plugins.iter().find(|p| p.id == id).unwrap().name.clone()),
        "Fixed portal"
    );
    app.current.lock().unwrap().take();
    // With several organizations, a plugin needs the one that it belongs to.
    store.update(|s| {
        let mut other = s.organizations[0].clone();
        other.id = "other".into();
        s.organizations.push(other);
    });
    definition["name"] = json!("Other portal");
    let mut ask = json!({"definition":definition});
    let unclear = rpc(&client, &config, "plugin_save", ask.clone()).await;
    let message = unclear["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        message.contains("Add org_id") && message.contains("other ("),
        "{message}"
    );
    ask["org_id"] = json!("other");
    let other = tool_value(&rpc(&client, &config, "plugin_save", ask).await);
    assert_eq!(
        (&other["id"], &other["org_id"]),
        (&json!(id), &json!("other"))
    );
    let ask = json!({"plugin_id":id,"org_id":store.org("").id});
    let first = tool_value(&rpc(&client, &config, "plugin_get", ask).await);
    assert_eq!(first["name"], "Fixed portal");
    let listed = tool_value(&rpc(&client, &config, "plugin_list", json!({})).await);
    let listed = listed.as_array().unwrap().iter();
    assert_eq!(listed.filter(|p| p["id"] == id).count(), 2);
    let unknown = rpc(&client, &config, "not_a_tool", json!({})).await;
    assert_eq!(unknown["error"]["code"], -32602);
    let invalid_args = rpc(
        &client,
        &config,
        "plugin_save",
        json!({"definition":"wrong type"}),
    )
    .await;
    assert_eq!(invalid_args["error"]["code"], -32602);
    Ok(())
}

#[tokio::test]
async fn mcp_startup_respects_persisted_enablement_and_reuses_private_token() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(dir.path())?);
    let (app, _rx) = App::new(store.clone(), true);
    crate::mcp::initialize(app.clone()).await?;
    assert_eq!(app.mcp.lock().await.status()["running"], false);
    assert!(!dir.path().join("mcp-token").exists());
    // Existing settings may still contain the former separate port. It is ignored
    // while enablement and the stable token survive an upgrade/restart.
    let mut legacy = store.read(|s| json!(s.settings));
    legacy["mcp_enabled"] = json!(true);
    legacy["mcp_port"] = json!(8979);
    let migrated: Settings = serde_json::from_value(legacy)?;
    assert!(serde_json::to_value(&migrated)?.get("mcp_port").is_none());
    store.update(|s| s.settings = migrated);
    crate::mcp::initialize(app.clone()).await?;
    let token = app.mcp.lock().await.status()["token"].clone();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(dir.path().join("mcp-token"))?
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    drop(app);
    drop(store);
    let store = Arc::new(crate::store::Store::open(dir.path())?);
    let (app, _rx) = App::new(store, true);
    crate::mcp::initialize(app.clone()).await?;
    assert_eq!(app.mcp.lock().await.status()["running"], true);
    assert_eq!(app.mcp.lock().await.status()["token"], token);
    Ok(())
}

#[tokio::test]
async fn mcp_bad_token_file_does_not_save_enabled_settings() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(dir.path())?);
    let (app, _rx) = App::new(store, true);
    let router = serve(router_with_credentials(app, None, None)).await?;
    std::fs::write(dir.path().join("mcp-token"), "invalid")?;
    let (_, mut config) = settings(&router, None).await;
    config["mcp_enabled"] = json!(true);
    assert_eq!(
        settings(&router, Some(config)).await.0,
        StatusCode::BAD_REQUEST
    );
    let (_, config) = settings(&router, None).await;
    assert_eq!(config["mcp_enabled"], false);
    assert_eq!(config["mcp"]["running"], false);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn mcp_live_browser_evaluates_interacts_and_returns_images() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(dir.path())?);
    let (app, _rx) = App::new(store, true);
    let browser =
        Arc::new(crate::cdp::Browser::launch(&dir.path().join("browser"), true, None, None).await?);
    browser.eval("document.body.innerHTML = '<input id=account><button id=go onclick=\"document.title=123\">Go</button>'").await?;
    app.live
        .lock()
        .unwrap()
        .insert("test-integration".into(), browser.clone());
    let router = serve(router_with_credentials(app.clone(), None, None)).await?;
    let (_, mut config) = settings(&router, None).await;
    config["mcp_enabled"] = json!(true);
    assert_eq!(settings(&router, Some(config)).await.0, StatusCode::OK);
    let (_, config) = settings(&router, None).await;
    let client = reqwest::Client::new();
    let list = tool_value(&rpc(&client, &config, "browser_list", json!({})).await);
    assert_eq!(list[0]["integration_id"], "test-integration");
    tool_value(&rpc(&client, &config, "browser_evaluate", json!({"integration_id":"test-integration","expression":"document.querySelector('#account').focus(); true"})).await);
    tool_value(
        &rpc(
            &client,
            &config,
            "browser_input",
            json!({"integration_id":"test-integration","action":"text","text":"ACME"}),
        )
        .await,
    );
    assert_eq!(
        browser
            .eval("document.querySelector('#account').value")
            .await?,
        "ACME"
    );
    let result = tool_value(&rpc(&client, &config, "browser_evaluate", json!({"integration_id":"test-integration","expression":"document.querySelector('#go').click(); document.title"})).await);
    assert_eq!(result, "123");
    let image = rpc(
        &client,
        &config,
        "browser_screenshot",
        json!({"integration_id":"test-integration"}),
    )
    .await;
    assert_eq!(image["result"]["isError"], false);
    assert_eq!(image["result"]["content"][0]["mimeType"], "image/jpeg");
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(image["result"]["content"][0]["data"].as_str().unwrap())?;
    assert_eq!(&bytes[..2], &[0xff, 0xd8]);
    // Disabling also cancels a tool call on an already accepted connection.
    let pending = tokio::spawn(client.post(config["mcp"]["url"].as_str().unwrap())
        .bearer_auth(config["mcp"]["token"].as_str().unwrap())
        .json(&json!({"jsonrpc":"2.0","id":99,"method":"tools/call","params":{"name":"browser_evaluate","arguments":{"integration_id":"test-integration","expression":"window.mcpWaiting = true; new Promise(() => {})"}}})).send());
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while browser.eval("window.mcpWaiting === true").await? != true {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    config_disabled(&router, config).await;
    let cancelled = tokio::time::timeout(std::time::Duration::from_secs(5), pending).await???;
    assert_eq!(cancelled.status(), StatusCode::SERVICE_UNAVAILABLE);
    app.live.lock().unwrap().clear();
    Arc::try_unwrap(browser).ok().unwrap().close().await;
    Ok(())
}

async fn config_disabled(router: &TestWeb, mut config: Value) {
    config["mcp_enabled"] = json!(false);
    assert_eq!(settings(router, Some(config)).await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_page_saves_only_the_settings_that_changed() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(dir.path())?);
    let source = crate::model::PluginSource {
        id: "own".into(),
        name: "Own".into(),
        source_type: "http".into(),
        location: "https://plugins.example/".into(),
    };
    store.update(|state| state.settings.plugin_sources.push(source.clone()));
    let (app, _rx) = App::new(store.clone(), true);
    let router = serve(router_with_credentials(app, None, None)).await?;
    let save = |changes| settings(&router, Some(changes));
    let smtp = json!({"host": "smtp.example.com", "port": 465, "password": "marker-secret"});
    for changes in [
        json!({"smtp": smtp, "mcp_enabled": true}),
        json!({"schedule": {"every_hours": 5}}),
        json!({"schedule": {"enabled": true}}),
        json!({"theme": "dark"}),
        json!({"smtp": {"port": 587, "password": "marker-secret"}}),
        json!({"smtp": {"port": 587, "password": MASK, "from": "me@example.com"}}),
        // Only plugin sources and the desktop app change these.
        json!({"plugin_sources": [], "remote_instance_url": "https://other.example"}),
    ] {
        let (status, reply) = save(changes).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
    }
    let before = store.read(|state| state.settings.clone());
    assert!(before.mcp_enabled && before.schedule.enabled);
    assert_eq!((before.schedule.every_hours, &*before.theme), (5, "dark"));
    let smtp = &before.smtp;
    assert_eq!((&*smtp.host, smtp.port), ("smtp.example.com", 587));
    assert_eq!(smtp.password, "marker-secret");
    assert_eq!(before.remote_instance_url, "");
    assert_eq!(before.plugin_sources, [source]);

    for changes in [
        json!([]),
        json!({"mcp_enabled": "yes"}),
        json!({"theme": "light", "schedule": {"every_hours": "often"}}),
        json!({"theme": "light", "smtp": {"host": "smtp.example.com:587"}}),
        // The saved password is for another server.
        json!({"theme": "light", "smtp": {"host": "other.example.com", "password": MASK}}),
        json!({"theme": "light", "smtp": {"security": "none"}}),
    ] {
        let (status, _) = save(changes).await;
        assert!(status.is_client_error());
    }
    let after = store.read(|state| json!(state.settings));
    assert_eq!(after, json!(before));
    Ok(())
}

#[tokio::test]
async fn the_plugin_api_stays_in_the_selected_organization() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(dir.path())?);
    let org = store.org("").id;
    let (app, _) = App::new(store.clone(), true);
    let router = router_with_credentials(app, None, None);
    let call = |org: &str, method: &str, path: &str, body: Value| {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("x-org", org)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let router = router.clone();
        async move {
            let response = router.oneshot(request).await.unwrap();
            let status = response.status();
            let body = axum::body::to_bytes(response.into_body(), 1 << 20).await;
            let body = serde_json::from_slice(&body.unwrap()).unwrap_or(Value::Null);
            (status, body)
        }
    };
    let (status, other) = call(&org, "POST", "/api/orgs", json!({"name":"Other"})).await;
    assert_eq!(status, StatusCode::OK);
    let other = other["id"].as_str().unwrap();
    let own = |plugins: &Value| {
        let plugins = plugins.as_array().unwrap().iter();
        plugins.filter(|p| p["included"] == false).count()
    };
    let definition = json!({"definition": crate::plugin::example_plugin()});
    let (status, plugin) = call(&org, "POST", "/api/plugins", definition.clone()).await;
    assert_eq!(status, StatusCode::OK, "{plugin}");
    let path = format!("/api/plugins/{}", plugin["id"].as_str().unwrap());
    let counts = || async {
        let first = call(&org, "GET", "/api/plugins", Value::Null).await.1;
        let second = call(other, "GET", "/api/plugins", Value::Null).await.1;
        (own(&first), own(&second))
    };
    assert_eq!(counts().await, (1, 0), "A new organization has no plugins");
    // A request that names no organization must not guess one.
    for (method, path) in [("DELETE", path.as_str()), ("POST", "/api/plugins")] {
        let (status, refused) = call("", method, path, definition.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(refused["error"], "Choose an organization first");
    }
    assert_eq!(counts().await, (1, 0));
    let integration = json!({"plugin_id": plugin["id"]});
    let refused = call(other, "POST", "/api/integrations", integration.clone()).await;
    assert_eq!(refused.0, StatusCode::BAD_REQUEST);
    for (method, body) in [("DELETE", Value::Null), ("PUT", definition.clone())] {
        let refused = call(other, method, &path, body.clone()).await;
        assert_eq!(refused.0, StatusCode::BAD_REQUEST);
        let unknown = call("gone", method, &path, body).await;
        assert_eq!(unknown.0, StatusCode::NOT_FOUND);
    }
    let same = call(other, "POST", "/api/plugins", definition).await;
    assert_eq!((same.0, &same.1["id"]), (StatusCode::OK, &plugin["id"]));
    assert_eq!(counts().await, (1, 1));
    let used = call(other, "POST", "/api/integrations", integration).await;
    assert_eq!(used.0, StatusCode::OK);
    let deleted = call(&org, "DELETE", &path, Value::Null).await;
    assert_eq!(deleted.0, StatusCode::OK, "Another organization uses it");
    assert_eq!(counts().await, (0, 1));
    let gone = call(&org, "DELETE", &format!("/api/orgs/{other}"), Value::Null).await;
    assert_eq!(gone.0, StatusCode::OK);
    assert!(store.read(|state| state.plugins.every().is_empty()));
    Ok(())
}
