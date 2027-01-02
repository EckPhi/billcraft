use super::*;
use crate::plugin_store::wasm_archive::{self, test_archive, test_digest};
use crate::{database, plugin_store, runner};
use anyhow::Result;
use serde_json::Value;
use std::sync::Arc;

const PDF: &[u8] = b"%PDF-1.7\nexport fixture";

fn destination(kind: &str, org: &str, fields: Value) -> Value {
    json!({
        "id": format!("destination-{kind}"), "org_id": org, "type": kind, "name": kind,
        "enabled": true, "manual_only": false, "start_date": "2026-01-01",
        "document_types": ["invoice"], "fields": fields, "created_at": "2026-12-01T00:00:00Z",
    })
}

/// Links the documents to a vendor whose name comes from a register.
fn credit_vendor(state: &mut State, org: &str, original: &str) {
    let mut vendor = Vendor::new(org, "Acme Ltd");
    vendor.register_source = serde_json::from_value(json!({
        "source": "Data: Register", "jurisdiction": "AT", "namespace": "firmenbuch", "id": "123a",
        "retrieved_at": "2026-12-01T00:00:00Z", "name": original,
    }))
    .unwrap();
    for doc in &mut state.documents {
        doc.vendor_id = Some(vendor.id.clone());
    }
    state.vendors.push(vendor);
}

#[test]
fn only_a_name_from_the_register_has_a_source() {
    let mut state = State::default();
    state.documents.push(document("org", "a"));
    let of = |state: &State| VendorSource::of(state, &state.documents[0]);
    assert_eq!(of(&state), None);
    credit_vendor(&mut state, "org", "Acme Ltd");
    assert!(!of(&state).unwrap().name_changed);
    state.documents[0].vendor = "ACME LTD".into();
    assert!(of(&state).unwrap().name_changed);
    // The invoice kept another name.
    state.documents[0].vendor = "Acme Shop".into();
    assert_eq!(of(&state), None);
    state.documents[0].vendor = "Acme Ltd".into();
    state.vendors[0].org_id = "other".into();
    assert_eq!(of(&state), None);
    state.vendors[0].org_id = "org".into();
    // Only the address still comes from the register.
    state.vendors[0].register_source.as_mut().unwrap().name = None;
    assert_eq!(of(&state), None);
}

fn document(org: &str, id: &str) -> Document {
    serde_json::from_value(json!({
        "id": id, "org_id": org, "type": "invoice", "date": "2026-12-02", "vendor": "Acme Ltd",
        "invoice_id": id, "provider": "local", "pdf_file": "", "type_check": {"state": "answered"}, "amount": 120.0, "currency": "USD",
        "metadata": {"taxAmount": 20.0}, "created_at": "2026-12-02T00:00:00Z"
    }))
    .unwrap()
}

const INCLUDED_IDS: [&str; 3] = ["billcraft-email", "billcraft-folder", "billcraft-webhook"];

fn change_included(state: &mut State, id: &str, change: impl FnOnce(&mut Value)) {
    let entry = state
        .included_plugins
        .iter_mut()
        .find(|p| p.definition["id"] == id)
        .unwrap();
    change(&mut entry.definition);
    entry.version = entry.definition["version"].as_str().unwrap().into();
}

#[test]
fn a_new_installation_includes_exporters_without_saving_them() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for _ in 0..2 {
        let store = Store::open(dir.path())?;
        store.update(|s| s.settings.organization_name = "Saved".into());
        store.read(|s| -> Result<()> {
            assert!(s.plugins.is_empty());
            let ids: Vec<_> = package::exporters(s, &s.organizations[0].id)
                .map(|p| p.definition["id"].as_str().unwrap())
                .collect();
            assert_eq!(ids, INCLUDED_IDS);
            for entry in &s.included_plugins {
                if entry.definition["kind"] != "exporter" {
                    crate::payment::plugin::check(&entry.definition, &entry.wasm_module)?;
                    continue;
                }
                let manifest = package::Manifest::parse(&entry.definition)?;
                runtime::module(&manifest, &entry.wasm_module)?;
            }
            Ok(())
        })?;
        let db = rusqlite::Connection::open(dir.path().join("billcraft.sqlite3"))?;
        let saved: String = db.query_row("SELECT data FROM app_state", [], |row| row.get(0))?;
        assert!(INCLUDED_IDS.iter().all(|id| !saved.contains(id)));
        let modules: i64 =
            db.query_row("SELECT count(*) FROM wasm_modules", [], |row| row.get(0))?;
        assert_eq!(modules, 0);
    }
    Ok(())
}

#[tokio::test]
async fn saved_copies_are_replaced_by_the_included_exporters() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let org = store.org("").id;
    store.update(|s| {
        for id in INCLUDED_IDS.iter().chain(&["billcraft-paperless"]) {
            let mut package = wasm_archive::Package::from_archive(package::fixture(id)).unwrap();
            if *id == "billcraft-folder" {
                // A copy that was updated from the official catalog.
                package.definition["version"] = json!("9.0.0");
            }
            plugin_store::install_exporter_snapshot(s, &s.organizations[0].id.clone(), package, id)
                .unwrap();
        }
        for (kind, fields) in [
            (
                "billcraft-folder",
                json!({"directoryPath": dir.path().join("out")}),
            ),
            ("email", json!({"recipientEmail": "books@example.test"})),
            (
                "webhook",
                json!({"url": "https://example.test", "headers": {"Authorization": "secret"}}),
            ),
        ] {
            package::add_test_destination(s, destination(kind, &org, fields));
        }
        package::migrate_legacy_destinations(s);
    });
    store
        .store_document(document(&org, "invoice"), PDF)
        .ok()
        .unwrap();
    let destinations = store.read(|s| s.destinations.clone());
    let backup = serde_json::to_vec(&store.read(|s| s.clone()))?;
    drop(store);

    let restored = tempfile::tempdir()?;
    std::fs::create_dir(restored.path().join("documents"))?;
    for name in std::fs::read_dir(dir.path().join("documents"))? {
        let name = name?;
        std::fs::copy(
            name.path(),
            restored.path().join("documents").join(name.file_name()),
        )?;
    }
    std::fs::write(restored.path().join("state.json"), backup)?;
    for path in [dir.path(), restored.path()] {
        let store = Arc::new(Store::open(path)?);
        store.read(|s| -> Result<()> {
            let installed: Vec<_> = s.plugins.iter().map(|p| p.id.as_str()).collect();
            assert_eq!(installed, ["billcraft-paperless"]);
            assert_eq!(s.destinations, destinations);
            for dest in &s.destinations {
                let (entry, manifest) = package::resolve(s, dest)?;
                assert!(entry.id.starts_with("included:"));
                assert_ne!(entry.version, "9.0.0");
                package::approved(&manifest, dest)?;
            }
            Ok(())
        })?;
        let modules: i64 =
            store
                .db
                .lock()
                .unwrap()
                .query_row("SELECT count(*) FROM wasm_modules", [], |row| row.get(0))?;
        assert_eq!(modules, 1);
        export_job(
            store.clone(),
            &["invoice"],
            Some("destination-billcraft-folder"),
            false,
        )
        .await;
        store.read(|s| {
            let record = &s.documents[0].exports["destination-billcraft-folder"];
            assert_eq!(record.status, "completed", "{record:?}");
        });
    }
    Ok(())
}

#[tokio::test]
async fn a_conflicting_package_never_runs_in_place_of_an_included_exporter() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let org = store.org("").id;
    store
        .store_document(document(&org, "invoice"), PDF)
        .ok()
        .unwrap();
    // A valid exporter module that fails as soon as it runs.
    let failing = wat::parse_str(
        r#"(module (memory (export "memory") 1)
            (func (export "alloc") (param i32) (result i32) unreachable)
            (func (export "invoke") (param i32 i32 i32) (result i64) unreachable))"#,
    )?;
    store.update(|s| {
        // Installed from a custom source by a development build.
        let mut package =
            wasm_archive::Package::from_archive(package::fixture("billcraft-folder")).unwrap();
        package.definition["version"] = json!("9.0.0");
        package.definition["wasm"] = test_digest(&failing);
        package.module = failing;
        plugin_store::install_exporter_snapshot(
            s,
            &s.organizations[0].id.clone(),
            package,
            "billcraft-folder",
        )
        .unwrap();
        s.plugins[0].source_category = "custom".into();
        // An invoice collector that happens to use a reserved ID.
        let mut collector = s.plugins[0].clone();
        collector.id = "collector".into();
        collector.definition = crate::plugin::example_plugin();
        collector.definition["id"] = json!("billcraft-email");
        collector.wasm_module = Default::default();
        s.plugins.push(collector);
        package::add_test_destination(
            s,
            destination(
                "filesystem",
                &org,
                json!({"directoryPath": dir.path().join("out")}),
            ),
        );
    });
    drop(store);

    let store = Arc::new(Store::open(dir.path())?);
    store.read(|s| -> Result<()> {
        assert_eq!(s.plugins.len(), 2);
        let conflicts: Vec<_> = s
            .plugins
            .iter()
            .filter_map(crate::plugin_store::included::conflict)
            .collect();
        assert!(conflicts[0].ends_with("You can delete it."));
        assert!(conflicts[1].contains("This plugin keeps working"));
        assert_eq!(package::exporters(s, &s.organizations[0].id).count(), 3);
        let (entry, manifest) = package::resolve(s, &s.destinations[0])?;
        assert_eq!(entry.id, "included:billcraft-folder");
        package::approved(&manifest, &s.destinations[0])
    })?;
    export_job(
        store.clone(),
        &["invoice"],
        Some("destination-filesystem"),
        false,
    )
    .await;
    store.read(|s| {
        let record = &s.documents[0].exports["destination-filesystem"];
        assert_eq!(record.status, "completed", "{record:?}");
    });
    assert_eq!(
        std::fs::read(dir.path().join("out/Acme Ltd/invoice.pdf"))?,
        PDF
    );
    // The destination uses the included exporter, so it does not block the removal.
    plugin_store::delete(&store, &store.org("").id, "billcraft-folder")?;
    plugin_store::delete(&store, &store.org("").id, "collector")?;
    store.read(|s| package::resolve(s, &s.destinations[0]).map(|_| ()))
}

