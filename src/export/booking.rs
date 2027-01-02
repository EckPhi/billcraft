//! Monthly packages by confirmed bank booking date: a folder or a ZIP with the original PDFs, a
//! manifest and a report. The ERP proves each payment, and nothing falls back to the invoice date.
mod manifest;
mod report;
pub(crate) mod schedule;
pub(crate) mod storage;

use super::package::{self, Access};
use crate::classification::Classification;
use crate::financial::bank::{self, Booked, BookedInvoice, Gap, Standing};
use crate::financial::contract::{DateRange, InvoiceKind, Money};
use crate::model::*;
use crate::pdf_text::PdfText;
use crate::store::{hex, validate_pdf_name, Store};
use crate::tags::Catalog;
use anyhow::{ensure, Context};
use chrono::{DateTime, Months, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

/// Packages are built one after the other, so a repeated click cannot create two revisions.
static RUNNING: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct Payment {
    account: String,
    transaction: String,
    allocation: String,
    booking_date: NaiveDate,
    bank_amount: Money,
    /// In the currency of the invoice. Refunds are negative.
    paid: Money,
    /// What falls on each of the shares of the invoice, in their order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    parts: Vec<PaymentPart>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct PaymentPart {
    bank_amount: Money,
    paid: Money,
}

/// The part of a divided invoice that one tag gets.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct ItemShare {
    tag: TagRef,
    percent: String,
    total: Option<Money>,
    /// The sum of its parts of `payments`.
    paid: Money,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct TagRef {
    id: String,
    name: String,
}

/// An invoice in the package, as it was when the package was made.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct Item {
    #[serde(default, skip_serializing_if = "InvoiceKind::is_invoice")]
    kind: InvoiceKind,
    document: String,
    record: String,
    vendor: String,
    invoice_number: String,
    invoice_date: String,
    pdf_file: String,
    pdf_sha256: String,
    /// For a divided invoice, the name of the folder that it shares with the others.
    tag: TagRef,
    /// Empty unless the invoice is divided among tags of the group for folders and totals.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    shares: Vec<ItemShare>,
    /// Names of recommended groups without a tag.
    missing_groups: Vec<String>,
    /// Negative for a credit note, like its refunds.
    total: Option<Money>,
    /// The sum of `payments`.
    paid: Money,
    payments: Vec<Payment>,
    /// Payments that are left out because nothing confirms them.
    notes: Vec<String>,
    /// Other months with a confirmed payment of the invoice.
    other_months: Vec<String>,
    /// The path that the pattern gives, and the one that is used after a collision.
    wanted: String,
    path: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct Excluded {
    #[serde(default, skip_serializing_if = "InvoiceKind::is_invoice")]
    kind: InvoiceKind,
    document: String,
    vendor: String,
    invoice_number: String,
    invoice_date: String,
    code: String,
    reason: String,
    /// Tag groups that need a decision.
    #[serde(default)]
    groups: Vec<TagRef>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct Uncovered {
    id: String,
    /// The label of the account.
    account: String,
    gap: Gap,
}

impl Uncovered {
    fn text(&self) -> &'static str {
        match self.gap {
            Gap::NotImported => "The bookings of this month were not read.",
            Gap::Stale => "The bank data is not recent.",
            Gap::Incomplete => "The ERP does not confirm that all bookings are there.",
        }
    }
}

/// What a package contains. The report and the manifest are made from this alone.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct Content {
    month: String,
    /// The name of the tag group for folders and totals.
    group: String,
    items: Vec<Item>,
    /// Without invoices that the destination leaves out by tag, which it must not mention.
    excluded: Vec<Excluded>,
    gaps: Vec<Uncovered>,
    /// IDs of the bank accounts without a gap.
    covered: Vec<String>,
    /// Why the package may not have everything, besides the gaps. Nothing here identifies an
    /// invoice, because it can be one that the package must not mention. Missing in packages of
    /// earlier versions.
    #[serde(default)]
    open: Option<Vec<String>>,
    /// The register credits for supplier names, by document. They are no facts of the month, so
    /// they alone never lead to a correction. Missing in packages of earlier versions.
    #[serde(default)]
    sources: Option<BTreeMap<String, VendorSource>>,
    /// The manifest names the type of each document. Packages of earlier versions had only invoices.
    #[serde(default)]
    typed: bool,
}

#[derive(Serialize)]
struct Total {
    tag: String,
    currency: String,
    invoices: usize,
    amount: String,
}

impl Content {
    fn has(&self, document: &str) -> bool {
        self.items.iter().any(|item| item.document == document)
    }

    fn source(&self, document: &str) -> Option<&VendorSource> {
        self.sources.as_ref()?.get(document)
    }

    fn totals(&self) -> Vec<Total> {
        let mut groups: BTreeMap<_, Vec<&Money>> = BTreeMap::new();
        for item in &self.items {
            let whole = item.shares.is_empty().then_some((&item.tag, &item.paid));
            let shares = item.shares.iter().map(|share| (&share.tag, &share.paid));
            for (tag, paid) in whole.into_iter().chain(shares) {
                let key = (&tag.name, &tag.id, &paid.currency);
                groups.entry(key).or_default().push(paid);
            }
        }
        groups
            .into_iter()
            .map(|((tag, _, currency), amounts)| Total {
                tag: tag.clone(),
                currency: currency.clone(),
                invoices: amounts.len(),
                amount: bank::sum(amounts).map_or_else(|| "?".into(), |sum| sum.amount),
            })
            .collect()
    }

    /// Why the package is incomplete, if it is.
    fn reasons(&self) -> Vec<String> {
        let gaps = self.gaps.iter();
        gaps.map(|gap| format!("{}: {}", gap.account, gap.text()))
            .chain(self.open.iter().flatten().cloned())
            .collect()
    }

    /// Whether a new export would tell the recipient the same. Data of an account that was complete
    /// and only became old does not make a package wrong.
    fn same(&self, new: &Self) -> bool {
        let items = |content: &Self| -> Vec<Item> {
            let plain = |item: &Item| Item {
                path: String::new(),
                ..item.clone()
            };
            content.items.iter().map(plain).collect()
        };
        let only_old =
            |entry: &&Uncovered| entry.gap == Gap::Stale && self.covered.contains(&entry.id);
        self.group == new.group
            && self.excluded == new.excluded
            && (self.open.is_none() || self.open == new.open)
            && self
                .gaps
                .iter()
                .eq(new.gaps.iter().filter(|entry| !only_old(entry)))
            && items(self) == items(new)
    }
}

/// A file of an earlier revision that is still in the folder but no longer part of the package.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct Obsolete {
    document: String,
    vendor: String,
    invoice_number: String,
    path: String,
    /// The destination leaves the invoice out by now, so the package must not name it.
    withheld: bool,
    /// The register credit for `vendor`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<VendorSource>,
}

impl Obsolete {
    fn status(&self, content: &Content) -> &'static str {
        if content.items.iter().any(|i| i.document == self.document) {
            "replaced"
        } else {
            "withdrawn"
        }
    }
}

/// An export to a folder, finished or not. A ZIP does not change it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Attempt {
    root: String,
    /// The schedule started it, not a person.
    scheduled: bool,
}

/// One revision of a package.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Run {
    id: String,
    revision: u32,
    created_at: DateTime<Utc>,
    /// A recipient may have seen the manifest of this revision.
    published: bool,
    /// The latest export to a folder. Set before the first PDF is written, because a recipient may
    /// see that one.
    #[serde(default)]
    attempt: Option<Attempt>,
    complete: bool,
    /// When it was written to the folder. A ZIP does not count.
    #[serde(default)]
    folder: Option<DateTime<Utc>>,
    content: Content,
    obsolete: Vec<Obsolete>,
}

