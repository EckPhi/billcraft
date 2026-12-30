//! The plugins that are part of BillCraft.
use super::package::{EXPORTER, OCR_PROVIDER};
use crate::model::PluginEntry;
use anyhow::{ensure, Context, Result};
use serde_json::Value;

/// The kind, ID and archive of each.
pub const BUNDLED: &[(&str, &str, &[u8])] = &[
    (
        EXPORTER,
        "billcraft-email",
        include_bytes!("../export/bundled/billcraft-email.zip"),
    ),
    (
        EXPORTER,
        "billcraft-folder",
        include_bytes!("../export/bundled/billcraft-folder.zip"),
    ),
    (
        EXPORTER,
        "billcraft-webhook",
        include_bytes!("../export/bundled/billcraft-webhook.zip"),
    ),
    (
        OCR_PROVIDER,
        "billcraft-local-ocr",
        include_bytes!("../payment/bundled/billcraft-local-ocr.zip"),
    ),
];

/// The plugins in this binary, ready to run without a network request. Their modules are compiled
/// and checked when they first run, like those of installed plugins.
pub fn entries() -> Result<Vec<PluginEntry>> {
    BUNDLED
        .iter()
        .map(|(kind, id, archive)| {
            let package = super::wasm_archive::Package::included(archive)
                .with_context(|| format!("Invalid included plugin {id}"))?;
            ensure!(
                package.definition["id"] == *id && package.definition["kind"] == *kind,
                "Included plugin mismatch"
            );
            super::included_entry(package)
        })
        .collect()
}

/// Whether a plugin ID belongs to an included plugin. No other package may use it.
pub fn reserved(id: &Value) -> bool {
    BUNDLED.iter().any(|(_, name, _)| id == name)
}

/// Whether BillCraft uses an included plugin instead of this installed one. A plugin of another
/// kind keeps working, even if it has the same ID.
pub fn replaces(definition: &Value) -> bool {
    BUNDLED
        .iter()
        .any(|(kind, id, _)| definition["id"] == *id && definition["kind"] == *kind)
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
        let advice = if replaces(&entry.definition) {
            "BillCraft uses the included plugin instead of this package. You can delete it."
        } else {
            "This plugin keeps working. To resolve the conflict, replace it with a copy that has a different ID."
        };
        format!("{}. {advice}", reserved_message(id))
    })
}