#[tokio::test]
async fn reserved_ids_cannot_be_installed_and_included_exporters_cannot_change() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let folder = tempfile::tempdir()?;
    std::fs::write(
        folder.path().join("exporter.zip"),
        package::fixture("billcraft-folder"),
    )?;
    let mut collector = crate::plugin::example_plugin();
    collector["id"] = json!("billcraft-email");
    std::fs::write(
        folder.path().join("collector.json"),
        serde_json::to_vec(&collector)?,
    )?;
    let source = plugin_store::add_source(
        &store,
        plugin_store::SourceInput {
            name: "Copies".into(),
            source_type: "local".into(),
            location: folder.path().display().to_string(),
        },
    )?;
    let files = plugin_store::catalog(&store, &source.id).await?;
    assert_eq!(files.len(), 2);
    for file in files {
        assert!(file.incompatibility.unwrap().contains("is reserved for"));
        let refused = plugin_store::install(&store, &source.id, &file.file).await;
        assert!(refused.unwrap_err().to_string().contains("is reserved for"));
    }
    let refused = plugin_store::save(&store, &store.org("").id, None, collector.clone());
    assert!(refused.unwrap_err().to_string().contains("is reserved for"));

    let id = "included:billcraft-folder";
    let errors = [
        plugin_store::delete(&store, &store.org("").id, id).err(),
        plugin_store::check(&store, &store.org("").id, id, None, None)
            .await
            .err(),
        plugin_store::preview(&store, id, true).await.err(),
        plugin_store::reset(&store, &store.org("").id, id, None).err(),
        plugin_store::save(&store, &store.org("").id, Some(id), collector).err(),
    ];
    for error in errors {
        assert!(error
            .unwrap()
            .to_string()
            .contains("included with BillCraft"));
    }
    store.read(|s| {
        assert!(s.plugins.is_empty());
        assert_eq!(package::exporters(s, &s.organizations[0].id).count(), 3);
    });
    Ok(())
}

#[tokio::test]
async fn an_upgrade_asks_for_a_review_only_when_the_requested_access_changes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Arc::new(Store::open(dir.path())?);
    let org = store.org("").id;
    store
        .store_document(document(&org, "invoice"), PDF)
        .ok()
        .unwrap();
    store.update(|s| {
        package::add_test_destination(
            s,
            destination(
                "filesystem",
                &org,
                json!({"directoryPath": dir.path().join("out")}),
            ),
        );
        // Stand in for a BillCraft release that includes a newer exporter.
        change_included(s, "billcraft-folder", |definition| {
            definition["version"] = json!("2.0.0");
            definition["description"] = json!("A newer version");
        });
    });
    let job = || {
        export_job(
            store.clone(),
            &["invoice"],
            Some("destination-filesystem"),
            false,
        )
    };
    let record = || store.read(|s| s.documents[0].exports["destination-filesystem"].clone());
    job().await;
    assert_eq!(record().status, "completed", "{:?}", record());

    let before = store.read(|s| s.destinations.clone());
    store.update(|s| {
        change_included(s, "billcraft-folder", |definition| {
            definition["version"] = json!("3.0.0");
            definition["hostCapability"] = json!({"kind": "local"});
            definition["fields"].as_array_mut().unwrap().pop();
        });
    });
    job().await;
    assert_eq!(record().status, "failed");
    assert!(record().error.unwrap().contains("access changed"));
    assert_eq!(store.read(|s| s.destinations.clone()), before);
    Ok(())
}

#[tokio::test]
async fn existing_sqlite_and_legacy_json_keep_export_settings_and_history() -> Result<()> {
    for legacy_json in [false, true] {
        let dir = tempfile::tempdir()?;
        let mut state = State::default();
        crate::store::migrate(&mut state);
        let org = state.organizations[0].id.clone();
        let configs = [
            (
                "filesystem",
                json!({"directoryPath":dir.path().join("archive"),"patternMode":"custom","filePattern":"{{vendor}}-{{invoiceId}}"}),
            ),
            (
                "webhook",
                json!({"url":"http://exporter.local","headers":{"Authorization":"Bearer secret"}}),
            ),
            (
                "paperless",
                json!({"url":"http://paperless.local:8000","apiToken":"paperless-secret"}),
            ),
            (
                "sevdesk",
                json!({"apiKey":"sevdesk-secret","defaultTaxRate":19}),
            ),
            ("lexware", json!({"apiKey":"lexware-secret"})),
            (
                "email",
                json!({"recipientEmail":"invoices@example.test","sendAllDocumentsInSingleEmail":true}),
            ),
        ];
        state.destinations = configs
            .into_iter()
            .map(|(kind, fields)| {
                serde_json::from_value(destination(
                    kind,
                    if legacy_json { "" } else { &org },
                    fields,
                ))
                .unwrap()
            })
            .collect();
        let mut doc = document(&org, "original");
        doc.pdf_file = "original.pdf".into();
        for dest in &state.destinations {
            doc.exports.insert(dest.id.clone(), serde_json::from_value(json!({
                "status": "completed", "reference": "old-reference", "timestamp": "2026-12-02T00:00:00Z",
            }))?);
        }
        std::fs::create_dir(dir.path().join("documents"))?;
        std::fs::write(dir.path().join("documents/original.pdf"), PDF)?;
        if legacy_json {
            state.documents.push(doc.clone());
            std::fs::write(dir.path().join("state.json"), serde_json::to_vec(&state)?)?;
        } else {
            let (db, _) = database::open(dir.path(), crate::secrets::Keys::None)?;
            database::save_state(&db, &mut state)?;
            database::write_document(&db, &doc, false)?;
        }
        let store = Store::open(dir.path())?;
        let source_folder = tempfile::tempdir()?;
        let source = plugin_store::add_source(
            &store,
            plugin_store::SourceInput {
                name: "Exporter catalog".into(),
                source_type: "local".into(),
                location: source_folder.path().display().to_string(),
            },
        )?;
        store.read(|s| {
            assert!(s.plugins.is_empty());
            assert_eq!(s.documents[0].exports, doc.exports);
            for (migrated, old) in s.destinations.iter().zip(&state.destinations) {
                let mut expected = old.clone();
                expected.org_id = org.clone();
                expected.exporter_grant.clone_from(&migrated.exporter_grant);
                expected.secret_fields.clone_from(&migrated.secret_fields);
                assert_eq!(*migrated, expected);
                if INCLUDED_IDS.contains(&package::legacy_id(&old.kind)) {
                    let (_, manifest) = package::resolve(s, migrated).unwrap();
                    package::approved(&manifest, migrated).unwrap();
                } else {
                    assert!(package::resolve(s, migrated).is_err());
                }
            }
        });
        let mut installed = 0;
        for (index, old) in state.destinations.iter().enumerate() {
            let id = package::legacy_id(&old.kind);
            if INCLUDED_IDS.contains(&id) {
                continue;
            }
            let name = format!("{id}.zip");
            std::fs::write(source_folder.path().join(&name), package::fixture(id))?;
            plugin_store::install(&store, &source.id, &name).await?;
            installed += 1;
            store.read(|s| -> Result<()> {
                assert_eq!(s.plugins.len(), installed);
                let migrated = &s.destinations[index];
                let (_, manifest) = package::resolve(s, migrated)?;
                package::approved(&manifest, migrated)?;
                assert_eq!(migrated.fields, old.fields);
                assert!(!manifest.public_settings(migrated).contains_key("apiKey"));
                assert!(!manifest.public_settings(migrated).contains_key("headers"));
                Ok(())
            })?;
        }
        let destinations = store.read(|s| s.destinations.clone());
        drop(store);
        let reopened = Arc::new(Store::open(dir.path())?);
        reopened.read(|s| {
            assert_eq!(s.plugins.len(), 3);
            assert_eq!(s.destinations, destinations);
            assert_eq!(s.documents[0].exports, doc.exports);
        });
        reopened
            .store_document(document(&org, "next"), b"%PDF-1.7\nnext")
            .ok()
            .unwrap();
        export_job(
            reopened.clone(),
            &["next"],
            Some("destination-filesystem"),
            false,
        )
        .await;
        assert_eq!(
            std::fs::read(dir.path().join("archive/Acme Ltd-next.pdf"))?,
            b"%PDF-1.7\nnext"
        );
    }
    Ok(())
}