impl Run {
    /// A recipient may have seen some of it, so it is only finished or corrected, never replaced.
    fn visible(&self) -> bool {
        self.published || self.attempt.is_some()
    }

    /// An earlier version did not record whether it wrote a package to the folder.
    fn unknown_channel(&self) -> bool {
        self.published && self.folder.is_none() && self.content.open.is_none()
    }

    fn file(&self, stem: &str, extension: &str) -> String {
        let month = &self.content.month;
        match self.revision {
            1 => format!("{month}/{stem}.{extension}"),
            n => format!("{month}/{stem}_r{n}.{extension}"),
        }
    }

    fn has_safe_paths(&self) -> bool {
        month(&self.content.month).is_some()
            && self
                .content
                .items
                .iter()
                .all(|item| safe(&item.path) && validate_pdf_name(&item.pdf_file).is_ok())
    }
}

/// A relative path that stays inside its folder.
fn safe(path: &str) -> bool {
    !path.contains(['\\', ':', '\0'])
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

pub enum Failure {
    NotFound(&'static str),
    Invalid(String),
    /// The preview that a person confirmed is out of date. Contains the current one.
    Changed(Value),
    Storage(anyhow::Error),
}

impl From<anyhow::Error> for Failure {
    fn from(error: anyhow::Error) -> Self {
        Self::Storage(error)
    }
}

impl From<rusqlite::Error> for Failure {
    fn from(error: rusqlite::Error) -> Self {
        Self::Storage(error.into())
    }
}

fn invalid(text: impl ToString) -> Failure {
    Failure::Invalid(text.to_string())
}

fn month(text: &str) -> Option<DateRange> {
    let from = NaiveDate::parse_from_str(&format!("{text}-01"), "%Y-%m-%d").ok()?;
    // Also rejects forms such as "2026-1", which would name another folder.
    (from.format("%Y-%m").to_string() == text).then_some(())?;
    Some(DateRange {
        from,
        through: from.checked_add_months(Months::new(1))?.pred_opt()?,
    })
}

/// The pattern below the folder of the month.
pub fn pattern(dest: &Destination, booking: &BookingExport) -> ExportPattern {
    let custom = |key| super::f(dest, key);
    if custom("patternMode") == "custom" {
        ExportPattern {
            sub_path_pattern: custom("subPathPattern"),
            file_pattern: custom("filePattern"),
        }
    } else {
        ExportPattern {
            sub_path_pattern: format!("{{{{groups.{}}}}}", booking.group),
            file_pattern: "{{bookingDate}}_{{vendor}}_{{paidAmount}}".into(),
        }
    }
}

/// Applies the settings of a request. Without a choice, tags that stay out of the ERP are left out.
pub fn configure(
    state: &State,
    dest: &mut Destination,
    value: &Value,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    if value.is_null() {
        dest.booking = None;
        return Ok(());
    }
    let mut booking: BookingExport =
        serde_json::from_value(value.clone()).context("Choose a tag group for the folders")?;
    if value.get("excluded_tags").is_none() {
        booking.excluded_tags = state
            .tags
            .iter()
            .filter(|tag| tag.org_id == dest.org_id && tag.exclude_from_erp)
            .map(|tag| tag.id.clone())
            .collect();
    }
    let before = dest.booking.take().and_then(|old| old.schedule);
    if value.get("schedule").is_none() {
        booking.schedule = before;
    } else if let Some(schedule) = &mut booking.schedule {
        schedule.since = match before {
            Some(old) if !old.paused => old.since,
            _ => {
                let org = state.organizations.iter().find(|org| org.id == dest.org_id);
                let today = org.context("Unknown organization")?.date(now);
                today.format("%Y-%m").to_string()
            }
        };
        schedule.paused = false;
    }
    dest.booking = Some(booking);
    // An older BillCraft version ignores the setting, and must not fill the folder by itself.
    dest.manual_only = true;
    Ok(())
}

/// Checks the settings before they are saved.
pub fn validate(state: &State, dest: &Destination, access: &Access) -> anyhow::Result<()> {
    let Some(booking) = &dest.booking else {
        return Ok(());
    };
    let Access::Folder { directory } = access else {
        anyhow::bail!("Only a folder can receive an export by bank booking month");
    };
    check(Catalog::of(state), dest, booking)?;
    if let Some(schedule) = &booking.schedule {
        ensure!(
            (1..=28).contains(&schedule.day),
            "Choose an export day from 1 to 28"
        );
        ensure!(schedule.grace_days <= 60, "Wait at most 60 days");
    }
    let folder = |dest: &Destination| -> PathBuf {
        PathBuf::from(super::f(dest, directory))
            .components()
            .collect()
    };
    ensure!(
        !state.destinations.iter().any(|other| other.id != dest.id
            && other.booking.is_some()
            && folder(other) == folder(dest)),
        "Another export by bank booking month uses this folder. Choose a separate one, so that \
         their files and manifests are not mixed"
    );
    Ok(())
}

fn check(catalog: Catalog<'_>, dest: &Destination, booking: &BookingExport) -> anyhow::Result<()> {
    ensure!(
        catalog.group(&dest.org_id, &booking.group).is_some(),
        "The tag group for the folders does not exist. Choose one in the destination settings"
    );
    // Without this, the invoices of a deleted tag would suddenly be part of the package.
    ensure!(
        booking
            .excluded_tags
            .iter()
            .all(|id| catalog.tag(&dest.org_id, id).is_some()),
        "A tag that this destination leaves out does not exist any more. Review the destination \
         settings"
    );
    let groups: Vec<_> = catalog
        .groups
        .iter()
        .filter(|group| group.org_id == dest.org_id)
        .map(|group| group.id.as_str())
        .collect();
    crate::template::validate_group_ids(&pattern(dest, booking), &groups)
}

/// Nobody knows yet whether the destination leaves the invoice out.
const UNDECIDED: &str = "awaiting_text";

enum Choice {
    Take(Box<Item>),
    /// Something that a person can correct.
    Block(Excluded),
    Skip(Excluded),
    /// Left out by tag. Only the preview shows it.
    Hide(Excluded),
}

struct Plan {
    content: Content,
    blocked: usize,
    hidden: Vec<Excluded>,
    /// Paid ERP invoices and refunded credit notes that BillCraft does not have.
    unknown: usize,
    previous: Option<Run>,
    /// Exported invoices that the destination leaves out by now.
    withheld: HashSet<String>,
}

struct Selector<'a> {
    state: &'a State,
    store: &'a Store,
    dest: &'a Destination,
    booking: &'a BookingExport,
    pattern: ExportPattern,
    dates: DateRange,
    text: &'a dyn Fn(&Document) -> PdfText,
}

impl Selector<'_> {
    /// Why the package must not even mention the invoice.
    fn hidden(
        &self,
        doc: &Document,
        classification: &Classification,
    ) -> Option<(&'static str, String)> {
        let catalog = Catalog::of(self.state);
        let has = |id: &String| {
            let ambiguous = || {
                catalog.groups.iter().any(|group| {
                    catalog
                        .candidates(&doc.org_id, &doc.tags, &group.id)
                        .iter()
                        .any(|tag| tag.id == *id)
                })
            };
            classification.tags.iter().any(|tag| tag.id == *id) || ambiguous()
        };
        if let Some(tag) = self.booking.excluded_tags.iter().find(|id| has(id)) {
            let name = catalog.tag(&doc.org_id, tag).map_or("", |tag| &tag.name);
            return Some((
                "excluded_tag",
                format!("Left out because of the tag {name}"),
            ));
        }
        // Such a rule could still make the invoice private.
        if doc.tags.awaiting_text || self.outdated(doc) {
            let reason = "The tagging rules still wait for the text of the PDF";
            return Some((UNDECIDED, reason.into()));
        }
        let possible = crate::rules::possible_tags(self.state, doc, &|| (self.text)(doc));
        let private = |id: &&String| self.booking.excluded_tags.contains(id);
        possible.iter().find(private).map(|id| {
            let name = catalog.tag(&doc.org_id, id).map_or("", |tag| &tag.name);
            let reason = format!(
                "A part of the PDF could not be read, so a rule could still add the tag {name}. \
                 Add the tag or clear its group in the invoice"
            );
            (UNDECIDED, reason)
        })
    }

    /// The rules have not seen the current text of the PDF.
    fn outdated(&self, doc: &Document) -> bool {
        crate::rules::outdated(doc, &|| (self.text)(doc))
    }

    /// Whether a rule that waits for an unread page could change the folder or the totals.
    fn undecided(&self, doc: &Document) -> bool {
        let catalog = Catalog::of(self.state);
        let mut needed = crate::template::pattern_group_ids(&self.pattern);
        needed.push(self.booking.group.clone());
        crate::rules::possible_tags(self.state, doc, &|| (self.text)(doc))
            .iter()
            .filter_map(|id| catalog.group_of(catalog.tag(&doc.org_id, id)?))
            .any(|group| needed.contains(&group.id))
    }

    /// Whether such a rule could replace every tag that leaves the invoice out.
    fn could_return(&self, doc: &Document) -> bool {
        if self.outdated(doc) {
            return true;
        }
        let catalog = Catalog::of(self.state);
        let possible = crate::rules::possible_tags(self.state, doc, &|| (self.text)(doc));
        let group = |id: &str| catalog.group_of(catalog.tag(&doc.org_id, id)?);
        let mut tags = Classification::of(catalog, doc).tags;
        tags.retain(|tag| self.booking.excluded_tags.contains(&tag.id));
        !tags.is_empty()
            && tags.iter().all(|tag| {
                group(&tag.id).is_some_and(|own| {
                    let other = |id: &&String| !self.booking.excluded_tags.contains(id);
                    let mut others = possible.iter().filter(other);
                    others.any(|id| group(id).is_some_and(|group| group.id == own.id))
                })
            })
    }

    /// The invoices of earlier files that a correction must not name. The tags of an invoice that
    /// no longer exists are unknown, so it counts as well.
    fn withheld(&self, run: &Run) -> HashSet<String> {
        let items = run.content.items.iter().map(|item| &item.document);
        items
            .chain(run.obsolete.iter().map(|file| &file.document))
            .filter(|id| {
                let mut docs = self.state.documents.iter();
                docs.find(|doc| doc.id == **id && doc.org_id == self.dest.org_id)
                    .is_none_or(|doc| {
                        let classification = Classification::of(Catalog::of(self.state), doc);
                        self.hidden(doc, &classification).is_some()
                    })
            })
            .cloned()
            .collect()
    }

    fn choose(&self, invoice: &BookedInvoice, doc: &Document) -> anyhow::Result<Choice> {
        let catalog = Catalog::of(self.state);
        let refused = |code: &str, reason: String| Excluded {
            kind: invoice.kind,
            document: doc.id.clone(),
            vendor: doc.vendor.clone(),
            invoice_number: doc.invoice_id.clone(),
            invoice_date: doc.date.clone(),
            code: code.into(),
            reason,
            groups: Vec::new(),
        };
        let classification = Classification::of(catalog, doc);
        // Before any other reason, because the others are part of the package.
        if let Some((code, reason)) = self.hidden(doc, &classification) {
            return Ok(Choice::Hide(refused(code, reason)));
        }
        let types = &self.dest.document_types;
        if !types.is_empty() && !types.contains(&doc.doc_type)
            || types.is_empty() && doc.doc_type == "other"
        {
            return Ok(Choice::Skip(refused(
                "document_type",
                "The destination does not take this document type".into(),
            )));
        }
        // The words for invoices stay, because a change would lead to corrections.
        let credit_note = invoice.kind == InvoiceKind::CreditNote;
        let word = |payment: &'static str, refund| if credit_note { refund } else { payment };
        let mut payments = Vec::new();
        let mut notes = Vec::new();
        let mut unpriced = false;
        for payment in &invoice.payments {
            if !self.dates.contains(payment.booking_date) {
                continue;
            }
            match payment.standing {
                Standing::Confirmed => match &payment.paid {
                    Some(paid) => payments.push(Payment {
                        account: payment.account.clone(),
                        transaction: payment.transaction.clone(),
                        allocation: payment.allocation.clone(),
                        booking_date: payment.booking_date,
                        bank_amount: payment.bank_amount.clone(),
                        paid: paid.clone(),
                        parts: Vec::new(),
                    }),
                    None => unpriced = true,
                },
                Standing::Reversed | Standing::Retracted => {}
                Standing::Missing | Standing::Unverified | Standing::Mismatched => {
                    notes.push(format!(
                        "The {} of {} {} on {} is not confirmed and was left out",
                        word("payment", "refund"),
                        payment.bank_amount.amount,
                        payment.bank_amount.currency,
                        payment.booking_date
                    ));
                }
            }
        }
        let block = |code: &str, reason: String| Ok(Choice::Block(refused(code, reason)));
        if unpriced {
            return block(
                "currency",
                word(
                    "A payment has no amount in the currency of the invoice",
                    "A refund has no amount in the currency of the credit note",
                )
                .into(),
            );
        }
        if payments.is_empty() {
            return if notes.is_empty() {
                Ok(Choice::Skip(refused(
                    "reversed",
                    word(
                        "The payment was reversed or withdrawn",
                        "The refund was reversed or withdrawn",
                    )
                    .into(),
                )))
            } else {
                block("unconfirmed", notes.join(". "))
            };
        }
        match super::hold(doc) {
            Some(super::Hold::Deleted) => {
                return block(
                    "deleted",
                    word(
                        "The invoice is in the trash",
                        "The credit note is in the trash",
                    )
                    .into(),
                )
            }
            Some(super::Hold::NotAccepted) => {
                return block(
                    "not_accepted",
                    word(
                        "The invoice is not accepted yet",
                        "The credit note is not accepted yet",
                    )
                    .into(),
                )
            }
            Some(super::Hold::Test) => {
                return Ok(Choice::Skip(refused(
                    "test_invoice",
                    crate::test_invoices::HELD.into(),
                )))
            }
            // The booking date replaces the invoice date here.
            Some(super::Hold::NoDate) | None => {}
        }
        if let Some(open) = crate::type_check::open(doc) {
            return block("document_type_open", open.reason().into());
        }
        if let Some(reason) = crate::same_invoice::hold(doc) {
            return block("same_invoice_open", reason.into());
        }
        if invoice.void {
            return block(
                "erp_record",
                word(
                    "The ERP invoice was cancelled or deleted",
                    "The ERP credit note was cancelled or deleted",
                )
                .into(),
            );
        }
        let mut needed = crate::template::pattern_group_ids(&self.pattern);
        needed.push(self.booking.group.clone());
        let shares = catalog.shares(&doc.org_id, &doc.tags);
        let count = |id: &str| match shares {
            // Its tags are no open decision.
            Some(shares) if shares.group == id => 1,
            _ => catalog.candidates(&doc.org_id, &doc.tags, id).len(),
        };
        let of = |test: &dyn Fn(&str, Requirement) -> bool| -> Vec<TagRef> {
            classification
                .groups
                .iter()
                .filter(|group| test(&group.id, group.requirement))
                .map(|group| TagRef {
                    id: group.id.clone(),
                    name: group.name.clone(),
                })
                .collect()
        };
        let names = |groups: &[TagRef]| {
            let names: Vec<_> = groups.iter().map(|group| group.name.as_str()).collect();
            names.join(", ")
        };
        let needs = |id: &str| needed.iter().any(|known| known == id);
        let missing = of(&|id, requirement| {
            count(id) == 0 && (needs(id) || requirement == Requirement::Error)
        });
        if !missing.is_empty() {
            let mut entry = refused("missing_tag", format!("Missing tag: {}", names(&missing)));
            entry.groups = missing;
            return Ok(Choice::Block(entry));
        }
        let ambiguous = of(&|id, _| needs(id) && count(id) > 1);
        if !ambiguous.is_empty() {
            let mut entry = refused(
                "ambiguous_tag",
                format!("More than one tag: {}", names(&ambiguous)),
            );
            entry.groups = ambiguous;
            return Ok(Choice::Block(entry));
        }
        let readable = validate_pdf_name(&doc.pdf_file).is_ok()
            && std::fs::metadata(self.store.pdf_path(&doc.pdf_file))
                .is_ok_and(|file| file.is_file() && file.len() > 0);
        if !readable {
            return block("missing_pdf", "The PDF file is missing".into());
        }
        let shared = shares.filter(|shares| shares.group == self.booking.group);
        let tag = match shared {
            Some(shares) => TagRef {
                id: shares.group.clone(),
                name: crate::shares::FOLDER.into(),
            },
            None => {
                let mut groups = classification.groups.iter();
                let tag = groups
                    .find(|group| group.id == self.booking.group)
                    .and_then(|group| group.tag.as_ref())
                    .context("The tag group is missing")?;
                TagRef {
                    id: tag.id.clone(),
                    name: tag.name.clone(),
                }
            }
        };
        let shares = match shared {
            Some(shares) => {
                match divide(catalog, doc, shares, invoice, self.dates, &mut payments) {
                    Some(shares) => shares,
                    None => {
                        return block(
                            "shares",
                            "The shares do not add up to the total. Divide the invoice again"
                                .into(),
                        )
                    }
                }
            }
            None => Vec::new(),
        };
        let paid = bank::sum(payments.iter().map(|payment| &payment.paid))
            .context("The payments cannot be added up")?;
        // The payments are in the order of their booking dates.
        let first = payments[0].booking_date;
        let path = crate::template::booking_path(
            doc,
            first,
            &paid.amount,
            &self.pattern,
            &classification,
        )?;
        let mut other_months: Vec<_> = invoice
            .payments
            .iter()
            .filter(|payment| {
                payment.standing == Standing::Confirmed
                    && !self.dates.contains(payment.booking_date)
            })
            .map(|payment| payment.booking_date.format("%Y-%m").to_string())
            .collect();
        other_months.sort_unstable();
        other_months.dedup();
        let wanted = format!("{}/{path}", self.dates.from.format("%Y-%m"));
        let total = match (invoice.kind, &invoice.total) {
            (InvoiceKind::CreditNote, Some(total)) => bank::negated(total),
            (_, total) => total.clone(),
        };
        Ok(Choice::Take(Box::new(Item {
            kind: invoice.kind,
            document: doc.id.clone(),
            record: invoice.record.clone(),
            vendor: doc.vendor.clone(),
            invoice_number: doc.invoice_id.clone(),
            invoice_date: doc.date.clone(),
            pdf_file: doc.pdf_file.clone(),
            pdf_sha256: doc.pdf_sha256.clone(),
            tag,
            shares,
            missing_groups: classification
                .warnings()
                .into_iter()
                .map(|group| group.name)
                .collect(),
            total,
            paid,
            payments,
            notes,
            other_months,
            path: wanted.clone(),
            wanted,
        })))
    }
}

