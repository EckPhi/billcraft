//! Keeps linked vendors the same on both sides, while the live connection works. BillCraft decides
//! for both sides, because only it knows what they had in common.
use super::plan::{Field, Step};
use super::storage::{self, Entry, Problem, Remote, Row, Saved, Side};
use crate::financial::contract::{
    Data, RecordKind, RecordVersion, Request, Scope, VendorSnapshot, VendorValues,
};
use crate::financial::live::{self, seconds};
use crate::financial::overview::saved_changes;
use crate::financial::service::{self, scope, seen, with_org, Error, Outcome, Session};
use crate::financial::storage::{self as connections, Record, Subject, Target};
use crate::financial::transfer::{now, record_id};
use crate::model::{State, Vendor};
use crate::store::Store;
use rusqlite::Connection;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

/// How often to look for changes. Without any, this only asks SQLite for two numbers.
const LOOK: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 2000 });
/// How long a list for the ERP waits for the changes before it.
const PATIENCE: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 15 });
/// The ERP says what changed, but not after a direct change in its database.
const AGAIN: i64 = 3600;
/// After a failure that can come from this vendor or from the ERP.
const RETRY: i64 = if cfg!(test) { 1 } else { 600 };
/// After this many failures in a row, the ERP is the problem, and not single vendors.
const FAILURES: usize = 3;
/// The limit of the contract.
const CHUNK: usize = 50;

/// Ends if the adapter cannot do it.
pub(in crate::financial) async fn keep_synced(store: Arc<Store>, org: String, revision: String) {
    let mut failures = 0_u32;
    loop {
        let error = match converse(&store, &org, &revision, &mut failures).await {
            Ok(()) => return,
            Err(error) => error,
        };
        failures += 1;
        let pause = seconds((1_u64 << failures.min(9)).min(300));
        let pause = match error {
            Error::RateLimited(wait) => pause.max(wait),
            Error::Storage(error) => {
                eprintln!("Could not sync vendors with the ERP: {error:#}");
                pause
            }
            // The live connection reports what is wrong with the ERP or the settings.
            _ => pause,
        };
        tokio::time::sleep(pause).await;
    }
}

async fn converse(
    store: &Arc<Store>,
    org: &str,
    revision: &str,
    failures: &mut u32,
) -> Result<(), Error> {
    let able = with_org(store, org, |state, db| {
        let usable = service::usable(state, db, org)?;
        Ok(usable.is_some_and(|(_, entry)| super::supported(&entry.definition)))
    })?;
    if !able {
        return Ok(());
    }
    let (_alive, lifeline) = tokio::sync::watch::channel(());
    let session = Session::open_live(store, org, revision, lifeline).await?;
    let mut last = None;
    loop {
        tokio::time::sleep(LOOK).await;
        if store.erp_live.contact(org, revision).is_none() {
            continue;
        }
        let look = store.erp_live.look_begins(org, revision);
        let changes = saved_changes(store);
        let wanted = with_org(store, org, |_, db| {
            let scope = scope(org, &seen(db, org, revision)?);
            let due = || storage::is_due(db, &scope, now());
            Ok(live::vendors_on(db, &scope)? && (changes.is_none() || changes != last || due()?))
        })?;
        if wanted {
            pass(&session, store, org, revision).await?;
            last = changes;
            *failures = 0;
        }
        store.erp_live.look_ends(org, revision, look);
    }
}

/// Waits until everything that arrived until now is read, sent and compared. After a failure, or if
/// it takes too long, the previous values have to do.
pub(super) async fn catch_up(store: &Store, org: &str, revision: &str) {
    let (began, _) = store.erp_live.looks(org, revision);
    let ended = async {
        while store.erp_live.looks(org, revision).1 <= began {
            tokio::time::sleep(LOOK / 10).await;
        }
    };
    let _ = tokio::time::timeout(PATIENCE, ended).await;
}

