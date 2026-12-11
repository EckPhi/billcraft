use super::*;
use tower::ServiceExt;

async fn settings(router: &Router, body: Option<Value>) -> (StatusCode, Value) {
    let request = axum::http::Request::builder().uri("/api/settings");
    let request = match body {
        Some(body) => request
            .method("PUT")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        None => request.body(Body::empty()).unwrap(),
    };
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn mcp_is_opt_in_authenticated_and_stops_when_disabled() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(dir.path())?);
    let (app, _rx) = App::new(store, true);
    let router = router_with_credentials(app, None, None);
    let (_, mut config) = settings(&router, None).await;
    assert_eq!(config["mcp_enabled"], false);
    assert_eq!(config["mcp"]["running"], false);
    assert!(config["mcp"]["token"].is_null());
    assert!(!dir.path().join("mcp-token").exists());
    config["mcp_enabled"] = json!(true);
    config["mcp_port"] = json!(0);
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
    // A failed port change must leave both the old listener and saved settings intact.
    let occupied = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let mut invalid = config.clone();
    invalid["mcp_port"] = json!(occupied.local_addr()?.port());
    assert_eq!(
        settings(&router, Some(invalid)).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(settings(&router, None).await.1["mcp_port"], 0);
    assert!(client
        .post(&url)
        .bearer_auth(&token)
        .json(&init)
        .send()
        .await?
        .status()
        .is_success());
    config["mcp_enabled"] = json!(false);
    assert_eq!(settings(&router, Some(config)).await.0, StatusCode::OK);
    assert_eq!(settings(&router, None).await.1["mcp"]["running"], false);
    assert!(client
        .post(&url)
        .bearer_auth(token)
        .json(&init)
        .send()
        .await
        .is_err());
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
    let router = router_with_credentials(app.clone(), None, None);
    let (_, mut config) = settings(&router, None).await;
    config["mcp_enabled"] = json!(true);
    config["mcp_port"] = json!(0);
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
    assert_eq!(store.read(|s| s.plugins.len()), 0);
    let mut definition = crate::plugin::example_plugin();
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
    assert_eq!(store.read(|s| s.plugins[0].name.clone()), "Fixed portal");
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
    assert_eq!(store.read(|s| s.plugins[0].name.clone()), "Fixed portal");
    app.current.lock().unwrap().take();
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
    crate::mcp::start(app.clone()).await?;
    assert_eq!(app.mcp.lock().await.status()["running"], false);
    assert!(!dir.path().join("mcp-token").exists());
    store.update(|s| {
        s.settings.mcp_enabled = true;
        s.settings.mcp_port = 0;
    });
    crate::mcp::start(app.clone()).await?;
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
    crate::mcp::start(app.clone()).await?;
    assert_eq!(app.mcp.lock().await.status()["running"], true);
    assert_eq!(app.mcp.lock().await.status()["token"], token);
    Ok(())
}

#[tokio::test]
async fn mcp_bad_token_file_does_not_save_enabled_settings() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(dir.path())?);
    let (app, _rx) = App::new(store, true);
    let router = router_with_credentials(app, None, None);
    std::fs::write(dir.path().join("mcp-token"), "invalid")?;
    let (_, mut config) = settings(&router, None).await;
    config["mcp_enabled"] = json!(true);
    config["mcp_port"] = json!(0);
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
    let router = router_with_credentials(app.clone(), None, None);
    let (_, mut config) = settings(&router, None).await;
    config["mcp_enabled"] = json!(true);
    config["mcp_port"] = json!(0);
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

async fn config_disabled(router: &Router, mut config: Value) {
    config["mcp_enabled"] = json!(false);
    assert_eq!(settings(router, Some(config)).await.0, StatusCode::OK);
}
