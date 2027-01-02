//! What BillCraft knows about the ERP record of an invoice. BillCraft owns the reviewed values and
//! the ERP owns its record, so an edit in the ERP stops updates until a person decides.
pub(crate) mod storage;

use super::bank::amount::Exact;
use super::contract::{
    Assignment, Data, InvoiceContent, InvoiceDraft, InvoiceKind, InvoiceSnapshot, InvoiceState,
    Money, RecordId, RecordKind, RecordVersion, Request, Scope, Settlement, ShareContent,
};
use super::mapping::Choices;
use super::preview::{Finding, Local, Locals, Status as Eligibility};
use super::service::{self, scope, with_org, Error, Session};
use super::storage::Record;
use super::transfer::{self, now, Candidate, Job, Origin};
use crate::model::DocStatus;
use crate::store::Store;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

const HOUR: i64 = 3600;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum State {
    Draft,
    Posted,
    Cancelled,
    Deleted,
}

impl From<InvoiceState> for State {
    fn from(state: InvoiceState) -> Self {
        match state {
            InvoiceState::Draft => Self::Draft,
            InvoiceState::Posted => Self::Posted,
            InvoiceState::Cancelled => Self::Cancelled,
        }
    }
}

/// An ERP version that BillCraft neither wrote nor was told to accept.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Edit {
    pub revision: String,
    pub content: InvoiceContent,
}

/// Why an update stopped. It counts until the invoice or its mappings change.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Hold {
    pub stamp: String,
    pub message: String,
}

/// The amounts of a posted ERP invoice, for its payment state.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Settled {
    #[serde(default, skip_serializing_if = "InvoiceKind::is_invoice")]
    pub kind: InvoiceKind,
    pub total: Money,
    /// Missing if the ERP cannot explain everything that reduced the open amount.
    pub settlement: Option<Settlement>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Link {
    pub document: String,
    pub record: String,
    /// The supplier's invoice number, so the record can be named after its invoice is gone.
    pub number: String,
    pub url: Option<String>,
    pub state: State,
    /// The draft version that BillCraft wrote, or that a person accepted.
    pub revision: String,
    /// The ERP's own values at `revision`. Missing until they are read back.
    pub baseline: Option<InvoiceContent>,
    /// The BillCraft values that the ERP received, or that a person compared with the ERP's.
    pub basis: Option<InvoiceDraft>,
    pub edit: Option<Edit>,
    /// A person chose the ERP's version, so only a person may overwrite it.
    pub kept: bool,
    pub hold: Option<Hold>,
    pub checked_at: Option<i64>,
    /// The total of the posted invoice, and its open amount if the ERP reports it.
    #[serde(default)]
    pub settled: Option<Settled>,
    /// The invoices that the posted credit note is assigned to, or the other way round. Missing if
    /// the adapter does not report them.
    #[serde(default)]
    pub assignments: Option<Vec<Assignment>>,
    /// Why the last check gave no answer.
    pub problem: Option<String>,
    /// The situation that a person has dismissed.
    pub dismissed: Option<String>,
    /// Who made the link in the ERP. Missing if BillCraft or a person in BillCraft made it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked: Option<Linked>,
}

/// A link that was made in the ERP. The connection is the one that the link belongs to.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Linked {
    pub at: i64,
    /// The name as the ERP reports it.
    pub person: Option<String>,
}

impl Link {
    /// The link after BillCraft wrote a draft.
    pub fn sent(job: &Job) -> Option<Self> {
        let version = job.version.as_ref()?;
        let mut basis = job.candidate.draft.clone();
        basis.idempotency_key.clear();
        basis.expected = None;
        Some(Self {
            document: basis.document.clone(),
            record: version.record.id.clone(),
            number: basis.invoice_number.clone(),
            url: job.url.clone(),
            state: State::Draft,
            revision: version.revision.clone(),
            baseline: None,
            basis: Some(basis),
            edit: None,
            kept: false,
            hold: None,
            checked_at: None,
            settled: None,
            problem: None,
            dismissed: None,
            assignments: None,
            linked: None,
        })
    }

    /// What the posted ERP record is.
    pub fn kind(&self) -> Option<InvoiceKind> {
        self.settled.as_ref().map(|settled| settled.kind)
    }

    pub fn record_id(&self, scope: &Scope) -> RecordId {
        transfer::record_id(scope, RecordKind::Invoice, &self.record)
    }