/// Gives each of the payments its parts, and returns what each tag has. The payments of all months
/// count, so that the parts of several payments never differ from those of the invoice.
fn divide(
    catalog: Catalog<'_>,
    doc: &Document,
    shares: &Shares,
    invoice: &BookedInvoice,
    dates: DateRange,
    payments: &mut [Payment],
) -> Option<Vec<ItemShare>> {
    let (parts, problem) = crate::shares::parts_of(doc, shares);
    if problem.is_some() {
        return None;
    }
    let confirmed = invoice
        .payments
        .iter()
        .filter(|payment| payment.standing == Standing::Confirmed && payment.paid.is_some());
    let confirmed: Vec<_> = confirmed.collect();
    let all = shares.portions(confirmed.iter().filter_map(|payment| payment.paid.as_ref()))?;
    let portions = confirmed.iter().zip(all);
    let mut portions = portions.filter(|(payment, _)| dates.contains(payment.booking_date));
    for payment in payments.iter_mut() {
        let (_, paid) = portions.next()?;
        let same = payment.bank_amount == payment.paid;
        let bank = match bank::negated(&payment.paid) {
            _ if same => paid.clone(),
            Some(negated) if negated == payment.bank_amount => {
                paid.iter().map(bank::negated).collect::<Option<_>>()?
            }
            _ => shares.divide(&payment.bank_amount)?,
        };
        let parts = paid.into_iter().zip(bank);
        payment.parts = parts
            .map(|(paid, bank_amount)| PaymentPart { bank_amount, paid })
            .collect();
    }
    let sign = |money: &Money| match invoice.kind {
        InvoiceKind::CreditNote => bank::negated(money),
        InvoiceKind::Invoice => Some(money.clone()),
    };
    let percentages = shares.percentages()?;
    let shown = shares.parts.iter().zip(percentages).enumerate();
    shown
        .map(|(index, (share, percent))| {
            let tag = catalog.tag(&doc.org_id, &share.tag)?;
            Some(ItemShare {
                tag: TagRef {
                    id: tag.id.clone(),
                    name: tag.name.clone(),
                },
                percent,
                total: parts.as_ref().and_then(|parts| sign(&parts[index].total)),
                paid: bank::sum(payments.iter().map(|payment| &payment.parts[index].paid))?,
            })
        })
        .collect()
}

