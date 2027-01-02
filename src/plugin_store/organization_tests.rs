use super::*;
use crate::payment::plugin::testing;

const A: &str = "org-a";
const B: &str = "org-b";
const AT: &str = "2026-12-01T00:00:00Z";

/// A store with three organizations. The last one uses no plugin.
fn store(dir: &Path) -> Store {
    let store = Store::open(dir).unwrap();
    store.update(|state| {
        let first = state.organizations.remove(0);
        for id in [A, B, "org-c"] {
            let mut org = first.clone();
            (org.id, org.name) = (id.into(), id.into());
            state.organizations.push(org);
        }
    });
    store
}

fn collector(name: &str) -> PluginEntry {
    let mut definition = crate::plugin::example_plugin();
    definition["id"] = json!(name);
    let mut plugin = entry(None, definition, "local", "", name.into(), String::new()).unwrap();
    plugin.id = name.into();
    plugin
}

fn archived(name: &str, archive: &[u8]) -> PluginEntry {
    let package = SourcePackage::from_archive(archive).unwrap();
    let file = format!("plugins-v2/{name}.zip");
    let location = String::new();
    let mut plugin = entry(
        None,
        package.definition,
        "local",
        &file,
        location,
        String::new(),
    );
    let plugin = plugin.as_mut().unwrap();
    plugin.wasm_module = package.module.into();
    plugin.clone()
}

fn provider() -> PluginEntry {
    let definition = include_str!("../../tests/fixtures/plugins/synthetic-trade.json");
    let definition = serde_json::from_str(definition).unwrap();
    let module = include_bytes!("../../tests/fixtures/plugins/synthetic-trade.wasm");
    archived("trade", &wasm_archive::test_archive(&definition, module))
}

fn erp() -> PluginEntry {
    let mut plugin = collector("erp");
    plugin.definition["kind"] = json!(package::FINANCIAL_INTEGRATION);
    plugin
}

fn integration(org: &str, plugin: &str) -> crate::model::Integration {
    serde_json::from_value(json!({
        "id": format!("{org}-{plugin}"), "org_id": org, "name": plugin, "kind": "plugin",
        "plugin_id": plugin, "created_at": AT,
    }))
    .unwrap()
}

fn connect(db: &rusqlite::Connection, org: &str) {
    let record = crate::financial::storage::Record {
        id: format!("{org}-erp"),
        package: "erp".into(),
        origin: "https://erp.test".into(),
        company: "Company".into(),
        approval: Some("approved".into()),
        revision: "revision".into(),
        last_test: None,
        unattended: false,
        copies: false,
    };
    crate::financial::storage::save(db, org, &record).unwrap();
}

/// Sets the provider, the ERP plugin and text recognition up for an organization.
fn set_up(store: &Store, org: &str, provider: &str) {
    let db = store.db.lock().unwrap();
    for (table, values) in [
        ("supplier_activations", "'fingerprint', 'revision', NULL, 5"),
        (
            "supplier_credentials",
            "'https://x.test', NULL, 'key', NULL",
        ),
        ("supplier_terms_acceptances", "'revision', 'now', '{}'"),
    ] {
        db.execute(
            &format!("INSERT INTO {table} VALUES (?1, ?2, {values})"),
            [org, provider],
        )
        .unwrap();
    }
    connect(&db, org);
    let vault = Default::default();
    crate::payment::key::save(
        &db,
        &vault,
        org,
        testing::MISTRAL,
        "https://ocr.test",
        "key",
    )
    .unwrap();
}

/// What the database has for the plugins of an organization.
fn saved(store: &Store, org: &str) -> Vec<String> {
    let db = store.db.lock().unwrap();
    let mut rows = Vec::new();
    for table in [
        "supplier_activations",
        "supplier_credentials",
        "supplier_terms_acceptances",
        "erp_connections",
        "ocr_keys",
    ] {
        let mut query = db
            .prepare(&format!("SELECT * FROM {table} WHERE org_id = ?1"))
            .unwrap();
        let columns = query.column_count();
        let found = query.query_map([org], |row| {
            let values = (0..columns).map(|i| row.get::<_, rusqlite::types::Value>(i));
            Ok(format!("{table}: {:?}", values.collect::<Vec<_>>()))
        });
        rows.extend(found.unwrap().map(Result::unwrap));
    }
    rows
}