    /// Records what the ERP holds now.
    pub fn observe(&mut self, invoice: Option<InvoiceSnapshot>, time: i64) {
        self.checked_at = Some(time);
        self.problem = None;
        self.settled = None;
        self.assignments = None;
        let Some(invoice) = invoice else {
            self.state = State::Deleted;
            return;
        };
        self.state = invoice.state.into();
        self.url = invoice.url;
        if self.state == State::Posted {
            self.assignments = invoice.assignments;
            let settlement = invoice.settlement;
            let kind = invoice.content.kind;
            self.settled = invoice.content.total.clone().map(|total| Settled {
                kind,
                total,
                settlement,
            });
        }
        // Keep the known draft version otherwise. If the ERP returns the invoice to a draft, it
        // counts as edited, because nobody knows what changed in between.
        if self.state != State::Draft {
            return;
        }
        let revision = invoice.version.revision;
        if self.kept || revision == self.revision {
            self.revision = revision;
            self.baseline = Some(invoice.content);
            self.edit = None;
        } else {
            self.edit = Some(Edit {
                revision,
                content: invoice.content,
            });
        }
    }

    /// Drafts can change at any time, and other states rarely do.
    pub fn next_check(&self, time: i64) -> i64 {
        time + match self.state {
            State::Draft => HOUR,
            State::Posted => 24 * HOUR,
            State::Cancelled | State::Deleted => 7 * 24 * HOUR,
        }
    }

    pub(super) fn forget_values(&mut self) {
        self.baseline = None;
        self.basis = None;
        self.edit = None;
        self.hold = None;
        self.settled = None;
        self.assignments = None;
        self.linked = None;
    }

    /// The ERP version that an overwrite replaces.
    fn latest(&self) -> &str {
        self.edit
            .as_ref()
            .map_or(&self.revision, |edit| &edit.revision)
    }

    fn latest_content(&self) -> Option<&InvoiceContent> {
        self.edit
            .as_ref()
            .map(|edit| &edit.content)
            .or(self.baseline.as_ref())
    }

    /// The type was changed after the transfer. No ERP can turn an invoice into a credit note.
    pub fn other_kind(&self, kind: InvoiceKind) -> bool {
        let known = self
            .latest_content()
            .map(|content| content.kind)
            .or(self.basis.as_ref().map(|basis| basis.kind));
        known.is_some_and(|known| known != kind)
    }

    /// Whether the ERP should receive other values than it got.
    pub fn outdated(&self, draft: &InvoiceDraft) -> bool {
        self.basis
            .as_ref()
            .is_none_or(|basis| values(&content(basis)) != values(&content(draft)))
    }

    pub fn held(&self, stamp: Option<&String>) -> Option<&Hold> {
        self.hold.as_ref().filter(|hold| Some(&hold.stamp) == stamp)
    }
}

/// Applies the result of a transfer step to the link and the queue, in the same transaction.
pub(super) fn after_step(
    db: &rusqlite::Connection,
    job: &mut Job,
    wrote: bool,
) -> rusqlite::Result<()> {
    let scope = job.scope().clone();
    let time = now();
    if wrote {
        if let Some(mut link) = Link::sent(job) {
            let previous = storage::get(db, &scope, job.document())?;
            if let Some(previous) = previous.filter(|found| found.record == link.record) {
                link.url = previous.url;
                link.linked = previous.linked;
            }
            storage::save(db, &scope, &link, Some(time))?;
        }
    }
    if let Some(invoice) = job.snapshot.take() {
        if let Some(mut link) = storage::get(db, &scope, job.document())? {
            link.observe(Some(invoice), time);
            storage::save(db, &scope, &link, Some(link.next_check(time)))?;
        }
    }
    if !job.stopped() {
        return Ok(());
    }
    if job.withdrawn {
        // The next scan sends the invoice or its update again once nothing is in the way.
        if !job.candidate.update {
            storage::requeue(db, &scope.connection, job.document())?;
        }
        return Ok(());
    }
    let message = job.error.clone().unwrap_or_default();
    let stamp = job.candidate.stamp.clone();
    if job.candidate.update {
        // The ERP may have refused the update because of an edit. The check finds out.
        if let Some(mut link) = storage::get(db, &scope, job.document())? {
            link.hold = Some(Hold { stamp, message });
            storage::save(db, &scope, &link, Some(0))?;
        }
    } else if job.origin == Origin::Unattended {
        let reason = serde_json::json!({"findings": [], "message": message});
        storage::hold(db, &scope.connection, job.document(), &stamp, &reason)?;
    }
    Ok(())
}

