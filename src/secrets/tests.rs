use super::*;
use crate::model::{Destination, Integration, State};
use crate::payment::{key::SavedKey, plugin::testing};
use crate::store::Store;

const FIRST: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const SECOND: &str = "2222222222222222222222222222222222222222222222222222222222222222";
/// In every credential below, so that a search of the data folder finds each of them.
const MARK: &str = "find-me";

fn keys(lines: &str) -> Keys {
    Keys::Same(Arc::new(Vault::from_lines(lines).unwrap()))
}

fn populate(store: &Store) -> Result<()> {
    let org = store.org("").id;
    store.try_update(|state| {
        state.settings.smtp.password = format!("{MARK}-smtp");
        state.install_everywhere(serde_json::from_value(json!({
            "id": "shop", "name": "Shop", "updated_at": "2026-01-01T00:00:00Z",
            "definition": {"id": "shop", "configSchema": {"pin": {"type": "password"}, "region": {"type": "string"}}},
        }))?);
        state.integrations.push(serde_json::from_value::<Integration>(json!({
            "id": "website", "org_id": org, "name": "Shop", "kind": "plugin", "plugin_id": "shop",
            "config": {"pin": format!("{MARK}-pin"), "region": "Linz"},
            "credentials": {"username": "me", "password": format!("{MARK}-password"), "otp_secret": format!("{MARK}-otp")},
            "created_at": "2026-01-01T00:00:00Z",
        }))?);
        state.integrations.push(serde_json::from_value::<Integration>(json!({
            "id": "mail", "org_id": org, "name": "Mail", "kind": "email",
            "email": {"imap_server": "imap.example", "imap_port": 993, "username": "me", "password": format!("{MARK}-imap")},
            "created_at": "2026-01-01T00:00:00Z",
        }))?);
        state.destinations.push(serde_json::from_value::<Destination>(json!({
            "id": "target", "org_id": org, "type": "webhook", "name": "Target", "enabled": false,
            "fields": {
                "url": format!("https://example.com/?token={MARK}-url"),
                "headers": {"X-Key": format!("{MARK}-header")},
                "directoryPath": "/invoices",
            },
            "secret_fields": ["headers"], "created_at": "2026-01-01T00:00:00Z",
        }))?);
        state.notifications.insert(org.clone(), serde_json::from_value(json!({
            "channel": "webhook", "url": format!("https://example.com/{MARK}-hook"),
            "service": format!("ntfy://{MARK}-topic"),
        }))?);
        Ok(())
    })?;
    store.read(|state| {
        let vault = &state.secrets.vault;
        let db = store.db.lock().unwrap();
        let place = supplier_place(&org, "register", "https://example.com/lookup", None);
        let (secret, key) = vault.seal(&place, &format!("{MARK}-register"))?;
        db.execute(
            "INSERT INTO supplier_credentials (org_id, plugin_id, lookup, reconcile, secret, key_id)
             VALUES (?1, 'register', 'https://example.com/lookup', NULL, ?2, ?3)",
            params![org, secret, key],
        )?;
        let (secret, key) = vault.seal(&erp_place("erp"), &format!("{MARK}-erp"))?;
        db.execute(
            "INSERT INTO erp_credentials (connection_id, secret, key_id) VALUES ('erp', ?1, ?2)",
            params![secret, key],
        )?;
        let key = format!("{MARK}-ocr");
        crate::payment::key::save(&db, vault, &org, testing::MISTRAL, &ocr_address(), &key)?;
        Ok(())
    })
}

fn ocr_address() -> String {
    "https://api.eu.mistral.ai/v1/ocr".into()
}

fn ocr(store: &Store) -> SavedKey {
    store.read(|state| {
        let mut setup = testing::setup(serde_json::json!({"region": "eu"}));
        let db = store.db.lock().unwrap();
        let org = &state.organizations[0].id;
        crate::payment::key::load(&db, &state.secrets.vault, org, &mut setup).unwrap();
        setup.saved_key
    })
}

fn erp(store: &Store) -> Option<String> {
    store.read(|state| {
        let db = store.db.lock().unwrap();
        crate::financial::storage::credential(&db, &state.secrets.vault, "erp").unwrap()
    })
}