#[tokio::test]
async fn exporter_catalog_rejects_bad_modules_and_requires_update_confirmation() -> Result<()> {
    let data = tempfile::tempdir()?;
    let store = Store::open(data.path())?;
    let dir = tempfile::tempdir()?;
    let archive = wasm_archive::Package::from_archive(package::fixture("billcraft-folder"))?;
    let mut definition = archive.definition;
    definition["id"] = json!("catalog-exporter");
    definition["name"] = json!("Catalog exporter");
    definition["version"] = json!("1.0.1");
    let file = dir.path().join("exporter.zip");
    let bytes = archive.module;
    std::fs::write(&file, test_archive(&definition, &bytes))?;
    let mut invalid = definition.clone();
    let module =
        wat::parse_str(r#"(module (import "wasi_snapshot_preview1" "path_open" (func)))"#)?;
    invalid["wasm"] = test_digest(&module);
    std::fs::write(
        dir.path().join("invalid.zip"),
        test_archive(&invalid, &module),
    )?;
    let source = plugin_store::add_source(
        &store,
        plugin_store::SourceInput {
            name: "Exporter test store".into(),
            source_type: "local".into(),
            location: dir.path().display().to_string(),
        },
    )?;
    let files = plugin_store::catalog(&store, &source.id).await?;
    assert_eq!(files.len(), 2);
    assert!(files
        .iter()
        .any(|f| f.kind.as_deref() == Some("exporter") && f.incompatibility.is_none()));
    assert!(files.iter().any(|f| f.file == "invalid.zip"
        && f.incompatibility
            .as_deref()
            .is_some_and(|s| s.contains("import"))));
    assert!(plugin_store::install(&store, &source.id, "invalid.zip")
        .await
        .is_err());
    let plugin = plugin_store::install(&store, &source.id, "exporter.zip").await?;
    definition["version"] = json!("1.1.0");
    definition["description"] = json!("Updated exporter");
    std::fs::write(&file, test_archive(&definition, &bytes))?;
    assert!(
        plugin_store::check(&store, &store.org("").id, &plugin.id, Some("1.1.0"), None)
            .await
            .is_err()
    );
    let preview = plugin_store::preview(&store, &plugin.id, true).await?;
    assert!(!preview.diff.contains("base64"));
    let updated = plugin_store::check(
        &store,
        &store.org("").id,
        &plugin.id,
        Some("1.1.0"),
        Some(&preview.token),
    )
    .await?;
    assert_eq!(updated.id, plugin.id);
    assert_eq!(updated.definition, definition);

    // A catalog that lags behind offers nothing, even when its older version is asked for.
    definition["version"] = json!("1.0.9");
    std::fs::write(&file, test_archive(&definition, &bytes))?;
    let checked = plugin_store::check(&store, &store.org("").id, &plugin.id, None, None).await?;
    assert_eq!(checked.latest_version, None);
    assert!(plugin_store::preview(&store, &plugin.id, true)
        .await
        .is_err());
    assert!(
        plugin_store::check(&store, &store.org("").id, &plugin.id, Some("1.0.9"), None)
            .await
            .is_err()
    );
    definition["version"] = json!("1.10.0");
    std::fs::write(&file, test_archive(&definition, &bytes))?;
    let checked = plugin_store::check(&store, &store.org("").id, &plugin.id, None, None).await?;
    assert_eq!(checked.latest_version.as_deref(), Some("1.10.0"));
    definition["version"] = json!("latest");
    std::fs::write(&file, test_archive(&definition, &bytes))?;
    assert!(
        plugin_store::check(&store, &store.org("").id, &plugin.id, None, None)
            .await
            .is_err()
    );
    Ok(())
}

async fn export_job(
    store: Arc<Store>,
    doc_ids: &[&str],
    destination: Option<&str>,
    automatic: bool,
) {
    let (app, rx) = runner::App::new(store.clone(), true);
    if automatic {
        app.auto_export(doc_ids[0].into());
    } else {
        app.manual_export(
            doc_ids.iter().map(|id| (*id).into()).collect(),
            destination.map(str::to_owned),
            vec![],
            false,
        );
    }
    drop(app);
    let (worker, _) = runner::App::new(store, true);
    runner::export_worker(worker, rx).await;
}

#[tokio::test]
async fn unavailable_and_denied_exporters_fail_and_retry_without_replaying_completed_exports(
) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Arc::new(Store::open(dir.path())?);
    let org = store.org("").id;
    let folder = dir.path().join("delivered");
    let missing_root = dir.path().join("denied");
    store
        .store_document(document(&org, "inv"), PDF)
        .ok()
        .unwrap();
    let archive = wasm_archive::Package::from_archive(package::fixture("billcraft-folder"))?;
    let original = archive.definition;
    let package = |definition| wasm_archive::Package {
        definition,
        module: archive.module.clone(),
    };
    store.update(|s| {
        package::add_test_destination(
            s,
            destination("filesystem", &org, json!({"directoryPath":folder})),
        );
        let mut unavailable: Destination =
            serde_json::from_value(destination("unavailable-exporter", &org, json!({}))).unwrap();
        unavailable.exporter_grant = Some("old-grant".into());
        s.destinations.push(unavailable);
        let mut denied = original.clone();
        denied["id"] = json!("denied-exporter");
        denied["hostCapability"] = json!({"kind":"local"});
        denied["fields"] = json!([]);
        plugin_store::install_exporter_snapshot(
            s,
            &s.organizations[0].id.clone(),
            package(denied),
            "denied-exporter",
        )
        .unwrap();
        package::add_test_destination(
            s,
            destination(
                "denied-exporter",
                &org,
                json!({"directoryPath":missing_root}),
            ),
        );
        let mut incompatible = original.clone();
        incompatible["id"] = json!("incompatible-exporter");
        plugin_store::install_exporter_snapshot(
            s,
            &s.organizations[0].id.clone(),
            package(incompatible),
            "incompatible-exporter",
        )
        .unwrap();
        package::add_test_destination(
            s,
            destination(
                "incompatible-exporter",
                &org,
                json!({"directoryPath":missing_root}),
            ),
        );
        s.plugins
            .iter_mut()
            .find(|p| p.definition["id"] == "incompatible-exporter")
            .unwrap()
            .definition["contractVersion"] = json!(2);
    });
    export_job(store.clone(), &["inv"], None, true).await;
    let first = store.read(|s| s.documents[0].exports.clone());
    assert_eq!(first["destination-filesystem"].status, "completed");
    // It waits, because nothing is wrong with the invoice.
    let waiting = &first["destination-unavailable-exporter"];
    assert_eq!(waiting.status, runner::BLOCKED);
    assert_eq!(
        waiting.error.as_deref(),
        Some("The exporter unavailable-exporter is not installed")
    );
    let queued = || {
        let (app, _jobs) = runner::App::new(store.clone(), true);
        crate::web::requeue_unblocked(&app)
    };
    assert_eq!(queued(), 0);
    // A manual export in the meantime does not end the wait.
    let id = "destination-unavailable-exporter";
    export_job(store.clone(), &["inv"], Some(id), false).await;
    assert_eq!(store.read(|s| s.documents[0].exports[id].clone()), *waiting);
    assert!(first["destination-denied-exporter"]
        .error
        .as_deref()
        .unwrap()
        .contains("undeclared capability"));
    assert!(first["destination-incompatible-exporter"]
        .error
        .as_deref()
        .unwrap()
        .contains("Unsupported"));
    assert!(!missing_root.exists());

    store.update(|s| {
        let mut installed = original.clone();
        installed["id"] = json!("unavailable-exporter");
        plugin_store::install_exporter_snapshot(
            s,
            &s.organizations[0].id.clone(),
            package(installed),
            "unavailable-exporter",
        )
        .unwrap();
    });
    let resume = |times: usize| {
        let (app, rx) = runner::App::new(store.clone(), true);
        for _ in 0..times {
            app.resume_export("inv".into(), id.into());
        }
        let (worker, _) = runner::App::new(store.clone(), true);
        runner::export_worker(worker, rx)
    };
    assert_eq!(queued(), 1);
    resume(1).await;
    let failed = store.read(|s| s.documents[0].exports[id].clone());
    assert_eq!(failed.status, "failed");
    // A second job for the same wait does not try again.
    resume(2).await;
    assert_eq!(store.read(|s| s.documents[0].exports[id].clone()), failed);
    store.read(|s| {
        let retry = &s.documents[0].exports;
        // The failures at the other destinations have nothing to do with the installed plugin.
        for kind in ["filesystem", "denied-exporter", "incompatible-exporter"] {
            let other = format!("destination-{kind}");
            assert_eq!(first[&other], retry[&other]);
        }
        assert!(retry["destination-unavailable-exporter"]
            .error
            .as_deref()
            .unwrap()
            .contains("access changed"));
    });
    store.update(|s| {
        s.destinations.retain(|d| d.kind != "unavailable-exporter");
        package::add_test_destination(
            s,
            destination(
                "unavailable-exporter",
                &org,
                json!({"directoryPath":missing_root}),
            ),
        );
    });
    export_job(
        store.clone(),
        &["inv"],
        Some("destination-unavailable-exporter"),
        false,
    )
    .await;
    assert_eq!(std::fs::read(missing_root.join("Acme Ltd/inv.pdf"))?, PDF);
    assert_eq!(
        store.read(
            |s| s.documents[0].exports["destination-unavailable-exporter"]
                .status
                .clone()
        ),
        "completed"
    );
    Ok(())
}

#[tokio::test]
async fn network_exporters_keep_legacy_request_shapes_and_host_injects_credentials() -> Result<()> {
    use axum::{body::to_bytes, extract::Request, response::IntoResponse, Router};
    use base64::{engine::general_purpose::STANDARD, Engine};
    use tokio::sync::mpsc;

    let (tx, mut rx) = mpsc::unbounded_channel();
    let app = Router::new().fallback(move |request: Request| {
        let tx = tx.clone();
        async move {
            let path = request.uri().path().to_owned();
            let reply = match path.as_str() {
                "/api/" => "{}",
                "/api/documents/post_document/" => "\"paperless-task\"",
                "/uploadTempFile" => r#"{"objects":{"filename":"temp.pdf"}}"#,
                "/saveVoucher" => r#"{"objects":{"voucher":{"voucherNumber":"V42"}}}"#,
                "/vouchers" => r#"{"id":"voucher-42"}"#,
                "/vouchers/voucher-42/files" => "{}",
                "/webhook" => "received",
                _ => return axum::http::StatusCode::NOT_FOUND.into_response(),
            };
            let (parts, body) = request.into_parts();
            let bytes = to_bytes(body, 1024 * 1024).await.unwrap();
            tx.send((parts, bytes)).unwrap();
            reply.into_response()
        }
    });
    let listen = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listen.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listen, app).await.unwrap() });

    let dir = tempfile::tempdir()?;
    let store = Arc::new(Store::open(dir.path())?);
    let org = store.org("").id;
    store
        .store_document(document(&org, "invoice-42"), PDF)
        .ok()
        .unwrap();
    // Fixed production endpoints stay in the published packages. Rebind the test copies
    // to the fixture and grant the revised manifest before invoking the normal worker.
    store.update(|state| {
        for (id, names) in [
            ("billcraft-sevdesk", vec![("upload","/uploadTempFile"),("save","/saveVoucher")]),
            ("billcraft-lexware", vec![("create","/vouchers"),("attach","/vouchers")]),
        ] {
            package::install_test_fixture(state, &state.organizations[0].id.clone(), id);
            let plugin = state.plugins.iter_mut().find(|p| p.definition["id"] == id).unwrap();
            for (endpoint, path) in names {
                plugin.definition["hostCapability"]["endpoints"][endpoint]["url"] = json!(format!("{origin}{path}"));
            }
        }
        for (kind, fields) in [
            ("paperless", json!({"url": origin, "apiToken":"paperless-private"})),
            ("sevdesk", json!({"apiKey":"sevdesk-private","defaultTaxRate":19})),
            ("lexware", json!({"apiKey":"lexware-private"})),
            ("webhook", json!({"url":format!("{origin}/webhook"),"headers":{"Authorization":"Bearer webhook-private"}})),
        ] {
            package::add_test_destination(state, destination(kind, &org, fields));
        }
        // The published packages ignore the source.
        credit_vendor(state, &org, "Acme Limited");
    });

    let paperless = store.read(|s| s.destinations[0].clone());
    let (_, manifest) = plan(&store, &paperless)?;
    assert_eq!(
        dispatch(
            &store,
            &paperless,
            manifest,
            runtime::Operation::Test,
            &[],
            &HashMap::new()
        )
        .await?
        .shared()?,
        "Connected"
    );

    export_job(store.clone(), &["invoice-42"], None, true).await;
    store.read(|s| {
        let records = &s.documents[0].exports;
        for (kind, reference) in [
            ("paperless", "paperless-task"),
            ("sevdesk", "V42"),
            ("lexware", "voucher-42"),
            ("webhook", "received"),
        ] {
            assert_eq!(
                records[&format!("destination-{kind}")].reference.as_deref(),
                Some(reference),
                "{records:?}"
            );
        }
    });
    let mut requests = HashMap::new();
    while let Ok((parts, bytes)) = rx.try_recv() {
        requests.insert(parts.uri.path().to_owned(), (parts, bytes));
    }
    assert_eq!(requests.len(), 7);
    assert_eq!(requests["/api/"].0.method, "GET");
    let (paperless, body) = &requests["/api/documents/post_document/"];
    assert_eq!(
        paperless.headers["Authorization"],
        "Token paperless-private"
    );
    assert_eq!(paperless.headers["Accept"], "application/json; version=9");
    let multipart = String::from_utf8_lossy(body);
    assert!(multipart.contains("name=\"document\"; filename=\"Acme-Ltd-invoice-42.pdf\""));
    assert!(multipart.contains("Acme Ltd - invoice-42"));
    assert!(multipart.contains("2026-12-02"));
    assert!(multipart.contains(std::str::from_utf8(PDF)?));
    assert_eq!(
        requests["/uploadTempFile"].0.headers["Authorization"],
        "sevdesk-private"
    );
    assert!(
        String::from_utf8_lossy(&requests["/uploadTempFile"].1).contains(std::str::from_utf8(PDF)?)
    );
    let voucher: Value = serde_json::from_slice(&requests["/saveVoucher"].1)?;
    assert_eq!(voucher["voucher"]["voucherDate"], "02.12.2026");
    assert_eq!(voucher["voucher"]["currency"], "USD");
    assert_eq!(voucher["voucherPosSave"][0]["taxRate"], 20.0);
    assert_eq!(voucher["filename"], "temp.pdf");
    let voucher: Value = serde_json::from_slice(&requests["/vouchers"].1)?;
    assert_eq!(voucher["type"], "purchaseinvoice");
    assert_eq!(voucher["totalGrossAmount"], "120.00");
    assert_eq!(
        requests["/vouchers/voucher-42/files"].0.headers["Authorization"],
        "Bearer lexware-private"
    );
    assert!(
        String::from_utf8_lossy(&requests["/vouchers/voucher-42/files"].1)
            .contains("filename=\"invoice-42.pdf\"")
    );
    assert_eq!(
        requests["/webhook"].0.headers["Authorization"],
        "Bearer webhook-private"
    );
    let webhook: Value = serde_json::from_slice(&requests["/webhook"].1)?;
    assert_eq!(webhook["documentId"], "invoice-42");
    assert_eq!(webhook["pdfBase64"], STANDARD.encode(PDF));
    assert!(!webhook.to_string().contains("private"));
    assert_eq!(webhook["vendor"], "Acme Ltd");
    assert_eq!(
        webhook["vendorSource"],
        json!({"source": "Data: Register", "jurisdiction": "AT", "namespace": "firmenbuch",
            "id": "123a", "retrievedAt": "2026-12-01T00:00:00Z", "nameChanged": true})
    );
    server.abort();
    Ok(())
}