/// A draft in the form in which the ERP reports it.
fn content(draft: &InvoiceDraft) -> InvoiceContent {
    InvoiceContent {
        kind: draft.kind,
        credited_invoice: draft.credited_invoice.clone(),
        vendor: Some(draft.vendor.clone()),
        tags: draft
            .tags
            .iter()
            .chain(draft.shares.iter().map(|share| &share.tag))
            .map(|tag| tag.target.clone())
            .collect(),
        shares: draft
            .shares
            .iter()
            .map(|share| ShareContent {
                target: share.tag.target.clone(),
                total: share.total.clone(),
            })
            .collect(),
        invoice_number: Some(draft.invoice_number.clone()),
        invoice_date: Some(draft.invoice_date),
        posting_date: draft.posting_date,
        due_date: draft.due_date,
        service_period: draft.service_period,
        total: Some(draft.total.clone()),
        subtotal: draft.subtotal.clone(),
        taxes: draft.taxes.clone(),
        payment: draft.payment.clone(),
    }
}

const FIELDS: [&str; 18] = [
    "kind",
    "credited_invoice",
    "vendor",
    "tags",
    "shares",
    "invoice_number",
    "invoice_date",
    "posting_date",
    "due_date",
    "service_period",
    "total",
    "subtotal",
    "taxes",
    "payee",
    "iban",
    "bic",
    "reference",
    "remittance",
];

/// The amount on each record. Several tags can have the same one, and then nothing is divided if it
/// is the only one.
fn shares(shares: &[ShareContent]) -> Option<String> {
    let mut sums: BTreeMap<&str, (Exact, &Money)> = BTreeMap::new();
    for share in shares {
        let amount = Exact::of(&share.total)?;
        let entry = sums.entry(&share.target.id);
        match entry {
            Entry::Vacant(entry) => {
                entry.insert((amount, &share.total));
            }
            Entry::Occupied(mut entry) => entry.get_mut().0 = entry.get().0.plus(amount)?,
        }
    }
    if sums.len() < 2 {
        return None;
    }
    let parts = sums.into_iter().map(|(id, (sum, money))| {
        let sum = sum.money(&money.currency, money.scale)?;
        // The record comes last, because an ID can contain anything.
        Some(format!("{} {} = {id}", sum.amount, sum.currency))
    });
    Some(parts.collect::<Option<Vec<_>>>()?.join("; "))
}

/// Comparable text for each field with a value. `100` and `100.00` are the same amount.
fn values(content: &InvoiceContent) -> BTreeMap<&'static str, String> {
    let money = |money: &Money| {
        let amount = match money.amount.contains('.') {
            true => money.amount.trim_end_matches('0').trim_end_matches('.'),
            false => &money.amount,
        };
        format!("{amount} {}", money.currency)
    };
    let mut tags: Vec<_> = content.tags.iter().map(|tag| tag.id.as_str()).collect();
    tags.sort_unstable();
    tags.dedup();
    let list = |parts: Vec<String>| (!parts.is_empty()).then(|| parts.join("; "));
    let taxes = content.taxes.iter().map(|line| {
        let rate = line.rate.as_ref().map(|rate| format!("{rate} %"));
        let amounts = [&line.taxable, &line.amount].map(|part| part.as_ref().map(money));
        let parts = rate.into_iter().chain(amounts.into_iter().flatten());
        parts.collect::<Vec<_>>().join(" / ")
    });
    let payment = content.payment.clone().unwrap_or_default();
    let kind = match content.kind {
        InvoiceKind::Invoice => "invoice",
        InvoiceKind::CreditNote => "credit_note",
    };
    let entries = [
        Some(kind.to_owned()),
        content.credited_invoice.clone(),
        content.vendor.as_ref().map(|vendor| vendor.id.clone()),
        list(tags.into_iter().map(str::to_owned).collect()),
        shares(&content.shares),
        content.invoice_number.clone(),
        content.invoice_date.map(|date| date.to_string()),
        content.posting_date.map(|date| date.to_string()),
        content.due_date.map(|date| date.to_string()),
        content
            .service_period
            .map(|period| format!("{} – {}", period.from, period.through)),
        content.total.as_ref().map(money),
        content.subtotal.as_ref().map(money),
        list(taxes.collect()),
        payment.payee,
        payment.iban,
        payment.bic,
        payment.reference,
        payment.remittance,
    ];
    FIELDS
        .into_iter()
        .zip(entries)
        .filter_map(|(field, value)| Some((field, value?)))
        .collect()
}

#[derive(Debug, Serialize)]
struct Difference {
    field: &'static str,
    before: Option<String>,
    after: Option<String>,
}

/// Labels of mapped ERP records, which are only for display.
struct Names(HashMap<String, String>);

impl Names {
    fn of(choices: &Choices) -> Self {
        let targets = choices.vendors.values().chain(choices.tags.values());
        Self(
            targets
                .map(|target| (target.id.clone(), target.label.clone()))
                .collect(),
        )
    }

