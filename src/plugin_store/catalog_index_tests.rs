use super::catalog_index::{Index, Official, TestSource, REPOSITORY, URL};
use semver::Version;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;

fn catalog() -> Value {
    let release = |version: &str, abi: u32| {
        json!({
            "version": version,
            "minBillCraftVersion": "2.8.0",
            "packageSchemaVersion": 1,
            "contractVersion": 1,
            "wasmAbiVersion": abi,
            "downloadUrl": format!("https://github.com/{REPOSITORY}/releases/download/folder-v{version}/folder.zip"),
            "sha256": "a".repeat(64),
        })
    };
    json!({
        "schemaVersion": 1,
        "generation": 1,
        "plugins": [{
            "id": "folder", "name": "Folder", "kind": "exporter",
            "releases": [release("1.0.0", 1), release("2.0.0", 2), release("1.1.0", 1)]
        }]
    })
}

#[test]
fn selects_highest_compatible_release() -> anyhow::Result<()> {
    let index = Index::parse(&serde_json::to_vec(&catalog())?)?;
    let host = semver::Version::new(2, 8, 0);
    let release = index.plugins[0].compatible(&host).unwrap();
    assert_eq!(release.version, semver::Version::new(1, 1, 0));
    assert!(index.plugins[0]
        .compatible(&semver::Version::new(2, 7, 1))
        .is_none());
    Ok(())
}

#[test]
fn financial_catalog_checks_package_schema_contract_and_abi() -> anyhow::Result<()> {
    let mut value = catalog();
    value["plugins"][0]["kind"] = json!("financial-integration");
    let host = Version::new(2, 8, 0);
    let index = parse(&value)?;
    let release = index.plugins[0].compatible(&host).unwrap();
    assert_eq!(release.version, Version::new(1, 1, 0));
    for key in ["packageSchemaVersion", "contractVersion", "wasmAbiVersion"] {
        let mut unsupported = value.clone();
        for release in unsupported["plugins"][0]["releases"]
            .as_array_mut()
            .unwrap()
        {
            release[key] = json!(2);
        }
        let index = parse(&unsupported)?;
        assert!(
            index.plugins[0].compatible(&host).is_none(),
            "accepted {key}"
        );
    }
    Ok(())
}

#[test]
fn release_candidate_does_not_meet_a_stable_minimum() -> anyhow::Result<()> {
    let index = Index::parse(&serde_json::to_vec(&catalog())?)?;
    assert!(index.plugins[0]
        .compatible(&semver::Version::parse("2.8.0-rc.1")?)
        .is_none());
    assert!(index.plugins[0]
        .compatible(&semver::Version::parse("2.9.0-rc.1")?)
        .is_some());
    Ok(())
}

#[test]
fn test_build_of_main_counts_as_its_next_version() -> anyhow::Result<()> {
    let index = Index::parse(&serde_json::to_vec(&catalog())?)?;
    for (host, compatible) in [("2.8.0-dev.412", true), ("2.7.9-dev.412", false)] {
        let host = semver::Version::parse(host)?;
        assert_eq!(index.plugins[0].compatible(&host).is_some(), compatible);
    }
    Ok(())
}

#[test]
fn incompatible_plugins_name_the_lowest_sufficient_version() -> anyhow::Result<()> {
    let mut value = catalog();
    let releases = &mut value["plugins"][0]["releases"];
    releases[0]["minBillCraftVersion"] = json!("999.1.0");
    // Release 2.0.0 needs an unknown ABI although its minimum is met, so it cannot help.
    releases[1]["minBillCraftVersion"] = json!("2.7.1");
    releases[2]["minBillCraftVersion"] = json!("999.2.0");
    let index = Index::parse(&serde_json::to_vec(&value)?)?;
    assert_eq!(
        index.rows()[0].incompatibility.as_deref(),
        Some("Requires BillCraft 999.1.0 or later")
    );
    for release in value["plugins"][0]["releases"].as_array_mut().unwrap() {
        release["wasmAbiVersion"] = json!(2);
        release["minBillCraftVersion"] = json!("2.7.1");
    }
    let index = Index::parse(&serde_json::to_vec(&value)?)?;
    assert_eq!(
        index.rows()[0].incompatibility.as_deref(),
        Some("No release is compatible with this BillCraft version")
    );
    Ok(())
}