/// Whether a lowercase path is that of the report in some revision.
fn is_report(path: &str) -> bool {
    let name = path.split_once('/').map_or(path, |(_, name)| name);
    name.strip_prefix("reconciliation_report")
        .and_then(|rest| rest.strip_suffix(".pdf"))
        .is_some_and(|rest| {
            rest.is_empty()
                || rest
                    .strip_prefix("_r")
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|digit| digit.is_ascii_digit()))
        })
}

/// Gives each invoice its own path. Paths of an earlier revision stay with their invoice.
fn assign_paths(items: &mut [Item], previous: Option<&Run>) {
    // Folders on macOS and Windows ignore the case of a name.
    let key = |path: &str| path.to_lowercase();
    let mut owners: HashMap<String, String> = HashMap::new();
    if let Some(run) = previous {
        for file in &run.obsolete {
            owners.insert(key(&file.path), file.document.clone());
        }
        for item in &run.content.items {
            owners.insert(key(&item.path), item.document.clone());
        }
    }
    let mut used = HashSet::new();
    let mut open = Vec::new();
    for item in items.iter_mut() {
        let kept = previous.and_then(|run| {
            let known = &run.content.items;
            known
                .iter()
                .find(|old| old.document == item.document && old.wanted == item.wanted)
        });
        match kept {
            Some(old) => {
                item.path = old.path.clone();
                used.insert(key(&item.path));
            }
            None => open.push(item),
        }
    }
    for item in open {
        let base = item.wanted.trim_end_matches(".pdf").to_owned();
        let id = crate::template::safe_name(&item.document);
        let mut count = 0;
        loop {
            let candidate = key(&item.path);
            let foreign = owners
                .get(&candidate)
                .is_some_and(|owner| *owner != item.document);
            let reserved = is_report(&candidate);
            if !foreign && !reserved && used.insert(candidate) {
                break;
            }
            count += 1;
            item.path = match count {
                1 => format!("{base}-{id}.pdf"),
                n => format!("{base}-{id}-{n}.pdf"),
            };
        }
    }
}