async fn pass(
    session: &Session<'_>,
    store: &Arc<Store>,
    org: &str,
    revision: &str,
) -> Result<(), Error> {
    let scope = with_org(store, org, |state, db| {
        let record = seen(db, org, revision)?;
        follow_links(state, db, org, &record)?;
        Ok(scope(org, &record))
    })?;
    let mut failed = 0;
    let mut stopped = None;
    loop {
        let mut due = with_org(store, org, |_, db| {
            let time = now();
            storage::claim(db, &scope, time, time + AGAIN, CHUNK)
        })?;
        if due.is_empty() {
            break;
        }
        let result = read(session, store, revision, &scope, &mut due, &mut failed).await;
        if let Err(error) = result {
            // The rest is still due.
            with_org(store, org, |_, db| {
                for (vendor, _) in &due {
                    storage::read_at(db, &scope, vendor, 0)?;
                }
                Ok(())
            })?;
            if !concerns_one(&error) {
                return Err(error);
            }
            stopped = Some(error);
            break;
        }
    }
    // Vendors that the ERP cannot read do not hold up the others.
    take(store, org, revision)?;
    send(session, store, revision, &scope).await?;
    stopped.map_or(Ok(()), Err)
}

/// The mappings of vendors that exist, by vendor.
pub(super) fn links(
    state: &State,
    db: &Connection,
    org: &str,
    record: &Record,
) -> Result<HashMap<String, Target>, Error> {
    let mut links = connections::mappings(db, record, Subject::Vendor)?;
    links.retain(|id, _| vendor_of(state, org, id).is_some());
    Ok(links)
}

pub(super) fn vendor_of<'a>(state: &'a State, org: &str, id: &str) -> Option<&'a Vendor> {
    let mut vendors = state.vendors.iter();
    vendors.find(|vendor| vendor.org_id == org && vendor.id == id)
}

/// Adds new links and forgets those that a person removed or changed.
pub(super) fn follow_links(
    state: &State,
    db: &Connection,
    org: &str,
    record: &Record,
) -> Result<(), Error> {
    let scope = scope(org, record);
    let mut links = links(state, db, org, record)?;
    for saved in storage::all(db, &scope)? {
        match links.remove(&saved.vendor) {
            Some(target) if target.id == saved.record => {}
            Some(target) => storage::add(db, &scope, &saved.vendor, &target.id)?,
            None => storage::remove(db, &scope, &saved.vendor)?,
        }
    }
    for (vendor, target) in links {
        storage::add(db, &scope, &vendor, &target.id)?;
    }
    Ok(())
}

/// Records that several vendors are linked to. Their vendors would overwrite each other's details.
pub(super) fn shared<'a>(records: impl Iterator<Item = &'a String>) -> Vec<String> {
    let mut counts = BTreeMap::<&String, usize>::new();
    for record in records {
        *counts.entry(record).or_default() += 1;
    }
    let several = counts.into_iter().filter(|(_, count)| *count > 1);
    several.map(|(record, _)| record.clone()).collect()
}

/// Whether one vendor can be the reason for an error.
const fn concerns_one(error: &Error) -> bool {
    matches!(
        error,
        Error::Erp(
            Outcome::UnexpectedResponse | Outcome::AdapterError | Outcome::TimedOut,
            _
        ) | Error::Erp(_, Some(400 | 409 | 417 | 422 | 500))
    )
}

async fn ask(
    session: &Session<'_>,
    scope: &Scope,
    due: &[(String, String)],
) -> Result<HashMap<String, Option<VendorSnapshot>>, Error> {
    // Two vendors can be linked to the same record.
    let mut vendors: Vec<_> = due.iter().map(|(_, record)| record).collect();
    vendors.sort_unstable();
    vendors.dedup();
    let vendors = vendors.into_iter();
    let vendors = vendors.map(|id| record_id(scope, RecordKind::Vendor, id));
    let request = Request::ReadVendors {
        vendors: vendors.collect(),
    };
    match session.ask(request, None).await? {
        Some((Data::ReadVendors(found), _)) => Ok(found
            .into_iter()
            .map(|lookup| (lookup.requested.id, lookup.vendor))
            .collect()),
        _ => Err(Error::Erp(Outcome::AdapterError, None)),
    }
}

