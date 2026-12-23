use super::*;
use axum::http::{Method, Request};
use tower::ServiceExt;

async fn call(
    router: &Router,
    method: Method,
    path: &str,
    body: Value,
) -> anyhow::Result<(StatusCode, Value)> {
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))?,
        )
        .await?;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await?;
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

#[tokio::test]
async fn custom_sources_can_be_listed_edited_and_removed() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let (app, _) = App::new(store.clone(), true);
    let router = router_with_credentials(app, None, None);
    let (status, added) = call(
        &router,
        Method::POST,
        "/api/plugin-sources",
        json!({"name": "Custom", "source_type": "git", "location": "https://example.com/plugins.git"}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let path = format!("/api/plugin-sources/{}", added["id"].as_str().unwrap());
    let changed = json!({"name": "Renamed", "source_type": "git", "location": "https://example.com/updated.git"});
    let (status, updated) = call(&router, Method::PATCH, &path, changed.clone()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["id"], added["id"]);
    assert_eq!(updated["location"], changed["location"]);
    let (_, listed) = call(&router, Method::GET, "/api/plugin-sources", Value::Null).await?;
    assert_eq!(listed.as_array().unwrap().len(), 3);
    assert_eq!(listed[2], updated);
    drop(router);
    drop(store);
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let (app, _) = App::new(store, true);
    let router = router_with_credentials(app, None, None);
    let (_, listed) = call(&router, Method::GET, "/api/plugin-sources", Value::Null).await?;
    assert_eq!(listed[2], updated, "source edits must survive a restart");
    assert_eq!(
        call(&router, Method::DELETE, &path, Value::Null).await?.0,
        StatusCode::OK
    );
    let (_, listed) = call(&router, Method::GET, "/api/plugin-sources", Value::Null).await?;
    assert_eq!(listed.as_array().unwrap().len(), 2);
    assert_eq!(listed[0]["id"], "official");
    Ok(())
}

#[tokio::test]
async fn invalid_source_edits_leave_the_saved_source_unchanged() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let (app, _) = App::new(store, true);
    let router = router_with_credentials(app, None, None);
    let (_, added) = call(
        &router, Method::POST, "/api/plugin-sources",
        json!({"name": "Custom", "source_type": "git", "location": "https://example.com/plugins.git"}),
    ).await?;
    let path = format!("/api/plugin-sources/{}", added["id"].as_str().unwrap());
    for (name, location) in [
        ("", "https://example.com/new.git"),
        ("Official", "https://example.com/new.git"),
        ("Custom", "http://example.com/new.git"),
        ("Custom", "https://user:secret@example.com/new.git"),
        ("Custom", "https://github.com/invoiceradar/plugins.git"),
    ] {
        assert_eq!(
            call(
                &router,
                Method::PATCH,
                &path,
                json!({"name": name, "source_type": "git", "location": location})
            )
            .await?
            .0,
            StatusCode::BAD_REQUEST
        );
    }
    let (_, listed) = call(&router, Method::GET, "/api/plugin-sources", Value::Null).await?;
    assert_eq!(listed[2], added);
    assert_eq!(
        call(
            &router,
            Method::PATCH,
            "/api/plugin-sources/official",
            added.clone()
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        call(
            &router,
            Method::DELETE,
            "/api/plugin-sources/official",
            Value::Null
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    Ok(())
}

#[tokio::test]
async fn supplier_package_install_and_update_are_independent_of_integrations() -> anyhow::Result<()>
{
    let directory = tempfile::tempdir()?;
    let folder = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let source = crate::plugin_store::add_source(
        &store,
        crate::plugin_store::SourceInput {
            name: "Local packages".into(),
            source_type: "local".into(),
            location: folder.path().display().to_string(),
        },
    )?;
    let fixture = include_str!("../../tests/fixtures/plugins/synthetic-supplier.json");
    let provider_file = folder.path().join("supplier.json");
    std::fs::write(&provider_file, fixture)?;
    std::fs::write(
        folder.path().join("collector.json"),
        crate::plugin::example_plugin().to_string(),
    )?;
    let provider: Value = serde_json::from_str(fixture)?;
    let mut unknown_kind = provider.clone();
    unknown_kind["kind"] = json!("ocr-provider");
    std::fs::write(
        folder.path().join("unknown-kind.json"),
        unknown_kind.to_string(),
    )?;
    let mut unknown_schema = provider.clone();
    unknown_schema["schemaVersion"] = json!(3);
    std::fs::write(
        folder.path().join("unknown-schema.json"),
        unknown_schema.to_string(),
    )?;

    let (app, _) = App::new(store.clone(), true);
    let router = router_with_credentials(app, None, None);
    let (status, catalog) = call(
        &router,
        Method::GET,
        &format!("/api/plugins/catalog?source={}", source.id),
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let rows = catalog["plugins"].as_array().unwrap();
    assert_eq!(rows[0]["kind"], "invoice-collector");
    assert!(rows[0]["incompatibility"].is_null());
    assert_eq!(rows[1]["kind"], "supplier-data-provider");
    assert!(rows[1]["incompatibility"].is_null());
    assert!(rows[2]["incompatibility"]
        .as_str()
        .unwrap()
        .contains("Unsupported plugin kind"));
    assert!(rows[3]["incompatibility"]
        .as_str()
        .unwrap()
        .contains("Unsupported schema version"));

    let install = |file: &str| {
        call(
            &router,
            Method::POST,
            "/api/plugins/install",
            json!({"source": source.id, "file": file}),
        )
    };
    for file in ["unknown-kind.json", "unknown-schema.json"] {
        assert_eq!(install(file).await?.0, StatusCode::BAD_REQUEST);
    }
    let (status, collector) = install("collector.json").await?;
    assert_eq!(status, StatusCode::OK);
    let create = |plugin: &Value| {
        call(
            &router,
            Method::POST,
            "/api/integrations",
            json!({"plugin_id": plugin["id"]}),
        )
    };
    assert_eq!(create(&collector).await?.0, StatusCode::OK);
    let (status, installed) = install("supplier.json").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(create(&installed).await?.0, StatusCode::BAD_REQUEST);
    let (_, listed) = call(&router, Method::GET, "/api/plugins", Value::Null).await?;
    let listed = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == installed["id"])
        .unwrap();
    assert_eq!(listed["kind"], "supplier-data-provider");
    assert_eq!(listed["collector"], false);

    let package_path = format!("/api/plugins/{}", installed["id"].as_str().unwrap());
    std::fs::write(&provider_file, unknown_schema.to_string())?;
    assert_eq!(
        call(
            &router,
            Method::POST,
            &format!("{package_path}/check"),
            Value::Null
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let mut switched = crate::plugin::example_plugin();
    switched["id"] = provider["id"].clone();
    std::fs::write(&provider_file, switched.to_string())?;
    assert_eq!(
        call(
            &router,
            Method::GET,
            &format!("{package_path}/preview?operation=update"),
            Value::Null
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let mut updated = provider;
    updated["version"] = json!("2.0.0");
    std::fs::write(&provider_file, updated.to_string())?;
    let (status, preview) = call(
        &router,
        Method::GET,
        &format!("{package_path}/preview?operation=update"),
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(preview["version"], "2.0.0");
    assert!(preview["diff"].as_str().unwrap().contains("/version"));
    let (status, final_package) = call(
        &router,
        Method::POST,
        &format!("{package_path}/update"),
        json!({"version": preview["version"], "token": preview["token"]}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(final_package["id"], installed["id"]);
    assert_eq!(final_package["definition"], updated);
    drop(router);
    drop(store);
    let store = crate::store::Store::open(directory.path())?;
    store.read(|state| {
        assert_eq!(state.integrations.len(), 1);
        assert_eq!(state.integrations[0].plugin_id, collector["id"]);
        assert_eq!(
            state
                .plugins
                .iter()
                .find(|p| p.id == installed["id"])
                .unwrap()
                .version,
            "2.0.0"
        );
    });
    Ok(())
}
