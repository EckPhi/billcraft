//! Keeps the details of linked vendors the same in BillCraft and the ERP. [`plan`] compares both
//! sides, [`sync`] exchanges what only one of them changed, and this module has the decisions of
//! people: starting the sync, conflicts, bank details, and vendors without a link. [`erp`] offers
//! the same to people in the ERP.
//!
//! Sync never changes how emails of a vendor are accepted, because that can accept invoices.
mod address;
pub(super) mod erp;
mod plan;
pub mod storage;
pub(super) mod sync;

use self::plan::{Common, Field, Step};
use self::storage::{Entry, Problem, Row, Saved, Side};
use super::contract::{Data, Operation, PostalAddress, RecordKind, Request, Scope, VendorSnapshot};
use super::service::{self, scope, seen, with_org, Error, Outcome, Session};
use super::storage::{self as connections, Record, Subject, Target};
use super::transfer::{now, record_id};
use super::{live, transport, valid_id};
use crate::model::{State, Vendor};
use crate::store::{hex, Store};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;

/// The pages read to find vendors without a link.
const PAGES: usize = 100;
const HISTORY: usize = 100;

/// Whether the adapter can do everything that the sync needs.
pub(super) fn supported(definition: &serde_json::Value) -> bool {
    [
        Operation::ReadChanges,
        Operation::ReadVendors,
        Operation::ListVendors,
        Operation::UpdateVendor,
    ]
    .into_iter()
    .all(|operation| transport::offers(definition, operation))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Condition {
    /// Several BillCraft vendors are linked to this record.
    Shared,
    Missing,
    /// The ERP keeps the vendor, but nobody should use it any more.
    Inactive,
    /// BillCraft has not read it yet.
    Reading,
    /// Nobody has started the sync of this vendor yet.
    Start,
    /// A person has to choose or confirm something in BillCraft.
    Decide,
    /// Something is on its way, or a person in the ERP has to confirm or enter it.
    Waiting,
    Synced,
}

#[derive(Clone, Debug, Serialize)]
struct Detail {
    field: Field,
    step: Step,
    billcraft: String,
    erp: String,
    /// Only a person in the ERP can enter it there.
    by_hand: bool,
    /// Another vendor in BillCraft has the name that the ERP uses now.
    name_taken: bool,
    /// The parts of BillCraft's address, if they are certain.
    #[serde(skip_serializing_if = "Option::is_none")]
    address: Option<PostalAddress>,
}

/// A linked vendor.
#[derive(Clone, Debug, Serialize)]
struct Linked {
    vendor: String,
    name: String,
    record: String,
    label: String,
    condition: Condition,
    problem: Option<Problem>,
    /// Names what the person sees here.
    version: String,
    /// Details that differ.
    details: Vec<Detail>,
    url: Option<String>,
    changed_at: Option<i64>,
    changed_by: Option<String>,
    read_at: Option<i64>,
}

fn version(vendor: &Vendor, remote: Option<&str>) -> String {
    let values: Vec<_> = Field::ALL.iter().map(|field| field.of(vendor)).collect();
    hex(&Sha256::digest(json!([values, remote]).to_string()))
}

impl Linked {
    fn of(
        state: &State,
        vendor: &Vendor,
        target: &Target,
        row: Option<&Row>,
        shared: bool,
    ) -> Self {
        let empty = Row::default();
        let row = row.unwrap_or(&empty);
        let steps = row
            .steps(vendor)
            .filter(|(_, step, ..)| *step != Step::Same);
        let details: Vec<_> = steps
            .map(|(field, step, billcraft, erp)| Detail {
                by_hand: step == Step::ToErp && !field.can_send(&billcraft),
                name_taken: step != Step::ToErp
                    && field == Field::Name
                    && sync::name_taken(state, &vendor.org_id, &vendor.id, erp),
                address: field.address(&billcraft),
                field,
                step,
                billcraft,
                erp: erp.clone(),
            })
            .collect();
        let decide = |detail: &Detail| {
            detail.step == Step::Conflict
                || detail.name_taken
                || detail.step == Step::FromErp && detail.field.is_bank()
        };
        let remote = row.remote.as_ref();
        let condition = match remote {
            _ if shared => Condition::Shared,
            _ if row.problem == Some(Problem::Missing) => Condition::Missing,
            None => Condition::Reading,
            Some(remote) if !remote.active => Condition::Inactive,
            _ if !row.started => Condition::Start,
            _ if details.iter().any(decide) => Condition::Decide,
            _ if !details.is_empty() => Condition::Waiting,
            _ => Condition::Synced,
        };
        Self {
            vendor: vendor.id.clone(),
            name: vendor.name.clone(),
            record: target.id.clone(),
            label: target.label.clone(),
            condition,
            problem: row.problem,
            version: version(vendor, remote.map(|remote| &*remote.revision)),
            details,
            url: remote.and_then(|remote| remote.url.clone()),
            changed_at: remote.and_then(|remote| remote.changed_at),
            changed_by: remote.and_then(|remote| remote.changed_by.clone()),
            read_at: remote.map(|remote| remote.read_at),
        }
    }

    /// Why a person has to look at it in BillCraft. A start is not urgent, and concerns many at once.
    fn attention(&self) -> Option<&'static str> {
        let unsent = matches!(self.problem, Some(Problem::NotAllowed | Problem::Refused));
        let by_hand = |detail: &Detail| detail.by_hand && !detail.field.is_bank();
        Some(match self.condition {
            Condition::Shared => "Several vendors are linked to the same ERP vendor",
            Condition::Missing => "The linked ERP vendor no longer exists",
            Condition::Inactive => "The linked ERP vendor is disabled",
            Condition::Decide => "The vendor has other details in the ERP",
            Condition::Waiting if unsent => "The ERP did not accept a change of the vendor",
            Condition::Waiting if self.details.iter().any(by_hand) => {
                "Somebody has to enter a detail in the ERP"
            }
            _ => return None,
        })
    }
}