fn assert_readable(store: &Store) {
    store.read(|state| {
        let website = &state.integrations[0];
        assert_eq!(state.settings.smtp.password, "find-me-smtp");
        assert_eq!(website.credentials.password, "find-me-password");
        assert_eq!(website.credentials.otp_secret, "find-me-otp");
        assert_eq!(website.config["pin"], "find-me-pin");
        let mailbox = state.integrations[1].email.as_ref().unwrap();
        assert_eq!(mailbox.password, "find-me-imap");
        let fields = &state.destinations[0].fields;
        assert_eq!(fields["url"], "https://example.com/?token=find-me-url");
        assert_eq!(fields["headers"]["X-Key"], "find-me-header");
        let notifications = state.notifications.values().next().unwrap();
        assert_eq!(notifications.url, "https://example.com/find-me-hook");
        assert_eq!(notifications.service, "ntfy://find-me-topic");
    });
    assert_eq!(erp(store).as_deref(), Some("find-me-erp"));
    assert_eq!(ocr(store), SavedKey::Usable("find-me-ocr".into()));
    let status = store.credential_storage().unwrap();
    assert_eq!(status["unreadable"], json!([]));
}

/// The files below the folder that contain the text.
fn found(dir: &Path, text: &str) -> Vec<String> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        // Neither has contents, and Windows lets nobody read them while they are locked.
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".billcraft.lock" || name.ends_with("-shm") {
            continue;
        }
        if path.is_dir() {
            files.extend(found(&path, text));
        } else if std::fs::read(&path)
            .unwrap()
            .windows(text.len())
            .any(|part| part == text.as_bytes())
        {
            files.push(path.display().to_string());
        }
    }
    files
}

#[test]
fn a_new_folder_never_contains_a_credential() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open_with(dir.path(), keys(FIRST))?;
    populate(&store)?;
    assert_eq!(store.credential_storage()?["status"], "encrypted");
    assert_eq!(found(dir.path(), MARK), [""; 0]);
    // Settings that are not secret stay as they are.
    assert!(!found(dir.path(), "Linz").is_empty());
    drop(store);
    assert_eq!(found(dir.path(), MARK), [""; 0]);
    assert_readable(&Store::open_with(dir.path(), keys(FIRST))?);
    Ok(())
}

#[test]
fn a_key_encrypts_existing_credentials_and_removes_the_earlier_ones() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    populate(&store)?;
    assert_eq!(store.credential_storage()?["status"], "unencrypted");
    let snapshot = store.read(serde_json::to_vec)?;
    std::fs::write(dir.path().join("state.json"), snapshot)?;
    drop(store);
    assert!(!found(dir.path(), MARK).is_empty());
    assert_readable(&Store::open(dir.path())?);

    let store = Store::open_with(dir.path(), keys(FIRST))?;
    assert_readable(&store);
    assert_eq!(found(dir.path(), MARK), [""; 0]);
    // The snapshot can still be imported.
    let snapshot: State = serde_json::from_slice(&std::fs::read(dir.path().join("state.json"))?)?;
    assert_eq!(snapshot.integrations[0].credentials.username, "me");
    Ok(())
}

#[test]
fn an_interrupted_cleanup_continues() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    populate(&store)?;
    drop(store);
    let snapshot = dir.path().join("state.json");
    std::fs::write(&snapshot, "not JSON, find-me")?;
    let store = Store::open_with(dir.path(), keys(FIRST))?;
    assert_readable(&store);
    drop(store);
    std::fs::remove_file(snapshot)?;
    let _store = Store::open_with(dir.path(), keys(FIRST))?;
    assert_eq!(found(dir.path(), MARK), [""; 0]);
    Ok(())
}