/// Removes the vendors from `due` that are done, or have a later time for another attempt.
async fn read(
    session: &Session<'_>,
    store: &Arc<Store>,
    revision: &str,
    scope: &Scope,
    due: &mut Vec<(String, String)>,
    failed: &mut usize,
) -> Result<(), Error> {
    let error = match ask(session, scope, due).await {
        Ok(found) => {
            *failed = 0;
            absorb(store, revision, scope, due, found)?;
            due.clear();
            return Ok(());
        }
        Err(error) => error,
    };
    if !concerns_one(&error) {
        return Err(error);
    }
    // One vendor must not hold up the others.
    while let Some(one) = due.first().cloned() {
        let one = std::slice::from_ref(&one);
        match ask(session, scope, one).await {
            Ok(found) => {
                *failed = 0;
                absorb(store, revision, scope, one, found)?;
            }
            Err(error) if concerns_one(&error) && *failed + 1 < FAILURES => {
                *failed += 1;
                let (vendor, record) = &one[0];
                with_org(store, &scope.organization, |_, db| {
                    trouble(db, scope, vendor, record, Problem::Failed, RETRY)
                })?;
            }
            Err(error) => return Err(error),
        }
        due.remove(0);
    }
    Ok(())
}

fn trouble(
    db: &Connection,
    scope: &Scope,
    vendor: &str,
    record: &str,
    problem: Problem,
    wait: i64,
) -> Result<(), Error> {
    if let Some(mut row) = storage::get(db, scope, vendor, record)? {
        // A failure says nothing about whether the vendor is back.
        if row.problem != Some(Problem::Missing) {
            row.problem = Some(problem);
        }
        row.retry_at = now() + wait;
        storage::save(db, scope, vendor, record, &row)?;
        storage::read_at(db, scope, vendor, row.retry_at)?;
    }
    Ok(())
}

/// Saves what the ERP has now. Nothing else changes yet.
fn absorb(
    store: &Store,
    revision: &str,
    scope: &Scope,
    due: &[(String, String)],
    found: HashMap<String, Option<VendorSnapshot>>,
) -> Result<(), Error> {
    let org = &scope.organization;
    with_org(store, org, |_, db| {
        let tx = db.transaction()?;
        let connection = seen(&tx, org, revision)?;
        for (vendor, record) in due {
            let Some(answer) = found.get(record) else {
                continue;
            };
            // A person can have changed the link meanwhile.
            let Some(mut row) = storage::get(&tx, scope, vendor, record)? else {
                continue;
            };
            match answer {
                None => {
                    row.problem = Some(Problem::Missing);
                    storage::save(&tx, scope, vendor, record, &row)?;
                }
                Some(snapshot) => {
                    if !row.still_refused(&Remote::of(snapshot, now()), now()) {
                        row.problem = None;
                    }
                    keep(
                        &tx,
                        scope,
                        &connection,
                        (vendor, record),
                        &mut row,
                        snapshot,
                    )?;
                }
            }
        }
        Ok(tx.commit()?)
    })
}

/// Saves the vendor from the ERP. If the ERP gave its record another ID, the link follows.
pub(super) fn keep(
    db: &Connection,
    scope: &Scope,
    connection: &Record,
    (vendor, record): (&str, &str),
    row: &mut Row,
    snapshot: &VendorSnapshot,
) -> Result<(), Error> {
    row.remote = Some(Remote::of(snapshot, now()));
    let id = &snapshot.version.record.id;
    if id != record {
        let mappings = connections::mappings(db, connection, Subject::Vendor)?;
        if mappings.get(vendor).map(|target| &*target.id) != Some(record) {
            return Ok(());
        }
        let name = Field::Name.in_erp(&snapshot.values);
        let target = Target {
            id: id.clone(),
            label: name.unwrap_or_else(|| id.clone()),
            detail: None,
            group: None,
        };
        // First, because another link would start the sync again.
        storage::save(db, scope, vendor, id, row)?;
        connections::save_mapping(db, connection, Subject::Vendor, vendor, Some(&target))?;
        return Ok(());
    }
    storage::save(db, scope, vendor, id, row)
}

