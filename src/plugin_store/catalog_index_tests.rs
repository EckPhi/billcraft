use super::catalog_index::{Index, REPOSITORY};
use serde_json::json;

fn catalog() -> serde_json::Value {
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

#[test]
fn rejects_duplicate_versions_and_unexpected_asset_url() -> anyhow::Result<()> {
    let mut invalid = catalog();
    invalid["plugins"][0]["releases"][1] = invalid["plugins"][0]["releases"][0].clone();
    assert!(Index::parse(&serde_json::to_vec(&invalid)?).is_err());
    let mut invalid = catalog();
    invalid["plugins"][0]["releases"][0]["downloadUrl"] = json!("https://example.org/folder.zip");
    assert!(Index::parse(&serde_json::to_vec(&invalid)?).is_err());
    Ok(())
}

#[test]
fn generated_official_index_matches_the_published_exporter_archives() -> anyhow::Result<()> {
    // Produced by the companion build-catalog-index.py from the legacy catalog
    // branch snapshot used to source the checked-in exporter ZIPs.
    let index = Index::parse(include_bytes!(
        "../../tests/fixtures/plugins/official-catalog-v1.json"
    ))?;
    assert_eq!(index.plugins.len(), 14);
    let host = semver::Version::new(2, 8, 0);
    for id in [
        "billcraft-email",
        "billcraft-folder",
        "billcraft-webhook",
        "billcraft-paperless",
        "billcraft-sevdesk",
        "billcraft-lexware",
    ] {
        let plugin = index.plugin(&format!("plugins-v2/{id}.zip")).unwrap();
        let release = plugin.compatible(&host).unwrap();
        let package = plugin.read_package(release, crate::export::package::fixture(id))?;
        assert_eq!(package.definition["id"], id);
    }
    Ok(())
}