/// The destination of a request, if it can receive a package.
fn destination<'a>(
    state: &'a State,
    org: &str,
    id: &str,
) -> Result<(&'a Destination, &'a BookingExport, String), Failure> {
    let dest = state
        .destinations
        .iter()
        .find(|dest| dest.id == id && dest.org_id == org)
        .ok_or(Failure::NotFound("Unknown destination"))?;
    let booking = dest
        .booking
        .as_ref()
        .ok_or_else(|| invalid("This destination is not organized by bank booking month"))?;
    if !dest.enabled {
        return Err(invalid("Turn on the destination first"));
    }
    let (_, manifest) = package::resolve(state, dest).map_err(invalid)?;
    package::approved(&manifest, dest).map_err(invalid)?;
    let Access::Folder { directory } = manifest.host_capability else {
        return Err(invalid("Only a folder can receive a package"));
    };
    Ok((dest, booking, directory))
}

fn plan(
    state: &State,
    db: &rusqlite::Connection,
    store: &Store,
    org: &str,
    input: &Input,
) -> Result<Plan, Failure> {
    plan_from(state, db, store, org, input, bank::books(db, org)?.as_ref())
}

fn plan_from(
    state: &State,
    db: &rusqlite::Connection,
    store: &Store,
    org: &str,
    input: &Input,
    books: Option<&bank::Books>,
) -> Result<Plan, Failure> {
    let dates = month(&input.month).ok_or_else(|| invalid("Choose a month"))?;
    if dates.from > chrono::Local::now().date_naive() {
        return Err(invalid("Choose a month that has started"));
    }
    let (dest, booking, _) = destination(state, org, &input.destination_id)?;
    let catalog = Catalog::of(state);
    check(catalog, dest, booking).map_err(invalid)?;
    let books = books.ok_or_else(|| {
        invalid("Connect an ERP and select its bank accounts under Settings → ERP Bank Data first")
    })?;
    let Booked { accounts, invoices } = bank::booked(state, db, org, books, dates)?;
    let (mut gaps, mut covered) = (Vec::new(), Vec::new());
    for (id, account, gap) in accounts {
        match gap {
            Some(gap) => gaps.push(Uncovered { id, account, gap }),
            None => covered.push(id),
        }
    }
    let selector = Selector {
        state,
        store,
        dest,
        booking,
        pattern: pattern(dest, booking),
        dates,
        text: &|doc| {
            crate::database::pdf_text(db, &doc.org_id, &doc.pdf_sha256).unwrap_or_else(|error| {
                eprintln!("Could not read PDF text for a monthly export: {error:#}");
                PdfText::Pending
            })
        },
    };
    let mut items = Vec::new();
    let (mut blocked, mut skipped, mut hidden) = (Vec::new(), Vec::new(), Vec::new());
    let (mut unknown, mut foreign, mut foreign_credits, mut unconfirmed) = (0, 0, 0, 0);
    let mut undecided = false;
    for invoice in &invoices {
        let doc = invoice
            .document
            .as_ref()
            .and_then(|id| state.documents.iter().find(|doc| doc.id == *id));
        let Some(doc) = doc else {
            let paid = |payment: &bank::BookedPayment| {
                payment.standing == Standing::Confirmed && dates.contains(payment.booking_date)
            };
            let paid = usize::from(invoice.payments.iter().any(paid));
            unknown += paid;
            // A person deleted the others for good, so they are not missing.
            let missing = paid * usize::from(!invoice.deleted);
            match invoice.kind {
                InvoiceKind::Invoice => foreign += missing,
                InvoiceKind::CreditNote => foreign_credits += missing,
            }
            let open = |payment: &&bank::BookedPayment| {
                !matches!(
                    payment.standing,
                    Standing::Confirmed | Standing::Reversed | Standing::Retracted
                ) && dates.contains(payment.booking_date)
            };
            if !invoice.deleted {
                unconfirmed += invoice.payments.iter().filter(open).count();
            }
            continue;
        };
        match selector.choose(invoice, doc)? {
            Choice::Take(item) => {
                undecided |= selector.undecided(doc);
                items.push(*item);
            }
            Choice::Block(entry) => blocked.push(entry),
            Choice::Skip(entry) => skipped.push(entry),
            Choice::Hide(entry) => {
                undecided |= selector.could_return(doc);
                hidden.push(entry);
            }
        }
    }
    items.sort_by(|a, b| {
        let key = |item: &Item| (item.payments[0].booking_date, item.document.clone());
        key(a).cmp(&key(b))
    });
    let previous = storage::revisions(db, org, &dest.id, &input.month)?.pop();
    let withheld = previous
        .as_ref()
        .map(|run| selector.withheld(run))
        .unwrap_or_default();
    assign_paths(&mut items, previous.as_ref());
    let count = blocked.len();
    let open = open_reasons(
        count,
        unconfirmed + items.iter().map(|item| item.notes.len()).sum::<usize>(),
        foreign,
        foreign_credits,
        undecided || hidden.iter().any(|entry| entry.code == UNDECIDED),
    );
    blocked.extend(skipped);
    // Without the invoices in `hidden`.
    let named: HashSet<_> = items
        .iter()
        .map(|item| &item.document)
        .chain(blocked.iter().map(|entry| &entry.document))
        .collect();
    let sources = state
        .documents
        .iter()
        .filter(|doc| named.contains(&doc.id))
        .filter_map(|doc| Some((doc.id.clone(), VendorSource::of(state, doc)?)))
        .collect();
    Ok(Plan {
        content: Content {
            month: input.month.clone(),
            group: catalog
                .group(org, &booking.group)
                .map(|group| group.name.clone())
                .unwrap_or_default(),
            items,
            excluded: blocked,
            gaps,
            covered,
            open: Some(open),
            sources: Some(sources),
            typed: true,
        },
        blocked: count,
        hidden,
        unknown,
        previous,
        withheld,
    })
}

/// What keeps a month from being complete, besides gaps in the bank data.
fn open_reasons(
    blocked: usize,
    unconfirmed: usize,
    unknown: usize,
    unknown_credits: usize,
    undecided: bool,
) -> Vec<String> {
    let count = |n: usize, one: &str, many: &str| match n {
        0 => None,
        1 => Some(format!("1 {one}")),
        n => Some(format!("{n} {many}")),
    };
    [
        count(blocked, "invoice is blocked", "invoices are blocked"),
        count(
            unconfirmed,
            "payment is not confirmed",
            "payments are not confirmed",
        ),
        count(
            unknown,
            "paid invoice of the ERP is not in BillCraft",
            "paid invoices of the ERP are not in BillCraft",
        ),
        count(
            unknown_credits,
            "refunded credit note of the ERP is not in BillCraft",
            "refunded credit notes of the ERP are not in BillCraft",
        ),
        undecided.then(|| "BillCraft has not finished checking every invoice".into()),
    ]
    .into_iter()
    .flatten()
    .collect()
}