/// Whether another vendor has this name. New invoices would then find neither of the two.
pub(super) fn name_taken(state: &State, org: &str, vendor: &str, name: &str) -> bool {
    let name = name.to_lowercase();
    let mut vendors = state.vendors.iter();
    vendors
        .any(|other| other.org_id == org && other.id != vendor && other.name.to_lowercase() == name)
}

/// The followed vendors whose changes may be exchanged.
fn ready(state: &State, db: &Connection, org: &str, record: &Record) -> Result<Vec<Saved>, Error> {
    let mut rows = storage::all(db, &scope(org, record))?;
    // A person can have changed a link since the last look.
    let links = links(state, db, org, record)?;
    let shared = shared(links.values().map(|target| &target.id));
    rows.retain(|saved| {
        links
            .get(&saved.vendor)
            .is_some_and(|target| target.id == saved.record)
            && saved.row.started
            && saved.row.problem != Some(Problem::Missing)
            && saved
                .row
                .remote
                .as_ref()
                .is_some_and(|remote| remote.active)
            && !shared.contains(&saved.record)
    });
    Ok(rows)
}

/// A change that is saved together with the vendors.
struct Taken {
    vendor: String,
    field: Field,
    before: String,
    after: String,
}

/// Takes over what changed in the ERP, except for bank details, and remembers what is the same now.
fn take(store: &Store, org: &str, revision: &str) -> Result<(), Error> {
    let wanted = with_org(store, org, |state, db| {
        let connection = seen(db, org, revision)?;
        let scope = scope(org, &connection);
        let mut wanted = false;
        for mut saved in ready(state, db, org, &connection)? {
            let Some(vendor) = vendor_of(state, org, &saved.vendor) else {
                continue;
            };
            let steps: Vec<_> = saved.row.steps(vendor).map(owned).collect();
            let before = saved.row.clone();
            for (field, step, own, erp) in steps {
                wanted |= step == Step::FromErp
                    && field != Field::Bank
                    && !(field == Field::Name && name_taken(state, org, &saved.vendor, &erp));
                if step == Step::Same {
                    // The answer to this change got lost.
                    if let Some(sent) = saved.row.sent.get(&field).filter(|sent| **sent == own) {
                        let old = saved.row.base.get(&field).and_then(|base| base.erp.clone());
                        let entry = Entry {
                            vendor: &saved.vendor,
                            field,
                            source: Side::Billcraft,
                            before: &old.unwrap_or_default(),
                            after: sent,
                            at: now(),
                            person: None,
                        };
                        storage::log(db, &scope, &entry)?;
                    }
                    saved.row.agree(field, own, erp);
                }
            }
            if saved.row != before {
                storage::save(db, &scope, &saved.vendor, &saved.record, &saved.row)?;
            }
        }
        Ok(wanted)
    })?;
    if !wanted {
        return Ok(());
    }
    let change = |state: &mut State, db: &Connection| -> Result<_, Error> {
        let connection = seen(db, org, revision)?;
        let scope = scope(org, &connection);
        let (mut rows, mut taken) = (Vec::new(), Vec::new());
        for mut saved in ready(state, db, org, &connection)? {
            let Some(vendor) = vendor_of(state, org, &saved.vendor) else {
                continue;
            };
            let steps: Vec<_> = saved.row.steps(vendor).map(owned).collect();
            let other = steps.iter().any(|(field, step, _, name)| {
                (*field, *step) == (Field::Name, Step::FromErp)
                    && name_taken(state, org, &saved.vendor, name)
            });
            let mut found = state.vendors.iter_mut();
            let Some(vendor) =
                found.find(|vendor| vendor.org_id == org && vendor.id == saved.vendor)
            else {
                continue;
            };
            let mut names = false;
            for (field, step, before, after) in steps {
                if step != Step::FromErp
                    || field == Field::Bank
                    || field == Field::Name && other
                    || !field.take(&after, vendor)
                {
                    continue;
                }
                names |= field == Field::Name;
                saved.row.agree(field, field.of(vendor), after.clone());
                taken.push(Taken {
                    vendor: saved.vendor.clone(),
                    field,
                    before,
                    after,
                });
            }
            if names {
                let name = vendor.name.clone();
                rename_documents(state, org, &saved.vendor, &name);
            }
            rows.push(saved);
        }
        Ok((scope, rows, taken))
    };
    let saving = store.update_documents_with(change, |db, (scope, rows, taken)| {
        let save = || -> Result<(), Error> {
            for saved in rows {
                storage::save(db, scope, &saved.vendor, &saved.record, &saved.row)?;
            }
            for change in taken {
                let row = rows.iter().find(|saved| saved.vendor == change.vendor);
                let remote = row.and_then(|saved| saved.row.remote.as_ref());
                let entry = Entry {
                    vendor: &change.vendor,
                    field: change.field,
                    source: Side::Erp,
                    before: &change.before,
                    after: &change.after,
                    at: remote
                        .and_then(|remote| remote.changed_at)
                        .unwrap_or_else(now),
                    person: remote.and_then(|remote| remote.changed_by.as_deref()),
                };
                storage::log(db, scope, &entry)?;
            }
            Ok(())
        };
        save().map_err(storage_error)
    });
    saving.map_err(Error::Storage)?.map(|_| ())
}