    fn show(&self, field: &str, value: &str) -> String {
        let name = |id: &str| match self.0.get(id) {
            Some(label) if label != id => format!("{label} ({id})"),
            _ => id.to_owned(),
        };
        match field {
            "vendor" => name(value),
            "tags" => value.split("; ").map(name).collect::<Vec<_>>().join(", "),
            "shares" => {
                let parts = value.split("; ").map(|part| match part.split_once(" = ") {
                    Some((amount, id)) => format!("{}: {amount}", name(id)),
                    None => part.to_owned(),
                });
                parts.collect::<Vec<_>>().join(", ")
            }
            _ => value.to_owned(),
        }
    }
}

/// `reported` limits the comparison to fields that the ERP reports, because it may not store all.
fn differences(
    before: &InvoiceContent,
    after: &InvoiceContent,
    names: &Names,
    reported: Option<&InvoiceContent>,
) -> Vec<Difference> {
    let (before, after) = (values(before), values(after));
    let reported = reported.map(values);
    FIELDS
        .into_iter()
        .filter(|field| before.get(field) != after.get(field))
        .filter(|field| {
            reported
                .as_ref()
                .is_none_or(|known| known.contains_key(field))
        })
        .map(|field| {
            let show = |value: Option<&String>| value.map(|value| names.show(field, value));
            Difference {
                field,
                before: show(before.get(field)),
                after: show(after.get(field)),
            }
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    InSync,
    Updating,
    /// A person keeps the ERP's version, and BillCraft has nothing new.
    Kept,
    ChangesNotSent,
    /// The draft is an invoice and the document a credit note, or the other way round.
    OtherKind,
    /// The invoice can no longer be sent, so its draft cannot be updated.
    Blocked,
    Edited,
    Posted,
    /// BillCraft has other values than the posted invoice.
    CorrectInErp,
    Cancelled,
    Deleted,
}

/// Why the ERP record no longer belongs to an accepted invoice.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Orphan {
    Gone,
    Deleted,
    Ignored,
    NotAccepted,
    Excluded,
}

fn orphan(local: Option<&Local<'_>>) -> Option<Orphan> {
    let Some(local) = local else {
        return Some(Orphan::Gone);
    };
    if local.doc.deleted_at.is_some() {
        return Some(Orphan::Deleted);
    }
    match local.doc.status {
        DocStatus::Ignored => Some(Orphan::Ignored),
        DocStatus::Pending => Some(Orphan::NotAccepted),
        DocStatus::Accepted if local.status == Eligibility::Excluded => Some(Orphan::Excluded),
        DocStatus::Accepted => None,
    }
}

#[derive(Serialize)]
pub struct View {
    document: String,
    /// Whether the invoice still exists in BillCraft.
    exists: bool,
    vendor: String,
    invoice_number: String,
    record: String,
    url: Option<String>,
    state: State,
    status: Status,
    orphan: Option<Orphan>,
    kept: bool,
    /// Changes in BillCraft that the ERP did not receive.
    changes: Vec<Difference>,
    /// Changes in the ERP since the last accepted version.
    edits: Vec<Difference>,
    /// The comparison uses the sent values, because the ERP's own were never read.
    edits_from_sent: bool,
    /// What an overwrite would change in the ERP.
    overwrite: Vec<Difference>,
    findings: Vec<Finding>,
    message: Option<String>,
    problem: Option<String>,
    checked_at: Option<i64>,
    linked: Option<Linked>,
    /// Names what the person sees, so an action never applies to anything newer.
    version: String,
    attention: bool,
    can_check: bool,
    can_send: bool,
    can_overwrite: bool,
    can_keep: bool,
}

/// What an organization's links are judged against.
pub(super) struct Desk<'a> {
    pub locals: Locals<'a>,
    names: Names,
    pub scope: Scope,
    context: Option<transfer::Context>,
}

impl<'a> Desk<'a> {
    pub fn open(
        state: &'a crate::model::State,
        db: &'a rusqlite::Connection,
        record: &Record,
        org: &str,
    ) -> Result<Self, Error> {
        let locals = Locals::load(state, db, record, org)?;
        Ok(Self {
            names: Names::of(&locals.choices),
            locals,
            scope: scope(org, record),
            context: transfer::context(state, db, org, &record.revision).ok(),
        })
    }

    pub fn can_update(&self) -> bool {
        self.context
            .as_ref()
            .is_some_and(|context| context.can_update)
    }