#[test]
fn blocked_updates_name_the_newest_release_that_needs_a_newer_version() -> anyhow::Result<()> {
    let mut value = catalog();
    // A new ABI is reported through its minimum, next to the compatible 1.1.0.
    value["plugins"][0]["releases"][1]["minBillCraftVersion"] = json!("2.9.0");
    let index = Index::parse(&serde_json::to_vec(&value)?)?;
    let plugin = &index.plugins[0];
    let host = semver::Version::new(2, 8, 0);
    for installed in ["1.0.0", "1.1.0"] {
        let blocked = plugin.blocked_update(installed, &host).unwrap();
        assert_eq!(blocked.version, "2.0.0");
        assert_eq!(blocked.to_string(), "Requires BillCraft 2.9.0 or later");
    }
    assert_eq!(plugin.blocked_update("2.0.0", &host), None);
    // With the minimum met, an unknown ABI gives no version to recommend.
    let newer = semver::Version::new(2, 9, 0);
    assert_eq!(plugin.blocked_update("1.0.0", &newer), None);

    value["plugins"][0]["releases"][1]["minBillCraftVersion"] = json!("2.8.0");
    value["plugins"][0]["releases"][0]["minBillCraftVersion"] = json!("2.9.0");
    let index = Index::parse(&serde_json::to_vec(&value)?)?;
    assert_eq!(
        index.plugins[0].blocked_update("0.9.0", &host),
        None,
        "the compatible 1.1.0 is newer than the blocked 1.0.0"
    );
    Ok(())
}

fn parse(value: &Value) -> anyhow::Result<Index> {
    Index::parse(&serde_json::to_vec(value)?)
}

/// The supported folder plugin next to one whose kind this version does not know.
fn mixed_catalog(minimum: &str) -> Value {
    let mut value = catalog();
    value["plugins"].as_array_mut().unwrap().push(json!({
        "id": "scanner", "name": "Scanner", "kind": "future-provider",
        "releases": [{
            "version": "1.0.0",
            "minBillCraftVersion": minimum,
            "packageSchemaVersion": 1,
            "runtime": {"name": "future"},
            "downloadUrl": "https://example.org/scanner.tar",
            "sha256": "b".repeat(64),
        }]
    }));
    value
}

#[test]
fn unknown_kinds_are_listed_as_incompatible_next_to_supported_plugins() -> anyhow::Result<()> {
    for (minimum, reason) in [
        ("999.0.0", "Requires BillCraft 999.0.0 or later"),
        (
            "2.7.1",
            "No release is compatible with this BillCraft version",
        ),
    ] {
        let index = parse(&mixed_catalog(minimum))?;
        let host = Version::new(2, 8, 0);
        assert_eq!(
            index.plugins[0].compatible(&host).unwrap().version,
            Version::new(1, 1, 0)
        );
        assert!(index.plugins[1]
            .compatible(&Version::new(999, 0, 0))
            .is_none());
        let row = &index.rows()[1];
        assert_eq!(row.kind.as_deref(), Some("future-provider"));
        assert_eq!(row.incompatibility.as_deref(), Some(reason));
        assert_eq!((&row.version, &row.sha256), (&None, &None));
        assert_eq!(row.location, format!("https://github.com/{REPOSITORY}"));
    }
    // Even fields that match a supported kind do not make an unknown one installable.
    let mut value = catalog();
    value["plugins"][0]["kind"] = json!("future-provider");
    assert!(parse(&value)?.plugins[0]
        .compatible(&Version::new(999, 0, 0))
        .is_none());
    Ok(())
}

#[test]
fn skips_only_releases_that_cannot_be_interpreted() -> anyhow::Result<()> {
    let host = Version::new(2, 8, 0);
    for (field, invalid) in [
        ("wasmAbiVersion", Value::Null),
        ("wasmAbiVersion", json!("component")),
        ("contractVersion", json!(0)),
        ("packageSchemaVersion", json!({"major": 1})),
        ("minBillCraftVersion", json!("soon")),
        ("minBillCraftVersion", json!("2.8.0-rc.1")),
        ("version", json!(110)),
        ("downloadUrl", json!("https://example.org/folder.zip")),
        ("downloadUrl", Value::Null),
        ("sha256", json!("A".repeat(64))),
        ("sha256", json!("a".repeat(63))),
    ] {
        let mut value = catalog();
        // The newest otherwise compatible release, so that skipping it is visible.
        value["plugins"][0]["releases"][2][field] = invalid.clone();
        let index = parse(&value)?;
        assert_eq!(
            index.plugins[0].compatible(&host).unwrap().version,
            Version::new(1, 0, 0),
            "{field}: {invalid}"
        );
    }
    let mut value = catalog();
    value["plugins"][0]["releases"][2] = json!("not an object");
    assert!(parse(&value)?.plugins[0].compatible(&host).is_some());

    // Without a wasmAbiVersion the release still names the version that supports it.
    let mut value = catalog();
    let release = value["plugins"][0]["releases"][1].as_object_mut().unwrap();
    release.remove("wasmAbiVersion");
    release.insert("minBillCraftVersion".into(), json!("2.9.0"));
    let index = parse(&value)?;
    let blocked = index.plugins[0].blocked_update("1.1.0", &host).unwrap();
    assert_eq!(blocked.version, "2.0.0");
    assert_eq!(blocked.to_string(), "Requires BillCraft 2.9.0 or later");
    Ok(())
}