impl Plan {
    fn unchanged(&self) -> bool {
        self.previous
            .as_ref()
            .is_some_and(|run| run.content.same(&self.content) && run.obsolete == self.obsolete())
    }

    /// Files of the previous revision that the new one does not have.
    fn obsolete(&self) -> Vec<Obsolete> {
        let Some(run) = &self.previous else {
            return Vec::new();
        };
        let items = run.content.items.iter().map(|item| Obsolete {
            document: item.document.clone(),
            vendor: item.vendor.clone(),
            invoice_number: item.invoice_number.clone(),
            path: item.path.clone(),
            withheld: false,
            source: run.content.source(&item.document).cloned(),
        });
        let current: HashSet<_> = self.content.items.iter().map(|item| &item.path).collect();
        let mut seen = HashSet::new();
        run.obsolete
            .iter()
            .cloned()
            .chain(items)
            .filter(|file| !current.contains(&file.path) && seen.insert(file.path.clone()))
            .map(|file| Obsolete {
                withheld: self.withheld.contains(&file.document),
                ..file
            })
            .collect()
    }

    fn report(&self, dest: &Destination) -> Value {
        let content = &self.content;
        let (blocked, skipped) = content.excluded.split_at(self.blocked);
        let unchanged = self.unchanged();
        let change = match &self.previous {
            None => "new",
            Some(run) if unchanged && run.complete => "none",
            Some(_) if unchanged => "unfinished",
            Some(_) => "correction",
        };
        let known = |item: &Item| {
            let old = self.previous.as_ref()?.content.items.iter();
            old.into_iter().find(|old| old.document == item.document)
        };
        let items: Vec<_> = content
            .items
            .iter()
            .map(|item| {
                let state = match known(item) {
                    _ if self.previous.is_none() => "new",
                    None => "added",
                    Some(old) => {
                        if old == item {
                            "same"
                        } else {
                            "changed"
                        }
                    }
                };
                let mut row = json!(item);
                row["change"] = json!(state);
                row
            })
            .collect();
        let mut report = json!({
            "month": content.month, "destination_id": dest.id, "group": content.group,
            "items": items, "blocked": blocked, "skipped": skipped, "left_out": self.hidden,
            "gaps": content.gaps.iter().map(|gap| json!({"account": gap.account, "gap": gap.gap, "text": gap.text()})).collect::<Vec<_>>(),
            "totals": content.totals(), "unknown_invoices": self.unknown,
            "incomplete": content.reasons(), "change": change, "obsolete": if unchanged { Vec::new() } else { self.obsolete() },
            "previous": self.previous.as_ref().map(summary),
            // A correction can also withdraw everything.
            "exportable": !content.items.is_empty() || self.previous.is_some(),
        });
        // Acknowledges exactly this report. It is no authorization.
        let seen = json!({"report": report, "destination": dest});
        report["validation_token"] = json!(hex(&Sha256::digest(seen.to_string().as_bytes())));
        report
    }
}

fn summary(run: &Run) -> Value {
    json!({"id": run.id, "revision": run.revision, "created_at": run.created_at,
        "complete": run.complete, "invoices": run.content.items.len(),
        "incomplete": run.content.reasons(), "folder": run.folder,
        "unknown_channel": run.unknown_channel()})
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub destination_id: String,
    /// `YYYY-MM`.
    pub month: String,
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Output {
    Folder,
    Zip,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportInput {
    pub destination_id: String,
    pub month: String,
    pub output: Output,
    /// The token of the preview that the person saw.
    #[serde(default)]
    pub confirmation: String,
    /// The ID of a revision to deliver again as it was, even if something changed since.
    #[serde(default)]
    pub repeat: Option<String>,
}

pub struct Delivered {
    pub run: Value,
    pub zip: Option<Vec<u8>>,
}

fn with_db<T>(
    store: &Store,
    action: impl FnOnce(&State, &rusqlite::Connection) -> Result<T, Failure>,
) -> Result<T, Failure> {
    store.read(|state| {
        let db = store.db.lock().unwrap_or_else(|error| error.into_inner());
        action(state, &db)
    })
}

pub fn preview(store: &Store, org: &str, input: &Input) -> Result<Value, Failure> {
    with_db(store, |state, db| {
        let plan = plan(state, db, store, org, input)?;
        let (dest, ..) = destination(state, org, &input.destination_id)?;
        Ok(plan.report(dest))
    })
}

/// Builds the package and delivers all of it, or fails.
pub fn export(store: &Store, org: &str, input: ExportInput) -> Result<Delivered, Failure> {
    let _running = RUNNING.lock().unwrap_or_else(|error| error.into_inner());
    let query = Input {
        destination_id: input.destination_id,
        month: input.month,
    };
    let delivery = with_db(store, |state, db| {
        let (dest, ..) = destination(state, org, &query.destination_id)?;
        let revisions = storage::revisions(db, org, &dest.id, &query.month)?;
        if let Some(id) = &input.repeat {
            let run = revisions
                .into_iter()
                .find(|run| run.id == *id)
                .ok_or(Failure::NotFound("This revision does not exist any more"))?;
            return Delivery::of(state, db, org, dest, run, false);
        }
        let plan = plan(state, db, store, org, &query)?;
        let report = plan.report(dest);
        if report["validation_token"] != input.confirmation {
            return Err(Failure::Changed(report));
        }
        if report["exportable"] != true {
            return Err(invalid("No invoice can be exported for this month"));
        }
        let new = !plan.unchanged();
        let run = if new {
            plan.next(org, &dest.id)
        } else {
            plan.previous.expect("unchanged since a revision")
        };
        Delivery::of(state, db, org, dest, run, new)
    })?;
    let (run, zip) = delivery.write(store, org, input.output, false)?;
    Ok(Delivered {
        run: summary(&run),
        zip,
    })
}

/// A revision on its way to the folder or into a ZIP. The caller holds `RUNNING`.
struct Delivery {
    run: Run,
    dest: Destination,
    directory: String,
    /// The name of the organization.
    name: String,
    /// The revision is not stored yet.
    new: bool,
    /// Paths of published revisions.
    fixed: HashSet<String>,
}

impl Delivery {
    fn of(
        state: &State,
        db: &rusqlite::Connection,
        org: &str,
        dest: &Destination,
        run: Run,
        new: bool,
    ) -> Result<Self, Failure> {
        let (_, _, directory) = destination(state, org, &dest.id)?;
        let name = state.organizations.iter().find(|entry| entry.id == org);
        let revisions = storage::revisions(db, org, &dest.id, &run.content.month)?;
        let published = revisions.iter().filter(|run| run.published);
        Ok(Self {
            fixed: published
                .flat_map(|run| run.content.items.iter().map(|item| item.path.clone()))
                .collect(),
            name: name.map(|org| org.name.clone()).unwrap_or_default(),
            dest: dest.clone(),
            directory,
            run,
            new,
        })
    }

    fn write(
        self,
        store: &Store,
        org: &str,
        output: Output,
        scheduled: bool,
    ) -> Result<(Run, Option<Vec<u8>>), Failure> {
        let Self {
            mut run,
            dest,
            directory,
            name,
            new,
            fixed,
        } = self;
        // Nothing is written if one of the files is damaged.
        let pdfs = Pdfs { store };
        for item in &run.content.items {
            pdfs.read(item)?;
        }
        let save = |run: &Run| {
            let db = store.db.lock().unwrap_or_else(|error| error.into_inner());
            storage::save(&db, org, &dest.id, run)
        };
        let zip = match output {
            Output::Zip => {
                let bytes = zip(&run, &name, &pdfs)?;
                (run.published, run.complete) = (true, true);
                save(&run)?;
                Some(bytes)
            }
            Output::Folder => {
                // After a crash, this record leads back to the same revision.
                if new {
                    save(&run)?;
                }
                let root = super::folder_root(&store.dir, &dest, &directory);
                let attempt = Attempt {
                    root: root.to_string_lossy().into_owned(),
                    scheduled,
                };
                folder(&mut run, attempt, &name, &pdfs, &fixed, &save)?;
                None
            }
        };
        Ok((run, zip))
    }
}

impl Plan {
    /// The next revision. One of which nothing was written is replaced.
    fn next(self, org: &str, destination: &str) -> Run {
        let obsolete = self.obsolete();
        let revision = self
            .previous
            .as_ref()
            .map_or(1, |run| run.revision + u32::from(run.visible()));
        let basis = json!([
            org,
            destination,
            revision,
            self.previous.as_ref().map(|run| &run.id),
            self.content
        ]);
        let digest = hex(&Sha256::digest(basis.to_string().as_bytes()));
        Run {
            id: digest[..16].to_owned(),
            revision,
            created_at: Utc::now(),
            published: false,
            attempt: None,
            complete: false,
            folder: None,
            content: self.content,
            obsolete,
        }
    }
}

struct Pdfs<'a> {
    store: &'a Store,
}

impl Pdfs<'_> {
    fn read(&self, item: &Item) -> Result<Vec<u8>, Failure> {
        let named = |problem: &str| {
            invalid(format!(
                "Nothing was exported: {problem} ({} {})",
                item.vendor, item.invoice_number
            ))
        };
        validate_pdf_name(&item.pdf_file).map_err(|_| named("a PDF file is missing"))?;
        let pdf = std::fs::read(self.store.pdf_path(&item.pdf_file))
            .map_err(|_| named("a PDF file is missing"))?;
        if !item.pdf_sha256.is_empty() && hex(&Sha256::digest(&pdf)) != item.pdf_sha256 {
            return Err(named("a PDF file is damaged"));
        }
        Ok(pdf)
    }
}