/// Plugins as before they belonged to organizations.
fn install_for_the_server(store: &Store, plugins: impl IntoIterator<Item = PluginEntry>) {
    store.update(|state| state.plugins.every_mut().extend(plugins));
}

fn owners(store: &Store) -> std::collections::BTreeMap<String, Vec<String>> {
    store.read(|state| {
        let mut owners = std::collections::BTreeMap::<_, Vec<_>>::new();
        for plugin in state.plugins.every() {
            let owner = owners.entry(plugin.id.clone()).or_default();
            owner.push(plugin.org_id.clone());
        }
        owners
    })
}

#[test]
fn older_data_gives_each_organization_the_plugins_it_uses() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = store(dir.path());
    let mut edited = collector("edited");
    edited.is_modified = true;
    edited.original_definition = Some(json!({"id": "edited", "name": "Before"}));
    let exporter = archived(
        "paperless",
        crate::export::package::fixture("billcraft-paperless"),
    );
    let (provider, exporter_id) = (provider(), exporter.id.clone());
    let provider_id = provider.id.clone();
    let before = [
        collector("shared"),
        edited,
        collector("unused"),
        exporter,
        provider,
        erp(),
        testing::entry(testing::MISTRAL),
        testing::entry(testing::AZURE),
    ];
    install_for_the_server(&store, before.clone());
    set_up(&store, B, &provider_id);
    store.update(|state| {
        for (org, plugin) in [(A, "shared"), (B, "shared"), (A, "edited"), (A, "missing")] {
            state.integrations.push(integration(org, plugin));
        }
        // Chosen, but turned off.
        state.organizations[0].payment_ocr.plugin = testing::AZURE.into();
        state.destinations.push(
            serde_json::from_value(json!({
                "id": "off", "org_id": B, "type": "paperless", "enabled": false, "created_at": AT,
            }))
            .unwrap(),
        );
    });
    // Turned off, but its limit and key are still there.
    store
        .db
        .lock()
        .unwrap()
        .execute("UPDATE supplier_activations SET fingerprint = ''", [])?;
    let rows = saved(&store, B);
    drop(store);

    let moved = Store::open(dir.path())?;
    let expected = [
        (testing::AZURE, vec![A]),
        (exporter_id.as_str(), vec![B]),
        // The choice of an organization that never chose.
        (testing::MISTRAL, vec![B, "org-c"]),
        ("edited", vec![A]),
        ("erp", vec![B]),
        ("shared", vec![A, B]),
        (provider_id.as_str(), vec![B]),
        ("unused", vec![A, B, "org-c"]),
    ];
    let expected = expected.map(|(id, orgs)| {
        let orgs = orgs.into_iter().map(str::to_owned).collect();
        (id.to_owned(), orgs)
    });
    assert_eq!(owners(&moved), expected.into());
    assert_eq!(saved(&moved, B), rows);
    let content = |plugin: &PluginEntry| {
        let mut content = json!(plugin);
        content["org_id"] = Value::Null;
        content
    };
    moved.read(|state| {
        for plugin in state.plugins.every() {
            // The approvals cover the ID, the time and the revision of the installation.
            let old = before.iter().find(|old| old.id == plugin.id).unwrap();
            assert_eq!(content(plugin), content(old));
        }
        let missing = missing::missing(state, &moved.db.lock().unwrap(), A).unwrap();
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].id, "missing");
    });
    let after = moved.read(|state| json!(state.plugins));
    drop(moved);
    assert_eq!(
        Store::open(dir.path())?.read(|state| json!(state.plugins)),
        after
    );
    Ok(())
}