#[test]
fn plugins_without_a_usable_release_stay_listed() -> anyhow::Result<()> {
    for releases in [json!([]), json!([{"version": "1.0.0"}])] {
        let mut value = catalog();
        value["plugins"][0]["releases"] = releases;
        assert_eq!(
            parse(&value)?.rows()[0].incompatibility.as_deref(),
            Some("No release is compatible with this BillCraft version")
        );
    }
    Ok(())
}

#[test]
fn duplicate_versions_are_not_installable() -> anyhow::Result<()> {
    let host = Version::new(2, 8, 0);
    // A copy that cannot be interpreted makes the version just as ambiguous.
    for (field, changed) in [
        ("sha256", json!("b".repeat(64))),
        ("wasmAbiVersion", Value::Null),
        ("minBillCraftVersion", json!("soon")),
    ] {
        let mut value = catalog();
        let mut copy = value["plugins"][0]["releases"][2].clone();
        copy[field] = changed;
        let releases = value["plugins"][0]["releases"].as_array_mut().unwrap();
        releases.push(copy);
        assert_eq!(
            parse(&value)?.plugins[0].compatible(&host).unwrap().version,
            Version::new(1, 0, 0),
            "{field}"
        );
    }
    Ok(())
}

#[test]
fn reports_skipped_releases_that_this_version_should_support() -> anyhow::Result<()> {
    let host = Version::new(2, 8, 0);
    let mut value = mixed_catalog("999.0.0");
    let releases = &mut value["plugins"][0]["releases"];
    releases[0]["sha256"] = json!("invalid");
    // Release 2.0.0 has an unknown ABI, which is expected once it needs a newer version.
    releases[1]["minBillCraftVersion"] = json!("2.9.0");
    releases[2]["minBillCraftVersion"] = json!("soon");
    let skipped = parse(&value)?.unexpected_skips(&host);
    assert_eq!(skipped.len(), 2, "{skipped:?}");
    assert_eq!(
        skipped[0],
        json!({"plugin": "folder", "version": "1.0.0", "reason": "Invalid SHA-256 digest"})
    );
    assert_eq!(skipped[1]["version"], "1.1.0");
    let reason = skipped[1]["reason"].as_str().unwrap();
    assert!(reason.starts_with("Unreadable release: "), "{reason}");

    let unknown = parse(&mixed_catalog("2.8.0"))?.unexpected_skips(&host);
    assert_eq!(
        unknown.last().unwrap()["reason"],
        "Unknown plugin kind future-provider"
    );
    Ok(())
}

#[test]
fn known_plugins_that_need_a_newer_version_show_their_expected_asset() -> anyhow::Result<()> {
    let mut value = catalog();
    for release in value["plugins"][0]["releases"].as_array_mut().unwrap() {
        release["minBillCraftVersion"] = json!("999.0.0");
        release["downloadUrl"] = json!("https://example.org/folder.zip");
    }
    assert_eq!(
        parse(&value)?.rows()[0].location,
        format!("https://github.com/{REPOSITORY}/releases/download/folder-v2.0.0/folder.zip")
    );
    Ok(())
}

#[test]
fn rejects_an_index_with_an_invalid_envelope() {
    let error = |change: &dyn Fn(&mut Value)| {
        let mut value = mixed_catalog("999.0.0");
        change(&mut value);
        format!("{:#}", parse(&value).err().expect("the index is rejected"))
    };
    // A later schema may change everything else, and must still be reported as such.
    let schema = error(&|v| *v = json!({"schemaVersion": 2, "plugins": {"by": "id"}}));
    assert_eq!(schema, "Unsupported official plugin index schema");
    let generation = error(&|v| v["generation"] = json!(0));
    assert_eq!(generation, "Invalid official plugin index generation");
    error(&|v| v["generation"] = json!("1"));
    for id in ["folder", "", "Scanner", "../scanner"] {
        let message = error(&|v| v["plugins"][1]["id"] = json!(id));
        assert_eq!(message, "Invalid or duplicate official plugin ID", "{id}");
    }
    for field in ["id", "name", "kind", "releases"] {
        error(&|v| v["plugins"][1][field] = Value::Null);
    }
}

