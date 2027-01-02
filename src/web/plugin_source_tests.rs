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
    unknown_kind["kind"] = json!("future-provider");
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

#[tokio::test]
async fn indexed_exporters_download_only_on_install_and_preview_and_keep_a_verified_index(
) -> anyhow::Result<()> {
    use crate::plugin_store::catalog_index::{Official, TestSource, REPOSITORY, URL};
    use crate::plugin_store::wasm_archive::{self, test_archive};
    use sha2::{Digest, Sha256};

    let directory = tempfile::tempdir()?;
    let fixture = Arc::new(TestSource::default());
    let index_bundle = format!("{URL}.sigstore.json");
    let source = crate::export::package::SOURCE;
    let lexware_id = "billcraft-lexware";
    let lexware_update_version = "1.1.0";
    let paperless_id = "billcraft-paperless";
    let paperless_version = "1.0.2";
    let lexware = wasm_archive::Package::from_archive(crate::export::package::fixture(lexware_id))?;
    let paperless = crate::export::package::fixture(paperless_id);
    let installed_lexware_version = lexware.definition["version"].as_str().unwrap();
    assert!(
        semver::Version::parse(lexware_update_version)?
            > semver::Version::parse(installed_lexware_version)?
    );
    let mut definition = lexware.definition.clone();
    definition["version"] = json!(lexware_update_version);
    let updated = test_archive(&definition, &lexware.module);
    // The index must match the minimum declared by the exporter manifests.
    let make_release = |id: &str, version: &str, abi: u32, bytes: &[u8]| {
        json!({
            "version": version, "minBillCraftVersion": "2.8.0",
            "packageSchemaVersion": 1, "contractVersion": 1, "wasmAbiVersion": abi,
            "downloadUrl": format!("https://github.com/{REPOSITORY}/releases/download/{id}-v{version}/{id}.zip"),
            "sha256": crate::store::hex(&Sha256::digest(bytes)),
        })
    };
    let lexware_release = make_release(lexware_id, lexware_update_version, 1, &updated);
    let paperless_release = make_release(paperless_id, paperless_version, 1, paperless);
    // Installable in every respect except its kind.
    let scanner_release = make_release("scanner", "1.0.0", 1, b"scanner");
    let index = json!({
        "schemaVersion": 1, "generation": 1,
        "plugins": [
            {"id": lexware_id, "name": "Lexware Office", "kind": "exporter",
             "releases": [make_release(lexware_id, "2.0.0", 2, &[]), lexware_release]},
            {"id": paperless_id, "name": "Paperless-ngx", "kind": "exporter",
             "releases": [paperless_release]},
            {"id": "scanner", "name": "Scanner", "kind": "future-provider",
             "releases": [scanner_release, {"version": "2.0.0", "minBillCraftVersion": "999.0.0"}]},
        ]
    });
    let lexware_url = lexware_release["downloadUrl"].as_str().unwrap();
    let lexware_bundle = format!("{lexware_url}.sigstore.json");
    let paperless_url = paperless_release["downloadUrl"].as_str().unwrap();
    let paperless_bundle = format!("{paperless_url}.sigstore.json");
    {
        let mut files = fixture.files.lock().unwrap();
        files.insert(URL.into(), serde_json::to_vec(&index)?);
        files.insert(index_bundle.clone(), b"verified fixture".to_vec());
        files.insert(paperless_url.into(), paperless.to_vec());
        files.insert(paperless_bundle.clone(), b"verified fixture".to_vec());
    }
    let open = || -> anyhow::Result<_> {
        let mut store = crate::store::Store::open(directory.path())?;
        store.official_plugins = Official::with_fixture(fixture.clone());
        let store = Arc::new(store);
        let (app, _) = App::new(store.clone(), true);
        Ok((store, router_with_credentials(app, None, None)))
    };
    let (store, router) = open()?;
    let destination = serde_json::from_value(json!({
        "id": "keep-paperless", "org_id": store.org("").id, "type": "paperless",
        "name": "Paperless", "enabled": true, "created_at": "2026-01-01T00:00:00Z",
        "fields": {"url": "https://paperless.example.com", "apiToken": "keep-secret"},
    }))?;
    store.try_update(|state| {
        crate::export::package::install_test_fixture(
            state,
            &state.organizations[0].id.clone(),
            lexware_id,
        );
        state.destinations.push(destination);
        crate::export::package::migrate_legacy_destinations(state);
        assert!(crate::export::package::resolve(state, &state.destinations[0]).is_err());
        Ok(())
    })?;
    let destinations = store.read(|s| s.destinations.clone());
    let catalog = format!("/api/plugins/catalog?source={source}&refresh=true");
    let (status, available) = call(&router, Method::GET, &catalog, Value::Null).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        available["updates"][lexware_id]["version"],
        lexware_update_version
    );
    let (_, checked) = call(
        &router,
        Method::POST,
        "/api/plugins/billcraft-lexware/check",
        Value::Null,
    )
    .await?;
    // The saved catalog is enough to list the update, also with the update check turned off.
    store.update(|state| state.settings.check_for_updates = false);
    let (status, pending) = call(&router, Method::GET, "/api/plugins/pending", Value::Null).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(pending["updates"][0]["id"], lexware_id, "{pending}");
    assert_eq!(pending["updates"][0]["sha256"], lexware_release["sha256"]);
    let organization = store.org("");
    assert_eq!(
        pending["updates"][0]["organization"],
        json!({"id": organization.id, "name": organization.name})
    );
    assert_eq!(pending["updates"].as_array().unwrap().len(), 1);
    assert_eq!(pending["steps"], json!([]));
    assert_eq!(checked["latest_version"], lexware_update_version);
    let unknown = &available["plugins"][2];
    assert_eq!(
        unknown["incompatibility"],
        "Requires BillCraft 999.0.0 or later"
    );
    let forced = json!({"source": source, "file": unknown["file"],
        "version": "1.0.0", "sha256": scanner_release["sha256"]});
    let (status, refused) = call(&router, Method::POST, "/api/plugins/install", forced).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(refused["error"], "No compatible official plugin release");
    assert_eq!(*fixture.requests.lock().unwrap(), [URL, &index_bundle]);

    let install = json!({
        "source": source, "file": "plugins-v2/billcraft-paperless.zip",
        "version": paperless_version, "sha256": paperless_release["sha256"],
    });
    let (status, installed) = call(
        &router,
        Method::POST,
        "/api/plugins/install",
        install.clone(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(installed["id"], paperless_id);
    store.read(|state| {
        let (_, manifest) = crate::export::package::resolve(state, &state.destinations[0])?;
        crate::export::package::approved(&manifest, &state.destinations[0])
    })?;

    assert_eq!(
        *fixture.requests.lock().unwrap(),
        [URL, &index_bundle, paperless_url, &paperless_bundle]
    );
    // Another organization gets the same release without downloading it again.
    store.update(|state| {
        let mut other = state.organizations[0].clone();
        other.id = "other".into();
        state.organizations.push(other);
    });
    let request = serde_json::from_value(install)?;
    let copy = crate::plugin_store::install_selected(&store, "other", request).await?;
    assert_eq!(copy.id, paperless_id);
    assert_eq!(fixture.requests.lock().unwrap().len(), 4);
    store.update(|state| state.organizations.truncate(1));

    let preview_base = "/api/plugins/billcraft-lexware/preview?operation=update";
    let stale = format!(
        "{preview_base}&version={installed_lexware_version}&sha256={}",
        lexware_release["sha256"].as_str().unwrap()
    );
    assert_eq!(
        call(&router, Method::GET, &stale, Value::Null).await?.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        fixture.requests.lock().unwrap().len(),
        4,
        "a stale selection did not fetch a package"
    );
    let preview_path = format!(
        "{preview_base}&version={lexware_update_version}&sha256={}",
        lexware_release["sha256"].as_str().unwrap()
    );
    assert_eq!(
        call(&router, Method::GET, &preview_path, Value::Null)
            .await?
            .0,
        StatusCode::BAD_REQUEST
    );
    {
        let mut files = fixture.files.lock().unwrap();
        files.insert(lexware_url.into(), updated.clone());
        files.insert(lexware_bundle.clone(), b"invalid signature".to_vec());
    }
    assert_eq!(
        call(&router, Method::GET, &preview_path, Value::Null)
            .await?
            .0,
        StatusCode::BAD_REQUEST
    );
    let wrong = test_archive(&lexware.definition, &lexware.module);
    {
        let mut files = fixture.files.lock().unwrap();
        files.insert(lexware_url.into(), wrong.clone());
        files.insert(lexware_bundle.clone(), b"verified fixture".to_vec());
    }
    assert_eq!(
        call(&router, Method::GET, &preview_path, Value::Null)
            .await?
            .0,
        StatusCode::BAD_REQUEST
    );
    // A verified, digest-matching package with the wrong manifest version must still fail.
    let mut mismatched = index.clone();
    mismatched["generation"] = json!(2);
    mismatched["plugins"][0]["releases"][1]["sha256"] =
        json!(crate::store::hex(&Sha256::digest(&wrong)));
    fixture
        .files
        .lock()
        .unwrap()
        .insert(URL.into(), serde_json::to_vec(&mismatched)?);
    assert_eq!(
        call(&router, Method::GET, &catalog, Value::Null).await?.0,
        StatusCode::OK
    );
    let mismatch_path = format!(
        "{preview_base}&version={lexware_update_version}&sha256={}",
        mismatched["plugins"][0]["releases"][1]["sha256"]
            .as_str()
            .unwrap()
    );
    assert_eq!(
        call(&router, Method::GET, &mismatch_path, Value::Null)
            .await?
            .0,
        StatusCode::BAD_REQUEST
    );
    store.read(|state| {
        let current = state.plugins.iter().find(|p| p.id == lexware_id).unwrap();
        assert_eq!(current.definition, lexware.definition);
        assert_eq!(*current.wasm_module, lexware.module);
    });

    let mut recovered = index.clone();
    recovered["generation"] = json!(3);
    recovered["plugins"][0]["releases"][0]["minBillCraftVersion"] = json!("999.0.0");
    {
        let mut files = fixture.files.lock().unwrap();
        files.insert(URL.into(), serde_json::to_vec(&recovered)?);
        files.insert(lexware_url.into(), updated);
    }
    assert_eq!(
        call(&router, Method::GET, &catalog, Value::Null).await?.0,
        StatusCode::OK
    );
    let (_, blocked) = call(&router, Method::GET, &catalog, Value::Null).await?;
    let expected = json!({"version": "2.0.0", "minimum": "999.0.0"});
    assert_eq!(
        blocked["updates"][lexware_id]["version"],
        lexware_update_version
    );
    assert_eq!(blocked["blocked_updates"], json!({lexware_id: expected}));
    let (_, checked) = call(
        &router,
        Method::POST,
        "/api/plugins/billcraft-lexware/check",
        Value::Null,
    )
    .await?;
    assert_eq!(checked["latest_version"], lexware_update_version);
    assert_eq!(checked["blocked_update"], expected);
    let (_, failed_preview) = call(&router, Method::GET, &preview_path, Value::Null).await?;
    store.db.lock().unwrap().execute_batch(
        "CREATE TRIGGER reject_plugin_update BEFORE UPDATE ON app_state
         BEGIN SELECT RAISE(FAIL, 'test write failure'); END;",
    )?;
    let failed_confirm =
        json!({"version": failed_preview["version"], "token": failed_preview["token"]});
    assert_eq!(
        call(
            &router,
            Method::POST,
            "/api/plugins/billcraft-lexware/update",
            failed_confirm
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    store
        .db
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_plugin_update")?;
    store.read(|state| {
        let plugin = state.plugins.iter().find(|p| p.id == lexware_id).unwrap();
        assert_eq!(plugin.definition, lexware.definition);
        assert_eq!(*plugin.wasm_module, lexware.module);
    });
    let (status, preview) = call(&router, Method::GET, &preview_path, Value::Null).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(preview["version"], lexware_update_version);
    let requests = fixture.requests.lock().unwrap().len();
    fixture.files.lock().unwrap().clear();
    let confirm = json!({"version": preview["version"], "token": preview["token"]});
    let (status, applied) = call(
        &router,
        Method::POST,
        "/api/plugins/billcraft-lexware/update",
        confirm,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(applied["id"], lexware_id);
    assert_eq!(applied["version"], lexware_update_version);
    assert_eq!(requests, fixture.requests.lock().unwrap().len());

    drop(router);
    drop(store);
    let (store, router) = open()?;
    let (status, offline) = call(&router, Method::GET, &catalog, Value::Null).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(offline["warning"].is_string());
    assert_eq!(offline["plugins"], available["plugins"]);
    assert_eq!(offline["updates"], json!({}));
    let (status, checked) = call(
        &router,
        Method::POST,
        "/api/plugins/billcraft-lexware/check",
        Value::Null,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(checked["catalog_warning"], offline["warning"]);
    assert!(checked["latest_version"].is_null());

    store.read(|state| {
        assert_eq!(state.destinations, destinations);
        assert!(state
            .plugins
            .iter()
            .any(|p| p.id == lexware_id && p.version == lexware_update_version));
    });
    fixture
        .files
        .lock()
        .unwrap()
        .insert(URL.into(), serde_json::to_vec(&index)?);
    fixture
        .files
        .lock()
        .unwrap()
        .insert(index_bundle, b"wrong signer".to_vec());
    let (status, untrusted) = call(&router, Method::GET, &catalog, Value::Null).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(untrusted["warning"].as_str().unwrap().contains("signature"));
    assert_eq!(untrusted["verified_at"], offline["verified_at"]);
    Ok(())
}

pub(super) fn company_with_terms() -> Value {
    let mut definition: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/plugins/synthetic-company.json"
    ))
    .unwrap();
    definition["minBillCraftVersion"] = json!("2.9.0");
    definition["terms"] = json!({"url": "https://registry.example/terms",
        "notice": "Needs an account.", "checkedOn": "2026-12-20"});
    definition
}

const COMPANY_WASM: &[u8] = include_bytes!("../../tests/fixtures/plugins/synthetic-company.wasm");

#[tokio::test]
async fn supplier_terms_must_be_confirmed_for_the_reviewed_package() -> anyhow::Result<()> {
    use crate::plugin_store::wasm_archive::test_archive;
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
    let definition = company_with_terms();
    let write = |definition: &Value| {
        std::fs::write(
            folder.path().join("company.zip"),
            test_archive(definition, COMPANY_WASM),
        )
    };
    write(&definition)?;
    let (app, _) = App::new(store.clone(), true);
    let router = router_with_credentials(app, None, None);
    let install = |change: Value| {
        let mut body = json!({"source": source.id, "file": "company.zip"});
        body.as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        call(&router, Method::POST, "/api/plugins/install", body)
    };

    let (status, asked) = install(json!({})).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    let review = &asked["terms_review"];
    assert_eq!(review["name"], definition["name"]);
    assert_eq!(review["version"], definition["version"]);
    assert_eq!(review["terms"], definition["terms"]);
    assert_eq!(review["host_capability"], definition["hostCapability"]);
    let revision = &review["package_revision"];
    for incomplete in [
        json!({"accept_terms": true}),
        json!({"package_revision": revision}),
        json!({"accept_terms": false, "package_revision": revision}),
    ] {
        let (status, refused) = install(incomplete).await?;
        assert_eq!((status, &refused), (StatusCode::CONFLICT, &asked));
    }

    // Any replacement needs a new review, even with the same version or without terms.
    let confirmed = json!({"accept_terms": true, "package_revision": revision});
    let mut same_version = definition.clone();
    same_version["description"] = json!("Replaced");
    let mut without_terms = definition.clone();
    without_terms.as_object_mut().unwrap().remove("terms");
    for replacement in [same_version, without_terms] {
        write(&replacement)?;
        let (status, refused) = install(confirmed.clone()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let error = refused["error"].as_str().unwrap();
        assert!(error.contains("changed since you reviewed"), "{error}");
    }
    assert!(store.read(|state| state.plugins.is_empty()));

    write(&definition)?;
    let (status, installed) = install(confirmed).await?;
    assert_eq!(status, StatusCode::OK, "{installed}");
    // The confirmation does not replace the acceptance of an organization.
    let (_, providers) = call(&router, Method::GET, "/api/supplier-providers", Value::Null).await?;
    assert_eq!(providers[0]["terms_accepted_at"], Value::Null);
    assert_eq!(providers[0]["active"], false);
    let (status, refused) = install(json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    Ok(())
}

#[tokio::test]
async fn indexed_supplier_terms_are_read_only_from_the_selected_package() -> anyhow::Result<()> {
    use crate::plugin_store::catalog_index::{Official, TestSource, REPOSITORY, URL};
    use crate::plugin_store::wasm_archive::test_archive;
    use sha2::{Digest, Sha256};

    let mut definition = company_with_terms();
    definition["translations"] = json!({"de": {"Terms": "Bedingungen"}});
    let archive = test_archive(&definition, COMPANY_WASM);
    let version = definition["version"].as_str().unwrap();
    let id = definition["id"].as_str().unwrap();
    let url = format!("https://github.com/{REPOSITORY}/releases/download/{id}-v{version}/{id}.zip");
    let sha256 = crate::store::hex(&Sha256::digest(&archive));
    let index = json!({"schemaVersion": 1, "generation": 1, "plugins": [{
        "id": id, "name": definition["name"], "kind": "supplier-data-provider",
        "releases": [{"version": version, "minBillCraftVersion": "2.9.0",
            "packageSchemaVersion": 2, "contractVersion": definition["contractVersion"],
            "wasmAbiVersion": 1, "downloadUrl": url, "sha256": sha256}],
    }]});
    let fixture = Arc::new(TestSource::default());
    let bundle = |url: &str| format!("{url}.sigstore.json");
    {
        let mut files = fixture.files.lock().unwrap();
        files.insert(URL.into(), serde_json::to_vec(&index)?);
        files.insert(bundle(URL), b"verified fixture".to_vec());
        files.insert(url.clone(), archive);
        files.insert(bundle(&url), b"verified fixture".to_vec());
    }
    let directory = tempfile::tempdir()?;
    let mut store = crate::store::Store::open(directory.path())?;
    store.official_plugins = Official::with_fixture(fixture.clone());
    let (app, _) = App::new(Arc::new(store), true);
    let router = router_with_credentials(app, None, None);

    let source = crate::export::package::SOURCE;
    let catalog = format!("/api/plugins/catalog?source={source}&refresh=true");
    let (status, listed) = call(&router, Method::GET, &catalog, Value::Null).await?;
    assert_eq!(status, StatusCode::OK);
    let row = &listed["plugins"][0];
    assert_eq!(row["incompatibility"], Value::Null, "{listed}");
    assert_eq!(*fixture.requests.lock().unwrap(), [URL, &bundle(URL)]);

    let mut request =
        json!({"source": source, "file": row["file"], "version": version, "sha256": sha256});
    let path = "/api/plugins/install";
    let (status, asked) = call(&router, Method::POST, path, request.clone()).await?;
    assert_eq!(status, StatusCode::CONFLICT, "{asked}");
    assert_eq!(asked["terms_review"]["terms"], definition["terms"]);
    let translations = &asked["terms_review"]["translations"];
    assert_eq!(*translations, definition["translations"]);
    assert_ne!(*translations, Value::Null);
    request["accept_terms"] = json!(true);
    request["package_revision"] = asked["terms_review"]["package_revision"].clone();
    let (status, installed) = call(&router, Method::POST, path, request).await?;
    assert_eq!(status, StatusCode::OK, "{installed}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn supplier_terms_can_be_canceled_or_confirmed_before_installation() -> anyhow::Result<()> {
    use crate::plugin_store::catalog_index::{Official, TestSource};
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

    let directory = tempfile::tempdir()?;
    let folder = tempfile::tempdir()?;
    let mut store = crate::store::Store::open(directory.path())?;
    // The official catalog stays unavailable instead of using the network.
    store.official_plugins = Official::with_fixture(Arc::new(TestSource::default()));
    let store = Arc::new(store);
    crate::plugin_store::add_source(
        &store,
        crate::plugin_store::SourceInput {
            name: "Local packages".into(),
            source_type: "local".into(),
            location: folder.path().display().to_string(),
        },
    )?;
    let archive =
        crate::plugin_store::wasm_archive::test_archive(&company_with_terms(), COMPANY_WASM);
    std::fs::write(folder.path().join("company.zip"), archive)?;
    let (app, _) = App::new(store.clone(), true);
    let router = router_with_credentials(app, None, None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let browser =
        crate::cdp::Browser::launch(&directory.path().join("browser"), true, None, None).await?;
    browser
        .navigate(&format!("{url}/#/settings/plugins/provider"))
        .await?;
    let install =
        "[...document.querySelectorAll('button')].find(button => button.textContent === 'Install')";
    wait_for(&browser, &format!("!!({install})")).await?;
    browser.eval(&format!("({install}).focus()")).await?;

    browser.press_key("Enter").await?;
    wait_for(&browser, "!!document.querySelector('dialog[open]')").await?;
    let shown = browser
        .eval("({ notice: document.querySelector('.terms-notice').textContent, link: document.querySelector('dialog a').href, ticked: document.querySelector('dialog input').checked, disabled: document.querySelector('dialog .primary').disabled })")
        .await?;
    assert_eq!(
        shown,
        json!({"notice": "Needs an account.", "link": "https://registry.example/terms",
            "ticked": false, "disabled": true})
    );
    browser.press_key("Escape").await?;
    wait_for(&browser, "!document.querySelector('dialog')").await?;
    assert_eq!(
        browser.eval("document.activeElement.textContent").await?,
        "Install"
    );
    assert!(store.read(|state| state.plugins.is_empty()));

    browser.press_key("Enter").await?;
    wait_for(&browser, "!!document.querySelector('dialog[open]')").await?;
    browser
        .eval("document.querySelector('dialog input').click(); document.querySelector('dialog .primary').focus(); true")
        .await?;
    assert_eq!(
        browser.eval("document.activeElement.textContent").await?,
        "Confirm and install"
    );

    // The dialog cannot be dismissed while the installation is pending.
    browser
        .eval("window.fetchOriginal = fetch; window.requests = 0; window.fetch = () => { requests++; return new Promise((_, reject) => { window.dropRequest = () => reject(new Error('Connection lost')); }); }; true")
        .await?;
    browser.press_key("Enter").await?;
    wait_for(&browser, "requests === 1").await?;
    for _ in 0..3 {
        browser.press_key("Escape").await?;
    }
    let pending = browser
        .eval("(() => { const dialog = document.querySelector('dialog'), cancel = dialog.querySelector('.ghost'); cancel.click(); dialog.dispatchEvent(new MouseEvent('mousedown', { bubbles: true })); return { open: dialog.open && dialog.isConnected, cancel: cancel.disabled, label: dialog.querySelector('.primary').textContent, requests }; })()")
        .await?;
    assert_eq!(
        pending,
        json!({"open": true, "cancel": true, "label": "Installing…", "requests": 1})
    );

    // A failure is shown, and the dialog can be dismissed or confirmed again.
    browser.eval("dropRequest(); true").await?;
    wait_for(
        &browser,
        "document.querySelector('dialog[open] [role=alert]')?.textContent === 'Connection lost'",
    )
    .await?;
    let failed = browser
        .eval("({ cancel: document.querySelector('dialog .ghost').disabled, focused: document.activeElement.textContent })")
        .await?;
    assert_eq!(
        failed,
        json!({"cancel": false, "focused": "Confirm and install"})
    );
    browser.press_key("Escape").await?;
    wait_for(&browser, "!document.querySelector('dialog')").await?;
    browser
        .eval("window.fetch = window.fetchOriginal; true")
        .await?;

    browser.press_key("Enter").await?;
    wait_for(&browser, "!!document.querySelector('dialog[open]')").await?;
    browser
        .eval("document.querySelector('dialog input').click(); document.querySelector('dialog .primary').focus(); true")
        .await?;
    browser.press_key("Enter").await?;
    wait_for(
        &browser,
        "!document.querySelector('dialog') && !!document.querySelector('.plugin-row')",
    )
    .await?;
    assert_eq!(store.read(|state| state.plugins.len()), 1);
    Ok(())
}