/// An SMTP server that accepts one message and hands it over.
pub(crate) async fn smtp_sink() -> Result<(
    u16,
    tokio::sync::oneshot::Receiver<Vec<u8>>,
    tokio::task::JoinHandle<()>,
)> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let (sent, received) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        stream.write_all(b"220 localhost ESMTP\r\n").await.unwrap();
        let mut message = Vec::new();
        let mut body = false;
        let mut sent = Some(sent);
        loop {
            let mut line = Vec::new();
            if stream.read_until(b'\n', &mut line).await.unwrap() == 0 {
                break;
            }
            let reply: &[u8] = if body {
                if line == b".\r\n" {
                    body = false;
                    sent.take()
                        .unwrap()
                        .send(std::mem::take(&mut message))
                        .unwrap();
                    b"250 accepted\r\n"
                } else {
                    message.extend_from_slice(&line);
                    continue;
                }
            } else if line.starts_with(b"EHLO ") {
                b"250 localhost\r\n"
            } else if line.starts_with(b"MAIL FROM:") || line.starts_with(b"RCPT TO:") {
                b"250 OK\r\n"
            } else if line == b"DATA\r\n" {
                body = true;
                b"354 Continue\r\n"
            } else {
                b"221 Goodbye\r\n"
            };
            stream.write_all(reply).await.unwrap();
        }
    });
    Ok((port, received, server))
}

fn sink_settings(port: u16) -> SmtpSettings {
    SmtpSettings {
        host: "127.0.0.1".into(),
        port,
        security: "none".into(),
        from: "sender@example.test".into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn email_batches_attach_one_zip_and_record_both_documents() -> Result<()> {
    use std::io::{Cursor, Read};

    let (port, received, server) = smtp_sink().await?;
    let dir = tempfile::tempdir()?;
    let store = Arc::new(Store::open(dir.path())?);
    let org = store.org("").id;
    for id in ["first", "second"] {
        store
            .store_document(document(&org, id), format!("%PDF-1.7\n{id}").as_bytes())
            .ok()
            .unwrap();
    }
    store.update(|s| {
        s.settings.smtp = sink_settings(port);
        credit_vendor(s, &org, "Acme Ltd");
        package::add_test_destination(
            s,
            destination(
                "email",
                &org,
                json!({
                    "recipientEmail":"receiver@example.test","sendAllDocumentsInSingleEmail":true,
                }),
            ),
        );
    });
    export_job(store.clone(), &["first", "second"], None, false).await;
    let message = tokio::time::timeout(std::time::Duration::from_secs(3), received).await??;
    let parsed = mail_parser::MessageParser::default()
        .parse(&message)
        .context("Invalid test email")?;
    assert_eq!(parsed.subject(), Some("BillCraft export (2 documents)"));
    let body = parsed.body_text(0).context("No text")?.replace('\r', "");
    let credit = "Source of these names: Data: Register\n- Acme Ltd (firmenbuch 123a, 2026-12-01)";
    // Once, although both invoices have the vendor.
    assert_eq!(body.matches(credit).count(), 1, "{body}");
    assert_eq!(body.matches("firmenbuch").count(), 1, "{body}");
    assert_eq!(parsed.attachment_count(), 1);
    let attachment = parsed.attachment(0).context("No mail attachment")?;
    use mail_parser::MimeHeaders;
    assert_eq!(attachment.attachment_name(), Some("invoices.zip"));
    let mut zip = zip::ZipArchive::new(Cursor::new(attachment.contents()))?;
    assert_eq!(zip.len(), 2);
    for id in ["first", "second"] {
        let mut contents = String::new();
        zip.by_name(&format!("{id}.pdf"))?
            .read_to_string(&mut contents)?;
        assert_eq!(contents, format!("%PDF-1.7\n{id}"));
    }
    store.read(|s| {
        for doc in &s.documents {
            assert_eq!(doc.exports["destination-email"].status, "completed");
        }
    });
    server.abort();
    Ok(())
}

#[tokio::test]
async fn included_exporters_test_their_connection() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let org = store.org("").id;
    let folder = dir.path().join("out");
    let blocked = dir.path().join("file");
    std::fs::write(&blocked, "not a folder")?;
    let test = async |kind: &str, fields: Value| {
        store.update(|s| {
            s.destinations.clear();
            package::add_test_destination(s, destination(kind, &org, fields));
        });
        let dest = store.read(|s| s.destinations[0].clone());
        let (_, manifest) = plan(&store, &dest)?;
        let docs = HashMap::new();
        dispatch(
            &store,
            &dest,
            manifest,
            runtime::Operation::Test,
            &[],
            &docs,
        )
        .await?
        .shared()
    };
    let code = |result: Result<String>| {
        let error = result.unwrap_err();
        error.downcast_ref::<runtime::Failure>().unwrap().code
    };
    let reply = test("billcraft-folder", json!({"directoryPath": folder})).await?;
    assert!(reply.contains("can be written to"), "{reply}");
    assert_eq!(std::fs::read_dir(&folder)?.count(), 0);
    let failed = test("billcraft-folder", json!({"directoryPath": blocked})).await;
    assert_eq!(code(failed), Some(FailureCode::InvalidConfiguration));

    let email = json!({"recipientEmail": "books@example.test"});
    let failed = test("billcraft-email", email.clone()).await;
    assert_eq!(code(failed), Some(FailureCode::InvalidConfiguration));
    store.update(|s| s.settings.smtp = sink_settings(1));
    assert_eq!(test("billcraft-email", email).await?, "Ready");

    let reply = test("billcraft-webhook", json!({"url": "http://127.0.0.1:1"})).await?;
    assert!(reply.contains("first export"), "{reply}");
    Ok(())
}

#[tokio::test]
async fn webhook_retry_stays_in_the_worker_and_never_follows_a_redirect() -> Result<()> {
    use axum::{http::StatusCode, response::IntoResponse, routing::post, Router};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let captures = Arc::new(AtomicUsize::new(0));
    let out_of_scope = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route(
            "/hook",
            post({
                let captures = captures.clone();
                move || {
                    let attempt = captures.fetch_add(1, Ordering::SeqCst);
                    async move {
                        match attempt {
                            0 => StatusCode::SERVICE_UNAVAILABLE.into_response(),
                            1 => (StatusCode::TEMPORARY_REDIRECT, [("Location", "/elsewhere")])
                                .into_response(),
                            _ => "retried".into_response(),
                        }
                    }
                }
            }),
        )
        .route(
            "/elsewhere",
            post({
                let out_of_scope = out_of_scope.clone();
                move || {
                    out_of_scope.fetch_add(1, Ordering::SeqCst);
                    async { "out of scope" }
                }
            }),
        );
    let listen = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/hook", listen.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listen, app).await.unwrap() });
    let dir = tempfile::tempdir()?;
    let store = Arc::new(Store::open(dir.path())?);
    let org = store.org("").id;
    store
        .store_document(document(&org, "invoice"), PDF)
        .ok()
        .unwrap();
    store.update(|s| {
        package::add_test_destination(s, destination("webhook", &org, json!({"url":url})))
    });
    for (expected, code) in [
        (503, FailureCode::ServiceUnavailable),
        (307, FailureCode::InvalidConfiguration),
    ] {
        export_job(
            store.clone(),
            &["invoice"],
            Some("destination-webhook"),
            false,
        )
        .await;
        store.read(|s| {
            let record = &s.documents[0].exports["destination-webhook"];
            assert_eq!(record.status, "failed");
            assert!(record
                .error
                .as_deref()
                .unwrap()
                .contains(&expected.to_string()));
            assert_eq!(record.code, Some(code));
        });
    }
    assert_eq!(captures.load(Ordering::SeqCst), 2);
    assert_eq!(out_of_scope.load(Ordering::SeqCst), 0);
    export_job(
        store.clone(),
        &["invoice"],
        Some("destination-webhook"),
        false,
    )
    .await;
    export_job(store.clone(), &["invoice"], None, true).await;
    assert_eq!(captures.load(Ordering::SeqCst), 3);
    assert_eq!(
        store
            .read(|s| s.documents[0].exports["destination-webhook"]
                .reference
                .clone())
            .as_deref(),
        Some("retried")
    );
    server.abort();
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn folder_export_follows_a_linked_subfolder_and_refuses_stale_configuration() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let org = store.org("").id;
    let root = dir.path().join("approved");
    let outside = dir.path().join("other-disk");
    std::fs::create_dir(&root)?;
    std::fs::create_dir(&outside)?;
    std::os::unix::fs::symlink(&outside, root.join("Acme Ltd"))?;
    store
        .store_document(document(&org, "invoice"), PDF)
        .ok()
        .unwrap();
    store.update(|s| {
        package::add_test_destination(
            s,
            destination("filesystem", &org, json!({"directoryPath":root})),
        )
    });
    let (dest, docs, contexts) = store.read(|s| {
        (
            s.destinations[0].clone(),
            s.documents.clone(),
            s.documents
                .iter()
                .map(|doc| (doc.id.clone(), ExportContext::of(s, doc)))
                .collect(),
        )
    });
    let (_, manifest) = plan(&store, &dest)?;
    let result = dispatch(
        &store,
        &dest,
        manifest.clone(),
        runtime::Operation::One,
        &docs,
        &contexts,
    )
    .await;
    let reference = result?.shared()?;
    assert_eq!(
        reference,
        root.join("Acme Ltd/invoice.pdf").display().to_string()
    );
    assert_eq!(std::fs::read(outside.join("invoice.pdf"))?, PDF);

    std::fs::remove_file(root.join("Acme Ltd"))?;
    store.update(|s| s.destinations[0].enabled = false);
    let result = dispatch(
        &store,
        &dest,
        manifest,
        runtime::Operation::One,
        &docs,
        &contexts,
    )
    .await;
    assert!(
        matches!(result, Err(error) if error.to_string().contains("changed before export began"))
    );
    assert_eq!(std::fs::read_dir(&root)?.count(), 0);
    Ok(())
}

#[tokio::test]
async fn a_large_email_batch_is_delivered_as_one_message() -> Result<()> {
    let (port, received, server) = smtp_sink().await?;
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let org = store.org("").id;
    let stored = store.store_document(document(&org, "first"), PDF).ok();
    let pdf_file = stored.unwrap().pdf_file;
    store.update(|s| {
        s.settings.smtp = sink_settings(port);
        package::add_test_destination(
            s,
            destination(
                "email",
                &org,
                json!({"recipientEmail":"receiver@example.test","sendAllDocumentsInSingleEmail":true}),
            ),
        );
    });
    let docs: Vec<_> = (0..1500)
        .map(|n| Document {
            pdf_file: pdf_file.clone(),
            // Files with the same name both arrive.
            invoice_id: if n < 2 {
                "same".into()
            } else {
                format!("n{n}")
            },
            ..document(&org, &format!("invoice-{n}"))
        })
        .collect();
    let (dest, contexts) = store.read(|s| {
        let contexts = docs
            .iter()
            .map(|doc| (doc.id.clone(), ExportContext::of(s, doc)))
            .collect();
        (s.destinations[0].clone(), contexts)
    });
    let (_, manifest) = plan(&store, &dest)?;
    let operation = runtime::Operation::Batch;
    dispatch(&store, &dest, manifest, operation, &docs, &contexts).await?;
    let message = received.await?;
    let parsed = mail_parser::MessageParser::default()
        .parse(&message)
        .context("Invalid test email")?;
    let zip = parsed.attachment(0).context("No mail attachment")?;
    let zip = zip::ZipArchive::new(std::io::Cursor::new(zip.contents()))?;
    assert_eq!(zip.len(), docs.len());
    server.abort();
    Ok(())
}

#[tokio::test]
async fn an_accepted_webhook_stays_delivered_when_its_reply_breaks_off() -> Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/hook?v=1", listener.local_addr()?);
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"}") {
            assert!(stream.read_buf(&mut request).await.unwrap() > 0);
        }
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nreceived 1012")
            .await
            .unwrap();
        String::from_utf8(request).unwrap()
    });
    let dir = tempfile::tempdir()?;
    let store = Arc::new(Store::open(dir.path())?);
    let org = store.org("").id;
    store
        .store_document(document(&org, "invoice"), PDF)
        .ok()
        .unwrap();
    store.update(|s| {
        package::add_test_destination(
            s,
            destination(
                "webhook",
                &org,
                json!({"url":url,"headers":{"Host":"hooks.internal"}}),
            ),
        )
    });
    export_job(store.clone(), &["invoice"], None, true).await;
    let record = store.read(|s| s.documents[0].exports["destination-webhook"].clone());
    assert_eq!(record.status, "completed", "{record:?}");
    // The `1` in the address is too short to be a secret, so the reference keeps its digits.
    assert_eq!(record.reference.as_deref(), Some("received 1012"));
    let request = server.await?.to_ascii_lowercase();
    assert!(request.contains("host: hooks.internal\r\n"), "{request}");
    assert_eq!(request.matches("\r\nhost:").count(), 1);
    Ok(())
}

