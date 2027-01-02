//! The part of an ERP connection that a portable backup contains. Without the links, a restored
//! installation would send its invoices again. Credentials and approvals are never included.
use super::bank;
use super::link::{self, Link};
use super::service::scope;
use super::storage::{self, Record, Subject, Target};
use super::transfer::{self, Saved};
use crate::model::{new_id, State};
use anyhow::{ensure, Result};
use reqwest::Url;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
pub(crate) struct Entry {
    org: String,
    id: String,
    package: String,
    origin: String,
    company: String,
    /// Not the current connection of the organization.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    parked: bool,
    /// Gets copies next to the current connection.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    copies: bool,
    companies: Vec<Company>,
    transfers: Vec<Saved>,
}

impl Entry {
    /// The organization and the package of its plugin.
    pub(crate) fn used(&self) -> (&str, &str) {
        (&self.org, &self.package)
    }
}

/// The connection can return to a company that it left, and then uses its records again.
#[derive(Deserialize, Serialize)]
struct Company {
    company: String,
    mappings: Vec<Mapping>,
    links: Vec<Link>,
    #[serde(default)]
    bank: bank::Saved,
}

#[derive(Deserialize, Serialize)]
struct Mapping {
    subject: Subject,
    local: String,
    group: Option<String>,
    id: String,
    label: String,
    detail: Option<String>,
}

pub(crate) fn save(db: &Connection, state: &State) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for org in &state.organizations {
        // The current one comes last. Versions that know only one connection keep that one.
        for record in storage::connections(db, &org.id)? {
            let mut companies = Vec::new();
            for company in link::storage::companies(db, &org.id, &record.id)? {
                companies.push(save_company(db, &org.id, record.clone(), company)?);
            }
            entries.push(Entry {
                companies,
                copies: record.copies,
                parked: !storage::is_current(db, &org.id, &record.id)?,
                transfers: transfer::unfinished(db, &scope(&org.id, &record))?,
                org: org.id.clone(),
                id: record.id,
                package: record.package,
                origin: record.origin,
                company: record.company,
            });
        }
    }
    Ok(entries)
}

fn save_company(
    db: &Connection,
    org: &str,
    mut record: Record,
    company: String,
) -> Result<Company> {
    record.company = company;
    let mut mappings = Vec::new();
    for subject in [Subject::Vendor, Subject::Tag] {
        for (local, target) in storage::mappings(db, &record, subject)? {
            mappings.push(Mapping {
                subject,
                local,
                group: target.group,
                id: target.id,
                label: target.label,
                detail: target.detail,
            });
        }
    }
    Ok(Company {
        links: link::storage::all(db, &scope(org, &record), false)?,
        bank: bank::save(db, &scope(org, &record))?,
        company: record.company,
        mappings,
    })
}

/// Restores the connections disabled, without a credential and without unattended sync.
pub(crate) fn restore(db: &mut Connection, state: &State, entries: Vec<Entry>) -> Result<()> {
    for entry in entries {
        let origin = Url::parse(&entry.origin)?;
        ensure!(
            super::transport::is_origin(&origin)
                && [&entry.id, &entry.package, &entry.company]
                    .into_iter()
                    .chain(entry.companies.iter().map(|saved| &saved.company))
                    .all(|id| super::valid_id(id))
                && state.organizations.iter().any(|org| org.id == entry.org),
            "The backup contains an invalid ERP connection"
        );
        let mut record = Record {
            id: entry.id,
            package: entry.package,
            origin: entry.origin,
            company: entry.company,
            approval: None,
            revision: new_id(),
            last_test: None,
            unattended: false,
            copies: entry.parked && entry.copies,
        };
        let current = scope(&entry.org, &record);
        let tx = db.transaction()?;
        if entry.parked {
            storage::park(&tx, &entry.org, &record)?;
        } else {
            storage::save(&tx, &entry.org, &record)?;
        }
        for saved in entry.companies {
            record.company = saved.company;
            let scope = scope(&entry.org, &record);
            for mapping in saved.mappings {
                let target = Target {
                    id: mapping.id,
                    label: mapping.label,
                    detail: mapping.detail,
                    group: mapping.group,
                };
                storage::save_mapping(
                    &tx,
                    &record,
                    mapping.subject,
                    &mapping.local,
                    Some(&target),
                )?;
            }
            for mut link in saved.links {
                ensure!(
                    super::valid_id(&link.record),
                    "The backup contains an invalid ERP record"
                );
                // The page shows this link, so it must lead to the ERP.
                link.url = link
                    .url
                    .filter(|url| Url::parse(url).is_ok_and(|url| url.origin() == origin.origin()));
                link::storage::save(&tx, &scope, &link, Some(0))?;
            }
            bank::restore(&tx, &scope, saved.bank)?;
        }
        transfer::restore(&tx, &current, entry.transfers)?;
        tx.commit()?;
    }
    Ok(())
}