fn linked(
    state: &State,
    db: &Connection,
    org: &str,
    record: &Record,
) -> Result<Vec<Linked>, Error> {
    let links = sync::links(state, db, org, record)?;
    let shared = sync::shared(links.values().map(|target| &target.id));
    let rows = storage::all(db, &scope(org, record))?;
    let mut rows: HashMap<_, _> = rows
        .into_iter()
        .map(|saved| ((saved.vendor, saved.record), saved.row))
        .collect();
    let mut found: Vec<_> = links
        .iter()
        .filter_map(|(id, target)| {
            let vendor = sync::vendor_of(state, org, id)?;
            let row = rows.remove(&(id.clone(), target.id.clone()));
            let shared = shared.contains(&target.id);
            Some(Linked::of(state, vendor, target, row.as_ref(), shared))
        })
        .collect();
    found.sort_by_cached_key(|linked| (linked.name.to_lowercase(), linked.vendor.clone()));
    Ok(found)
}

/// The vendors that need a person: ID, name, reason, what the decision is about, and the ERP link.
pub(crate) type Attention = (String, String, &'static str, String, Option<String>);

pub(crate) fn attention(
    state: &State,
    db: &Connection,
    org: &str,
) -> Result<Vec<Attention>, Error> {
    let Some(record) = connections::connection(db, org)? else {
        return Ok(vec![]);
    };
    if !live::vendors_on(db, &scope(org, &record))? {
        return Ok(vec![]);
    }
    let linked = linked(state, db, org, &record)?.into_iter();
    let found = linked.filter_map(|linked| {
        let reason = linked.attention()?;
        let facts = json!([linked.condition, linked.problem, linked.details]).to_string();
        Some((linked.vendor, linked.name, reason, facts, linked.url))
    });
    Ok(found.collect())
}

/// Whether a person still has to choose about bank details in the ERP that concern this IBAN: another
/// main account, or the ERP no longer has the one with this IBAN.
pub fn bank_waits(store: &Store, org: &str, vendor: &str, iban: &str) -> Result<bool, Error> {
    with_org(store, org, |state, db| {
        let Some(record) = connections::connection(db, org)? else {
            return Ok(false);
        };
        if !live::vendors_on(db, &scope(org, &record))? {
            return Ok(false);
        }
        let linked = linked(state, db, org, &record)?;
        let Some(linked) = linked.iter().find(|linked| linked.vendor == vendor) else {
            return Ok(false);
        };
        let mut details = linked.details.iter();
        if details.any(|detail| detail.field == Field::Bank && detail.step != Step::ToErp) {
            return Ok(true);
        }
        // The list of details can leave the other accounts out.
        let row = storage::get(db, &scope(org, &record), vendor, &linked.record)?;
        let own = sync::vendor_of(state, org, vendor);
        Ok(row
            .zip(own)
            .is_some_and(|(row, own)| row.account_gone(own, iban)))
    })
}

/// Who looks at vendors. Programs never see or decide about bank details.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Viewer {
    Person,
    Program,
}