#[test]
fn credentials_without_their_key_are_kept_until_they_are_replaced() -> Result<()> {
    let dir = tempfile::tempdir()?;
    populate(&Store::open_with(dir.path(), keys(FIRST))?)?;

    // Without any key, other settings can change, but no credential can be saved.
    let store = Store::open(dir.path())?;
    let status = store.credential_storage()?;
    assert_eq!(status["status"], "locked");
    assert_eq!(status["unreadable"].as_array().unwrap().len(), 12);
    assert_eq!(erp(&store), None);
    store.try_update(|state| {
        assert_eq!(state.integrations[0].credentials.password, "");
        state.integrations[0].name = "Renamed".into();
        Ok(())
    })?;
    let refused = store.try_update(|state| {
        state.integrations[0].credentials.password = "find-me-new".into();
        Ok(())
    });
    assert!(refused.unwrap_err().to_string().contains("encryption key"));
    store.read(|state| assert_eq!(state.integrations[0].credentials.password, ""));
    drop(store);

    // With another key, new credentials can be saved next to the unreadable ones.
    let store = Store::open_with(dir.path(), keys(SECOND))?;
    store.try_update(|state| {
        state.settings.smtp.password = "find-me-replaced".into();
        state
            .integrations
            .retain(|integration| integration.id != "mail");
        Ok(())
    })?;
    let unreadable = store.credential_storage()?["unreadable"].clone();
    assert_eq!(unreadable.as_array().unwrap().len(), 10);
    assert!(unreadable
        .as_array()
        .unwrap()
        .contains(&json!("Renamed: password")));
    drop(store);
    assert_eq!(found(dir.path(), MARK), [""; 0]);

    // The first key still opens what was not replaced.
    let store = Store::open_with(dir.path(), keys(&format!("{SECOND}\n{FIRST}")))?;
    store.read(|state| {
        assert_eq!(state.settings.smtp.password, "find-me-replaced");
        assert_eq!(
            state.integrations[0].credentials.password,
            "find-me-password"
        );
    });
    assert_eq!(erp(&store).as_deref(), Some("find-me-erp"));
    assert_eq!(store.credential_storage()?["unreadable"], json!([]));
    Ok(())
}

#[test]
fn a_changed_key_replaces_the_earlier_one() -> Result<()> {
    let dir = tempfile::tempdir()?;
    populate(&Store::open_with(dir.path(), keys(FIRST))?)?;
    let both = format!("# current\n{SECOND}\n\n# earlier\n{FIRST}\n");
    assert_readable(&Store::open_with(dir.path(), keys(&both))?);
    assert_readable(&Store::open_with(dir.path(), keys(SECOND))?);
    let store = Store::open_with(dir.path(), keys(FIRST))?;
    assert_eq!(
        store.credential_storage()?["unreadable"]
            .as_array()
            .unwrap()
            .len(),
        12
    );
    Ok(())
}

#[test]
fn a_backup_with_credentials_works_with_another_key() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open_with(&dir.path().join("source"), keys(FIRST))?;
    populate(&store)?;
    let contents = |credentials| crate::archive::Contents {
        documents: true,
        settings: true,
        credentials,
    };
    let backup = crate::archive::backup_file(&store, dir.path(), contents(true))?;
    let target = dir.path().join("target");
    crate::archive::restore_with(backup.path(), &target, keys(SECOND))?;
    assert_eq!(found(&target, MARK), [""; 0]);
    Store::open_with(&target, keys(SECOND))?.read(|state| {
        assert_eq!(state.settings.smtp.password, "find-me-smtp");
        assert_eq!(state.integrations[0].config["pin"], "find-me-pin");
    });

    let backup = crate::archive::backup_file(&store, dir.path(), contents(false))?;
    let target = dir.path().join("redacted");
    crate::archive::restore(backup.path(), &target)?;
    assert_eq!(found(&target, MARK), [""; 0]);
    Ok(())
}

#[test]
fn a_value_only_opens_in_its_place_and_unchanged() -> Result<()> {
    let vault = Vault::from_lines(FIRST)?;
    let (text, key) = vault.seal("one", "secret")?;
    let key = key.as_deref();
    assert_eq!(vault.open("one", &text, key).as_deref(), Some("secret"));
    assert_eq!(vault.open("two", &text, key), None);
    assert_ne!(vault.seal("one", "secret")?.0, text);
    let mut data = STANDARD.decode(&text)?;
    *data.last_mut().unwrap() ^= 1;
    assert_eq!(vault.open("one", &STANDARD.encode(data), key), None);
    assert_eq!(vault.open("one", "AAAA", key), None);
    assert!(!format!("{vault:?}").contains("1111"));
    Ok(())
}

#[test]
fn only_a_valid_key_outside_the_data_folder_is_used() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let data = dir.path().join("data");
    std::fs::create_dir(&data)?;
    let file = dir.path().join("key");
    std::fs::write(&file, format!("{FIRST}\n"))?;
    assert_eq!(key_file(&file, &data)?.len(), 1);
    std::fs::copy(&file, data.join("key"))?;
    let error = key_file(&data.join("key"), &data).err().unwrap();
    assert!(error.to_string().contains("data folder"));
    for text in ["", "# no key", "1234", &format!("{FIRST}00")] {
        std::fs::write(&file, text)?;
        let error = key_file(&file, &data).err().unwrap();
        assert!(!format!("{error:#}").contains("1111"));
    }
    assert!(key_file(&dir.path().join("missing"), &data).is_err());
    Ok(())
}