pub(super) fn owned(
    (field, step, own, erp): (Field, Step, String, &String),
) -> (Field, Step, String, String) {
    (field, step, own, erp.clone())
}

pub(super) fn storage_error(error: Error) -> anyhow::Error {
    match error {
        Error::Storage(error) => error,
        _ => anyhow::anyhow!("The ERP connection changed"),
    }
}

/// Invoices show the name of their vendor.
pub(super) fn rename_documents(state: &mut State, org: &str, vendor: &str, name: &str) {
    for doc in &mut state.documents {
        if doc.org_id == org && doc.vendor_id.as_deref() == Some(vendor) {
            name.clone_into(&mut doc.vendor);
        }
    }
}

/// Values for the ERP by their detail.
type Outgoing = BTreeMap<Field, String>;

/// Sends what changed in BillCraft. The ERP refuses it if the vendor changed there since the last read.
async fn send(
    session: &Session<'_>,
    store: &Arc<Store>,
    revision: &str,
    scope: &Scope,
) -> Result<(), Error> {
    let org = &scope.organization;
    let outgoing = |state: &State, saved: &Saved| -> Outgoing {
        let vendor = vendor_of(state, org, &saved.vendor);
        let steps = vendor
            .into_iter()
            .flat_map(|vendor| saved.row.steps(vendor));
        let steps =
            steps.filter(|(field, step, own, _)| *step == Step::ToErp && field.can_send(own));
        steps.map(|(field, _, own, _)| (field, own)).collect()
    };
    let waiting = with_org(store, org, |state, db| {
        let mut rows = ready(state, db, org, &seen(db, org, revision)?)?;
        rows.retain(|saved| {
            let values = outgoing(state, saved);
            // The same values would fail again. The next read clears the problem.
            !values.is_empty() && (saved.row.problem.is_none() || saved.row.sent != values)
        });
        Ok(rows)
    })?;
    let mut failed = 0;
    for Saved { vendor, record, .. } in waiting {
        // Other vendors took their time, so look again.
        let prepared = with_org(store, org, |state, db| {
            let mut rows = ready(state, db, org, &seen(db, org, revision)?)?;
            rows.retain(|saved| saved.vendor == vendor && saved.record == record);
            let Some(mut saved) = rows.pop() else {
                return Ok(None);
            };
            let values = outgoing(state, &saved);
            let Some(remote) = saved.row.remote.as_ref().filter(|_| !values.is_empty()) else {
                return Ok(None);
            };
            let expected = RecordVersion {
                record: record_id(scope, RecordKind::Vendor, &record),
                revision: remote.revision.clone(),
            };
            saved.row.sent.clone_from(&values);
            storage::save(db, scope, &vendor, &record, &saved.row)?;
            Ok(Some((expected, values)))
        })?;
        let Some((expected, values)) = prepared else {
            continue;
        };
        let sent_to = expected.revision.clone();
        let mut update = VendorValues::default();
        for (field, value) in &values {
            field.send(value, &mut update);
        }
        let request = Request::UpdateVendor {
            expected,
            values: Box::new(update),
        };
        let (problem, wait) = match session.ask(request, None).await {
            Ok(Some((Data::UpdateVendor(snapshot), _))) => {
                failed = 0;
                arrived(
                    store,
                    revision,
                    scope,
                    (&vendor, &record),
                    &values,
                    &snapshot,
                )?;
                continue;
            }
            // Somebody changed it in the ERP, so the next read decides. If that finds the same
            // revision, the ERP has another reason, such as a name that must be unique.
            Err(Error::Erp(_, Some(409))) => {
                let again = with_org(store, org, |_, db| {
                    let Some(mut row) = storage::get(db, scope, &vendor, &record)? else {
                        return Ok(false);
                    };
                    let before = row.outdated.replace(sent_to.clone());
                    storage::save(db, scope, &vendor, &record, &row)?;
                    Ok(before.as_ref() == Some(&sent_to))
                })?;
                if again {
                    (Problem::Refused, AGAIN)
                } else {
                    (Problem::Failed, 0)
                }
            }
            Err(Error::Erp(_, Some(403))) => (Problem::NotAllowed, AGAIN),
            Ok(_) | Err(Error::Erp(_, Some(400 | 404 | 405 | 417 | 422))) => {
                (Problem::Refused, AGAIN)
            }
            Err(error) if concerns_one(&error) && failed + 1 < FAILURES => {
                failed += 1;
                (Problem::Failed, RETRY)
            }
            Err(error) => {
                // The ERP may have it, so read it before anything else.
                with_org(store, org, |_, db| storage::read_at(db, scope, &vendor, 0))?;
                return Err(error);
            }
        };
        with_org(store, org, |_, db| {
            trouble(db, scope, &vendor, &record, problem, wait)
        })?;
    }
    Ok(())
}

