use super::catalog_index::host_version;
use super::wasm_archive::{test_archive, Package};
use super::*;

const FUTURE: &str = "Requires BillCraft 999.0.0 or later";

fn financial_fixture_module() -> Vec<u8> {
    wat::parse_str(
        r#"(module
        (memory (export "memory") 1)
        (func (export "alloc") (param i32) (result i32) i32.const 0)
        (func (export "invoke") (param i32 i32) (result i64) i64.const 0))"#,
    )
    .unwrap()
}

fn financial_package(module: &[u8]) -> Value {
    json!({
        "id": "test-financial",
        "name": "Test financial integration",
        "translations": {"de": {"Test": "Prüfung"}},
        "version": "1.0.0",
        "kind": "financial-integration",
        "schemaVersion": 1,
        "contractVersion": 1,
        "wasmAbiVersion": 1,
        "wasm": wasm_archive::test_digest(module),
        "endpoints": [{"name": "draft", "operation": "upsert_invoice", "method": "POST",
                       "path": "/api/billcraft/draft"}],
    })
}

#[tokio::test]
async fn financial_package_uses_the_wasm_catalog_and_update_lifecycle() -> Result<()> {
    let data = tempfile::tempdir()?;
    let folder = tempfile::tempdir()?;
    let store = Store::open(data.path())?;
    let source = add_source(
        &store,
        SourceInput {
            name: "Financial test packages".into(),
            source_type: "local".into(),
            location: folder.path().display().to_string(),
        },
    )?;
    let module = financial_fixture_module();
    let mut definition = financial_package(&module);
    let file = "financial.zip";
    let write = |file, definition: &Value| {
        std::fs::write(folder.path().join(file), test_archive(definition, &module))
    };
    write(file, &definition)?;

    let catalog = catalog(&store, &source.id).await?;
    assert_eq!(catalog[0].kind.as_deref(), Some("financial-integration"));
    assert_eq!(catalog[0].incompatibility, None);
    let installed = install(&store, &source.id, file).await?;
    assert_eq!(installed.wasm_module.as_slice(), module);
    assert!(crate::supplier::service::revision(&installed).is_none());
    assert!(save(
        &store,
        &store.org("").id,
        Some(&installed.id),
        definition.clone()
    )
    .is_err());
    write("duplicate.zip", &definition)?;
    assert!(install(&store, &source.id, "duplicate.zip").await.is_err());

    definition["version"] = json!("1.1.0");
    write(file, &definition)?;
    let update = preview(&store, &installed.id, true).await?;
    assert!(check(
        &store,
        &store.org("").id,
        &installed.id,
        Some("1.1.0"),
        None
    )
    .await
    .is_err());
    let updated = check(
        &store,
        &store.org("").id,
        &installed.id,
        Some("1.1.0"),
        Some(&update.token),
    )
    .await?;
    assert_eq!(updated.definition, definition);
    assert_eq!(updated.wasm_module.as_slice(), module);

    let backup = crate::archive::backup_file(
        &store,
        folder.path(),
        crate::archive::Contents {
            documents: false,
            settings: true,
            credentials: true,
        },
    )?;
    let restore_dir = folder.path().join("restored");
    crate::archive::restore(backup.path(), &restore_dir)?;
    let restored = Store::open(&restore_dir)?;
    restored.read(|state| {
        let plugin = state.plugins.iter().find(|p| p.id == installed.id).unwrap();
        assert_eq!(plugin.definition, definition);
        assert_eq!(plugin.wasm_module.as_slice(), module);
    });
    Ok(())
}