fn broken() -> Keys {
    Keys::Same(Arc::new(Vault {
        source: Some(Source::File),
        problem: Some("The file has no key.".into()),
        required: true,
        ..Default::default()
    }))
}

fn change_pin_type(state: &mut State) {
    let field = &mut state.plugins[0].definition["configSchema"]["pin"];
    *field = json!({"type": "string"});
}

#[test]
fn a_password_stays_encrypted_after_its_plugin_changes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open_with(dir.path(), keys(FIRST))?;
    populate(&store)?;
    store.update(change_pin_type);
    drop(store);
    let store = Store::open_with(dir.path(), keys(FIRST))?;
    store.update(|state| state.settings.theme = "dark".into());
    store.read(|state| {
        let website = &state.integrations[0];
        assert_eq!(website.config["pin"], "find-me-pin");
        assert!(website.secret_config.contains("pin"));
    });
    drop(store);
    assert_eq!(found(dir.path(), MARK), [""; 0]);
    Ok(())
}

#[test]
fn addresses_in_other_destination_fields_are_encrypted() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open_with(dir.path(), keys(FIRST))?;
    populate(&store)?;
    store.update(|state| {
        let fields = &mut state.destinations[0].fields;
        fields.insert(
            "body".into(),
            json!("https://example.com/?key=find-me-body"),
        );
        fields.insert(
            "filePattern".into(),
            json!("https://example.com/find-me-path"),
        );
        fields.insert(
            "defaultCurrency".into(),
            json!("https:/example.com/?key=find-me-slash"),
        );
        let message = "Open it at https://example.com/find-me-message";
        fields.insert("recipientEmail".into(), json!(message));
        fields.insert("subject".into(), json!("Invoice {{invoiceId}}"));
    });
    let db = store.db.lock().unwrap();
    let data: String = db.query_row("SELECT data FROM app_state", [], |row| row.get(0))?;
    assert!(data.contains("Invoice {{invoiceId}}"));
    drop(db);
    drop(store);
    assert_eq!(found(dir.path(), MARK), [""; 0]);
    Ok(())
}

#[test]
fn a_broken_key_file_never_leads_to_unencrypted_credentials() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let new = Store::open_with(&dir.path().join("new"), broken())?;
    assert!(new
        .try_update(|state| {
            state.settings.smtp.password = "find-me".into();
            Ok(())
        })
        .is_err());

    // Credentials from before stay usable, and other settings can be saved.
    let data = dir.path().join("existing");
    populate(&Store::open(&data)?)?;
    let store = Store::open_with(&data, broken())?;
    assert_readable(&store);
    assert_eq!(store.credential_storage()?["status"], "locked");
    store.try_update(|state| {
        state.settings.theme = "dark".into();
        Ok(())
    })?;
    assert!(store
        .try_update(|state| {
            state.integrations[0].credentials.password = "find-me-new".into();
            Ok(())
        })
        .is_err());
    // The same password in another place would be a new copy without encryption.
    assert!(store
        .try_update(|state| {
            state.settings.smtp.password = "find-me-imap".into();
            Ok(())
        })
        .is_err());
    let contents = crate::archive::Contents {
        documents: true,
        settings: true,
        credentials: true,
    };
    let backup = crate::archive::backup_file(&store, dir.path(), contents)?;
    let target = dir.path().join("target");
    assert!(crate::archive::restore_with(backup.path(), &target, broken()).is_err());
    assert!(!target.exists());
    drop(store);
    assert_readable(&Store::open_with(&data, keys(FIRST))?);
    assert_eq!(found(&data, MARK), [""; 0]);
    Ok(())
}

#[test]
fn a_backup_with_credentials_needs_all_of_them() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let data = dir.path().join("data");
    populate(&Store::open_with(&data, keys(FIRST))?)?;
    let store = Store::open(&data)?;
    let contents = |credentials| crate::archive::Contents {
        documents: true,
        settings: true,
        credentials,
    };
    let refused = crate::archive::backup_file(&store, dir.path(), contents(true));
    assert!(refused.err().unwrap().to_string().contains("would miss"));
    crate::archive::backup_file(&store, dir.path(), contents(false))?;
    Ok(())
}

