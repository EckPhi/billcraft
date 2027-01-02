//! Gives plugins to the organizations. Until BillCraft 2.17, plugins were installed for the whole
//! server, so the data and backups of these versions have plugins without an organization.
use super::package;
use crate::model::{PluginEntry, State};
use anyhow::Result;
use rusqlite::Connection;

/// Each organization gets a copy of what it uses, and all get what none uses. The ID, the time and
/// the revision of a plugin stay the same, because the settings and approvals refer to them.
/// Returns whether anything changed.
pub fn assign(state: &mut State, db: &Connection) -> Result<bool> {
    let everything = state.plugins.every();
    if everything.iter().all(|entry| !entry.org_id.is_empty()) || state.organizations.is_empty() {
        return Ok(false);
    }
    let mut assigned = Vec::new();
    for entry in everything {
        if !entry.org_id.is_empty() {
            assigned.push(entry.clone());
            continue;
        }
        let mut orgs = Vec::new();
        for org in &state.organizations {
            if uses(state, db, &org.id, entry)? {
                orgs.push(&org.id);
            }
        }
        if orgs.is_empty() {
            orgs.extend(state.organizations.iter().map(|org| &org.id));
        }
        assigned.extend(orgs.into_iter().map(|org| PluginEntry {
            org_id: org.clone(),
            ..entry.clone()
        }));
    }
    *state.plugins.every_mut() = assigned;
    Ok(true)
}

/// The ERP plugins of a backup, whose connections are restored only after the plugins are assigned.
/// `used` has the organizations and packages of these connections.
pub fn assign_erp(state: &mut State, used: &[(&str, &str)]) {
    let mut assigned = Vec::new();
    for entry in std::mem::take(state.plugins.every_mut()) {
        let id = entry.definition["id"].as_str().unwrap_or_default();
        let orgs = state.organizations.iter().map(|org| org.id.as_str());
        let orgs: Vec<_> = orgs.filter(|org| used.contains(&(*org, id))).collect();
        let erp = entry.definition["kind"] == package::FINANCIAL_INTEGRATION;
        if !erp || !entry.org_id.is_empty() || orgs.is_empty() {
            assigned.push(entry);
            continue;
        }
        assigned.extend(orgs.into_iter().map(|org| PluginEntry {
            org_id: org.into(),
            ..entry.clone()
        }));
    }
    *state.plugins.every_mut() = assigned;
}

/// Whether anything of the organization refers to the plugin, even if it is turned off now.
fn uses(state: &State, db: &Connection, org: &str, entry: &PluginEntry) -> Result<bool> {
    let package = entry.definition["id"].as_str().unwrap_or_default();
    Ok(match entry.definition["kind"].as_str() {
        Some(package::EXPORTER) => state.destinations.iter().any(|dest| {
            dest.org_id == org && crate::export::package::legacy_id(&dest.kind) == package
        }),
        Some(package::FINANCIAL_INTEGRATION) => {
            let connections = crate::financial::storage::connections(db, org)?;
            connections.iter().any(|record| record.package == package)
        }
        Some(package::SUPPLIER_PROVIDER) => {
            crate::supplier::storage::known(db, org, &entry.id)?
                || crate::supplier::service::has_pending_charge(db, org, entry)?
        }
        Some(package::OCR_PROVIDER) => {
            let mut orgs = state.organizations.iter();
            let chosen = orgs.find(|entry| entry.id == org);
            chosen.is_some_and(|org| org.payment_ocr.plugin == package)
                || crate::payment::key::saved(db, org, package)?
        }
        _ => state.integrations.iter().any(|integration| {
            integration.org_id == org
                && integration.kind == "plugin"
                && integration.plugin_id == entry.id
        }),
    })
}