    fn view(&self, db: &rusqlite::Connection, link: &Link) -> Result<View, Error> {
        let local = self.locals.get(&link.document);
        let busy = transfer::storage::active(db, &self.scope, &link.document)?;
        let orphan = orphan(local.as_ref());
        let draft = local.as_ref().and_then(|local| local.draft.as_ref());
        let sent = draft.map(content);
        // A corrected type matters even if the document cannot be sent, for example without a vendor.
        let kind = local
            .as_ref()
            .filter(|_| orphan.is_none())
            .and_then(|local| InvoiceKind::of(&local.doc.doc_type));
        let other_kind = kind.is_some_and(|kind| link.other_kind(kind));
        let mut changes = match (&link.basis, &sent) {
            (Some(basis), Some(sent)) => differences(&content(basis), sent, &self.names, None),
            (None, Some(sent)) => {
                let empty = InvoiceContent::default();
                let before = link.latest_content().unwrap_or(&empty);
                differences(before, sent, &self.names, Some(before))
            }
            _ => Vec::new(),
        };
        let basis = link.basis.as_ref().map(content);
        if let (true, None, Some(kind)) = (other_kind, &sent, kind) {
            let before = link.latest_content().or(basis.as_ref());
            let before = before.cloned().unwrap_or_default();
            let after = InvoiceContent {
                kind,
                ..before.clone()
            };
            changes = differences(&before, &after, &self.names, None);
        }
        let edits = match (&link.edit, &link.baseline, &basis) {
            (Some(edit), Some(baseline), _) => {
                differences(baseline, &edit.content, &self.names, None)
            }
            (Some(edit), None, Some(basis)) => {
                differences(basis, &edit.content, &self.names, Some(&edit.content))
            }
            _ => Vec::new(),
        };
        let ours_to_change =
            link.state == State::Draft && !other_kind && (link.kept || link.edit.is_some());
        let overwrite = match (&sent, link.latest_content()) {
            (Some(sent), Some(latest)) if ours_to_change => {
                differences(latest, sent, &self.names, Some(latest))
            }
            _ => Vec::new(),
        };
        let status = match link.state {
            State::Deleted => Status::Deleted,
            State::Cancelled => Status::Cancelled,
            State::Posted if changes.is_empty() && !other_kind => Status::Posted,
            State::Posted => Status::CorrectInErp,
            State::Draft if busy => Status::Updating,
            State::Draft if other_kind => Status::OtherKind,
            State::Draft if link.edit.is_some() => Status::Edited,
            State::Draft if orphan.is_none() && draft.is_none() => Status::Blocked,
            State::Draft if !changes.is_empty() => Status::ChangesNotSent,
            State::Draft if link.kept => Status::Kept,
            State::Draft => Status::InSync,
        };
        let stamp = local.as_ref().and_then(|local| local.stamp.as_ref());
        let situation = serde_json::json!([
            link.record,
            link.latest(),
            link.state,
            status,
            orphan,
            stamp,
            link.problem,
            values(&sent.clone().unwrap_or_default()),
        ]);
        let version = crate::store::hex(&Sha256::digest(situation.to_string()));
        let writable = self.can_update()
            && link.state == State::Draft
            && draft.is_some()
            && !other_kind
            && orphan.is_none()
            && !busy;
        Ok(View {
            document: link.document.clone(),
            exists: local.is_some(),
            vendor: local
                .as_ref()
                .map(|local| local.doc.vendor.clone())
                .unwrap_or_default(),
            invoice_number: local
                .as_ref()
                .map_or(&link.number, |local| &local.doc.invoice_id)
                .clone(),
            record: link.record.clone(),
            url: link.url.clone(),
            state: link.state,
            status,
            orphan,
            kept: link.kept,
            can_check: self
                .context
                .as_ref()
                .is_some_and(|context| context.can_read),
            can_send: writable && !link.kept && link.edit.is_none() && !changes.is_empty(),
            can_overwrite: writable && ours_to_change,
            can_keep: link.state == State::Draft && link.edit.is_some() && !other_kind && !busy,
            changes,
            edits,
            edits_from_sent: link.edit.is_some() && link.baseline.is_none(),
            overwrite,
            findings: match (status, &local) {
                (Status::Blocked, Some(local)) => local
                    .findings
                    .iter()
                    .filter(|finding| finding.level >= Eligibility::Blocked)
                    .cloned()
                    .collect(),
                _ => Vec::new(),
            },
            message: link.held(stamp).map(|hold| hold.message.clone()),
            problem: link.problem.clone(),
            checked_at: link.checked_at,
            linked: link.linked.clone(),
            attention: link.dismissed.as_ref() != Some(&version)
                && (orphan.is_some()
                    || link.problem.is_some()
                    || !matches!(
                        status,
                        Status::InSync | Status::Updating | Status::Kept | Status::Posted
                    )),
            version,
        })
    }

    pub fn views(&self, db: &rusqlite::Connection) -> Result<Vec<View>, Error> {
        storage::all(db, &self.scope, false)?
            .iter()
            .map(|link| self.view(db, link))
            .collect()
    }

