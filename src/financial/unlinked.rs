//! Accepted invoices without an ERP record, for people who link them in the ERP. The rules are those
//! of the web interface: [`preview`] finds the matches, a person chooses one, and [`link`] checks it.
//!
//! The ERP asks over the live connection, see [`super::live`]. An administrator allows it.
use super::contract::{InvoiceKind, MatchBasis, Money, Scope};
use super::link::{self, AttachInput, Refusal, Remote, State as RecordState};
use super::mapping::Choices;
use super::preview::{self, Local, Locals, Purpose};
use super::service::{seen, with_org, Error, Outcome};
use super::{overview, transfer};
use crate::model::DocStatus;
use crate::store::{hex, Store};
use chrono::{NaiveDate, Utc};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Asks for the invoices without an ERP record.
pub(super) const FIND: &str = "find_unlinked";
/// Asks to link one invoice to one ERP record.
pub(super) const LINK: &str = "link_invoice";

/// Each invoice needs its own search in the ERP, and changes wait in the meantime.
const PAGE: usize = if cfg!(test) { 3 } else { 50 };
/// The limit of the preview.
const CHUNK: usize = if cfg!(test) { 2 } else { 20 };
const MAX_RECORDS: usize = 500;
/// Raised with every change that an ERP module could misunderstand.
const VERSION: u32 = 1;

#[derive(Deserialize)]
pub(super) struct FindInput {
    /// How many of the newest invoices to leave out, because the person has seen them.
    #[serde(default)]
    skip: usize,
    /// ERP invoices without a BillCraft document. BillCraft says which of them are linked anyway,
    /// because a link is not visible in the ERP.
    #[serde(default)]
    records: Vec<String>,
}

#[derive(Serialize)]
struct Match<'a> {
    record: &'a str,
    basis: MatchBasis,
    /// Another invoice already has this record.
    linked: bool,
}

/// What a person in the ERP compares.
#[derive(Clone, Serialize)]
struct Described {
    vendor: Option<String>,
    /// The ERP record that the vendor is mapped to.
    vendor_record: Option<String>,
    kind: InvoiceKind,
    invoice_number: Option<String>,
    invoice_date: Option<NaiveDate>,
    due_date: Option<NaiveDate>,
    total: Option<Money>,
}

impl Described {
    /// `None` for an invoice that stays out of the ERP.
    fn of(local: &Local<'_>, choices: &Choices) -> Option<Self> {
        let doc = local.doc;
        let kind = InvoiceKind::of(&doc.doc_type)?;
        // Without support for credit notes, the adapter cannot find any, and nobody judged its tags.
        if local.may_be_excluded() || local.credit_notes_unsupported() {
            return None;
        }
        let mut total = overview::total(doc);
        if let Some(total) = &mut total {
            // Like in a draft, a credit note has the amount that the supplier credits.
            if kind == InvoiceKind::CreditNote && total.amount.starts_with('-') {
                total.amount.remove(0);
            }
        }
        let vendor = doc.vendor_id.as_ref();
        let fields = &doc.invoice_details.fields;
        Some(Self {
            vendor: overview::short(&doc.vendor),
            vendor_record: vendor
                .and_then(|id| choices.vendors.get(id))
                .map(|target| target.id.clone()),
            kind,
            invoice_number: overview::short(&doc.invoice_id),
            invoice_date: doc.date.parse().ok(),
            due_date: fields
                .get(&crate::invoice_details::Field::DueDate)
                .and_then(Option::as_ref)
                .and_then(|value| value.parse().ok()),
            total,
        })
    }

    fn version(&self, sha256: &str) -> String {
        hex(&Sha256::digest(json!([self, sha256]).to_string()))
    }
}

/// Names what a person in the ERP saw of the invoice. `None` if it stays out of the ERP.
pub(super) fn version(local: &Local<'_>, choices: &Choices) -> Option<String> {
    Described::of(local, choices).map(|found| found.version(&local.doc.pdf_sha256))
}

