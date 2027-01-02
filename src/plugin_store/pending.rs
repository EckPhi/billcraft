//! What is left to do for the installed plugins: updates that a person can install, and the steps
//! that an update leaves in each organization. An updated plugin that reaches another service works
//! again only after an approval, so these steps must not stay unnoticed.
use super::{catalog_index, missing::Kind, missing::Use, official_plugin, package};
use crate::export::package as exporter;
use crate::model::{Organization, PluginEntry, State};
use crate::store::Store;
use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::Connection;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Update {
    pub id: String,
    pub name: String,
    pub homepage: String,
    /// What the manifest says, such as an exporter. The page shows the kind and filters by it.
    pub plugin_kind: Option<String>,
    pub source: String,
    pub installed: String,
    /// An update replaces the changes of a person.
    pub edited: bool,
    pub organization: Use,
    /// Set if the organization uses the plugin, so that the update asks for an approval afterwards.
    /// An exporter asks only if its access changes.
    pub kind: Option<Kind>,
    pub version: String,
    /// Selects the release of the official catalog.
    pub sha256: Option<String>,
    /// The destinations that use the exporter.
    pub destinations: Vec<Use>,
}

#[derive(Debug, Serialize)]
pub struct Blocked {
    pub id: String,
    pub name: String,
    pub plugin_kind: Option<String>,
    pub organization: Use,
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

fn kind(entry: &PluginEntry) -> Option<String> {
    package::catalog_kind(&entry.definition, false).map(str::to_owned)
}

fn organization(org: &Organization) -> Use {
    Use {
        id: org.id.clone(),
        name: org.name.clone(),
    }
}

/// A plugin that an organization uses, and whether its current version is approved there.
struct Used {
    step: Step,
    approved: bool,
}

fn used(state: &State, db: &Connection, org: &Organization) -> Result<Vec<Used>> {
    let mut found = Vec::new();
    let organization = organization(org);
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
        let Some(entry) = state.plugins.get(&org.id, &id) else {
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
    let ocr = crate::payment::Setup::new(org.payment_ocr.clone(), state.plugins.of(&org.id));
    if ocr.approval_required() {
        let mut plugins = state.plugins.of(&org.id);
        let entry = plugins.find(|entry| {
            entry.definition["kind"] == package::OCR_PROVIDER
                && entry.definition["id"] == org.payment_ocr.plugin
        });
        if let Some(entry) = entry {
            add(entry, Kind::Ocr, None, false);
        }
    }
    Ok(found)
}

/// What is left in the organizations that `sees` allows. Without `fetch`, only the saved copy of the official catalog counts.
pub async fn pending(store: &Store, sees: impl Fn(&str) -> bool, fetch: bool) -> Result<Pending> {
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
        let (mut updates, mut blocked, mut steps) = (Vec::new(), Vec::new(), Vec::new());
        for org in state.organizations.iter().filter(|org| sees(&org.id)) {
            let used = {
                let db = store.db.lock().unwrap_or_else(|e| e.into_inner());
                used(state, &db, org)?
            };
            // BillCraft never runs a plugin that an included one replaces.
            let plugins = state.plugins.of(&org.id);
            for entry in plugins.filter(|entry| !super::included::replaces(&entry.definition)) {
                let found = if entry.source_category == exporter::SOURCE {
                    let index = snapshot.as_ref().map(|snapshot| &snapshot.index);
                    let indexed = index.and_then(|i| official_plugin(i, entry).ok().flatten());
                    let update = indexed.and_then(|p| p.blocked_update(&entry.version, &host));
                    blocked.extend(update.map(|update| Blocked {
                        id: entry.id.clone(),
                        name: entry.name.clone(),
                        plugin_kind: kind(entry),
                        organization: organization(org),
                        update,
                    }));
                    let release = indexed.and_then(|plugin| plugin.update(&entry.version));
                    release.map(|r| (r.version.to_string(), Some(r.sha256.clone())))
                } else {
                    entry.latest_version.clone().map(|version| (version, None))
                };
                if let Some((version, sha256)) = found {
                    let mut uses = used
                        .iter()
                        .filter(|used| used.step.id == entry.id)
                        .peekable();
                    updates.push(Update {
                        id: entry.id.clone(),
                        name: entry.name.clone(),
                        homepage: entry.homepage.clone(),
                        plugin_kind: kind(entry),
                        source: entry.source_category.clone(),
                        installed: entry.version.clone(),
                        edited: entry.is_modified,
                        organization: organization(org),
                        kind: uses.peek().map(|used| used.step.kind),
                        version,
                        sha256,
                        destinations: uses.filter_map(|u| u.step.destination.clone()).collect(),
                    });
                }
            }
            let open = used.into_iter().filter(|used| !used.approved);
            steps.extend(open.map(|used| used.step));
        }
        Ok(Pending {
            updates,
            blocked,
            steps,
            verified_at: snapshot.as_ref().map(|snapshot| snapshot.verified_at),
        })
    })
}