    /// Queues the current values as an update of this exact ERP version.
    pub fn update(
        &self,
        db: &rusqlite::Connection,
        link: &Link,
        origin: Origin,
    ) -> Result<(), Error> {
        let local = self.locals.get(&link.document);
        let (Some(context), Some(local)) = (&self.context, local) else {
            return Err(service::SETTINGS_CHANGED);
        };
        let (Some(mut draft), Some(stamp)) = (local.draft, local.stamp) else {
            return Err(Error::Changed("This invoice cannot be sent any more."));
        };
        if link.other_kind(draft.kind) {
            return Err(Error::Changed(
                "The ERP draft has another document type. Delete it in the ERP first.",
            ));
        }
        draft.expected = Some(RecordVersion {
            record: link.record_id(&self.scope),
            revision: link.latest().to_owned(),
        });
        let candidate = Candidate {
            draft,
            stamp,
            similar: Vec::new(),
            file: local.doc.pdf_file.clone(),
            release: context.release.clone(),
            revision: context.record.revision.clone(),
            replaces: None,
            update: true,
        };
        transfer::storage::insert(db, &Job::new(candidate, origin))?;
        Ok(())
    }
}

impl View {
    pub fn attention(&self) -> bool {
        self.attention
    }
}

pub(super) fn request_checks(db: &rusqlite::Connection, scope: &Scope) -> Result<(), Error> {
    Ok(storage::request_checks(db, scope, None)?)
}

pub fn status(
    store: &Store,
    org: &str,
    document: &str,
    connection: Option<&str>,
) -> Result<Option<View>, Error> {
    with_org(store, org, |state, db| {
        let Some(record) = super::storage::used_as(db, org, connection)? else {
            return Ok(None);
        };
        let Some(link) = storage::get(db, &scope(org, &record), document)? else {
            return Ok(None);
        };
        Desk::open(state, db, &record, org)?
            .view(db, &link)
            .map(Some)
    })
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Action {
    Check,
    /// Sends changes to a draft that nobody edited in the ERP.
    Send,
    Overwrite,
    Keep,
    Dismiss,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionInput {
    action: Action,
    version: String,
}

pub fn act(
    store: &Store,
    org: &str,
    document: &str,
    connection: Option<&str>,
    input: ActionInput,
) -> Result<View, Error> {
    const UNKNOWN: Error = Error::NotFound("This invoice has no ERP record");
    let view = with_org(store, org, |state, db| {
        let tx = db.transaction()?;
        let record = super::storage::used_as(&tx, org, connection)?.ok_or(UNKNOWN)?;
        let mut link = storage::get(&tx, &scope(org, &record), document)?.ok_or(UNKNOWN)?;
        let desk = Desk::open(state, &tx, &record, org)?;
        let view = desk.view(&tx, &link)?;
        if input.action != Action::Check && view.version != input.version {
            return Err(Error::Changed(
                "The invoice or its ERP record changed. Check the current differences first.",
            ));
        }
        match input.action {
            Action::Check if view.can_check => {
                storage::request_checks(&tx, &desk.scope, Some(document))?;
            }
            Action::Send if view.can_send => desk.update(&tx, &link, Origin::Manual)?,
            Action::Overwrite if view.can_overwrite => desk.update(&tx, &link, Origin::Manual)?,
            Action::Keep if view.can_keep => {
                if let Some(edit) = link.edit.take() {
                    link.revision = edit.revision;
                    link.baseline = Some(edit.content);
                }
                link.kept = true;
                link.hold = None;
                let local = desk.locals.get(document);
                if let Some(draft) = local.and_then(|local| local.draft) {
                    link.basis = Some(draft);
                }
                storage::save(&tx, &desk.scope, &link, None)?;
            }
            Action::Dismiss if view.attention => {
                link.dismissed = Some(view.version);
                storage::save(&tx, &desk.scope, &link, None)?;
            }
            _ => return Err(Error::Changed("This action is not available any more.")),
        }
        let view = desk.view(&tx, &link)?;
        drop(desk);
        tx.commit()?;
        Ok(view)
    })?;
    store.erp_wanted.notify_one();
    Ok(view)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttachInput {
    /// The connection revision that the person saw.
    pub revision: String,
    pub document: String,
    pub record: String,
}

/// Why an ERP record cannot be linked to an invoice.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Refusal {
    NotAccepted,
    InvoiceLinked,
    TransferOpen,
    RecordLinked,
    RecordGone,
    Cancelled,
    /// The kind of the invoice in BillCraft, which the ERP record does not have.
    OtherKind(InvoiceKind),
    /// The invoice or the record is no longer what the person saw.
    InvoiceChanged,
    RecordChanged,
    /// The permission was withdrawn while the ERP was asked.
    NotAllowed,
}

impl Refusal {
    /// For the ERP, which has its own texts.
    pub const fn code(self) -> &'static str {
        match self {
            Self::NotAccepted => "not_accepted",
            Self::InvoiceLinked => "invoice_linked",
            Self::TransferOpen => "transfer_open",
            Self::RecordLinked => "record_linked",
            Self::RecordGone => "record_gone",
            Self::Cancelled => "cancelled",
            Self::OtherKind(_) => "other_kind",
            Self::InvoiceChanged => "invoice_changed",
            Self::RecordChanged => "record_changed",
            Self::NotAllowed => "not_allowed",
        }
    }
}

impl From<Refusal> for Error {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::NotAccepted => Self::NotFound("Unknown invoice"),
            Refusal::InvoiceLinked => Self::Changed("This invoice already has an ERP record."),
            Refusal::TransferOpen => Self::Changed("Resolve the invoice's ERP transfer first."),
            Refusal::RecordLinked => {
                Self::Changed("Another invoice is already linked to this ERP record.")
            }
            Refusal::RecordGone => Self::Changed("The ERP does not have this invoice any more."),
            Refusal::Cancelled => Self::Invalid("The ERP invoice is cancelled."),
            Refusal::OtherKind(InvoiceKind::Invoice) => {
                Self::Invalid("The ERP record is a credit note, not an invoice.")
            }
            Refusal::OtherKind(InvoiceKind::CreditNote) => {
                Self::Invalid("The ERP record is an invoice, not a credit note.")
            }
            Refusal::InvoiceChanged | Refusal::RecordChanged => {
                Self::Changed("The invoice or its ERP record changed.")
            }
            Refusal::NotAllowed => Self::Changed("Links from the ERP are off."),
        }
    }
}