struct Candidate {
    id: String,
    version: String,
    described: Described,
}

/// The accepted invoices without an ERP record, newest first.
fn candidates(
    state: &crate::model::State,
    db: &Connection,
    scope: &Scope,
    revision: &str,
) -> Result<Vec<Candidate>, Error> {
    let org = &scope.organization;
    let record = seen(db, org, revision)?;
    let links = link::storage::all(db, scope, false)?;
    let linked: HashSet<_> = links
        .iter()
        .filter(|link| link.state != RecordState::Deleted)
        .map(|link| link.document.as_str())
        .collect();
    let mut docs: Vec<_> = state
        .documents
        .iter()
        .filter(|doc| {
            doc.org_id == *org
                && doc.deleted_at.is_none()
                && doc.status == DocStatus::Accepted
                && !linked.contains(doc.id.as_str())
        })
        .collect();
    docs.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.id.cmp(&b.id)));
    let locals = Locals::load(state, db, &record, org)?;
    let mut found = Vec::new();
    for doc in docs {
        // BillCraft is creating the record right now.
        if transfer::storage::active(db, scope, &doc.id)? {
            continue;
        }
        let described = locals
            .get(&doc.id)
            .and_then(|local| Described::of(&local, &locals.choices));
        if let Some(described) = described {
            found.push(Candidate {
                version: described.version(&doc.pdf_sha256),
                id: doc.id.clone(),
                described,
            });
        }
    }
    Ok(found)
}

/// After this many failures in a row, the ERP is the problem, and not single invoices.
const FAILURES: usize = if cfg!(test) { 2 } else { 3 };

/// Whether the ERP refused, misunderstood or failed one search. Others can still work.
const fn concerns_one(error: &Error) -> bool {
    matches!(
        error,
        Error::Erp(Outcome::UnexpectedResponse | Outcome::AdapterError, _)
            | Error::Erp(_, Some(400 | 409))
    ) || unclear(error)
}

/// The ERP failed, because of this invoice or altogether.
const fn unclear(error: &Error) -> bool {
    matches!(
        error,
        Error::Erp(Outcome::TimedOut, _) | Error::Erp(Outcome::ErpError, Some(500))
    )
}