#[tokio::test]
async fn financial_packages_validate_the_envelope_without_loading_an_adapter() -> Result<()> {
    let module = financial_fixture_module();
    let definition = financial_package(&module);
    for (field, invalid) in [
        ("schemaVersion", json!(2)),
        ("contractVersion", json!(2)),
        ("wasmAbiVersion", json!(2)),
        ("version", json!("latest")),
        ("wasm", json!({})),
        ("credentials", json!({})),
        ("org_id", json!("organization")),
        ("endpoint", json!("https://example.test/")),
        ("hostCapability", json!({})),
        ("endpoints", Value::Null),
        ("endpoints", json!([{"name": "draft"}])),
    ] {
        let mut bad = definition.clone();
        bad[field] = invalid;
        assert!(read(&bad, &module).is_err(), "accepted {field}");
    }
    assert!(Package::json(definition).is_err());

    let mut invalid_module = module;
    invalid_module.push(0xff);
    let archive = test_archive(&financial_package(&invalid_module), &invalid_module);
    let (id, kind, error, _) = catalog_compatibility(archive, "other-name.zip").await;
    // The missing plugins are found by this ID, not by the file name.
    assert_eq!(id.as_deref(), Some("test-financial"));
    assert_eq!(kind.as_deref(), Some("financial-integration"));
    assert!(error
        .unwrap()
        .contains("Invalid financial integration module"));
    Ok(())
}

/// An exporter with HTTP endpoints and settings, one with local access, and a Wasm supplier.
fn packages() -> Vec<(Value, Vec<u8>)> {
    let exporter =
        Package::from_archive(crate::export::package::fixture("billcraft-paperless")).unwrap();
    let mut local = exporter.definition.clone();
    local["id"] = json!("local-exporter");
    local["hostCapability"] = json!({"kind": "local"});
    let supplier = serde_json::from_str(include_str!(
        "../../tests/fixtures/plugins/synthetic-trade.json"
    ))
    .unwrap();
    vec![
        (exporter.definition, exporter.module.clone()),
        (local, exporter.module),
        (
            supplier,
            include_bytes!("../../tests/fixtures/plugins/synthetic-trade.wasm").to_vec(),
        ),
    ]
}

fn read(definition: &Value, module: &[u8]) -> Result<Package> {
    // URL imports and every custom source read archives through this function.
    Package::from_source(&test_archive(definition, module), "package.zip")
}

fn error(definition: &Value, module: &[u8]) -> String {
    format!("{:#}", read(definition, module).err().unwrap())
}

#[test]
fn minimum_versions_accept_supported_hosts_and_reject_malformed_values() -> Result<()> {
    let host = |text| semver::Version::parse(text).unwrap();
    let check = |minimum: Value, version| {
        package::ensure_host_supported(&json!({"minBillCraftVersion": minimum}), &host(version))
    };
    package::ensure_host_supported(&json!({}), &host("2.8.0"))?;
    for version in ["2.9.0", "2.9.1", "2.10.0-rc.1", "3.0.0"] {
        check(json!("2.9.0"), version)?;
    }
    for version in ["2.8.9", "2.9.0-rc.1"] {
        assert_eq!(
            check(json!("2.9.0"), version).unwrap_err().to_string(),
            "Requires BillCraft 2.9.0 or later"
        );
    }
    for minimum in [
        json!("2.9"),
        json!("v2.9.0"),
        json!("2.9.0-rc.1"),
        json!("2.9.0+build"),
        json!(""),
        json!(2),
        Value::Null,
    ] {
        assert!(check(minimum, "999.0.0")
            .unwrap_err()
            .to_string()
            .contains("must be a stable version"));
    }
    Ok(())
}

fn reject_unknown_field(definition: &Value, module: &[u8], pointer: &str) {
    let mut invalid = definition.clone();
    invalid
        .pointer_mut(pointer)
        .and_then(Value::as_object_mut)
        .unwrap_or_else(|| panic!("{} has no {pointer}", definition["id"]))
        .insert("future".into(), json!(true));
    assert!(read(&invalid, module).is_err(), "accepted {pointer}/future");
}

#[test]
fn supplier_endpoints_reject_unknown_fields() -> Result<()> {
    let (mut definition, module) = packages().pop().unwrap();
    definition["hostCapability"] = json!({"kind": "https_endpoints", "endpoints": [{
        "name": "lookup", "url": "https://registry.example/search",
        "method": "POST", "content_type": "application/json",
    }]});
    read(&definition, &module)?;
    reject_unknown_field(&definition, &module, "/hostCapability");
    reject_unknown_field(&definition, &module, "/hostCapability/endpoints/0");
    Ok(())
}