#[tokio::test]
async fn refreshes_an_index_with_unknown_entries_with_and_without_a_cache() -> anyhow::Result<()> {
    let mut future = mixed_catalog("999.0.0");
    future["generation"] = json!(2);
    future["plugins"][0]["releases"][1]
        .as_object_mut()
        .unwrap()
        .remove("wasmAbiVersion");
    let bundle = format!("{URL}.sigstore.json");
    for cached in [false, true] {
        let dir = tempfile::tempdir()?;
        let source = Arc::new(TestSource::default());
        let publish = |value: &Value, signature: &[u8]| {
            let mut files = source.files.lock().unwrap();
            files.insert(URL.into(), serde_json::to_vec(value).unwrap());
            files.insert(bundle.clone(), signature.to_vec());
        };
        let official = Official::with_fixture(source.clone());
        if cached {
            publish(&catalog(), b"verified fixture");
            let snapshot = official.snapshot(dir.path(), true).await?;
            assert_eq!(snapshot.index.plugins.len(), 1);
        }
        publish(&future, b"wrong signer");
        let untrusted = official.snapshot(dir.path(), true).await;
        if cached {
            let untrusted = untrusted?;
            assert!(untrusted.warning.unwrap().contains("signature"));
            assert_eq!(untrusted.index.plugins.len(), 1);
        } else {
            assert!(untrusted.is_err());
        }
        publish(&future, b"verified fixture");
        let fresh = official.snapshot(dir.path(), true).await?;
        assert_eq!(fresh.warning, None);

        // A restart without a connection reads the same entries from the cache.
        source.files.lock().unwrap().clear();
        let offline = Official::with_fixture(source.clone())
            .snapshot(dir.path(), false)
            .await?;
        assert!(offline.warning.is_some());
        for snapshot in [fresh, offline] {
            let rows = snapshot.index.rows();
            assert_eq!(rows.len(), 2);
            assert_eq!(
                rows[1].incompatibility.as_deref(),
                Some("Requires BillCraft 999.0.0 or later")
            );
            let folder = &snapshot.index.plugins[0];
            let release = folder.compatible(&Version::new(2, 8, 0)).unwrap();
            assert_eq!(release.version, Version::new(1, 1, 0));
        }
    }
    Ok(())
}

#[test]
fn generated_official_index_matches_the_published_exporter_archives() -> anyhow::Result<()> {
    // The index and exporter ZIP fixtures come from EckPhi/billcraft-plugins'
    // catalog branch at commit 8c8a559990c614ec04b26e862c5efd8a24e5f2c5.
    let published = include_bytes!("../../tests/fixtures/plugins/official-catalog-v1.json");
    let index = Index::parse(published)?;
    assert_eq!(index.plugins.len(), 11);
    let host = semver::Version::new(2, 8, 0);
    for id in [
        "billcraft-paperless",
        "billcraft-sevdesk",
        "billcraft-lexware",
    ] {
        let plugin = index.plugin(&format!("plugins-v2/{id}.zip")).unwrap();
        let release = plugin.compatible(&host).unwrap();
        let package = plugin.read_package(release, crate::export::package::fixture(id))?;
        assert_eq!(package.definition["id"], id);
    }

    // An older catalog may still list the included exporters.
    let mut with_included: Value = serde_json::from_slice(published)?;
    let plugins = with_included["plugins"].as_array_mut().unwrap();
    for id in ["billcraft-email", "billcraft-folder", "billcraft-webhook"] {
        let archive = crate::export::package::fixture(id);
        let manifest = super::wasm_archive::Package::read_manifest(archive)?;
        let version = manifest["version"].as_str().unwrap();
        plugins.push(json!({
            "id": id, "name": manifest["name"], "kind": manifest["kind"],
            "releases": [{
                "version": version, "minBillCraftVersion": manifest["minBillCraftVersion"],
                "packageSchemaVersion": manifest["schemaVersion"],
                "contractVersion": manifest["contractVersion"],
                "wasmAbiVersion": manifest["wasmAbiVersion"],
                "downloadUrl": format!("https://github.com/{REPOSITORY}/releases/download/{id}-v{version}/{id}.zip"),
                "sha256": crate::store::hex(&Sha256::digest(archive)),
            }],
        }));
    }
    let with_included = Index::parse(&serde_json::to_vec(&with_included)?)?;
    assert_eq!(with_included.plugins.len(), 14);
    let files = |index: &Index| -> Vec<_> { index.rows().into_iter().map(|p| p.file).collect() };
    let published_files = files(&index);
    assert_eq!(published_files.len(), 11);
    assert_eq!(files(&with_included), published_files);
    Ok(())
}