#[tokio::test]
async fn a_running_job_uses_the_current_destination_and_stops_when_it_is_removed() -> Result<()> {
    use axum::{routing::post, Router};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let dir = tempfile::tempdir()?;
    let store = Arc::new(Store::open(dir.path())?);
    let org = store.org("").id;
    let requests = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/hook",
        post({
            let (store, requests) = (store.clone(), requests.clone());
            move || {
                let request = requests.fetch_add(1, Ordering::SeqCst);
                store.update(|s| match request {
                    0 => s.destinations[0].name = "Renamed".into(),
                    1 => change_included(s, "billcraft-webhook", |definition| {
                        definition["version"] = json!("2.0.0");
                    }),
                    _ => s.destinations.clear(),
                });
                async { "received" }
            }
        }),
    );
    let listen = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/hook", listen.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listen, app).await.unwrap() });
    let ids = ["one", "two", "three", "four"];
    for id in ids {
        store
            .store_document(document(&org, id), format!("%PDF-1.7\n{id}").as_bytes())
            .ok()
            .unwrap();
    }
    store.update(|s| {
        package::add_test_destination(s, destination("webhook", &org, json!({"url":url})))
    });
    export_job(store.clone(), &ids, None, false).await;
    assert_eq!(requests.load(Ordering::SeqCst), 3);
    store.read(|s| {
        let status = |doc: &Document| {
            doc.exports
                .get("destination-webhook")
                .map(|record| record.status.clone())
        };
        let statuses: Vec<_> = s.documents.iter().map(status).collect();
        let done = Some("completed".to_string());
        assert_eq!(statuses, [done.clone(), done.clone(), done, None]);
    });
    server.abort();
    Ok(())
}

#[test]
fn users_may_set_host_but_not_message_framing_headers() {
    assert!(host::configured_header("Host", "hooks.internal").is_ok());
    assert!(host::configured_header("Connection", "close").is_ok());
    for name in ["Content-Length", "Transfer-Encoding", "Upgrade"] {
        assert!(host::configured_header(name, "1").is_err());
        assert!(host::header(name, "1").is_err());
    }
    assert!(host::header("Host", "elsewhere.test").is_err());
}

#[test]
fn plugin_modules_are_stored_once_outside_the_saved_state() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let stored = |dir: &std::path::Path| -> Result<(i64, bool)> {
        let db = rusqlite::Connection::open(dir.join("billcraft.sqlite3"))?;
        let modules = db.query_row("SELECT count(*) FROM wasm_modules", [], |row| row.get(0))?;
        let inline = "SELECT instr(data, 'wasm_module') > 0 FROM app_state";
        Ok((modules, db.query_row(inline, [], |row| row.get(0))?))
    };
    let store = Store::open(dir.path())?;
    store.update(|s| {
        for id in ["billcraft-paperless", "billcraft-sevdesk"] {
            package::install_test_fixture(s, &s.organizations[0].id.clone(), id);
        }
    });
    let before = store.read(|s| s.plugins[0].wasm_module.clone());
    assert!(!before.is_empty());
    assert_eq!(stored(dir.path())?, (2, false));
    drop(store);
    let store = Store::open(dir.path())?;
    assert_eq!(store.read(|s| s.plugins[0].wasm_module.clone()), before);
    plugin_store::delete(&store, &store.org("").id, "billcraft-sevdesk")?;
    assert_eq!(stored(dir.path())?, (1, false));

    // A backup carries its own copy of the modules.
    let backup = serde_json::to_vec(&store.read(|s| s.clone()))?;
    let restored = tempfile::tempdir()?;
    std::fs::create_dir(restored.path().join("documents"))?;
    std::fs::write(restored.path().join("state.json"), backup)?;
    let restored_store = Store::open(restored.path())?;
    assert_eq!(
        restored_store.read(|s| s.plugins[0].wasm_module.clone()),
        before
    );
    assert_eq!(stored(restored.path())?, (1, false));
    Ok(())
}

mod failures {
    use super::*;
    use crate::model::FailureCode::*;
    use axum::{extract::Request, http::StatusCode, response::IntoResponse, Router};
    use runtime::{Failure, Operation, Report};
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::time::Duration;

    const ENDPOINTS: [&str; 2] = ["create", "attach"];

    /// A reply from the test server; `None` never answers.
    type Reply = Option<(u16, &'static str)>;

    struct Service {
        dir: tempfile::TempDir,
        store: Arc<Store>,
        origin: String,
        /// The address and body of each request.
        received: Arc<Mutex<Vec<(String, String)>>>,
        replies: Arc<Mutex<VecDeque<Reply>>>,
        /// Another address for the guest's second request.
        attach: Option<String>,
        /// Endpoints whose requests never leave a record.
        temporary: &'static [&'static str],
    }

    impl Service {
        async fn start(replies: impl IntoIterator<Item = Reply>) -> Result<Self> {
            let replies = Arc::new(Mutex::new(replies.into_iter().collect::<VecDeque<_>>()));
            let received = Arc::new(Mutex::new(vec![]));
            let app = Router::new().fallback({
                let (replies, received) = (replies.clone(), received.clone());
                move |request: Request| {
                    let received = received.clone();
                    let uri = request.uri().to_string();
                    let reply = replies
                        .lock()
                        .unwrap()
                        .pop_front()
                        .expect("unexpected request");
                    async move {
                        // Read the upload, so closing early does not reset the connection.
                        let body = axum::body::to_bytes(request.into_body(), 1 << 20).await;
                        let body = String::from_utf8_lossy(&body.unwrap_or_default()).into_owned();
                        received.lock().unwrap().push((uri, body));
                        match reply {
                            Some((status, body)) => {
                                (StatusCode::from_u16(status).unwrap(), body).into_response()
                            }
                            None => std::future::pending().await,
                        }
                    }
                }
            });
            let listen = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let origin = format!("http://{}", listen.local_addr()?);
            tokio::spawn(async move { axum::serve(listen, app).await.unwrap() });
            let dir = tempfile::tempdir()?;
            let store = Arc::new(Store::open(dir.path())?);
            let org = store.org("").id;
            for id in ["first", "second"] {
                store
                    .store_document(document(&org, id), format!("%PDF-1.7\n{id}").as_bytes())
                    .ok()
                    .unwrap();
            }
            Ok(Self {
                dir,
                store,
                origin,
                received,
                replies,
                attach: None,
                temporary: &[],
            })
        }

        /// The published Lexware package, which returns no codes, with this server's address.
        fn lexware(&self) {
            let org = self.store.org("").id;
            self.store.update(|s| {
                package::install_test_fixture(
                    s,
                    &s.organizations[0].id.clone(),
                    "billcraft-lexware",
                );
                let plugin = s
                    .plugins
                    .iter_mut()
                    .find(|p| p.definition["id"] == "billcraft-lexware")
                    .unwrap();
                for name in ENDPOINTS {
                    plugin.definition["hostCapability"]["endpoints"][name]["url"] =
                        json!(format!("{}/vouchers", self.origin));
                }
                package::add_test_destination(
                    s,
                    destination("lexware", &org, json!({"apiKey":"secret"})),
                );
            });
        }