#[test]
fn manifests_ignore_unknown_metadata_but_not_unknown_access() -> Result<()> {
    for (definition, module) in packages() {
        read(&definition, &module)?;
        let mut current = definition.clone();
        // A release candidate only meets the minimum of an earlier stable version.
        current["minBillCraftVersion"] = json!("2.7.1");
        current["license"] = json!("MIT");
        current["screenshots"] = json!([{"url": "https://example.com/a.png"}]);
        let package = read(&current, &module)?;
        assert_eq!(package.definition, current, "the metadata is kept");

        let mut strict = vec!["/hostCapability", "/wasm"];
        if definition["kind"] == package::EXPORTER {
            strict.push("/fields/0");
        } else {
            strict.extend(["/capabilities", "/capabilities/identifiers/0"]);
            strict.push("/capabilities/policy");
        }
        if definition["hostCapability"]["kind"] == "http" {
            strict.push("/hostCapability/endpoints/send");
        }
        for pointer in strict {
            reject_unknown_field(&current, &module, pointer);
        }

        for key in [
            "minBillcraftVersion",
            "min_billcraft_version",
            "min-billcraft-version",
        ] {
            let mut misspelled = definition.clone();
            misspelled[key] = json!("2.7.1");
            assert!(error(&misspelled, &module).contains("Use minBillCraftVersion"));
        }
        let mut malformed = definition;
        malformed["minBillCraftVersion"] = json!("soon");
        assert!(error(&malformed, &module).contains("must be a stable version"));
    }
    Ok(())
}

#[test]
fn host_capabilities_without_settings_reject_unknown_fields() {
    for kind in ["local", "synthetic_receipt"] {
        let capability = json!({"kind": kind});
        let extended = json!({"kind": kind, "endpoints": {}});
        let supplier = |value: &Value| {
            serde_json::from_value::<crate::supplier::wasm::Capability>(value.clone())
        };
        assert_eq!(json!(supplier(&capability).unwrap()), capability);
        assert!(supplier(&extended).is_err());
    }
    let exporter = |value: Value| serde_json::from_value::<crate::export::package::Access>(value);
    // Destination approvals hash this value, so its serialized form must not change.
    assert_eq!(
        json!(exporter(json!({"kind": "local"})).unwrap()),
        json!({"kind": "local"})
    );
    assert!(exporter(json!({"kind": "local", "endpoints": {}})).is_err());
}

#[test]
fn an_unmet_minimum_is_reported_before_any_format_check() {
    for (definition, module) in packages() {
        let mut future = definition;
        future["minBillCraftVersion"] = json!("999.0.0");
        future["schemaVersion"] = json!(99);
        future["wasmAbiVersion"] = json!(99);
        future["hostCapability"] = json!({"kind": "future"});
        assert_eq!(error(&future, b"not a module"), FUTURE);
        future["kind"] = json!("future-kind");
        assert_eq!(error(&future, &module), FUTURE);

        use std::io::Write;
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (name, body) in [
            ("manifest.json", future.to_string()),
            ("future.bin", "future".into()),
            ("another.bin", "future".into()),
        ] {
            writer.start_file(name, options).unwrap();
            writer.write_all(body.as_bytes()).unwrap();
        }
        let archive = writer.finish().unwrap().into_inner();
        assert_eq!(
            Package::from_archive(&archive).err().unwrap().to_string(),
            FUTURE
        );
    }
}

