//! What is left to do for the installed plugins: updates that a person can install, and the steps
//! that an update leaves in each organization. An updated plugin that reaches another service works
//! again only after an approval, so these steps must not stay unnoticed.
use super::{catalog_index, missing::Kind, missing::Use, official_plugin, package};
use crate::export::package as exporter;
use crate::model::{PluginEntry, State};
use crate::store::Store;
use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::Connection;
use serde::Serialize;

/// An organization that uses a plugin and, for an exporter, its destinations.
#[derive(Clone, Debug, Serialize)]
pub struct Affected {
    pub organization: Use,
    pub destinations: Vec<Use>,
}

#[derive(Debug, Serialize)]
pub struct Update {
    pub id: String,
    pub kind: Option<Kind>,
    pub version: String,
    /// Selects the release of the official catalog.
    pub sha256: Option<String>,
    /// Where the update asks for an approval afterwards. An exporter asks only if its access changes.
    pub affects: Vec<Affected>,
}

#[derive(Debug, Serialize)]
pub struct Blocked {
    pub id: String,
    #[serde(flatten)]
    pub update: package::Blocked,
}

/// A plugin that waits for an approval in an organization.
#[derive(Clone, Debug, Serialize)]
pub struct Step {
    /// The installed plugin.
    pub id: String,
    /// The ID in its package, which its connection is saved with.
    pub package: String,
    pub name: String,
    pub version: String,
    pub kind: Kind,
    pub organization: Use,
    pub destination: Option<Use>,
}

#[derive(Debug, Serialize)]
pub struct Pending {
    pub updates: Vec<Update>,
    pub blocked: Vec<Blocked>,
    pub steps: Vec<Step>,
    pub verified_at: Option<DateTime<Utc>>,
}

/// A plugin that an organization uses, and whether its current version is approved there.
struct Used {
    step: Step,
    approved: bool,
}

fn used(state: &State, db: &Connection) -> Result<Vec<Used>> {
    let mut found = Vec::new();
    for org in &state.organizations {
        let organization = Use {
            id: org.id.clone(),
            name: org.name.clone(),
        };
        let mut add = |entry: &PluginEntry, kind, destination, approved| {
            let package = entry.definition["id"].as_str().unwrap_or(&entry.id);
            let step = Step {
                id: entry.id.clone(),
                package: package.to_owned(),
                name: entry.name.clone(),
                version: entry.version.clone(),
                kind,
                organization: organization.clone(),
                destination,
            };
            found.push(Used { step, approved });
        };
        for (entry, approved) in crate::financial::service::approvals(state, db, &org.id)? {
            add(entry, Kind::Erp, None, approved);
        }
        for id in crate::supplier::storage::activated(db, &org.id)? {
            let Some(entry) = state.plugins.iter().find(|entry| entry.id == id) else {
                continue;
            };
            let Some(revision) = crate::supplier::service::revision(entry) else {
                continue;
            };
            let active = crate::supplier::storage::activation(db, &org.id, &id)?;
            let approved = active.is_some_and(|active| active.fingerprint == revision);
            add(entry, Kind::Provider, None, approved);
        }
        let destinations = state.destinations.iter();
        for dest in destinations.filter(|dest| dest.org_id == org.id && dest.enabled) {
            // A missing or unreadable exporter has its own message.
            if let Ok((entry, manifest)) = exporter::resolve(state, dest) {
                let destination = Use {
                    id: dest.id.clone(),
                    name: dest.name.clone(),
                };
                let approved = exporter::approved(&manifest, dest).is_ok();
                add(&entry, Kind::Exporter, Some(destination), approved);
            }
        }
        let ocr = crate::payment::Setup::new(org.payment_ocr.clone(), &state.plugins);
        if ocr.approval_required() {
            let mut plugins = state.plugins.iter();
            let entry = plugins.find(|entry| {
                entry.definition["kind"] == package::OCR_PROVIDER
                    && entry.definition["id"] == org.payment_ocr.plugin
            });
            if let Some(entry) = entry {
                add(entry, Kind::Ocr, None, false);
            }
        }
    }
    Ok(found)
}

fn affects(used: &[Used], id: &str) -> Vec<Affected> {
    let mut found: Vec<Affected> = Vec::new();
    for step in used.iter().map(|used| &used.step).filter(|s| s.id == id) {
        let known = found
            .iter()
            .position(|affected| affected.organization.id == step.organization.id);
        let index = known.unwrap_or_else(|| {
            found.push(Affected {
                organization: step.organization.clone(),
                destinations: Vec::new(),
            });
            found.len() - 1
        });
        found[index].destinations.extend(step.destination.clone());
    }
    found
}

/// Without `fetch`, only the saved copy of the official catalog counts.
pub async fn pending(store: &Store, fetch: bool) -> Result<Pending> {
    let snapshot = if fetch {
        // The other sources and the steps do not need the catalog, and the plugin page reports why
        // it is missing.
        let catalog = store.official_plugins.snapshot(&store.dir, false).await;
        catalog.ok()
    } else {
        store.official_plugins.saved(&store.dir).await
    };
    let host = catalog_index::host_version();
    store.read(|state| {
        let used = {
            let db = store.db.lock().unwrap_or_else(|e| e.into_inner());
            used(state, &db)?
        };
        let (mut updates, mut blocked) = (Vec::new(), Vec::new());
        // BillCraft never runs a plugin that an included one replaces.
        let plugins = state.plugins.iter();
        for entry in plugins.filter(|entry| !super::included::replaces(&entry.definition)) {
            let found = if entry.source_category == exporter::SOURCE {
                let index = snapshot.as_ref().map(|snapshot| &snapshot.index);
                let indexed = index.and_then(|index| official_plugin(index, entry).ok().flatten());
                if let Some(update) = indexed.and_then(|p| p.blocked_update(&entry.version, &host))
                {
                    blocked.push(Blocked {
                        id: entry.id.clone(),
                        update,
                    });
                }
                let release = indexed.and_then(|plugin| plugin.update(&entry.version));
                release.map(|r| (r.version.to_string(), Some(r.sha256.clone())))
            } else {
                entry.latest_version.clone().map(|version| (version, None))
            };
            if let Some((version, sha256)) = found {
                let kind = used.iter().find(|used| used.step.id == entry.id);
                updates.push(Update {
                    id: entry.id.clone(),
                    kind: kind.map(|used| used.step.kind),
                    version,
                    sha256,
                    affects: affects(&used, &entry.id),
                });
            }
        }
        let steps = used.into_iter().filter(|used| !used.approved);
        Ok(Pending {
            updates,
            blocked,
            steps: steps.map(|used| used.step).collect(),
            verified_at: snapshot.as_ref().map(|snapshot| snapshot.verified_at),
        })
    })
}