impl Viewer {
    /// A version as this viewer sees it. It is made from bank details, here and in the ERP, so a program
    /// gets a name for it that says nothing about them and lasts until BillCraft restarts.
    fn version(self, version: &str) -> String {
        static KEY: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
            let mut key = [0u8; 32];
            getrandom::fill(&mut key).expect("the system has random numbers");
            hex(&key)
        });
        match self {
            Self::Person => version.to_owned(),
            Self::Program => hex(&Sha256::digest(format!("{}{version}{}", *KEY, *KEY))),
        }
    }

    /// What this viewer may see of an answer about the ERP.
    pub fn sees(self, mut answer: serde_json::Value) -> serde_json::Value {
        if self == Self::Program {
            hide_bank(&mut answer);
        }
        answer
    }
}

/// Takes the bank details out, wherever an entry names its field. The entries still say that they
/// differ.
fn hide_bank(value: &mut serde_json::Value) {
    use serde_json::Value;
    const BANK: [&str; 5] = ["bank", "other_banks", "iban", "bic", "other_accounts"];
    let is_bank = |field: Option<&Value>| {
        let field = field.and_then(Value::as_str);
        field.is_some_and(|field| BANK.contains(&field))
    };
    match value {
        Value::Object(entry) => {
            if is_bank(entry.get("field")) {
                for (key, value) in entry.iter_mut() {
                    if ![
                        "field", "code", "step", "level", "vendor", "source", "person",
                    ]
                    .contains(&key.as_str())
                        && !value.is_boolean()
                        && !value.is_number()
                    {
                        value.take();
                    }
                }
            }
            for (key, value) in entry.iter_mut() {
                if BANK.contains(&key.as_str()) {
                    value.take();
                } else if let ("version", Some(version)) = (key.as_str(), value.as_str()) {
                    *value = Viewer::Program.version(version).into();
                } else {
                    hide_bank(value);
                }
            }
        }
        // Vendors without a link have pairs of a field and its value.
        Value::Array(pair) if pair.len() == 2 && is_bank(pair.first()) => {
            pair[1].take();
        }
        Value::Array(list) => list.iter_mut().for_each(hide_bank),
        _ => {}
    }
}

/// Whether a person still has to choose between bank details of this vendor. Another link would
/// make that question disappear.
pub fn bank_undecided(
    store: &Store,
    org: &str,
    revision: &str,
    vendor: &str,
) -> Result<bool, Error> {
    with_org(store, org, |state, db| {
        // Links in an ERP that only gets copies do not matter here.
        let main = connections::connection(db, org)?;
        let Some(record) = main.filter(|record| record.revision == revision) else {
            return Ok(false);
        };
        let scope = scope(org, &record);
        if !live::vendors_on(db, &scope)? {
            return Ok(false);
        }
        let links = sync::links(state, db, org, &record)?;
        let (Some(target), Some(own)) = (links.get(vendor), sync::vendor_of(state, org, vendor))
        else {
            return Ok(false);
        };
        let row = storage::get(db, &scope, vendor, &target.id)?;
        Ok(row.is_some_and(|row| {
            let mut steps = row.all_steps(own);
            steps.any(|(field, step, ..)| {
                field.is_bank() && !matches!(step, Step::Same | Step::ToErp)
            })
        }))
    })
}

#[derive(Serialize)]
pub struct Overview {
    /// `null` without a connection.
    revision: Option<String>,
    company: Option<String>,
    supported: bool,
    enabled: bool,
    /// Whether the ERP connection is on.
    connected: bool,
    vendors: Vec<Linked>,
    unlinked: usize,
    history: Vec<storage::Logged>,
}