        fn answer(&self, replies: impl IntoIterator<Item = Reply>) {
            self.replies.lock().unwrap().extend(replies);
        }

        fn requests(&self) -> usize {
            self.received.lock().unwrap().len()
        }

        fn record(&self) -> ExportRecord {
            self.store
                .read(|s| s.documents[0].exports["destination-lexware"].clone())
        }

        /// Run a guest that makes `calls` requests and then returns `result`.
        async fn guest(&self, calls: usize, result: &str, batch: bool) -> Result<Report> {
            let endpoint = json!({"method":"POST","body":"json","url":self.origin});
            let mut attach = endpoint.clone();
            if let Some(url) = &self.attach {
                attach["url"] = json!(url);
            }
            let operation = if batch {
                Operation::Batch
            } else {
                Operation::One
            };
            self.run(
                json!({"create":endpoint,"attach":attach}),
                guest(calls, result),
                operation,
            )
            .await
        }

        async fn run(
            &self,
            endpoints: Value,
            module: Vec<u8>,
            operation: Operation,
        ) -> Result<Report> {
            let batch = operation == Operation::Batch;
            let (docs, contexts, org) = self.store.read(|s| {
                let docs: Vec<_> = s
                    .documents
                    .iter()
                    .take(1 + usize::from(batch))
                    .cloned()
                    .collect();
                let contexts: HashMap<_, _> = docs
                    .iter()
                    .map(|d| (d.id.clone(), ExportContext::of(s, d)))
                    .collect();
                (docs, contexts, s.organizations[0].id.clone())
            });
            let manifest = package::Manifest::parse(&json!({
                "id":"test-guest", "name":"Test", "version":"1.0.0", "kind":"exporter",
                "schemaVersion":1, "contractVersion":1, "wasmAbiVersion":1,
                "description":"Test", "fields":[],
                "hostCapability":{"kind":"http","endpoints":endpoints},
                "temporaryEndpoints":self.temporary,
                "wasm":test_digest(&module),
            }))?;
            let dest: Destination =
                serde_json::from_value(destination("test-guest", &org, json!({})))?;
            let host = host::Invocation::new(
                &manifest,
                operation,
                dest,
                self.dir.path().into(),
                Default::default(),
                docs,
                contexts,
            );
            let permit = runtime::acquire().await?;
            runtime::run(
                permit,
                manifest,
                Arc::new(module),
                host,
                operation,
                json!({}),
            )
            .await
        }

        async fn failure(&self, calls: usize, result: &str) -> Failure {
            match self.guest(calls, result, false).await {
                Ok(_) => panic!("{result} was accepted"),
                Err(error) => Failure::from_error(error),
            }
        }
    }

    /// A guest result: the host's last reply, unchanged.
    const FORWARD: &str = "forward";

    fn guest(calls: usize, result: &str) -> Vec<u8> {
        let requests = ENDPOINTS.iter().take(calls);
        let requests: Vec<_> = requests
            .map(|endpoint| json!({"op":"http","endpoint":endpoint,"json":{}}))
            .collect();
        guest_with(&requests, result)
    }