#[test]
fn a_plugin_changes_only_in_its_organization() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = store(dir.path());
    let exporter = archived(
        "paperless",
        crate::export::package::fixture("billcraft-paperless"),
    );
    let provider = provider();
    let plugins = [
        collector("portal"),
        exporter,
        provider.clone(),
        erp(),
        testing::entry(testing::MISTRAL),
    ];
    let ids = plugins.clone().map(|plugin| plugin.id);
    for org in [A, B] {
        install_for_the_server(
            &store,
            plugins.clone().map(|plugin| PluginEntry {
                org_id: org.into(),
                ..plugin
            }),
        );
        set_up(&store, org, &provider.id);
    }
    let of = |org: &str| {
        let plugins = store.read(|state| json!(state.plugins.of(org).collect::<Vec<_>>()));
        (plugins, saved(&store, org))
    };
    let other = of(B);

    let mut definition = crate::plugin::example_plugin();
    definition["id"] = json!("portal");
    definition["name"] = json!("Changed");
    save(&store, A, Some("portal"), definition)?;
    let name = |org| store.read(|state| state.plugins.get(org, "portal").unwrap().name.clone());
    assert_eq!(name(A), "Changed");
    assert_ne!(name(B), "Changed");
    assert_eq!(of(B), other);
    reset(&store, A, "portal", None)?;
    assert_eq!(name(A), name(B));

    // Another organization can use what this one deletes.
    store.update(|state| state.integrations.push(integration(B, "portal")));
    for id in &ids {
        delete(&store, A, id)?;
        assert!(delete(&store, A, id).is_err());
    }
    assert_eq!(of(B), other);
    assert_eq!(of(A).0, json!([]));
    let left = saved(&store, A);
    assert!(
        !left.iter().any(|row| row.contains("supplier_credentials")),
        "{left:?}"
    );
    assert!(!left.iter().any(|row| row.contains("ocr_keys")), "{left:?}");
    assert!(delete(&store, B, "portal").is_err(), "It is in use");

    // Modules stay while an organization needs them.
    drop(store);
    let store = Store::open(dir.path())?;
    store.read(|state| {
        let module = &state.plugins.get(B, &provider.id).unwrap().wasm_module;
        assert_eq!(*module, provider.wasm_module);
    });
    Ok(())
}

#[test]
fn organizations_can_run_different_versions() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = store(dir.path());
    let exporter = archived(
        "paperless",
        crate::export::package::fixture("billcraft-paperless"),
    );
    for (org, version) in [(A, "1.0.0"), (B, "9.0.0")] {
        let mut exporter = exporter.clone();
        exporter.org_id = org.into();
        exporter.definition["version"] = json!(version);
        let mut ocr = testing::entry(testing::MISTRAL);
        ocr.org_id = org.into();
        ocr.definition["version"] = json!(version);
        let others = [collector("portal"), erp(), provider()].map(|mut plugin| {
            plugin.org_id = org.into();
            plugin.definition["version"] = json!(version);
            plugin
        });
        install_for_the_server(&store, [exporter, ocr]);
        install_for_the_server(&store, others);
    }
    store.read(|state| {
        for (org, version) in [(A, "1.0.0"), (B, "9.0.0")] {
            let found = crate::export::package::find(state, org, "billcraft-paperless").unwrap();
            assert_eq!(found.definition["version"], version);
            let ocr = crate::payment::plugin::installed(state.plugins.of(org), testing::MISTRAL);
            assert_eq!(ocr.unwrap().definition.version, version);
            for id in ["portal", "erp", &provider().id] {
                let plugin = state.plugins.get(org, id).unwrap();
                assert_eq!(plugin.definition["version"], version);
            }
        }
        assert!(crate::export::package::find(state, "org-c", "billcraft-paperless").is_err());
    });
    Ok(())
}

#[test]
fn a_failed_move_leaves_the_data_to_the_older_version() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = store(dir.path());
    install_for_the_server(&store, [collector("shared")]);
    let read = |db: &rusqlite::Connection| -> (u32, String) {
        let query = "SELECT (SELECT user_version FROM pragma_user_version), data FROM app_state";
        db.query_row(query, [], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
    };
    store.db.lock().unwrap().execute_batch(
        "PRAGMA user_version = 14;
         CREATE TRIGGER full BEFORE UPDATE ON app_state
         BEGIN SELECT RAISE(ABORT, 'the disk is full'); END;",
    )?;
    let before = read(&store.db.lock().unwrap());
    drop(store);
    let Err(error) = Store::open(dir.path()) else {
        panic!("The move was not saved");
    };
    assert!(error.to_string().contains("the disk is full"), "{error}");
    let db = rusqlite::Connection::open(dir.path().join("billcraft.sqlite3"))?;
    assert_eq!(read(&db), before);

    db.execute_batch("DROP TRIGGER full;")?;
    drop(db);
    let store = Store::open(dir.path())?;
    assert_eq!(read(&store.db.lock().unwrap()).0, 15);
    assert_eq!(owners(&store)["shared"], [A, B, "org-c"]);
    Ok(())
}