#[tokio::test]
async fn stores_report_an_unmet_minimum_and_keep_the_installed_version() -> Result<()> {
    for (definition, module) in packages() {
        let data = tempfile::tempdir()?;
        let folder = tempfile::tempdir()?;
        let store = Store::open(data.path())?;
        let source = add_source(
            &store,
            SourceInput {
                name: "Compatibility".into(),
                source_type: "local".into(),
                location: folder.path().display().to_string(),
            },
        )?;
        let file = folder.path().join("package.zip");
        let write = |definition: &Value| std::fs::write(&file, test_archive(definition, &module));
        let mut future = definition.clone();
        future["version"] = json!("99.0.0");
        future["minBillCraftVersion"] = json!("999.0.0");
        future["hostCapability"] = json!({"kind": "future"});

        write(&future)?;
        let rows = catalog(&store, &source.id).await?;
        assert_eq!(rows[0].incompatibility.as_deref(), Some(FUTURE));
        assert_eq!(rows[0].kind.as_deref(), definition["kind"].as_str());
        let error = install(&store, &source.id, "package.zip")
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), FUTURE);

        write(&definition)?;
        let rows = catalog(&store, &source.id).await?;
        assert_eq!(rows[0].incompatibility, None);
        let installed = install(&store, &source.id, "package.zip").await?;

        write(&future)?;
        let error = preview(&store, &installed.id, true).await.unwrap_err();
        assert_eq!(error.to_string(), FUTURE);
        let error = check(
            &store,
            &store.org("").id,
            &installed.id,
            Some("99.0.0"),
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), FUTURE);
        store.update(|state| {
            let entry = state.plugins.iter_mut().find(|p| p.id == installed.id);
            entry.unwrap().latest_version = Some("1.5.0".into());
        });
        let checked = check_for_updates(&store, &store.org("").id, &installed.id).await?;
        assert_eq!(checked.plugin.latest_version, None, "the old offer is gone");
        let blocked = checked.blocked_update.unwrap();
        assert_eq!(blocked.version, "99.0.0");
        assert_eq!(blocked.to_string(), FUTURE);
        // The installed version itself is not an update, even if it now needs a newer host.
        let mut same = future.clone();
        same["version"] = definition["version"].clone();
        write(&same)?;
        let checked = check_for_updates(&store, &store.org("").id, &installed.id).await?;
        assert_eq!(checked.blocked_update, None);
        let current = store.read(|state| {
            let entry = state.plugins.iter().find(|p| p.id == installed.id);
            entry.cloned().unwrap()
        });
        assert_eq!(current.definition, definition);
        assert_eq!(current.version, installed.version);
        assert_eq!(current.updated_at, installed.updated_at);
        assert!(current.wasm_module == installed.wasm_module);

        // The next release supports this host again and still carries unknown metadata.
        let mut next = definition.clone();
        next["version"] = json!("99.0.1");
        next["minBillCraftVersion"] = json!("2.7.1");
        next["license"] = json!("MIT");
        assert!(package::meets_minimum(
            &host_version(),
            &semver::Version::new(2, 7, 1)
        ));
        write(&next)?;
        let token = preview(&store, &installed.id, true).await?.token;
        let updated = check(
            &store,
            &store.org("").id,
            &installed.id,
            Some("99.0.1"),
            Some(&token),
        )
        .await?;
        assert_eq!(updated.definition, next);
    }
    Ok(())
}