fn zip(run: &Run, org: &str, pdfs: &Pdfs<'_>) -> Result<Vec<u8>, Failure> {
    let mut buffer = std::io::Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(&mut buffer);
    let options = zip::write::SimpleFileOptions::default();
    let mut add = |path: &str, bytes: &[u8]| -> anyhow::Result<()> {
        zip.start_file(path, options)?;
        zip.write_all(bytes)?;
        Ok(())
    };
    for item in &run.content.items {
        add(&item.path, &pdfs.read(item)?)?;
    }
    let report = report::render(run, org)?;
    add(&run.file("reconciliation_report", "pdf"), &report)?;
    add(&run.file("export_manifest", "csv"), &manifest::render(run))?;
    zip.finish().map_err(anyhow::Error::from)?;
    Ok(buffer.into_inner())
}

/// Writes the manifest last, so a folder with one has all its files. A path in `fixed` is part of a
/// published revision, so its file cannot get another name.
fn folder(
    run: &mut Run,
    attempt: Attempt,
    org: &str,
    pdfs: &Pdfs<'_>,
    fixed: &HashSet<String>,
    save: &dyn Fn(&Run) -> rusqlite::Result<()>,
) -> Result<(), Failure> {
    let root = std::path::PathBuf::from(&attempt.root);
    let full = |path: &str| {
        path.split('/')
            .fold(root.clone(), |full, part| full.join(part))
    };
    let taken = |path: &str| {
        invalid(format!(
            "A different file has the name {path}, which an earlier export already uses. Move that \
             file away, or download the ZIP"
        ))
    };
    for item in &run.content.items {
        let file = full(&item.path);
        if fixed.contains(&item.path)
            && file.symlink_metadata().is_ok()
            && !super::same_pdf(&file, &pdfs.read(item)?)
        {
            return Err(taken(&item.path));
        }
    }
    let write = |path: &str, id: &str, bytes: &[u8]| -> Result<String, Failure> {
        let written = super::write_folder_file(&full(path), id, bytes)
            .map_err(|error| invalid(format!("The folder could not be written: {error:#}")))?;
        // Another file can have the name already. The manifest must name the real one.
        let name = written.file_name().unwrap_or_default().to_string_lossy();
        Ok(match path.rsplit_once('/') {
            Some((parent, _)) => format!("{parent}/{name}"),
            None => name.into_owned(),
        })
    };
    // The record comes before the first file. Without it, a failure between two files could leave one
    // that no manifest ever names.
    let before = run.attempt.replace(attempt);
    let new = before != run.attempt;
    if new {
        save(run)?;
    }
    for index in 0..run.content.items.len() {
        let item = &run.content.items[index];
        let path = match pdfs
            .read(item)
            .and_then(|pdf| write(&item.path, &item.document, &pdf))
        {
            Ok(path) => path,
            Err(failure) => {
                // Nothing was written, for example because the drive is missing.
                if new && index == 0 {
                    run.attempt = before;
                    save(run)?;
                }
                return Err(failure);
            }
        };
        if path != item.path {
            if fixed.contains(&item.path) {
                return Err(taken(&item.path));
            }
            run.content.items[index].path = path;
            save(run)?;
        }
    }
    if !run.published {
        run.published = true;
        save(run)?;
    }
    let report = report::render(run, org)?;
    write(&run.file("reconciliation_report", "pdf"), &run.id, &report)?;
    write(
        &run.file("export_manifest", "csv"),
        &run.id,
        &manifest::render(run),
    )?;
    if !run.complete || run.folder.is_none() {
        run.complete = true;
        run.folder = Some(Utc::now());
        save(run)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(document: &str, wanted: &str) -> Item {
        let money = json!({"amount": "10.00", "currency": "EUR", "scale": 2});
        serde_json::from_value(json!({
            "document": document, "record": "R", "vendor": "Łódź GmbH", "invoice_number": "1",
            "invoice_date": "2026-11-20", "pdf_file": "a.pdf", "pdf_sha256": "",
            "tag": {"id": "t", "name": "House"}, "missing_groups": [], "total": money, "paid": money,
            "payments": [{"account": "Giro", "transaction": "T", "allocation": "A",
                "booking_date": "2026-12-03", "bank_amount": money, "paid": money}],
            "notes": [], "other_months": [], "wanted": wanted, "path": wanted,
        }))
        .unwrap()
    }

    fn source(text: &str) -> VendorSource {
        VendorSource {
            source: text.into(),
            jurisdiction: "AT".into(),
            namespace: "firmenbuch".into(),
            id: "123a".into(),
            retrieved_at: DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
            name_changed: true,
        }
    }

    fn run(items: Vec<Item>) -> Run {
        Run {
            id: "0123456789abcdef".into(),
            revision: 1,
            created_at: DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
            published: true,
            attempt: None,
            complete: true,
            folder: None,
            content: Content {
                month: "2026-12".into(),
                group: "Cost center".into(),
                items,
                excluded: vec![],
                gaps: vec![],
                covered: vec!["giro".into()],
                open: Some(vec![]),
                sources: Some(BTreeMap::new()),
                typed: true,
            },
            obsolete: vec![],
        }
    }

    fn paths(items: &[Item]) -> Vec<&str> {
        items.iter().map(|item| item.path.as_str()).collect()
    }

    #[test]
    fn invoices_keep_their_paths_across_revisions() {
        let mut first = vec![item("b", "2026-12/H/x.pdf"), item("c", "2026-12/H/X.pdf")];
        assign_paths(&mut first, None);
        assert_eq!(paths(&first), ["2026-12/H/x.pdf", "2026-12/H/X-c.pdf"]);
        let previous = run(first);
        // A new invoice that sorts first does not take the name of an exported one.
        let mut second = vec![
            item("a", "2026-12/H/x.pdf"),
            item("b", "2026-12/H/x.pdf"),
            item("c", "2026-12/H/X.pdf"),
            item("d", "2026-12/reconciliation_report.pdf"),
        ];
        assign_paths(&mut second, Some(&previous));
        assert_eq!(
            paths(&second),
            [
                "2026-12/H/x-a.pdf",
                "2026-12/H/x.pdf",
                "2026-12/H/X-c.pdf",
                "2026-12/reconciliation_report-d.pdf"
            ]
        );
    }

    #[test]
    fn only_facts_of_the_month_need_a_correction() {
        let old = run(vec![item("a", "2026-12/H/x.pdf")]).content;
        let mut new = old.clone();
        let gap = |id: &str, gap| Uncovered {
            id: id.into(),
            account: "Giro".into(),
            gap,
        };
        // The account was complete and only became old.
        new.gaps = vec![gap("giro", Gap::Stale)];
        assert!(old.same(&new));
        new.gaps = vec![gap("giro", Gap::Incomplete)];
        assert!(!old.same(&new));
        // A new account with the same label was never complete, and the old one does not hide it.
        for other in [Gap::Stale, Gap::NotImported, Gap::Incomplete] {
            new.gaps = vec![gap("giro", Gap::Stale), gap("new", other)];
            assert!(!old.same(&new));
        }
        new.gaps.clear();
        // The manifest names the other months of an invoice.
        new.items[0].other_months.push("2027-01".into());
        assert!(!old.same(&new));
        new.items[0].other_months.clear();
        assert!(old.same(&new));
        new.open = Some(vec!["1 invoice is blocked".into()]);
        assert!(!old.same(&new));
        // A package of an earlier version did not say, which is no reason for a correction.
        let mut earlier = old.clone();
        earlier.open = None;
        assert!(earlier.same(&new));
        new.open = old.open.clone();
        new.items[0].tag.name = "Other".into();
        assert!(!old.same(&new));
    }

    #[test]
    fn a_package_of_an_earlier_version_is_repeated_as_it_was() {
        let mut run = run(vec![item("a", "a.pdf")]);
        let gap = Uncovered {
            id: "giro".into(),
            account: "Giro".into(),
            gap: Gap::Incomplete,
        };
        run.content.gaps.push(gap);
        let lines = |run: &Run| {
            let text = String::from_utf8(manifest::render(run)).unwrap();
            text.lines().map(str::to_owned).collect::<Vec<_>>()
        };
        let new = lines(&run);
        assert!(new[0].ends_with(",document_type"), "{new:?}");
        run.content.typed = false;
        let untyped = lines(&run);
        assert!(
            untyped[0].ends_with(",supplier_name_changed") && untyped.len() == 3,
            "{untyped:?}"
        );
        assert_eq!(format!("{},invoice", untyped[1]), new[1]);
        run.content.sources = None;
        let new = lines(&run);
        assert!(new[0].ends_with(",path,note") && new.len() == 3, "{new:?}");
        run.content.open = None;
        let old = lines(&run);
        assert!(old[0].ends_with(",path") && old.len() == 2, "{old:?}");
        assert_eq!(format!("{},", old[1]), new[1]);
    }

    #[test]
    fn a_register_credit_is_separate_and_no_reason_for_a_correction() {
        let mut run = run(vec![item("a", "a.pdf"), item("b", "b.pdf")]);
        let plain = run.clone();
        let sources = run.content.sources.as_mut().unwrap();
        sources.insert("a".into(), source("Data: Register, CC BY"));
        run.obsolete.push(Obsolete {
            document: "c".into(),
            vendor: "Old GmbH".into(),
            invoice_number: "3".into(),
            path: "c.pdf".into(),
            withheld: false,
            source: Some(VendorSource {
                name_changed: false,
                ..source("Other")
            }),
        });
        let text = String::from_utf8(manifest::render(&run)).unwrap();
        let ends = [
            ",supplier_source,supplier_source_reference,supplier_source_date,supplier_name_changed,document_type",
            ",\"Data: Register, CC BY\",firmenbuch 123a,2027-01-15,yes,invoice",
            ",,,,,invoice",
            ",Other,firmenbuch 123a,2027-01-15,no,",
        ];
        assert_eq!(text.lines().count(), ends.len());
        for (line, end) in text.lines().zip(ends) {
            assert!(line.ends_with(end), "{line}");
        }
        assert!(text.contains(",Łódź GmbH,1,"));
        assert_ne!(
            report::render(&run, "Org").unwrap(),
            report::render(&plain, "Org").unwrap()
        );
        assert!(plain.content.same(&run.content) && run.content.same(&plain.content));
        let mut earlier = plain.content.clone();
        earlier.sources = None;
        assert!(earlier.same(&run.content));
    }

    #[test]
    fn the_report_is_reproducible_and_spans_pages() {
        let items = (0..120).map(|n| item(&format!("d{n}"), &format!("2026-12/{n}.pdf")));
        let mut run = run(items.collect());
        run.content.items[0].vendor = "Very long supplier name ".repeat(20) + &"x".repeat(300);
        let sources = run.content.sources.as_mut().unwrap();
        sources.insert("d1".into(), source("Data: Register, CC BY 4.0"));
        let first = report::render(&run, "Org").unwrap();
        assert!(first.starts_with(b"%PDF-"));
        assert_eq!(first, report::render(&run, "Org").unwrap());
        assert_eq!(run.content.totals()[0].amount, "1200.00");
        if let Ok(path) = std::env::var("BC_REPORT_SAMPLE") {
            std::fs::write(path, first).unwrap();
        }
    }

    #[test]
    fn a_withheld_file_is_not_named() {
        let of = |name: &str| {
            let mut run = run(vec![item("a", "2026-12/H/x.pdf")]);
            run.obsolete = vec![Obsolete {
                document: name.into(),
                vendor: name.into(),
                invoice_number: name.into(),
                path: format!("2026-12/H/{name}.pdf"),
                withheld: true,
                source: Some(source(name)),
            }];
            run
        };
        let (one, two) = (of("secret"), of("other"));
        let manifest = String::from_utf8(manifest::render(&one)).unwrap();
        assert!(manifest.contains(",withdrawn,") && !manifest.contains("secret"));
        // The text of a PDF is compressed, but nothing of the invoice can be in equal files.
        assert_eq!(
            report::render(&one, "Org").unwrap(),
            report::render(&two, "Org").unwrap()
        );
    }

    #[test]
    fn months_and_paths_are_strict() {
        assert!(month("2026-12").is_some());
        for text in ["2026-1", "2026-13", "../..", "2026-12-01", ""] {
            assert!(month(text).is_none(), "{text}");
        }
        assert!(safe("2026-12/House/a.pdf"));
        for path in ["../a.pdf", "/a.pdf", "a//b.pdf", "C:\\a.pdf"] {
            assert!(!safe(path), "{path}");
        }
    }
}