/// The reply for the ERP. BillCraft lists every match and never chooses one.
pub(super) async fn find(
    store: &Arc<Store>,
    revision: &str,
    scope: &Scope,
    input: &FindInput,
) -> Result<Value, Error> {
    let org = &scope.organization;
    let examine = |ids| async move {
        match preview::examine(store, org, revision, ids, Purpose::New).await {
            // Somebody edited an invoice meanwhile, so another attempt helps. Other changes come up
            // with the next request to the ERP.
            Err(Error::Changed(text)) => Err(Error::Invalid(text)),
            result => result,
        }
    };
    let mut all = with_org(store, org, |state, db| {
        candidates(state, db, scope, revision)
    })?;
    let count = all.len();
    let page: Vec<_> = all.drain(input.skip.min(count)..).take(PAGE).collect();
    let mut rows = HashMap::new();
    let mut failures = 0;
    for chunk in page.chunks(CHUNK) {
        let ids: Vec<_> = chunk.iter().map(|found| found.id.clone()).collect();
        let result = examine(ids.clone()).await;
        match result {
            Ok(found) => {
                // Without a question to the ERP, nobody knows whether it works again.
                if found.iter().any(|row| row.searched) {
                    failures = 0;
                }
                rows.extend(found.into_iter().map(|row| (row.id.clone(), row)));
            }
            Err(error) if concerns_one(&error) => {
                // One invoice must not spoil its neighbours. Without a row, it was not checked.
                for id in ids {
                    match examine(vec![id]).await {
                        Ok(found) => {
                            if found.iter().any(|row| row.searched) {
                                failures = 0;
                            }
                            rows.extend(found.into_iter().map(|row| (row.id.clone(), row)))
                        }
                        Err(error) if unclear(&error) && failures + 1 < FAILURES => failures += 1,
                        Err(error) if concerns_one(&error) && !unclear(&error) => failures = 0,
                        Err(error) => return Err(error),
                    }
                }
            }
            Err(error) => return Err(error),
        }
    }
    with_org(store, org, |state, db| {
        // The searches took a while. An invoice can be deleted, linked or excluded by now.
        let now = candidates(state, db, scope, revision)?;
        let now: HashSet<_> = now
            .iter()
            .map(|found| (&found.id, &found.version))
            .collect();
        let address = overview::address(db, scope)?;
        let links = overview::Links::of(address.as_deref(), org);
        let mut entries = Vec::new();
        for found in page
            .iter()
            .filter(|found| now.contains(&(&found.id, &found.version)))
        {
            let row = rows.get(&found.id);
            let mut matches = Vec::new();
            for (basis, record) in row.into_iter().flat_map(|row| row.matches()) {
                matches.push(Match {
                    linked: link::storage::owner(db, scope, record, &found.id)?,
                    record,
                    basis,
                });
            }
            let mut entry = json!(found.described);
            entry["id"] = json!(found.id);
            entry["version"] = json!(found.version);
            entry["url"] = json!(links.invoice(&found.id));
            entry["obstacle"] = json!(row.map_or(Some("not_checked"), |row| row.obstacle()));
            entry["matches"] = json!(matches);
            entries.push((matches.is_empty(), entry));
        }
        // A person can do something about these.
        entries.sort_by_key(|(nothing, _)| *nothing);
        let mut linked = Vec::new();
        for record in input.records.iter().take(MAX_RECORDS) {
            if link::storage::owner(db, scope, record, "")? {
                linked.push(record);
            }
        }
        Ok(json!({
            "version": VERSION,
            "made_at": Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
            "count": count,
            "skip": input.skip.min(count),
            "entries": entries.into_iter().map(|(_, entry)| entry).collect::<Vec<_>>(),
            "linked": linked,
        }))
    })
}

#[derive(Deserialize)]
pub(super) struct LinkInput {
    pub document: String,
    /// The version of the invoice and the revision of the ERP record that the person compared.
    version: String,
    record: String,
    revision: String,
    /// The name of the person, as the ERP reports it.
    #[serde(default)]
    person: Option<String>,
}

pub(super) enum Linked {
    Now,
    /// An earlier request did it, but the ERP did not get the result.
    Before,
    NotAllowed,
    Refused(&'static str),
}

pub(super) async fn link(
    store: &Arc<Store>,
    revision: &str,
    scope: &Scope,
    input: &LinkInput,
    allowed: &(dyn Fn(&Connection) -> Result<bool, Error> + Sync),
) -> Result<Linked, Error> {
    if !super::valid_id(&input.record) {
        return Ok(Linked::Refused("rejected"));
    }
    let org = &scope.organization;
    let target = AttachInput {
        revision: revision.to_owned(),
        document: input.document.clone(),
        record: input.record.clone(),
    };
    let remote = Remote {
        version: &input.version,
        record_revision: &input.revision,
        person: input.person.as_deref().and_then(overview::short),
        allowed,
    };
    let refusal = match link::attach_as(store, org, &target, Some(remote)).await? {
        Ok(_) => {
            store.erp_wanted.notify_one();
            return Ok(Linked::Now);
        }
        Err(refusal) => refusal,
    };
    if refusal == Refusal::NotAllowed {
        return Ok(Linked::NotAllowed);
    }
    let same = with_org(store, org, |_, db| {
        let link = link::storage::get(db, scope, &input.document)?;
        Ok(link
            .is_some_and(|link| link.record == input.record && link.state != RecordState::Deleted))
    })?;
    if refusal == Refusal::InvoiceLinked && same {
        return Ok(Linked::Before);
    }
    Ok(Linked::Refused(refusal.code()))
}
