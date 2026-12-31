//! Plugins that the settings of an organization need but that are not installed, for example after
//! restoring a backup without them. The settings stay, and work continues after the installation.
use super::package;
use crate::export::package as exporter;
use crate::model::State;
use rusqlite::Connection;
use serde::Serialize;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Collector,
    Provider,
    Erp,
    Exporter,
    Ocr,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Collector => "collector",
            Self::Provider => "data provider",
            Self::Erp => "ERP plugin",
            Self::Exporter => "exporter",
            Self::Ocr => "text recognition plugin",
        }
    }
}

/// An integration or a destination.
#[derive(Clone, Debug, Serialize)]
pub struct Use {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Missing {
    pub kind: Kind,
    /// The package ID, as the plugin sources list it.
    pub id: String,
    pub used_by: Vec<Use>,
    /// Something is turned on that does not work without the plugin.
    pub needed: bool,
}

/// Why an automatic export waits.
pub fn exporter_missing(state: &State, kind: &str) -> Option<String> {
    let id = exporter::legacy_id(kind);
    let missing = exporter::find(state, id).is_err();
    missing.then(|| {
        format!(
            "The exporter {} is not installed",
            exporter::public_type(id)
        )
    })
}

pub fn collector_installed(plugins: &[crate::model::PluginEntry], id: &str) -> bool {
    let mut plugins = plugins.iter();
    plugins.any(|plugin| plugin.id == id && package::is_collector(&plugin.definition))
}

pub fn missing(state: &State, db: &Connection, org: &str) -> rusqlite::Result<Vec<Missing>> {
    let mut found: Vec<Missing> = Vec::new();
    let mut add = |kind, id: &str, used_by: Option<Use>, needed| {
        let known = found
            .iter()
            .position(|plugin| plugin.kind == kind && plugin.id == id);
        let index = known.unwrap_or_else(|| {
            found.push(Missing {
                kind,
                id: id.to_owned(),
                used_by: Vec::new(),
                needed: false,
            });
            found.len() - 1
        });
        found[index].used_by.extend(used_by);
        found[index].needed |= needed;
    };
    for entry in state.integrations.iter().filter(|i| i.org_id == org) {
        if entry.kind == "plugin" && !collector_installed(&state.plugins, &entry.plugin_id) {
            let used_by = Use {
                id: entry.id.clone(),
                name: entry.name.clone(),
            };
            add(Kind::Collector, &entry.plugin_id, Some(used_by), true);
        }
    }
    for dest in state.destinations.iter().filter(|d| d.org_id == org) {
        let id = exporter::legacy_id(&dest.kind);
        if exporter::find(state, id).is_err() {
            let used_by = Use {
                id: dest.id.clone(),
                name: dest.name.clone(),
            };
            add(Kind::Exporter, id, Some(used_by), dest.enabled);
        }
    }
    let of_kind = |kind| {
        let plugins = state.plugins.iter();
        plugins.filter(move |plugin| plugin.definition["kind"] == kind)
    };
    let current = crate::financial::storage::connection(db, org)?;
    for record in crate::financial::storage::connections(db, org)? {
        if !of_kind(package::FINANCIAL_INTEGRATION).any(|p| p.definition["id"] == record.package) {
            let needed = current
                .as_ref()
                .is_some_and(|current| current.id == record.id);
            add(Kind::Erp, &record.package, None, needed);
        }
    }
    for id in crate::supplier::storage::activated(db, org)? {
        if !state.plugins.iter().any(|plugin| plugin.id == id) {
            add(Kind::Provider, &id, None, true);
        }
    }
    let mut orgs = state.organizations.iter();
    if let Some(entry) = orgs.find(|entry| entry.id == org && entry.payment_ocr.enabled) {
        let id = &entry.payment_ocr.plugin;
        if crate::payment::plugin::installed(&state.plugins, id).is_none() {
            add(Kind::Ocr, id, None, true);
        }
    }
    found.sort_by(|a, b| (a.kind, &a.id).cmp(&(b.kind, &b.id)));
    Ok(found)
}