#[test]
fn an_import_records_the_key_with_the_first_credentials() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = Store::open(&dir.path().join("source"))?;
    populate(&source)?;
    let data = dir.path().join("data");
    std::fs::create_dir(&data)?;
    let state = source.read(serde_json::to_vec)?;
    std::fs::write(data.join("state.json"), state)?;
    // As if BillCraft stopped before the cleanup.
    drop(crate::database::open(&data, keys(FIRST))?);
    assert_eq!(
        Store::open(&data)?.credential_storage()?["status"],
        "locked"
    );
    let store = Store::open_with(&data, keys(FIRST))?;
    store.read(|state| assert_eq!(state.settings.smtp.password, "find-me-smtp"));
    assert_eq!(found(&data, MARK), [""; 0]);
    Ok(())
}

#[test]
fn a_cleared_credential_does_not_return_with_the_key() -> Result<()> {
    let dir = tempfile::tempdir()?;
    populate(&Store::open_with(dir.path(), keys(FIRST))?)?;
    let store = Store::open(dir.path())?;
    store.try_update(|state| {
        state.secrets.forget(&smtp_place());
        Ok(())
    })?;
    drop(store);
    Store::open_with(dir.path(), keys(FIRST))?.read(|state| {
        assert_eq!(state.settings.smtp.password, "");
        assert_eq!(
            state.integrations[0].credentials.password,
            "find-me-password"
        );
    });
    Ok(())
}

#[test]
fn settings_that_look_encrypted_are_kept() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let headers = json!({ "$bc_sealed": {"key": "find-me", "data": "find-me"} });
    for keys in [Keys::None, keys(FIRST), keys(FIRST)] {
        let store = Store::open_with(dir.path(), keys)?;
        if store.read(|state| state.destinations.is_empty()) {
            populate(&store)?;
            store.update(|state| {
                let fields = &mut state.destinations[0].fields;
                fields.insert("headers".into(), headers.clone());
            });
        }
        store.read(|state| assert_eq!(state.destinations[0].fields["headers"], headers));
    }
    assert_eq!(found(dir.path(), MARK), [""; 0]);
    Ok(())
}

#[test]
fn settings_without_a_description_are_encrypted_but_not_passwords() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open_with(dir.path(), keys(FIRST))?;
    populate(&store)?;
    let set = |state: &mut State| {
        let config = &mut state.integrations[0].config;
        config.insert("extra".into(), json!("find-me-extra"));
    };
    store.update(set);
    drop(store);
    assert_eq!(found(dir.path(), MARK), [""; 0]);
    let store = Store::open_with(dir.path(), keys(FIRST))?;
    store.read(|state| {
        let website = &state.integrations[0];
        assert_eq!(website.config["extra"], "find-me-extra");
        assert_eq!(website.secret_config, ["pin".to_owned()].into());
    });
    Ok(())
}

#[test]
fn a_restored_password_stays_one_after_its_plugin_changed() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = Store::open(&dir.path().join("source"))?;
    populate(&source)?;
    source.update(change_pin_type);
    drop(source);
    // Without a key, too, the classification outlives a restart.
    let source = Store::open(&dir.path().join("source"))?;
    let contents = crate::archive::Contents {
        documents: true,
        settings: true,
        credentials: true,
    };
    let backup = crate::archive::backup_file(&source, dir.path(), contents)?;
    let target = dir.path().join("target");
    crate::archive::restore_with(backup.path(), &target, keys(FIRST))?;
    assert_eq!(found(&target, MARK), [""; 0]);
    let store = Store::open_with(&target, keys(FIRST))?;
    store.read(|state| {
        assert!(state.integrations[0].secret_config.contains("pin"));
        assert_eq!(state.integrations[0].config["pin"], "find-me-pin");
    });
    Ok(())
}

#[test]
fn a_state_without_organizations_is_imported_with_a_broken_key_file() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = Store::open(&dir.path().join("source"))?;
    populate(&source)?;
    let mut state = source.read(|state| serde_json::to_value(state))?;
    state["organizations"] = json!([]);
    for list in ["integrations", "destinations"] {
        for item in items(&mut state, list) {
            item["org_id"] = json!("");
        }
    }
    let data = dir.path().join("data");
    std::fs::create_dir(&data)?;
    std::fs::write(data.join("state.json"), state.to_string())?;
    let store = Store::open_with(&data, broken())?;
    store.read(|state| {
        assert_ne!(state.integrations[0].org_id, "");
        assert_eq!(state.integrations[0].config["pin"], "find-me-pin");
    });
    Ok(())
}

#[test]
fn a_subject_is_not_an_address() {
    let subject = json!("Reminder: Have you received this invoice?");
    assert!(!credential_url(&subject));
    assert!(public_destination_field("subject", &subject));
}
