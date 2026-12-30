//! The plugins that are part of BillCraft.
use super::package::{EXPORTER, OCR_PROVIDER};
use crate::model::PluginEntry;
use anyhow::{ensure, Context, Result};
use serde_json::Value;

pub const BUNDLED: &[(&str, &[u8])] = &[
    (
        "billcraft-email",
        include_bytes!("../export/bundled/billcraft-email.zip"),
    ),
    (
        "billcraft-folder",
        include_bytes!("../export/bundled/billcraft-folder.zip"),
    ),
    (
        "billcraft-webhook",
        include_bytes!("../export/bundled/billcraft-webhook.zip"),
    ),
    (
        "billcraft-local-ocr",
        include_bytes!("../payment/bundled/billcraft-local-ocr.zip"),
    ),
];

/// The plugins in this binary, ready to run without a network request. Their modules are compiled
/// and checked when they first run, like those of installed plugins.
pub fn entries() -> Result<Vec<PluginEntry>> {
    BUNDLED
        .iter()
        .map(|(id, archive)| {
            let package = super::wasm_archive::Package::from_archive(archive)
                .with_context(|| format!("Invalid included plugin {id}"))?;
            ensure!(
                package.definition["id"] == *id,
                "Included plugin ID mismatch"
            );
            super::included_entry(package)
        })
        .collect()
}

/// Whether a plugin ID belongs to an included plugin. No other package may use it.
pub fn reserved(id: &Value) -> bool {
    BUNDLED.iter().any(|(name, _)| id == name)
}

pub fn reserved_message(id: &Value) -> String {
    format!(
        "The plugin ID {} is reserved for a plugin included with BillCraft",
        id.as_str().unwrap_or_default()
    )
}

/// Why an installed plugin conflicts with an included plugin, if it does.
pub fn conflict(entry: &PluginEntry) -> Option<String> {
    let id = &entry.definition["id"];
    reserved(id).then(|| {
        let same_kind = matches!(entry.definition["kind"].as_str(), Some(EXPORTER | OCR_PROVIDER));
        let advice = if same_kind {
            "BillCraft uses the included plugin instead of this package. You can delete it."
        } else {
            "This plugin keeps working. To resolve the conflict, replace it with a copy that has a different ID."
        };
        format!("{}. {advice}", reserved_message(id))
    })
}