/// A link that somebody asked for in the ERP, instead of in BillCraft.
pub(super) struct Remote<'a> {
    /// What the person saw of the invoice and of the ERP record.
    pub version: &'a str,
    pub record_revision: &'a str,
    pub person: Option<String>,
    /// Whether an administrator still allows it.
    pub allowed: &'a (dyn Fn(&rusqlite::Connection) -> Result<bool, Error> + Sync),
}

/// Links an existing ERP invoice instead of creating a draft. It writes nothing to the ERP.
pub async fn attach(store: &Arc<Store>, org: &str, input: AttachInput) -> Result<View, Error> {
    Ok(attach_as(store, org, &input, None).await??)
}

pub(super) async fn attach_as(
    store: &Arc<Store>,
    org: &str,
    input: &AttachInput,
    remote: Option<Remote<'_>>,
) -> Result<Result<View, Refusal>, Error> {
    if !super::valid_id(&input.record) {
        return Err(Error::Invalid("Choose an ERP invoice"));
    }
    let ready = |state: &crate::model::State, db: &rusqlite::Connection| {
        let record = service::seen_used(db, org, &input.revision)?;
        let scope = scope(org, &record);
        let accepted = state.documents.iter().any(|doc| {
            doc.id == input.document
                && doc.org_id == org
                && doc.deleted_at.is_none()
                && doc.status == DocStatus::Accepted
        });
        let refusal = if !accepted {
            Some(Refusal::NotAccepted)
        } else if storage::get(db, &scope, &input.document)?
            .is_some_and(|link| link.state != State::Deleted)
        {
            Some(Refusal::InvoiceLinked)
        } else if transfer::storage::active(db, &scope, &input.document)? {
            Some(Refusal::TransferOpen)
        } else if storage::owner(db, &scope, &input.record, &input.document)? {
            Some(Refusal::RecordLinked)
        } else {
            None
        };
        Ok::<_, Error>(refusal.map_or(Ok((record, scope)), Err))
    };
    let scope = match with_org(store, org, |state, db| ready(state, db))? {
        Ok((_, scope)) => scope,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let session = Session::open(store, org, &input.revision).await?;
    let request = Request::ReadInvoice {
        invoice: transfer::record_id(&scope, RecordKind::Invoice, &input.record),
    };
    let invoice = match session.ask(request, None).await? {
        Some((Data::ReadInvoice(Some(invoice)), _)) => *invoice,
        Some((Data::ReadInvoice(None), _)) => return Ok(Err(Refusal::RecordGone)),
        _ => return Err(Error::Invalid("The ERP adapter cannot read invoices")),
    };
    if invoice
        .document
        .as_ref()
        .is_some_and(|document| *document != input.document)
    {
        return match remote {
            Some(_) => Ok(Err(Refusal::RecordLinked)),
            None => Err(Error::Invalid(
                "The ERP record belongs to a different BillCraft invoice.",
            )),
        };
    }
    if invoice.state == InvoiceState::Cancelled {
        return Ok(Err(Refusal::Cancelled));
    }
    with_org(store, org, |state, db| {
        let tx = db.transaction()?;
        let (record, scope) = match ready(state, &tx)? {
            Ok(found) => found,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let desk = Desk::open(state, &tx, &record, org)?;
        let local = desk
            .locals
            .get(&input.document)
            .ok_or(Error::NotFound("Unknown invoice"))?;
        if let Some(remote) = &remote {
            if !(remote.allowed)(&tx)? {
                return Ok(Err(Refusal::NotAllowed));
            }
            let current = super::unlinked::version(&local, &desk.locals.choices);
            if current.as_deref() != Some(remote.version) {
                return Ok(Err(Refusal::InvoiceChanged));
            }
            if invoice.version.revision != remote.record_revision {
                return Ok(Err(Refusal::RecordChanged));
            }
        }
        let kind = InvoiceKind::of(&local.doc.doc_type).unwrap_or_default();
        if kind != invoice.content.kind {
            return Ok(Err(Refusal::OtherKind(kind)));
        }
        let time = now();
        let mut link = Link {
            document: input.document.clone(),
            record: input.record.clone(),
            number: local.doc.invoice_id.clone(),
            url: None,
            state: State::Draft,
            revision: invoice.version.revision.clone(),
            baseline: Some(invoice.content.clone()),
            basis: local.draft,
            edit: None,
            // Nobody has compared the two yet, so nothing is overwritten without a person.
            kept: true,
            hold: None,
            checked_at: None,
            settled: None,
            problem: None,
            dismissed: None,
            assignments: None,
            linked: remote.map(|remote| Linked {
                at: time,
                person: remote.person,
            }),
        };
        link.observe(Some(invoice), time);
        storage::save(&tx, &scope, &link, Some(link.next_check(time)))?;
        storage::settle(&tx, &scope.connection, &input.document)?;
        let view = desk.view(&tx, &link)?;
        drop(desk);
        tx.commit()?;
        Ok(Ok(view))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(state: InvoiceState, revision: &str, total: &str) -> InvoiceSnapshot {
        let scope = Scope {
            organization: "org".into(),
            connection: "erp".into(),
            company: "company".into(),
        };
        InvoiceSnapshot {
            version: RecordVersion {
                record: transfer::record_id(&scope, RecordKind::Invoice, "1"),
                revision: revision.into(),
            },
            state,
            document: None,
            content: InvoiceContent {
                total: Some(Money {
                    amount: total.into(),
                    currency: "EUR".into(),
                    scale: 2,
                }),
                ..Default::default()
            },
            attachments: vec![],
            settlement: None,
            assignments: None,
            url: None,
        }
    }

    fn link() -> Link {
        Link {
            document: "doc".into(),
            record: "1".into(),
            number: "42".into(),
            url: None,
            state: State::Draft,
            revision: "a".into(),
            baseline: None,
            basis: None,
            edit: None,
            kept: false,
            hold: None,
            checked_at: None,
            settled: None,
            problem: None,
            dismissed: None,
            assignments: None,
            linked: None,
        }
    }

    #[test]
    fn a_draft_that_was_posted_in_between_counts_as_edited() {
        let mut link = link();
        link.observe(Some(snapshot(InvoiceState::Draft, "a", "10.00")), 1);
        assert!(link.edit.is_none() && link.baseline.is_some());
        link.observe(Some(snapshot(InvoiceState::Posted, "b", "12.00")), 2);
        assert_eq!((link.state, link.revision.as_str()), (State::Posted, "a"));
        link.observe(Some(snapshot(InvoiceState::Draft, "c", "12.00")), 3);
        assert_eq!(link.latest(), "c");
        assert!(link.edit.is_some());
        link.observe(None, 4);
        assert_eq!(link.state, State::Deleted);
    }

    #[test]
    fn equal_amounts_compare_equal_and_differences_use_labels() {
        let content = |total: &str| snapshot(InvoiceState::Draft, "a", total).content;
        assert_eq!(values(&content("100")), values(&content("100.00")));
        assert_eq!(values(&content("0"))["total"], "0 EUR");
        assert_eq!(values(&content("0.00"))["total"], "0 EUR");
        let names = Names(HashMap::from([("V1".into(), "Acme".into())]));
        assert_eq!(names.show("vendor", "V1"), "Acme (V1)");
        assert_eq!(names.show("tags", "V1; T2"), "Acme (V1), T2");
        let changed = differences(&content("1"), &content("2"), &names, None);
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].after.as_deref(), Some("2 EUR"));
    }
}