#[test]
fn a_copy_replaces_a_plugin_only_after_a_person_saw_the_differences() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = store(dir.path());
    let mut written = collector("portal");
    written.org_id = A.into();
    let mut sourced = collector("sourced");
    (sourced.org_id, sourced.source_file) = (A.into(), "sourced.json".into());
    let mut exporter = archived(
        "paperless",
        crate::export::package::fixture("billcraft-paperless"),
    );
    exporter.org_id = A.into();
    let exporter_id = exporter.id.clone();
    install_for_the_server(&store, [written, sourced, exporter]);

    for id in ["sourced", &exporter_id, "missing"] {
        assert!(copy(&store, A, id, B, None).is_err(), "{id}");
    }
    assert!(copy(&store, A, "portal", A, None).is_err());
    assert!(copy(&store, A, "portal", "unknown", None).is_err());
    let name = |org| store.read(|state| state.plugins.get(org, "portal").unwrap().name.clone());
    let Copied::Plugin(copied) = copy(&store, A, "portal", B, None)? else {
        panic!("There was nothing to replace");
    };
    assert_eq!((&*copied.org_id, &*copied.id), (B, "portal"));
    let same = copy(&store, A, "portal", B, None).err().unwrap();
    assert!(same.to_string().contains("already has this version"));

    let change = |org: &str, name: &str| {
        let mut definition = crate::plugin::example_plugin();
        (definition["id"], definition["name"]) = (json!("portal"), json!(name));
        save(&store, org, Some("portal"), definition).unwrap();
    };
    change(A, "New");
    let Copied::Replace(preview) = copy(&store, A, "portal", B, None)? else {
        panic!("It did not ask");
    };
    assert!(preview.diff.contains("New"), "{}", preview.diff);
    assert_ne!(name(B), "New");
    // Somebody changes it in the meantime.
    change(B, "Other");
    assert!(copy(&store, A, "portal", B, Some(&preview.token)).is_err());
    assert_eq!(name(B), "Other");
    let Copied::Replace(preview) = copy(&store, A, "portal", B, None)? else {
        panic!("It did not ask");
    };
    assert!(preview.edited);
    copy(&store, A, "portal", B, Some(&preview.token))?;
    assert_eq!((name(A), name(B)), ("New".into(), "New".into()));
    assert!(store.read(|state| state.plugins.get("org-c", "portal").is_none()));

    // A variant with the same package ID is next to the plugin of a source.
    let mut variant = collector("portal");
    (variant.id, variant.org_id) = ("variant".into(), A.into());
    variant.definition["name"] = json!("Variant");
    install_for_the_server(&store, [variant.clone()]);
    (variant.org_id, variant.definition["name"]) = (B.into(), json!("Old"));
    install_for_the_server(&store, [variant.clone()]);
    let Copied::Replace(preview) = copy(&store, A, "variant", B, None)? else {
        panic!("It did not ask");
    };
    copy(&store, A, "variant", B, Some(&preview.token))?;
    assert_eq!(name(B), "New");
    let changed = store.read(|state| state.plugins.get(B, "variant").unwrap().definition.clone());
    assert_eq!(changed["name"], "Variant");
    variant.id = "third".into();
    variant.org_id = A.into();
    install_for_the_server(&store, [variant]);
    let several = copy(&store, A, "third", B, None).err().unwrap();
    assert!(several.to_string().contains("several plugins"));

    // An edited plugin keeps its source, so the other organization gets its updates.
    let mut definition = crate::plugin::example_plugin();
    (definition["id"], definition["name"]) = (json!("sourced"), json!("Edited"));
    save(&store, A, Some("sourced"), definition)?;
    copy(&store, A, "sourced", B, None)?;
    store.read(|state| {
        let copied = state.plugins.get(B, "sourced").unwrap();
        assert!(copied.is_modified && copied.original_definition.is_some());
        assert_eq!(copied.source_file, "sourced.json");
    });
    Ok(())
}