fn arrived(
    store: &Store,
    revision: &str,
    scope: &Scope,
    link: (&str, &str),
    values: &Outgoing,
    snapshot: &VendorSnapshot,
) -> Result<(), Error> {
    let org = &scope.organization;
    with_org(store, org, |_, db| {
        let tx = db.transaction()?;
        let connection = seen(&tx, org, revision)?;
        let Some(mut row) = storage::get(&tx, scope, link.0, link.1)? else {
            return Ok(());
        };
        let mut ignored = false;
        for (field, sent) in values {
            let before = row.remote.as_ref().and_then(|old| old.values.get(field));
            let saved = field.in_erp(&snapshot.values).unwrap_or_default();
            // The ERP answered as if it had saved it.
            if before == Some(&saved) {
                ignored = true;
                continue;
            }
            let entry = Entry {
                vendor: link.0,
                field: *field,
                source: Side::Billcraft,
                before: before.map_or("", |value| value),
                after: sent,
                at: now(),
                person: None,
            };
            storage::log(&tx, scope, &entry)?;
            row.agree(*field, sent.clone(), saved);
        }
        row.problem = ignored.then_some(Problem::Refused);
        row.retry_at = now() + AGAIN;
        keep(&tx, scope, &connection, link, &mut row, snapshot)?;
        if ignored {
            storage::read_at(&tx, scope, link.0, row.retry_at)?;
        }
        Ok(tx.commit()?)
    })
}