pub fn overview(store: &Store, org: &str) -> Result<Overview, Error> {
    with_org(store, org, |state, db| {
        let Some(record) = connections::connection(db, org)? else {
            return Ok(Overview {
                revision: None,
                company: None,
                supported: false,
                enabled: false,
                connected: false,
                vendors: vec![],
                unlinked: 0,
                history: vec![],
            });
        };
        let scope = scope(org, &record);
        let vendors = linked(state, db, org, &record)?;
        let all = state.vendors.iter().filter(|vendor| vendor.org_id == org);
        let adapter = service::adapter(state, org, &record.package);
        Ok(Overview {
            supported: adapter.is_some_and(|entry| supported(&entry.definition)),
            enabled: live::vendors_on(db, &scope)?,
            connected: service::usable(state, db, org)?.is_some(),
            unlinked: all.count().saturating_sub(vendors.len()),
            vendors,
            history: storage::history(db, &scope, HISTORY)?,
            revision: Some(record.revision),
            company: Some(record.company),
        })
    })
}

const OFF: Error = Error::Invalid("Turn on the vendor sync on the page of the ERP plugin first");
const CHANGED: Error = Error::Changed("The vendor changed in the meantime. Check it again.");

/// The connection, if vendors are synced.
fn active(db: &Connection, org: &str, revision: &str) -> Result<(Record, Scope), Error> {
    let record = seen(db, org, revision)?;
    let scope = scope(org, &record);
    if !live::vendors_on(db, &scope)? {
        return Err(OFF);
    }
    Ok((record, scope))
}