#[test]
fn supplier_terms_are_strict_and_need_a_supporting_release() -> Result<()> {
    let (mut valid, module) = packages().pop().unwrap();
    valid["minBillCraftVersion"] = json!("2.9.0");
    valid["terms"] = json!({"url": "https://registry.example/terms?lang=en#use",
        "notice": "First line\nSecond line", "checkedOn": "2026-12-20"});
    read(&valid, &module)?;
    reject_unknown_field(&valid, &module, "/terms");

    let long_url = format!("https://registry.example/{}", "a".repeat(2048));
    let invalid = [
        (
            "url",
            vec![
                json!("http://registry.example/terms"),
                json!("javascript:alert(1)"),
                json!("https://user:password@registry.example/terms"),
                json!("https://user@registry.example/terms"),
                json!("https://@registry.example/terms"),
                json!("https:///registry.example/terms"),
                json!("https://registry%2eexample/terms"),
                json!("https://registry.example:/terms"),
                json!("https://127.0.0.1/terms"),
                json!("https://[::1]/terms"),
                json!("https://localhost/terms"),
                json!(" https://registry.example/terms"),
                json!("https://registry.example/ter\nms"),
                json!("https:/registry.example/terms"),
                json!("https://registry.example\\@other.example/"),
                json!(long_url),
                json!(""),
                json!(1),
                Value::Null,
            ],
        ),
        (
            "notice",
            vec![
                json!(" \n"),
                json!("a".repeat(1001)),
                json!("tab\tcharacter"),
                json!("null\0"),
                json!("reversed \u{202e}text"),
                json!("isolated \u{2066}text"),
                Value::Null,
            ],
        ),
        (
            "checkedOn",
            vec![
                json!("2026-02-30"),
                json!("2026-1-5"),
                json!("20.12.2026"),
                json!("-0001-12-20"),
                json!("+10000-12-20"),
                json!("2026-12-20T00:00:00Z"),
                json!(""),
                Value::Null,
            ],
        ),
    ];
    let mut accepted = Vec::new();
    for (field, values) in invalid {
        for value in values {
            let mut definition = valid.clone();
            definition["terms"][field] = value.clone();
            if read(&definition, &module).is_ok() {
                accepted.push(format!("{field} {value}"));
            }
        }
        let mut missing = valid.clone();
        missing["terms"].as_object_mut().unwrap().remove(field);
        assert!(read(&missing, &module).is_err(), "accepted no {field}");
    }
    let mut accented = valid.clone();
    accented["terms"]["notice"] = json!("ü".repeat(1000));
    read(&accented, &module)?;
    let positional = json!(["https://registry.example/terms", "Notice", "2026-12-20"]);
    for value in [Value::Null, json!("text"), json!([]), positional] {
        let mut definition = valid.clone();
        definition["terms"] = value.clone();
        if read(&definition, &module).is_ok() {
            accepted.push(format!("terms {value}"));
        }
    }
    assert!(accepted.is_empty(), "accepted {accepted:#?}");
    let mut port = valid.clone();
    port["terms"]["url"] = json!("https://Registry.example:8443/terms");
    read(&port, &module)?;

    for minimum in [None, Some("2.8.0")] {
        let mut definition = valid.clone();
        definition
            .as_object_mut()
            .unwrap()
            .remove("minBillCraftVersion");
        if let Some(minimum) = minimum {
            definition["minBillCraftVersion"] = json!(minimum);
        }
        assert!(error(&definition, &module).contains("must set minBillCraftVersion to 2.9.0"));
    }
    Ok(())
}

#[test]
fn imported_supplier_terms_must_be_confirmed() -> Result<()> {
    let (mut definition, module) = packages().pop().unwrap();
    definition["minBillCraftVersion"] = json!("2.9.0");
    definition["terms"] = json!({"url": "https://registry.example/terms",
        "notice": "Needs an account.", "checkedOn": "2026-12-20"});
    let data = tempfile::tempdir()?;
    let store = Store::open(data.path())?;
    let import = |definition: &Value, confirmation: &TermsConfirmation| {
        let url = "https://packages.example/provider.zip".to_owned();
        import_package(
            &store,
            &store.org("").id,
            url,
            read(definition, &module)?,
            confirmation,
        )
    };

    let error = import(&definition, &Default::default()).unwrap_err();
    let review = error.downcast::<TermsReview>()?;
    assert_eq!(review.terms.notice, "Needs an account.");
    assert_eq!(review.host_capability, definition["hostCapability"]);
    let confirmation = TermsConfirmation {
        accept_terms: true,
        package_revision: Some(review.package_revision),
    };
    let mut replaced = definition.clone();
    replaced["terms"]["notice"] = json!("Other terms.");
    let error = import(&replaced, &confirmation).unwrap_err();
    assert!(error.to_string().contains("changed since you reviewed"));
    assert!(store.read(|state| state.plugins.is_empty()));

    import(&definition, &confirmation)?;
    // An installed package is reported before its terms are shown again.
    let error = import(&definition, &Default::default()).unwrap_err();
    assert!(error.to_string().contains("already installed"), "{error}");
    Ok(())
}