    /// A guest that makes these requests and then returns `result`.
    fn guest_with(requests: &[Value], result: &str) -> Vec<u8> {
        let mut data = String::new();
        let mut code = String::new();
        for (n, request) in requests.iter().enumerate() {
            let request = request.to_string();
            let at = 1024 * (n + 16);
            data += &format!("(data (i32.const {at}) {request:?})");
            code += &format!(
                "(local.set $size (call $call (i32.const {at}) (i32.const {}) (i32.const 65536) (i32.const 65536)))",
                request.len()
            );
        }
        let output = if result == FORWARD {
            format!(
                "(i64.or (i64.const {}) (i64.extend_i32_u (local.get $size)))",
                65536u64 << 32
            )
        } else {
            format!("(i64.const {})", (4096u64 << 32) | result.len() as u64)
        };
        wat::parse_str(format!(
            r#"(module
                (import "billcraft_exporter_v1" "call"
                    (func $call (param i32 i32 i32 i32) (result i32)))
                (memory (export "memory") 4)
                (data (i32.const 4096) {result:?})
                {data}
                (func (export "alloc") (param i32) (result i32) (i32.const 8192))
                (func (export "invoke") (param i32 i32 i32) (result i64) (local $size i32)
                    {code} {output}))"#,
        ))
        .unwrap()
    }

    const CREATED: Reply = Some((200, r#"{"id":"voucher-42"}"#));

    #[tokio::test]
    async fn a_voucher_without_its_pdf_is_never_silently_created_again() -> Result<()> {
        let service = Service::start([CREATED, Some((500, "no space"))]).await?;
        service.lexware();
        let store = &service.store;
        export_job(store.clone(), &["first"], None, true).await;
        let record = service.record();
        assert_eq!(record.status, "failed");
        assert_eq!(record.code, Some(PartialDelivery));
        assert_eq!(record.existing, Some(vec!["voucher-42".into()]));
        assert!(record.error.unwrap().contains("no space"));
        assert_eq!(service.requests(), 2);

        // Neither an automatic export nor an unconfirmed manual one sends it again.
        export_job(store.clone(), &["first"], None, true).await;
        export_job(store.clone(), &["first"], None, false).await;
        assert_eq!(service.requests(), 2);

        // A confirmed retry that fails before it creates anything keeps the existing record.
        service.answer([Some((401, "bad key"))]);
        let old = service.record();
        confirmed_job(store, &old).await;
        let record = service.record();
        assert_eq!(service.requests(), 3);
        assert_eq!(record.code, None);
        assert_eq!(record.existing, Some(vec!["voucher-42".into()]));
        assert!(record.error.unwrap().contains("bad key"));

        // The confirmation covered the earlier attempt only.
        confirmed_job(store, &old).await;
        assert_eq!(service.requests(), 3);

        // Another partial delivery leaves two records.
        service.answer([
            Some((200, r#"{"id":"voucher-43"}"#)),
            Some((500, "no space")),
        ]);
        confirmed_job(store, &service.record()).await;
        let both = service.record();
        assert_eq!(
            both.existing,
            Some(vec!["voucher-42".into(), "voucher-43".into()])
        );

        service.answer([Some((200, r#"{"id":"voucher-44"}"#)), Some((200, "{}"))]);
        confirmed_job(store, &both).await;
        let record = service.record();
        assert_eq!(record.status, "completed");
        assert_eq!((record.code, record.existing), (None, None));
        assert_eq!(record.reference.as_deref(), Some("voucher-44"));

        // The same confirmation, queued twice, does not repeat the completed delivery.
        assert_eq!(service.requests(), 7);
        confirmed_job(store, &both).await;
        assert_eq!(service.requests(), 7);
        Ok(())
    }

    async fn confirmed_job(store: &Arc<Store>, record: &ExportRecord) {
        let (app, rx) = runner::App::new(store.clone(), true);
        let doc = store.read(|s| s.documents[0].clone());
        let confirmed = runner::PartialDelivery::of(&doc, "destination-lexware", record);
        app.manual_export(vec![doc.id], None, vec![confirmed], true);
        drop(app);
        let (worker, _) = runner::App::new(store.clone(), true);
        runner::export_worker(worker, rx).await;
    }

    #[tokio::test]
    async fn timeouts_after_sending_are_possible_partial_deliveries() -> Result<()> {
        runtime::TEST_DELIVERY_TIME.set(Some(Duration::from_millis(1500)));
        // The upload is not answered.
        let upload = Service::start([CREATED, None]).await?;
        upload.lexware();
        // The first request is not answered, so the voucher may exist under an unknown ID.
        let create = Service::start([None]).await?;
        create.lexware();
        tokio::join!(
            export_job(upload.store.clone(), &["first"], None, true),
            export_job(create.store.clone(), &["first"], None, true),
        );
        for (service, reference) in [(upload, Some("voucher-42")), (create, None)] {
            let record = service.record();
            assert_eq!(record.code, Some(PartialDelivery), "{record:?}");
            let references = reference.map(str::to_owned).into_iter().collect();
            assert_eq!(record.existing, Some(references));
        }
        Ok(())
    }

    #[tokio::test]
    async fn leaving_out_a_partial_delivery_holds_after_it_completed() -> Result<()> {
        let service = Service::start([CREATED, Some((500, "no space"))]).await?;
        service.lexware();
        export_job(service.store.clone(), &["first"], None, true).await;
        let org = service.store.org("").id;
        service.store.update(|s| {
            let fields = json!({"directoryPath":service.dir.path().join("out")});
            package::add_test_destination(s, destination("filesystem", &org, fields));
        });
        let (app, rx) = runner::App::new(service.store.clone(), true);
        let doc = service.store.read(|s| s.documents[0].clone());
        let seen = runner::PartialDelivery::of(&doc, "destination-lexware", &service.record());
        let lexware = Some("destination-lexware".to_owned());
        app.manual_export(vec![doc.id.clone()], lexware, vec![seen.clone()], true);
        app.manual_export(vec![doc.id], None, vec![seen], false);
        drop(app);
        service.answer([Some((200, r#"{"id":"voucher-43"}"#)), Some((200, "{}"))]);
        let (worker, _) = runner::App::new(service.store.clone(), true);
        runner::export_worker(worker, rx).await;
        assert_eq!(service.requests(), 4);
        assert_eq!(service.record().status, "completed");
        service.store.read(|s| {
            let folder = &s.documents[0].exports["destination-filesystem"];
            assert_eq!(folder.status, "completed");
        });
        Ok(())
    }

    #[tokio::test]
    async fn an_interrupted_attempt_needs_a_confirmation() -> Result<()> {
        let service = Service::start([]).await?;
        service.lexware();
        service.store.update_documents(|s| {
            let record = json!({"status":"in-progress","timestamp":"2026-12-01T00:00:00Z"});
            s.documents[0].exports.insert(
                "destination-lexware".into(),
                serde_json::from_value(record).unwrap(),
            );
        })?;
        assert!(service.record().is_partial());
        let Service { dir, store, .. } = service;
        drop(store);
        let store = Arc::new(Store::open(dir.path())?);
        let service = Service {
            dir,
            store: store.clone(),
            origin: service.origin,
            received: service.received,
            replies: service.replies,
            attach: None,
            temporary: &[],
        };
        for automatic in [true, false] {
            export_job(store.clone(), &["first"], None, automatic).await;
        }
        assert_eq!(service.requests(), 0);
        let record = service.record();
        assert_eq!(record.status, "failed");
        assert_eq!(record.code, Some(PartialDelivery));
        assert_eq!(record.existing, Some(vec![]));

        service.answer([CREATED, Some((200, "{}"))]);
        confirmed_job(&store, &record).await;
        assert_eq!(service.requests(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn an_attempt_that_cannot_be_saved_is_not_sent_or_repeated() -> Result<()> {
        let service = Service::start([]).await?;
        service.lexware();
        let db = rusqlite::Connection::open(service.dir.path().join("billcraft.sqlite3"))?;
        let refuse = |saved: &str| {
            db.execute_batch(&format!(
                "DROP TRIGGER IF EXISTS refuse;
                 CREATE TRIGGER refuse BEFORE INSERT ON documents
                 WHEN new.data {saved} '%\"in-progress\"%'
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END;"
            ))
        };
        refuse("LIKE")?;
        export_job(service.store.clone(), &["first"], None, true).await;
        assert_eq!(service.requests(), 0);

        // The attempt is saved, but its result is not.
        refuse("NOT LIKE")?;
        service.answer([CREATED, Some((200, "{}"))]);
        export_job(service.store.clone(), &["first"], None, true).await;
        assert_eq!(service.requests(), 2);
        assert_eq!(service.record().status, crate::model::IN_PROGRESS);
        for automatic in [true, false] {
            export_job(service.store.clone(), &["first"], None, automatic).await;
        }
        assert_eq!(service.requests(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn a_server_error_can_hide_a_delivery() -> Result<()> {
        for (status, expected) in [
            (500, PartialDelivery),
            (502, PartialDelivery),
            (504, PartialDelivery),
            (503, ServiceUnavailable),
            (408, TemporaryFailure),
        ] {
            server_error(status, expected).await?;
        }
        Ok(())
    }

    async fn server_error(status: u16, expected: crate::model::FailureCode) -> Result<()> {
        let service = Service::start([Some((status, "no"))]).await?;
        let org = service.store.org("").id;
        service.store.update(|s| {
            let fields = json!({"url":service.origin});
            package::add_test_destination(s, destination("webhook", &org, fields));
        });
        export_job(service.store.clone(), &["first"], None, true).await;
        let code = service
            .store
            .read(|s| s.documents[0].exports["destination-webhook"].code);
        assert_eq!(code, Some(expected), "{status}");

        // An exporter without codes relies on what BillCraft saw.
        service.answer([Some((status, "no"))]);
        let failure = service.failure(1, r#"{"error":"no"}"#).await;
        let unsure = expected == PartialDelivery;
        assert_eq!(failure.code == Some(PartialDelivery), unsure, "{status}");
        Ok(())
    }

    #[tokio::test]
    async fn an_older_code_does_not_hide_a_possible_delivery() -> Result<()> {
        let mut service = Service::start([]).await?;
        for (status, code) in [
            (500, "temporary_failure"),
            (502, "service_unavailable"),
            (504, "service_unavailable"),
        ] {
            let error = json!({"error":"no","code":code});
            service.answer([Some((status, "no"))]);
            let failure = service.failure(1, &error.to_string()).await;
            assert_eq!(failure.code, Some(PartialDelivery), "{status} {code}");

            service.answer([Some((status, "no"))]);
            let documents = ["first", "second"].map(|id| json!({"id":id,"error":"no","code":code}));
            let result = json!({"documents":documents}).to_string();
            let Report::Documents(reports) = service.guest(1, &result, true).await? else {
                panic!("Expected a result for each document");
            };
            let failure = reports["first"].as_ref().unwrap_err();
            assert_eq!(failure.code, Some(PartialDelivery), "{status} {code}");
        }
        // The exporter read an answer that rules a record out.
        service.answer([Some((500, "invalid voucher"))]);
        let rejected = r#"{"error":"no","code":"permanent_failure"}"#;
        let failure = service.failure(1, rejected).await;
        assert_eq!(failure.code, Some(PermanentFailure));

        // A temporary upload never becomes a record, but the request after it can.
        service.temporary = &["create"];
        let result = r#"{"error":"no","code":"temporary_failure"}"#;
        service.answer([Some((500, "no"))]);
        assert_eq!(
            service.failure(1, result).await.code,
            Some(TemporaryFailure)
        );
        service.answer([CREATED, Some((500, "no"))]);
        let failure = service.failure(2, result).await;
        assert_eq!(failure.code, Some(PartialDelivery));
        assert_eq!(
            failure.reference, None,
            "the upload's ID is not an existing record"
        );

        // The upload alone is no delivery, but a later request may have failed after it.
        service.answer([CREATED]);
        let failure = service.failure(1, r#"{"reference":"voucher-42"}"#).await;
        assert!(failure.message.contains("did not perform a delivery"));
        service.answer([CREATED, Some((408, "no"))]);
        let failure = service.failure(2, r#"{"error":"no"}"#).await;
        assert_eq!(failure.code, Some(PartialDelivery));
        Ok(())
    }

    fn lookup_endpoints(origin: &str) -> Value {
        json!({
            "find":{"method":"GET","body":"none","url":format!("{origin}/tags?v=1"),
                "lookup":true,"maxCalls":2},
            "probe":{"method":"GET","body":"none","url":origin},
            "tag":{"method":"POST","body":"json","url":format!("{origin}/tags"),"maxCalls":2},
            "send":{"method":"POST","body":"multipart","url":origin},
        })
    }

    #[tokio::test]
    async fn a_delivery_can_look_up_what_it_needs() -> Result<()> {
        let mut service = Service::start([]).await?;
        service.temporary = &["tag"];
        let find = |name: &str| json!({"op":"http","endpoint":"find","query":{"name":name}});
        let tag = json!({"op":"http","endpoint":"tag","json":{"name":"B"}});
        let send = json!({"op":"http","endpoint":"send","multipart":{
            "field":"document","filename":"a.pdf","fields":{"title":"T","tags":["1","2"]}}});
        let ok = || Some((200, "{}"));
        let done = r#"{"reference":"task","note":"Without the tag C"}"#;
        let endpoints = lookup_endpoints(&service.origin);
        let run = async |requests: &[Value], result: &str, operation| {
            let module = guest_with(requests, result);
            service.run(endpoints.clone(), module, operation).await
        };

        service.answer([ok(), ok(), ok(), ok()]);
        let requests = [find("A&B ü"), find("B"), tag.clone(), send.clone()];
        let report = run(&requests, done, Operation::One).await?;
        let Report::Shared(reference, note) = report else {
            panic!("Expected a shared result")
        };
        assert_eq!(reference, "task");
        assert_eq!(note.as_deref(), Some("Without the tag C"));
        let received = service.received.lock().unwrap().clone();
        assert_eq!(received[0].0, "/tags?v=1&name=A%26B+%C3%BC");
        assert_eq!(received[1].0, "/tags?v=1&name=B");
        for value in ["1", "2"] {
            let part = format!("name=\"tags\"\r\n\r\n{value}\r\n");
            assert!(received[3].1.contains(&part), "{}", received[3].1);
        }

        // Looking up and adding tags is not a delivery.
        service.answer([ok(), ok()]);
        let error = run(&[find("A"), tag.clone()], done, Operation::One).await;
        let error = error.err().unwrap().to_string();
        assert!(error.contains("did not perform a delivery"), "{error}");

        // Each endpoint has its own limit, and only lookups take a query or run in a delivery.
        let mut probe = json!({"op":"http","endpoint":"probe"});
        for (requests, answered, reason) in [
            (vec![find("A"), find("B"), find("C")], 2, "budget"),
            (vec![send.clone(), send.clone()], 1, "budget"),
            (vec![probe.clone()], 0, "denied"),
        ] {
            service.answer((0..answered).map(|_| ok()));
            let error = run(&requests, done, Operation::One).await.err().unwrap();
            assert!(error.to_string().contains(reason), "{error}");
        }
        service.answer([ok()]);
        run(&[find("A")], done, Operation::Test).await?;
        for request in [&tag, &send] {
            let error = run(std::slice::from_ref(request), done, Operation::Test).await;
            assert!(error.err().unwrap().to_string().contains("denied"));
        }
        probe["query"] = json!({"name":"A"});
        let error = run(&[probe], done, Operation::Test).await.err().unwrap();
        assert!(error.to_string().contains("denied"), "{error}");
        Ok(())
    }

    #[tokio::test]
    async fn additional_requests_leave_time_for_the_document() -> Result<()> {
        let mut service = Service::start([]).await?;
        service.temporary = &["tag"];
        let endpoints = lookup_endpoints(&service.origin);
        let find = json!({"op":"http","endpoint":"find"});
        let tag = json!({"op":"http","endpoint":"tag","json":{}});
        let send = json!({"op":"http","endpoint":"send","multipart":{
            "field":"document","filename":"a.pdf"}});
        let done = r#"{"reference":"task"}"#;

        // The first lookup is never answered. The next requests fail at once, but not the document.
        host::TEST_ADDITIONAL_TIME.set(Some(Duration::from_millis(300)));
        service.answer([None, Some((200, "{}"))]);
        let requests = [find.clone(), find, tag.clone(), send];
        let module = guest_with(&requests, done);
        service
            .run(endpoints.clone(), module, Operation::One)
            .await?;
        assert_eq!(service.requests(), 2);
        // The reason does not hide a document that was delivered before, nor invent one.
        for (requests, replies, code) in [
            (
                vec![
                    requests[3].clone(),
                    requests[0].clone(),
                    requests[1].clone(),
                ],
                vec![CREATED, None],
                PartialDelivery,
            ),
            (vec![tag.clone()], vec![None], TemporaryFailure),
            (
                vec![requests[0].clone(), requests[1].clone()],
                vec![None],
                ServiceUnavailable,
            ),
        ] {
            service.answer(replies);
            let module = guest_with(&requests, FORWARD);
            let run = service.run(endpoints.clone(), module, Operation::One);
            let failure = Failure::from_error(run.await.err().unwrap());
            assert_eq!(failure.code, Some(code));
        }
        host::TEST_ADDITIONAL_TIME.set(None);

        // A new tag, or one without an answer, is never a possible delivery.
        for reply in [CREATED, Some((500, "no"))] {
            service.answer([reply]);
            let module = guest_with(std::slice::from_ref(&tag), r#"{"error":"no"}"#);
            let run = service.run(endpoints.clone(), module, Operation::One);
            let failure = Failure::from_error(run.await.err().unwrap());
            assert_eq!((failure.code, failure.reference), (None, None));
        }
        Ok(())
    }

    #[tokio::test]
    async fn requests_without_a_record_do_not_hide_why_the_delivery_failed() -> Result<()> {
        let mut service = Service::start([CREATED]).await?;
        service.temporary = &["create"];
        service.attach = Some(format!("http://127.0.0.1:{}", CLOSED_PORT));
        let failure = service.failure(2, FORWARD).await;
        assert_eq!(failure.code, Some(ServiceUnavailable));
        assert_eq!(failure.reference, None);
        Ok(())
    }

    #[test]
    fn lookup_settings_are_checked_and_keep_earlier_grants() {
        let parse = |change: &dyn Fn(&mut Value)| {
            let mut endpoints = lookup_endpoints("https://example.test");
            change(&mut endpoints);
            package::Manifest::parse(&json!({
                "id":"test-guest", "name":"Test", "version":"1.0.0", "kind":"exporter",
                "schemaVersion":1, "contractVersion":1, "wasmAbiVersion":1, "fields":[],
                "hostCapability":{"kind":"http","endpoints":endpoints},
                "wasm":{"sha256":"0".repeat(64)},
            }))
        };
        let valid = parse(&|_| {}).unwrap();
        let access = serde_json::to_value(&valid.host_capability).unwrap();
        assert_eq!(access["endpoints"]["find"]["lookup"], true);
        // The grant is a digest of this, so endpoints without the new settings look as before.
        for key in ["lookup", "maxCalls"] {
            assert!(access["endpoints"]["send"].get(key).is_none());
        }
        for (endpoint, key, value) in [
            ("tag", "lookup", json!(true)),
            ("tag", "maxCalls", json!(0)),
            ("tag", "maxCalls", json!(33)),
            ("send", "maxCalls", json!(2)),
            ("probe", "maxCalls", json!(2)),
        ] {
            assert!(parse(&|e| e[endpoint][key] = value.clone()).is_err());
        }
    }

    /// Connections are refused there. The system never gives this port to another test, because it
    /// is outside the range for automatic ports.
    const CLOSED_PORT: u16 = 1;

    #[tokio::test]
    async fn a_forwarded_host_code_does_not_hide_an_earlier_delivery() -> Result<()> {
        let mut service = Service::start([CREATED]).await?;
        service.attach = Some(format!("http://127.0.0.1:{}", CLOSED_PORT));
        let failure = service.failure(2, FORWARD).await;
        assert_eq!(failure.code, Some(PartialDelivery));
        assert_eq!(failure.reference.as_deref(), Some("voucher-42"));
        assert_eq!(service.requests(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn failures_before_anything_was_sent_can_be_retried_freely() -> Result<()> {
        let service = Service::start([Some((422, "invalid voucher"))]).await?;
        service.lexware();
        export_job(service.store.clone(), &["first"], None, true).await;
        assert_eq!(service.record().code, None);

        let port = CLOSED_PORT;
        let service = Service {
            origin: format!("http://127.0.0.1:{port}"),
            ..service
        };
        assert_eq!(
            service.failure(1, r#"{"error":"offline"}"#).await.code,
            None
        );

        // The host names the reason for the exporter.
        let org = service.store.org("").id;
        service.store.update(|s| {
            s.settings.smtp = sink_settings(port);
            for (kind, fields) in [
                ("webhook", json!({"url":service.origin})),
                ("email", json!({"recipientEmail":"receiver@example.test"})),
            ] {
                package::add_test_destination(s, destination(kind, &org, fields));
            }
        });
        for kind in ["webhook", "email"] {
            let id = format!("destination-{kind}");
            export_job(service.store.clone(), &["first"], Some(&id), false).await;
            let record = service.store.read(|s| s.documents[0].exports[&id].clone());
            assert_eq!(record.code, Some(ServiceUnavailable), "{record:?}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn email_failures_say_whether_the_message_may_have_arrived() -> Result<()> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        // The server's answer to the sender, and whether it hangs up after the message.
        for (answer, code) in [
            ("535 bad credentials", AuthenticationFailed),
            ("451 try later", TemporaryFailure),
            ("550 rejected", PermanentFailure),
            ("250 OK", PartialDelivery),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let port = listener.local_addr()?.port();
            tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                stream.write_all(b"220 localhost ESMTP\r\n").await.unwrap();
                let mut line = String::new();
                while stream.read_line(&mut line).await.unwrap_or(0) > 0 {
                    let reply = match line.trim_end() {
                        "." => return,
                        "DATA" => "354 Continue",
                        text if text.starts_with("MAIL FROM:") => answer,
                        text if text.starts_with("EHLO ") || text.starts_with("RCPT TO:") => {
                            "250 OK"
                        }
                        text if text == "QUIT" || text == "RSET" => "221 Goodbye",
                        _ => "",
                    };
                    if !reply.is_empty() {
                        let reply = format!("{reply}\r\n");
                        stream.write_all(reply.as_bytes()).await.unwrap();
                    }
                    line.clear();
                }
            });
            let service = Service::start([]).await?;
            let org = service.store.org("").id;
            service.store.update(|s| {
                s.settings.smtp = sink_settings(port);
                let fields = json!({"recipientEmail":"receiver@example.test"});
                package::add_test_destination(s, destination("email", &org, fields));
            });
            export_job(service.store.clone(), &["first"], None, true).await;
            let record = service
                .store
                .read(|s| s.documents[0].exports["destination-email"].clone());
            assert_eq!(record.code, Some(code), "{record:?}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn exporter_codes_are_checked_against_what_was_sent() -> Result<()> {
        let service = Service::start([]).await?;
        for (code, expected) in [
            ("invalid_configuration", InvalidConfiguration),
            ("authentication_failed", AuthenticationFailed),
            ("rate_limited", RateLimited),
            ("service_unavailable", ServiceUnavailable),
            ("temporary_failure", TemporaryFailure),
            ("permanent_failure", PermanentFailure),
            ("partial_delivery", PartialDelivery),
            ("from_the_future", PermanentFailure),
        ] {
            let result = json!({"error":"no", "code":code}).to_string();
            assert_eq!(
                service.failure(0, &result).await.code,
                Some(expected),
                "{code}"
            );
        }
        let failure = service.failure(0, r#"{"error":"no","code":null}"#).await;
        assert_eq!((failure.code, failure.message.as_str()), (None, "no"));
        for invalid in [
            r#"{"error":"no","reference":"r"}"#,
            r#"{"error":"no","reference":"r","code":"rate_limited"}"#,
            r#"{"reference":"r","code":"rate_limited"}"#,
            r#"{"error":"no","retry":true}"#,
        ] {
            assert_eq!(service.failure(0, invalid).await.code, None, "{invalid}");
        }

        // After a request arrived, only a code BillCraft understands rules out a partial delivery.
        for (result, code, reference) in [
            (r#"{"error":"no","code":"rate_limited"}"#, RateLimited, None),
            (r#"{"error":"no"}"#, PartialDelivery, Some("voucher-42")),
            (
                r#"{"error":"no","code":"new"}"#,
                PartialDelivery,
                Some("voucher-42"),
            ),
            ("not json", PartialDelivery, Some("voucher-42")),
            (
                r#"{"error":"no","code":"partial_delivery","reference":"mine"}"#,
                PartialDelivery,
                Some("mine"),
            ),
        ] {
            service.answer([CREATED]);
            let failure = service.failure(1, result).await;
            assert_eq!(failure.code, Some(code), "{result}");
            assert_eq!(failure.reference.as_deref(), reference, "{result}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn batches_report_each_document() -> Result<()> {
        let service = Service::start([]).await?;
        let result = |second: Value| {
            let mut second = second;
            second["id"] = json!("second");
            json!({"documents":[{"id":"first","reference":"r1"}, second]}).to_string()
        };
        for (second, code, reference) in [
            // One accepted request can reject a document, so a missing code stays missing.
            (json!({"error":"no"}), None, None),
            (
                json!({"error":"no","code":"rate_limited"}),
                Some(RateLimited),
                None,
            ),
            (
                json!({"error":"no","code":"new"}),
                Some(PermanentFailure),
                None,
            ),
            (
                json!({"error":"no","code":"partial_delivery","reference":"r2"}),
                Some(PartialDelivery),
                Some("r2"),
            ),
        ] {
            service.answer([CREATED]);
            let report = service.guest(1, &result(second), true).await?;
            let Report::Documents(reports) = report else {
                panic!("expected document results")
            };
            assert_eq!(reports["first"], Ok("r1".into()));
            let failure = reports["second"].as_ref().unwrap_err();
            assert_eq!(failure.code, code);
            assert_eq!(failure.reference.as_deref(), reference);
        }
        // Without an answer, only a known code rules out that a document arrived.
        for (second, code) in [
            (json!({"error":"no"}), PartialDelivery),
            (json!({"error":"no","code":"new"}), PartialDelivery),
            (json!({"error":"no","code":"rate_limited"}), RateLimited),
        ] {
            service.answer([Some((504, "timeout"))]);
            let mut second = second;
            second["id"] = json!("second");
            let result = json!({"documents":[{"id":"first","error":"no"}, second]}).to_string();
            let Report::Documents(reports) = service.guest(1, &result, true).await? else {
                panic!("expected document results")
            };
            for (id, code) in [("first", PartialDelivery), ("second", code)] {
                assert_eq!(reports[id].as_ref().unwrap_err().code, Some(code));
            }
        }
        // A report that does not cover the batch says nothing about what arrived.
        service.answer([CREATED]);
        let short = r#"{"documents":[{"id":"first","reference":"r1"}]}"#;
        let error = service.guest(1, short, true).await.err().unwrap();
        assert_eq!(Failure::from_error(error).code, Some(PartialDelivery));
        Ok(())
    }

    #[test]
    fn earlier_and_later_history_stays_readable() -> Result<()> {
        let read = |code: Value| -> Result<ExportRecord> {
            let mut record =
                json!({"status":"failed","timestamp":"2026-12-01T00:00:00Z","error":"no"});
            if !code.is_null() {
                record["code"] = code;
            }
            Ok(serde_json::from_value(record)?)
        };
        let old = read(Value::Null)?;
        assert_eq!(old.code, None);
        assert!(serde_json::to_value(&old)?.get("code").is_none());
        assert_eq!(read(json!("from_the_future"))?.code, Some(PermanentFailure));
        assert!(!old.is_partial());
        assert!(serde_json::to_value(&old)?.get("existing").is_none());
        let partial = read(json!("partial_delivery"))?;
        assert_eq!(serde_json::to_value(&partial)?["code"], "partial_delivery");
        Ok(())
    }
}

#[tokio::test]
async fn notifications_are_plain_messages() -> Result<()> {
    let (port, received, server) = smtp_sink().await?;
    let to = "receiver@example.test";
    super::host::send_text(
        &sink_settings(port),
        to,
        "BillCraft: 1 open issue",
        "Für dich",
    )
    .await?;
    let message = tokio::time::timeout(std::time::Duration::from_secs(3), received).await??;
    let parsed = mail_parser::MessageParser::default()
        .parse(&message)
        .context("Invalid test email")?;
    assert_eq!(parsed.subject(), Some("BillCraft: 1 open issue"));
    assert_eq!(parsed.body_text(0).unwrap().trim(), "Für dich");
    server.abort();
    let error = super::host::send_text(&SmtpSettings::default(), to, "", "").await;
    let failure = super::runtime::Failure::from_error(error.unwrap_err());
    assert_eq!(failure.code, Some(FailureCode::InvalidConfiguration));
    Ok(())
}