#[derive(Deserialize)]
pub struct Seen {
    pub vendor: String,
    pub version: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartInput {
    pub revision: String,
    pub vendors: Vec<Seen>,
}

#[derive(Serialize)]
pub struct Started {
    /// Vendors that changed since the person saw them. They still wait.
    pub changed: usize,
    #[serde(flatten)]
    overview: Overview,
}

/// Starts the sync of vendors whose differences a person has seen.
fn begin(
    store: &Store,
    org: &str,
    revision: &str,
    vendors: &[Seen],
    viewer: Viewer,
) -> Result<usize, Error> {
    with_org(store, org, |state, db| {
        let tx = db.transaction()?;
        let (record, scope) = active(&tx, org, revision)?;
        let linked = linked(state, &tx, org, &record)?;
        let mut changed = 0;
        for wanted in vendors {
            let found = linked.iter().find(|found| found.vendor == wanted.vendor);
            let current = found.filter(|found| viewer.version(&found.version) == wanted.version);
            let row = match current {
                Some(found) => storage::get(&tx, &scope, &found.vendor, &found.record)?,
                None => None,
            };
            let (Some(found), Some(mut row)) = (current, row) else {
                changed += 1;
                continue;
            };
            let vendor = sync::vendor_of(state, org, &found.vendor);
            if let (Condition::Start, Some(vendor)) = (found.condition, vendor) {
                row.started = true;
                // From now on, an edit on one side counts, even before the next exchange.
                let same: Vec<_> = row.steps(vendor).map(sync::owned).collect();
                for (field, step, own, erp) in same {
                    if step == Step::Same {
                        row.agree(field, own, erp);
                    }
                }
                storage::save(&tx, &scope, &found.vendor, &found.record, &row)?;
            }
        }
        tx.commit()?;
        Ok(changed)
    })
}

pub fn start(
    store: &Store,
    org: &str,
    input: &StartInput,
    viewer: Viewer,
) -> Result<Started, Error> {
    let changed = begin(store, org, &input.revision, &input.vendors, viewer)?;
    Ok(Started {
        changed,
        overview: overview(store, org)?,
    })
}

#[derive(Deserialize)]
pub struct Decision {
    pub vendor: String,
    pub field: Field,
    /// The values that the person compared.
    pub billcraft: String,
    pub erp: String,
}

#[derive(Deserialize)]
pub struct DecideInput {
    pub revision: String,
    /// The side whose value counts from now on.
    #[serde(rename = "use")]
    pub side: Side,
    #[serde(flatten)]
    pub decision: Decision,
}

/// The vendor's row, if both values are still the ones that the person saw.
fn compared(
    vendor: Option<&Vendor>,
    db: &Connection,
    scope: &Scope,
    decision: &Decision,
) -> Result<Saved, Error> {
    let vendor = vendor.ok_or(Error::NotFound("Unknown vendor"))?;
    let mut rows = storage::all(db, scope)?;
    let shared = sync::shared(rows.iter().map(|saved| &saved.record));
    rows.retain(|saved| saved.vendor == vendor.id);
    let saved = rows.pop().ok_or(CHANGED)?;
    let remote = saved.row.remote.as_ref().filter(|remote| remote.active);
    let same = remote.is_some_and(|remote| {
        remote.values.get(&decision.field) == Some(&decision.erp)
            && decision.field.of(vendor) == decision.billcraft
    });
    let same = same
        && saved
            .row
            .steps(vendor)
            .any(|(field, ..)| field == decision.field);
    let usable = saved.row.started
        && saved.row.problem != Some(Problem::Missing)
        && !shared.contains(&saved.record);
    (same && usable).then_some(saved).ok_or(CHANGED)
}

/// Lets the value of one side count. It then goes to the other side like any change, so bank details
/// still have to be confirmed there.
fn prefer(
    store: &Store,
    org: &str,
    revision: &str,
    side: Side,
    decision: &Decision,
) -> Result<(), Error> {
    with_org(store, org, |state, db| {
        let (_, scope) = active(db, org, revision)?;
        let vendor = sync::vendor_of(state, org, &decision.vendor);
        let mut saved = compared(vendor, db, &scope, decision)?;
        let common = match side {
            Side::Billcraft => Common {
                billcraft: None,
                erp: Some(decision.erp.clone()),
            },
            Side::Erp => Common {
                billcraft: Some(decision.billcraft.clone()),
                erp: None,
            },
        };
        saved.row.base.insert(decision.field, common);
        // Tries again what the ERP refused before.
        saved.row.sent.remove(&decision.field);
        storage::save(db, &scope, &saved.vendor, &saved.record, &saved.row)
    })
}

/// Takes the ERP's value because a person in BillCraft said so.
fn accept(store: &Store, org: &str, revision: &str, decision: &Decision) -> Result<(), Error> {
    let field = decision.field;
    let change = |state: &mut State, db: &Connection| {
        let (_, scope) = active(db, org, revision)?;
        let name_taken =
            field == Field::Name && sync::name_taken(state, org, &decision.vendor, &decision.erp);
        let mut vendors = state.vendors.iter_mut();
        let found = vendors.find(|vendor| vendor.org_id == org && vendor.id == decision.vendor);
        let mut saved = compared(found.as_deref(), db, &scope, decision)?;
        let vendor = found.ok_or(Error::NotFound("Unknown vendor"))?;
        if name_taken {
            return Err(Error::Invalid(
                "Another vendor has this name. Merge the two, or rename one of them.",
            ));
        }
        if !field.take(&decision.erp, vendor) {
            return Err(Error::Invalid(
                "BillCraft cannot save this value. Correct it in the ERP.",
            ));
        }
        let taken = field.of(vendor);
        if field == Field::Bank && !field.same(&taken, &decision.erp) {
            // Without the main account, the next one took its place. The ERP does not have that one.
            let common = Common {
                billcraft: None,
                erp: Some(decision.erp.clone()),
            };
            saved.row.base.insert(field, common);
        } else {
            saved.row.agree(field, taken, decision.erp.clone());
        }
        if field == Field::Name {
            let name = vendor.name.clone();
            sync::rename_documents(state, org, &decision.vendor, &name);
        }
        Ok((scope, saved))
    };
    let done = store.update_documents_with(change, |db, (scope, saved)| {
        let remote = saved.row.remote.as_ref();
        let entry = Entry {
            vendor: &saved.vendor,
            field,
            source: Side::Erp,
            before: &decision.billcraft,
            after: &decision.erp,
            at: now(),
            person: remote.and_then(|remote| remote.changed_by.as_deref()),
        };
        storage::save(db, scope, &saved.vendor, &saved.record, &saved.row)
            .and_then(|()| storage::log(db, scope, &entry))
            .map_err(sync::storage_error)
    });
    done.map_err(Error::Storage)?.map(|_| ())
}

pub fn decide(store: &Store, org: &str, input: &DecideInput) -> Result<Overview, Error> {
    match input.side {
        Side::Erp => accept(store, org, &input.revision, &input.decision)?,
        Side::Billcraft => prefer(
            store,
            org,
            &input.revision,
            Side::Billcraft,
            &input.decision,
        )?,
    }
    overview(store, org)
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Reason {
    VatId,
    Iban,
}

/// A vendor on the other side that is probably the same. Only a person links it.
#[derive(Clone, Debug, Serialize)]
struct Match {
    id: String,
    name: String,
    reason: Reason,
}

/// A vendor without a link, on either side.
#[derive(Clone, Debug, Serialize)]
struct Unlinked {
    id: String,
    name: String,
    /// Names what the person sees here. For an ERP vendor, this is its revision.
    version: String,
    details: Vec<(Field, String)>,
    /// The parts of a BillCraft address, if they are certain.
    #[serde(skip_serializing_if = "Option::is_none")]
    address: Option<PostalAddress>,
    url: Option<String>,
    matches: Vec<Match>,
}

#[derive(Serialize)]
pub struct Loose {
    billcraft: Vec<Unlinked>,
    erp: Vec<Unlinked>,
    /// The ERP has more vendors than BillCraft reads for this list.
    more: bool,
    #[serde(skip)]
    linked: Vec<String>,
}

/// What a vendor can have in common with one on the other side. The VAT ID says more than the IBAN.
fn keys(vendor: &Unlinked) -> impl Iterator<Item = (Reason, String)> + '_ {
    let all = vendor
        .details
        .iter()
        .flat_map(|(field, value)| match field {
            Field::VatId => vec![(Reason::VatId, plan::letters(value))],
            // The same account can have a BIC on only one side, and a BIC alone is no account.
            field if field.is_bank() => plan::split_all(value)
                .map(|(iban, _)| (Reason::Iban, iban.to_owned()))
                .collect(),
            _ => vec![],
        });
    all.filter(|(_, key)| !key.is_empty())
}

/// Adds the suggestions to both lists.
fn suggest(billcraft: &mut [Unlinked], erp: &mut [Unlinked]) {
    let mut known = HashMap::<_, Vec<usize>>::new();
    for (at, vendor) in erp.iter().enumerate() {
        for key in keys(vendor) {
            known.entry(key).or_default().push(at);
        }
    }
    for own in billcraft {
        let mut found = std::collections::BTreeMap::new();
        for key in keys(own) {
            for at in known.get(&key).into_iter().flatten() {
                let reason = found.entry(*at).or_insert(key.0);
                if key.0 == Reason::VatId {
                    *reason = Reason::VatId;
                }
            }
        }
        for (at, reason) in found {
            let to = |vendor: &Unlinked| Match {
                id: vendor.id.clone(),
                name: vendor.name.clone(),
                reason,
            };
            own.matches.push(to(&erp[at]));
            erp[at].matches.push(to(own));
        }
    }
}

/// Compares all vendors of the ERP with those of BillCraft.
async fn compare(
    session: &Session<'_>,
    store: &Arc<Store>,
    org: &str,
    revision: &str,
) -> Result<Loose, Error> {
    let mut all: Vec<VendorSnapshot> = Vec::new();
    let mut cursor = None;
    for _ in 0..PAGES {
        let answer = session.ask(Request::ListVendors, cursor.as_ref()).await?;
        let Some((Data::ListVendors(page), next)) = answer else {
            return Err(Error::Erp(Outcome::AdapterError, None));
        };
        all.extend(page.items);
        cursor = next;
        if cursor.is_none() {
            break;
        }
    }
    let mut known = std::collections::HashSet::new();
    // An ERP can repeat a record on the next page if its data changes meanwhile.
    all.retain(|vendor| vendor.active && known.insert(vendor.version.record.id.clone()));
    let mut found = with_org(store, org, |state, db| {
        let (record, _) = active(db, org, revision)?;
        let links = sync::links(state, db, org, &record)?;
        let taken: std::collections::HashSet<_> =
            links.values().map(|target| target.id.as_str()).collect();
        let filled = |details: Vec<(Field, String)>| -> Vec<_> {
            let details = details.into_iter();
            details.filter(|(_, value)| !value.is_empty()).collect()
        };
        let erp: Vec<_> = all
            .iter()
            .filter(|vendor| !taken.contains(vendor.version.record.id.as_str()))
            .map(|vendor| {
                let id = vendor.version.record.id.clone();
                let values = Field::ALL.into_iter();
                let values =
                    values.filter_map(|field| Some((field, field.in_erp(&vendor.values)?)));
                Unlinked {
                    name: Field::Name
                        .in_erp(&vendor.values)
                        .unwrap_or_else(|| id.clone()),
                    id,
                    version: vendor.version.revision.clone(),
                    details: filled(values.collect()),
                    address: None,
                    url: vendor.url.clone(),
                    matches: vec![],
                }
            })
            .collect();
        let vendors = state.vendors.iter().filter(|vendor| vendor.org_id == org);
        let billcraft: Vec<_> = vendors
            .filter(|vendor| !links.contains_key(&vendor.id))
            .filter(|vendor| !crate::test_invoices::only_for_tests(state, vendor))
            .map(|vendor| Unlinked {
                id: vendor.id.clone(),
                name: vendor.name.clone(),
                version: version(vendor, None),
                details: filled(
                    Field::ALL
                        .into_iter()
                        .map(|field| (field, field.of(vendor)))
                        .collect(),
                ),
                address: Field::PostalAddress.address(&vendor.profile.postal_address),
                url: None,
                matches: vec![],
            })
            .collect();
        let mut linked: Vec<_> = taken.into_iter().map(str::to_owned).collect();
        linked.sort_unstable();
        Ok(Loose {
            billcraft,
            erp,
            more: cursor.is_some(),
            linked,
        })
    })?;
    suggest(&mut found.billcraft, &mut found.erp);
    for list in [&mut found.billcraft, &mut found.erp] {
        list.sort_by_cached_key(|found| (found.matches.is_empty(), found.name.to_lowercase()));
    }
    Ok(found)
}

pub async fn unlinked(store: &Arc<Store>, org: &str, revision: &str) -> Result<Loose, Error> {
    with_org(store, org, |_, db| active(db, org, revision).map(|_| ()))?;
    let session = Session::open(store, org, revision).await?;
    compare(&session, store, org, revision).await
}

#[derive(Deserialize)]
pub struct CreateInput {
    /// The vendor in the ERP, and its revision that the person saw.
    pub record: String,
    pub version: String,
}

enum Created {
    Now,
    /// The record already belongs to a vendor.
    Linked,
    /// A vendor has this name, so a person has to decide whether it is the same.
    SameName,
}

/// Creates a vendor from an ERP vendor and links it. Without `bank`, no person in BillCraft saw the
/// bank details, so they wait for a confirmation.
async fn create_from(
    session: &Session<'_>,
    store: &Arc<Store>,
    org: &str,
    revision: &str,
    input: &CreateInput,
    bank: bool,
    viewer: Viewer,
) -> Result<Created, Error> {
    if !valid_id(&input.record) {
        return Err(Error::Invalid("Choose an ERP vendor"));
    }
    let scope = with_org(store, org, |_, db| Ok(active(db, org, revision)?.1))?;
    let request = Request::ReadVendors {
        vendors: vec![record_id(&scope, RecordKind::Vendor, &input.record)],
    };
    let Some((Data::ReadVendors(found), _)) = session.ask(request, None).await? else {
        return Err(Error::Erp(Outcome::AdapterError, None));
    };
    let found = found.into_iter().next().and_then(|lookup| lookup.vendor);
    let snapshot = found
        .filter(|vendor| {
            vendor.active
                && viewer.version(&vendor.version.revision) == input.version
                && vendor.version.record.id == input.record
        })
        .ok_or(CHANGED)?;
    let remote = storage::Remote::of(&snapshot, now());
    let name = remote.values.get(&Field::Name).ok_or(Error::Invalid(
        "The ERP vendor has no name. Enter one in the ERP.",
    ))?;
    let mut vendor = Vendor::new(org, name);
    let mut row = Row {
        started: true,
        ..Default::default()
    };
    for (field, value) in &remote.values {
        if field.is_bank() && !bank {
            continue;
        }
        // An IBAN that is not valid stays in the ERP, and then waits for a decision.
        if *field == Field::Name || field.take(value, &mut vendor) {
            row.agree(*field, field.of(&vendor), value.clone());
        }
    }
    row.remote = Some(remote);
    let target = Target {
        id: input.record.clone(),
        label: vendor.name.clone(),
        detail: None,
        group: None,
    };
    let change = |state: &mut State, db: &Connection| -> Result<_, Error> {
        let (record, _) = active(db, org, revision)?;
        let links = sync::links(state, db, org, &record)?;
        if links.values().any(|link| link.id == target.id) {
            return Ok((Created::Linked, record));
        }
        if sync::name_taken(state, org, &vendor.id, &vendor.name) {
            return Ok((Created::SameName, record));
        }
        state.vendors.push(vendor.clone());
        Ok((Created::Now, record))
    };
    let done = store.update_documents_with(change, |db, (created, record)| {
        if !matches!(created, Created::Now) {
            return Ok(());
        }
        connections::save_mapping(db, record, Subject::Vendor, &vendor.id, Some(&target))?;
        storage::add(db, &scope, &vendor.id, &target.id)
            .and_then(|()| storage::save(db, &scope, &vendor.id, &target.id, &row))
            .map_err(sync::storage_error)
    });
    let (created, _) = done.map_err(Error::Storage)??;
    if matches!(created, Created::Now) {
        store.erp_wanted.notify_one();
    }
    Ok(created)
}

#[derive(Deserialize)]
pub struct NewInput {
    pub revision: String,
    #[serde(flatten)]
    pub from: CreateInput,
}

/// Bank details of a vendor that a program adds wait until a person confirms them.
pub async fn create(
    store: &Arc<Store>,
    org: &str,
    input: &NewInput,
    viewer: Viewer,
) -> Result<Overview, Error> {
    let session = Session::open(store, org, &input.revision).await?;
    let bank = viewer == Viewer::Person;
    let created = create_from(
        &session,
        store,
        org,
        &input.revision,
        &input.from,
        bank,
        viewer,
    );
    match created.await? {
        Created::Now => overview(store, org),
        Created::Linked => Err(Error::Changed("The ERP vendor is already linked.")),
        Created::SameName => Err(Error::Invalid(
            "A vendor with this name already exists. Link it, or rename one of the two first.",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_never_see_bank_details() {
        let answer = json!({
            "vendors": [{"version": "v", "iban": "AT1", "details": [
                {"field": "bank", "step": "conflict", "billcraft": "AT1", "erp": "AT2"},
                {"field": "name", "step": "conflict", "billcraft": "a", "erp": "b"},
            ]}],
            "erp": [{"id": "V1", "version": "v", "details": [["other_banks", "AT1"], ["name", "a"]]}],
            "links": [{"edits": [{"field": "iban", "before": "AT1", "after": "AT2"}]}],
            "backfill": {"rows": [{"preview": {"findings": [
                {"code": "ambiguous_payment", "field": "iban", "values": ["AT1", "AT2"]},
            ]}}]},
        });
        assert_eq!(Viewer::Person.sees(answer.clone()), answer);
        let seen = Viewer::Program.sees(answer);
        assert!(!seen.to_string().contains("AT"), "{seen}");
        let finding = &seen["backfill"]["rows"][0]["preview"]["findings"][0];
        assert_eq!(finding["code"], "ambiguous_payment");
        assert_eq!(seen["vendors"][0]["details"][1]["erp"], "b");
        assert_eq!(seen["erp"][0]["details"][1], json!(["name", "a"]));
        let name = Viewer::Program.version("v");
        assert_ne!(name, "v");
        assert_eq!(seen["vendors"][0]["version"], name);
        assert_eq!(seen["erp"][0]["version"], name);
    }
}
