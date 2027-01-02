//! What a sync would do with invoices, without sending any. It uses the same eligibility and
//! classification rules as exports, and asks the ERP only what those rules leave open.
use super::bank::amount::Exact;
use super::contract::{
    Data, DateRange, DraftShare, InvoiceDraft, InvoiceKind, InvoiceMatch, InvoiceSnapshot,
    InvoiceState, MatchBasis, Money, PaymentDetails, RecordKind, Request, Scope, TagMapping,
    TaxLine,
};
use super::link;
use super::mapping::{resolve_tags, resolve_vendor, Choices, Resolution, TagKey};
use super::service::{scope, seen_used, with_org, Error, Outcome, Session};
use super::storage::Record;
use super::transfer::{self, Candidate};
use crate::classification::{Classification, EffectiveTag};
use crate::export::{hold, Hold};
use crate::invoice_details::{AccountField, Field, PaymentMethod, TaxField};
use crate::model::{Document, Requirement, State};
use crate::payment::{Analysis, Settings};
use crate::pdf_text::PdfText;
use crate::store::Store;
use crate::tags::Catalog;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// Each invoice needs its own request to the ERP, so the page asks for a few at a time.
const MAX_INVOICES: usize = 20;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewInput {
    pub revision: String,
    pub ids: Vec<String>,
}

#[derive(Serialize)]
pub struct Preview {
    invoices: Vec<Row>,
}

#[derive(Serialize)]
pub(super) struct Row {
    pub id: String,
    vendor: String,
    invoice_number: String,
    date: String,
    status: Status,
    pub findings: Vec<Finding>,
    /// The invoice already has an ERP record in BillCraft.
    linked: bool,
    /// The ERP answered for this invoice.
    #[serde(skip)]
    pub searched: bool,
    #[serde(skip)]
    pub candidate: Option<Candidate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    transfer_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    transfer_issue: Option<&'static str>,
}

impl Row {
    /// Whether BillCraft may create this draft without a person. A possible duplicate, or a tag that
    /// a rule could still add, needs a decision.
    pub fn unattended(&self) -> bool {
        self.candidate
            .as_ref()
            .is_some_and(|candidate| candidate.replaces.is_none())
            && self.status < Status::Blocked
            && !self.findings.iter().any(|finding| {
                matches!(
                    finding.reason,
                    Reason::SameNumber { .. }
                        | Reason::DuplicatesNotChecked
                        | Reason::UndecidedRules { .. }
                )
            })
    }

    pub fn undecided(&self) -> bool {
        self.findings.iter().any(Finding::undecided)
    }

    /// The ERP records that may already be this invoice, and why. Nothing can be linked to a
    /// cancelled one.
    pub fn matches(&self) -> impl Iterator<Item = (MatchBasis, &str)> {
        self.findings.iter().flat_map(|finding| {
            let (basis, records) = match &finding.reason {
                Reason::InErp { records } => (MatchBasis::Document, &records[..]),
                Reason::SameNumber { records } => (MatchBasis::InvoiceNumber, &records[..]),
                _ => (MatchBasis::InvoiceNumber, &[][..]),
            };
            let usable = records
                .iter()
                .filter(|record| record.state != InvoiceState::Cancelled);
            usable.map(move |record| (basis, &*record.id))
        })
    }

    /// Why the ERP was not searched for this invoice.
    pub fn obstacle(&self) -> Option<&'static str> {
        let has = |test: fn(&Reason) -> bool| self.findings.iter().any(|found| test(&found.reason));
        if has(|reason| matches!(reason, Reason::MissingVendor | Reason::Vendor { .. })) {
            Some("vendor")
        } else if self.findings.iter().any(|found| {
            // The ERP was searched all the same.
            found.level == Status::Blocked && !matches!(found.reason, Reason::Tag { .. })
        }) {
            Some("blocked")
        } else if has(|reason| matches!(reason, Reason::DuplicatesNotChecked)) {
            Some("not_checked")
        } else {
            None
        }
    }
}

/// The most important finding decides, so the order matters.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Status {
    Ready,
    Warning,
    Blocked,
    InErp,
    Excluded,
}

/// A reason, and the status that it alone would give the invoice. `Ready` marks a note.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct Finding {
    pub level: Status,
    #[serde(flatten)]
    reason: Reason,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub(super) enum Reason {
    ExcludedByTag {
        tag: String,
    },
    /// It stays in BillCraft until its integration allows more.
    TestInvoice,
    Deleted,
    NotAccepted,
    UnsupportedType {
        document_type: String,
    },
    /// The adapter only knows invoices.
    CreditNotesUnsupported,
    /// The adapter cannot divide an invoice among several records.
    SharesUnsupported,
    /// The shares were entered as amounts, and do not add up to the total any more.
    SharesMismatch,
    /// How the invoice would be divided in the ERP.
    Shares {
        group: String,
        parts: Vec<ShownShare>,
    },
    /// Probably a credit note with the wrong type.
    NegativeTotal,
    /// The document may be a credit note, and a person has not decided yet.
    TypeQuestion,
    /// The text that shows whether it is a credit note is not read yet.
    TypeNotChecked,
    /// Another document seems to be the same invoice, and a person has not decided yet.
    SameInvoice,
    /// The number in the PDF is not read yet, so nobody knows whether the invoice is here already.
    NumberNotChecked,
    /// A tagging rule may still add a tag that excludes the invoice.
    AwaitingText,
    /// The PDF text could not be read completely, so tagging rules may have missed a tag.
    UndecidedRules {
        /// A tag that would exclude the invoice.
        exclusion: Option<String>,
    },
    MissingNumber,
    MissingDate,
    MissingTotal,
    MissingCurrency,
    InvalidTaxOrSubtotal,
    /// The tax of a credit note is negative, as a correction or because everything is printed so.
    UnclearTaxSigns,
    MissingVendor,
    MissingGroup {
        group: String,
    },
    Vendor {
        resolution: Resolution,
    },
    /// The tag has no usable ERP record.
    Tag {
        tag: String,
        group: Option<String>,
        resolution: Resolution,
    },
    /// The ERP record names this BillCraft document.
    InErp {
        records: Vec<Existing>,
    },
    /// The ERP has the same invoice number from this vendor.
    SameNumber {
        records: Vec<Existing>,
    },
    DuplicatesNotChecked,
    /// Several values were found, and nobody has chosen one.
    AmbiguousPayment {
        field: &'static str,
        values: Vec<String>,
    },
    /// One value was found, but nobody has reviewed it.
    UnreviewedPayment {
        field: &'static str,
        value: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct ShownShare {
    tag: String,
    /// The label of its ERP record, if it has one.
    record: Option<String>,
    percent: String,
    total: Money,
    net: Option<Money>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct Existing {
    #[serde(skip_serializing_if = "InvoiceKind::is_invoice")]
    kind: InvoiceKind,
    id: String,
    state: InvoiceState,
    url: Option<String>,
}

impl From<InvoiceSnapshot> for Existing {
    fn from(invoice: InvoiceSnapshot) -> Self {
        Self {
            kind: invoice.content.kind,
            id: invoice.version.record.id,
            state: invoice.state,
            url: invoice.url,
        }
    }
}

fn block(reason: Reason) -> Finding {
    Finding {
        level: Status::Blocked,
        reason,
    }
}

fn warn(reason: Reason) -> Finding {
    Finding {
        level: Status::Warning,
        reason,
    }
}

/// How a problem with a tag affects the invoice, by the requirement of the tag's group.
fn severity(requirement: Requirement) -> Status {
    match requirement {
        Requirement::Error => Status::Blocked,
        Requirement::Warning => Status::Warning,
        Requirement::Optional => Status::Ready,
    }
}

/// An invoice as far as BillCraft alone can judge it.
#[derive(Clone, Debug, PartialEq)]
struct Judged {
    vendor: Option<String>,
    number: String,
    tags: Vec<EffectiveTag>,
    requirements: HashMap<String, (String, Requirement)>,
    /// The group and the parts, if the invoice is divided and can be sent.
    shares: Option<(String, Vec<crate::shares::Part>)>,
    findings: Vec<Finding>,
}

impl Judged {
    fn status(&self) -> Status {
        highest(&self.findings)
    }

    fn parts(&self) -> &[crate::shares::Part] {
        self.shares.as_ref().map_or(&[], |(_, parts)| parts)
    }

    fn divides(&self, tag: &EffectiveTag) -> bool {
        self.parts().iter().any(|part| part.tag == tag.id)
    }
}

/// What tagging rules would still change if the unread part of the PDF matched them.
fn undecided(state: &State, doc: &Document, text: &dyn Fn() -> PdfText) -> Option<Finding> {
    let catalog = Catalog::of(state);
    let possible = crate::rules::possible_tags(state, doc, text);
    let added: Vec<_> = possible
        .iter()
        .filter_map(|id| catalog.tag(&doc.org_id, id))
        .collect();
    if added.is_empty() {
        return None;
    }
    let exclusion = added
        .iter()
        .find(|tag| tag.exclude_from_erp)
        .map(|tag| tag.name.clone());
    let finding = if exclusion.is_some() { block } else { warn };
    Some(finding(Reason::UndecidedRules { exclusion }))
}

/// `able` says what the adapter can create.
fn judge(
    state: &State,
    doc: &Document,
    able: transfer::Able,
    text: &dyn Fn() -> PdfText,
) -> Judged {
    let catalog = Catalog::of(state);
    let classification = Classification::of(catalog, doc);
    let mut judged = Judged {
        vendor: doc.vendor_id.clone().filter(|id| {
            state
                .vendors
                .iter()
                .any(|vendor| vendor.org_id == doc.org_id && vendor.id == *id)
        }),
        number: doc.invoice_id.trim().to_owned(),
        findings: Vec::new(),
        shares: None,
        requirements: classification
            .groups
            .into_iter()
            .map(|group| (group.id, (group.name, group.requirement)))
            .collect(),
        tags: classification.tags,
    };
    let excluded: Vec<_> = judged
        .tags
        .iter()
        .filter(|tag| {
            catalog
                .tag(&doc.org_id, &tag.id)
                .is_some_and(|tag| tag.exclude_from_erp)
        })
        .map(|tag| Finding {
            level: Status::Excluded,
            reason: Reason::ExcludedByTag {
                tag: tag.name.clone(),
            },
        })
        .collect();
    if !excluded.is_empty() {
        judged.findings = excluded;
        return judged;
    }
    if crate::test_invoices::held(doc) {
        judged.findings = vec![Finding {
            level: Status::Excluded,
            reason: Reason::TestInvoice,
        }];
        return judged;
    }
    let findings = &mut judged.findings;
    match hold(doc) {
        Some(Hold::Deleted) => findings.push(block(Reason::Deleted)),
        Some(Hold::NotAccepted) => findings.push(block(Reason::NotAccepted)),
        // The date is checked below, and test invoices are handled above.
        Some(Hold::Test | Hold::NoDate) | None => {}
    }
    let Some(kind) = InvoiceKind::of(&doc.doc_type) else {
        findings.push(block(Reason::UnsupportedType {
            document_type: doc.doc_type.clone(),
        }));
        return judged;
    };
    if kind == InvoiceKind::CreditNote && !able.credit_notes {
        findings.push(block(Reason::CreditNotesUnsupported));
        return judged;
    }
    match crate::type_check::open(doc) {
        Some(crate::type_check::Open::Question) => findings.push(block(Reason::TypeQuestion)),
        Some(crate::type_check::Open::Waiting) => findings.push(block(Reason::TypeNotChecked)),
        None => {}
    }
    if crate::same_invoice::open(doc) {
        findings.push(block(Reason::SameInvoice));
    } else if crate::same_invoice::waiting(doc) {
        findings.push(block(Reason::NumberNotChecked));
    }
    if doc.tags.awaiting_text {
        findings.push(block(Reason::AwaitingText));
    } else {
        findings.extend(undecided(state, doc, text));
    }
    if !super::valid_id(&judged.number) {
        findings.push(block(Reason::MissingNumber));
    }
    if chrono::NaiveDate::parse_from_str(&doc.date, "%Y-%m-%d").is_err() {
        findings.push(block(Reason::MissingDate));
    }
    let currency = doc.currency.as_deref().unwrap_or_default();
    let known_currency = currency.len() == 3 && currency.bytes().all(|c| c.is_ascii_uppercase());
    if !known_currency {
        findings.push(block(Reason::MissingCurrency));
    }
    match total(doc) {
        None => findings.push(block(Reason::MissingTotal)),
        // A credit note can print either sign.
        Some(amount) if kind.is_invoice() && is_negative(&amount) => {
            findings.push(block(Reason::NegativeTotal));
        }
        Some(amount) if known_currency => {
            match (
                draft_amounts(doc, kind, &amount, currency),
                catalog.shares(&doc.org_id, &doc.tags),
            ) {
                (Err(error), _) => findings.push(block(error.into())),
                (Ok(_), None) => {}
                (Ok(_), Some(_)) if !able.shares => {
                    findings.push(block(Reason::SharesUnsupported));
                }
                (Ok((total, _, taxes)), Some(shares)) => {
                    let parts = shares
                        .amounts(&total, &taxes)
                        .filter(|_| shares.problem(Some(&total)).is_none());
                    match parts {
                        Some(parts) => judged.shares = Some((shares.group.clone(), parts)),
                        None => findings.push(block(Reason::SharesMismatch)),
                    }
                }
            }
        }
        Some(_) => {}
    }
    if judged.vendor.is_none() {
        findings.push(block(Reason::MissingVendor));
    }
    findings.extend(
        classification
            .missing_groups
            .into_iter()
            .map(|group| Finding {
                level: severity(group.requirement),
                reason: Reason::MissingGroup { group: group.name },
            }),
    );
    judged
}

/// The reviewed total as an exact decimal, if the contract can carry it.
pub(super) fn total(doc: &Document) -> Option<String> {
    let exact = doc.invoice_details.fields.get(&Field::Total).cloned();
    let text = exact.flatten().or_else(|| {
        doc.amount
            .filter(|amount| amount.is_finite())
            .map(|amount| amount.to_string())
    })?;
    let text = text.strip_prefix('+').unwrap_or(&text).to_owned();
    let decimals = text
        .split_once('.')
        .map_or(0, |(_, fraction)| fraction.len());
    let money = Money {
        scale: u8::try_from(decimals).ok()?,
        currency: "XXX".into(),
        amount: text,
    };
    money.is_valid().then_some(money.amount)
}

fn is_negative(amount: &str) -> bool {
    amount.starts_with('-') && amount.bytes().any(|byte| matches!(byte, b'1'..=b'9'))
}

/// The IBAN and reference, if a person still has to look at them. They never block an invoice,
/// because the ERP draft can leave them out.
fn payment_findings(doc: &Document, analysis: Option<&Analysis>) -> Vec<Finding> {
    if nothing_to_transfer(doc) {
        return Vec::new();
    }
    let fields = [
        ("iban", AccountField::Iban),
        ("reference", AccountField::Reference),
    ];
    let mut findings = Vec::new();
    for (field, account_field) in fields {
        // A saved choice counts, also the choice to leave the field empty.
        if doc
            .payment_review
            .as_ref()
            .is_some_and(|review| review.fields.contains_key(field))
        {
            continue;
        }
        let normal = |raw: &String| crate::payment::normalize(field, raw);
        let saved = doc.invoice_details.accounts.as_ref();
        let mut values: BTreeSet<String> = saved
            .into_iter()
            .flatten()
            .filter_map(|account| account.get(&account_field)?.as_ref())
            .filter_map(normal)
            .collect();
        let reviewed = !values.is_empty() || saved.is_some_and(Vec::is_empty);
        if let Some(analysis) = analysis.filter(|_| !reviewed) {
            for instruction in &analysis.instructions {
                values.extend(
                    [&instruction.printed, &instruction.qr]
                        .into_iter()
                        .filter_map(|source| source.get(field)?.normalized(field)),
                );
            }
            values.extend(
                analysis
                    .detailed_invoice
                    .details
                    .accounts
                    .iter()
                    .flatten()
                    .filter_map(|account| account.get(&account_field)?.as_ref())
                    .filter_map(|suggestion| normal(&suggestion.value)),
            );
        }
        let mut values: Vec<_> = values.into_iter().collect();
        if values.len() > 1 {
            findings.push(warn(Reason::AmbiguousPayment { field, values }));
        } else if let Some(value) = values.pop().filter(|_| !reviewed) {
            findings.push(Finding {
                level: Status::Ready,
                reason: Reason::UnreviewedPayment { field, value },
            });
        }
    }
    findings
}

/// Everything in BillCraft that the preview depends on. If it changes during the lookups, the
/// answers may no longer fit.
#[derive(PartialEq)]
struct Snapshot {
    choices: Choices,
    invoices: BTreeMap<String, Judged>,
}

fn snapshot(
    state: &State,
    db: &rusqlite::Connection,
    org: &str,
    revision: &str,
    ids: &HashSet<&str>,
) -> Result<Snapshot, Error> {
    let record = seen_used(db, org, revision)?;
    let choices = Choices::load(db, org, &record)?;
    let able = transfer::able(state, org, &record);
    let invoices: BTreeMap<_, _> = documents(state, org, ids)
        .map(|doc| {
            // The database is already locked. Text that cannot be loaded decides no rule.
            let text = || {
                crate::database::pdf_text(db, &doc.org_id, &doc.pdf_sha256).unwrap_or_else(
                    |error| {
                        eprintln!("Could not read PDF text for the ERP preview: {error:#}");
                        PdfText::Pending
                    },
                )
            };
            (doc.id.clone(), judge(state, doc, able, &text))
        })
        .collect();
    if invoices.len() != ids.len() {
        return Err(Error::NotFound("Unknown invoice"));
    }
    Ok(Snapshot { choices, invoices })
}

fn documents<'a>(
    state: &'a State,
    org: &'a str,
    ids: &'a HashSet<&str>,
) -> impl Iterator<Item = &'a Document> {
    state
        .documents
        .iter()
        .filter(move |doc| doc.org_id == org && ids.contains(doc.id.as_str()))
}

pub async fn run(store: &Arc<Store>, org: &str, input: PreviewInput) -> Result<Preview, Error> {
    let mut preview = evaluate(store, org, &input, Purpose::New).await?;
    if preview.invoices.iter().any(|row| row.candidate.is_some()) {
        with_org(store, org, |state, db| {
            let tx = db.transaction()?;
            let context = transfer::context(state, &tx, org, &input.revision)?;
            let now = transfer::now();
            transfer::storage::expire_previews(&tx, now)?;
            for row in &mut preview.invoices {
                let Some(candidate) = row.candidate.take() else {
                    continue;
                };
                if local_stamp(state, &tx, &context.record, org, &row.id)?
                    != Some(candidate.stamp.clone())
                {
                    return Err(Error::Changed(
                        "An invoice changed during the preview. Preview it again.",
                    ));
                }
                if transfer::existing(&tx, &candidate)?.is_some() {
                    row.transfer_issue = Some("This invoice already has an ERP transfer. Open its details for the status.");
                    continue;
                }
                let token = uuid::Uuid::new_v4().to_string();
                transfer::storage::save_preview(&tx, org, &token, now + 30 * 60, &candidate)?;
                row.transfer_token = Some(token);
            }
            tx.commit()?;
            Ok(())
        })?;
    }
    Ok(preview)
}

/// What a lookup is for. An update writes to a known record, so it needs no duplicate search.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Purpose {
    New,
    Update,
}

pub(super) async fn examine(
    store: &Arc<Store>,
    org: &str,
    revision: &str,
    ids: Vec<String>,
    purpose: Purpose,
) -> Result<Vec<Row>, Error> {
    let input = PreviewInput {
        revision: revision.to_owned(),
        ids,
    };
    Ok(evaluate(store, org, &input, purpose).await?.invoices)
}

async fn evaluate(
    store: &Arc<Store>,
    org: &str,
    input: &PreviewInput,
    purpose: Purpose,
) -> Result<Preview, Error> {
    let ids: HashSet<&str> = input.ids.iter().map(String::as_str).collect();
    if ids.is_empty() || ids.len() > MAX_INVOICES {
        return Err(Error::Invalid("Choose between 1 and 20 invoices"));
    }
    let revision = &input.revision;
    let (before, docs, settings, context, stamps) = with_org(store, org, |state, db| {
        let settings = state
            .organizations
            .iter()
            .find(|entry| entry.id == org)
            .map(|entry| entry.payment_ocr.clone())
            .unwrap_or_default();
        let docs: Vec<Document> = documents(state, org, &ids).cloned().collect();
        let before = snapshot(state, db, org, revision, &ids)?;
        let context = transfer::context(state, db, org, revision).ok();
        let stamps = docs
            .iter()
            .map(|doc| {
                (
                    doc.id.clone(),
                    stamp(doc, &before.invoices[&doc.id], &before.choices),
                )
            })
            .collect::<HashMap<_, _>>();
        Ok((before, docs, settings, context, stamps))
    })?;
    // The ERP is not asked about invoices that stay in BillCraft anyway.
    let open: Vec<&String> = before
        .invoices
        .iter()
        .filter(|(_, judged)| judged.status() < Status::Blocked)
        .map(|(id, _)| id)
        .collect();
    let mut found = Lookups::default();
    let session = if open.is_empty() {
        None
    } else {
        Some(Session::open(store, org, revision).await?)
    };
    if let Some(session) = &session {
        found = look_up(session, &before, &open, purpose).await?;
        let after = with_org(store, org, |state, db| {
            snapshot(state, db, org, revision, &ids)
        })?;
        if after != before {
            return Err(Error::Changed(
                "Invoices, tags or mappings changed during the preview. Try again.",
            ));
        }
    }
    let mut invoices = Vec::new();
    for doc in docs {
        let judged = &before.invoices[&doc.id];
        let mut findings = judged.findings.clone();
        let mut candidate = context.as_ref().and_then(|context| {
            found.candidate(&doc, judged, stamps[&doc.id].clone(), context, purpose)
        });
        let mut transfer_issue = None;
        let mut has_record = false;
        if judged.status() < Status::Blocked {
            if candidate.is_none() {
                transfer_issue = Some("Sending requires an adapter with draft creation, draft recovery, original upload and a successful duplicate search.");
            }
            findings.extend(found.findings(&doc.id, judged));
            findings.extend(evidence(store, &doc, &settings)?);
            if let (Purpose::New, Some(session)) = (purpose, &session) {
                // An invoice linked by a person is not marked in the ERP, so only the link shows it.
                let linked = with_org(store, org, |_, db| {
                    let record = seen_used(db, org, revision)?;
                    Ok(link::storage::get(db, &scope(org, &record), &doc.id)?
                        .map(|link| link.record_id(&scope(org, &record))))
                })?;
                if let Some(invoice) = linked {
                    let request = Request::ReadInvoice {
                        invoice: invoice.clone(),
                    };
                    match session.ask(request, None).await? {
                        Some((Data::ReadInvoice(None), _)) => {
                            if let Some(candidate) = &mut candidate {
                                candidate.replaces = Some(invoice.id);
                            }
                        }
                        answer => {
                            has_record = true;
                            candidate = None;
                            transfer_issue = Some(
                                "The previous ERP record must be confirmed absent before sending again.",
                            );
                            if let Some((Data::ReadInvoice(Some(invoice)), _)) = answer {
                                transfer_issue = None;
                                let known = |finding: &Finding| {
                                    matches!(finding.reason, Reason::InErp { .. })
                                };
                                if !findings.iter().any(known) {
                                    findings.push(Finding {
                                        level: Status::InErp,
                                        reason: Reason::InErp {
                                            records: vec![Existing::from(*invoice)],
                                        },
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        let status = highest(&findings);
        findings.sort_by_key(|finding| std::cmp::Reverse(finding.level));
        if status >= Status::Blocked {
            transfer_issue = None;
        }
        invoices.push(Row {
            invoice_number: doc.number_or_file().into(),
            id: doc.id,
            vendor: doc.vendor,
            date: doc.date,
            status,
            findings,
            linked: has_record,
            searched: judged.status() < Status::Blocked,
            candidate: candidate.filter(|_| status < Status::Blocked),
            transfer_token: None,
            transfer_issue,
        });
    }
    Ok(Preview { invoices })
}

fn highest(findings: &[Finding]) -> Status {
    findings
        .iter()
        .map(|finding| finding.level)
        .max()
        .unwrap_or(Status::Ready)
}

fn evidence(store: &Store, doc: &Document, settings: &Settings) -> Result<Vec<Finding>, Error> {
    let analysis = store
        .payment_evidence(doc, &settings.fingerprint())
        .map_err(Error::Storage)?;
    Ok(payment_findings(doc, analysis.as_ref()))
}

/// The ERP's answers.
#[derive(Default)]
struct Lookups {
    vendors: HashMap<String, Resolution>,
    tags: HashMap<String, Resolution>,
    /// By invoice. `None` if the adapter cannot search for invoices.
    matches: HashMap<String, Option<Vec<InvoiceMatch>>>,
}

async fn look_up(
    session: &Session<'_>,
    before: &Snapshot,
    open: &[&String],
    purpose: Purpose,
) -> Result<Lookups, Error> {
    let mut found = Lookups::default();
    let invoices = || open.iter().map(|id| (*id, &before.invoices[*id]));
    let tags: HashSet<TagKey> = invoices()
        .flat_map(|(_, judged)| &judged.tags)
        .map(|tag| TagKey {
            id: tag.id.clone(),
            group: tag.group_id.clone(),
        })
        .collect();
    let tags: Vec<_> = tags.into_iter().collect();
    found.tags = resolve_tags(session, &before.choices, &tags).await?;
    for (id, judged) in invoices() {
        let Some(vendor) = &judged.vendor else {
            continue;
        };
        if !found.vendors.contains_key(vendor) {
            let resolution = resolve_vendor(session, &before.choices, vendor).await?;
            found.vendors.insert(vendor.clone(), resolution);
        }
        if purpose == Purpose::Update {
            continue;
        }
        // Even without a usable vendor, the ERP can already have this document.
        let vendor = match &found.vendors[vendor] {
            Resolution::Mapped { record } => Some(before.choices.vendor(&record.id)),
            _ => None,
        };
        let known_vendor = vendor.is_some();
        let request = Request::FindInvoices {
            document: id.clone(),
            vendor,
            invoice_number: judged.number.clone(),
        };
        let matches = match session.ask(request, None).await? {
            None => None,
            Some((Data::FindInvoices(mut matches), _)) => {
                // The same number from any vendor says too little.
                matches.retain(|found| known_vendor || found.basis == MatchBasis::Document);
                Some(matches)
            }
            Some(_) => return Err(Error::Erp(Outcome::AdapterError, None)),
        };
        found.matches.insert(id.clone(), matches);
    }
    Ok(found)
}

impl Lookups {
    /// The mappings as saved, without asking the ERP whether its records still exist.
    fn assumed(choices: &Choices, judged: &Judged) -> Self {
        let mapped = |target: &super::storage::Target| Resolution::Mapped {
            record: super::mapping::Shown {
                id: target.id.clone(),
                label: target.label.clone(),
                detail: target.detail.clone(),
                url: None,
            },
        };
        Self {
            vendors: judged
                .vendor
                .iter()
                .map(|id| {
                    let target = choices.vendors.get(id);
                    (id.clone(), target.map_or(Resolution::Unmapped, mapped))
                })
                .collect(),
            tags: judged
                .tags
                .iter()
                .map(|tag| {
                    let resolution = match choices.tags.get(&tag.id) {
                        None => Resolution::Unmapped,
                        Some(target) if target.group != tag.group_id => Resolution::Regrouped,
                        Some(target) => mapped(target),
                    };
                    (tag.id.clone(), resolution)
                })
                .collect(),
            matches: HashMap::new(),
        }
    }

    fn candidate(
        &self,
        doc: &Document,
        judged: &Judged,
        stamp: String,
        context: &transfer::Context,
        purpose: Purpose,
    ) -> Option<Candidate> {
        if judged.status() >= Status::Blocked || !context.can_send {
            return None;
        }
        let mut similar = Vec::new();
        if purpose == Purpose::New {
            let matches = self.matches.get(&doc.id)?.as_ref()?;
            if matches
                .iter()
                .any(|entry| entry.basis == MatchBasis::Document)
            {
                return None;
            }
            similar = matches
                .iter()
                .map(|entry| entry.invoice.version.record.id.clone())
                .collect();
            similar.sort();
        }
        Some(Candidate {
            draft: self.draft(doc, judged, &context.settings.scope)?,
            stamp,
            similar,
            file: doc.pdf_file.clone(),
            release: context.release.clone(),
            revision: context.record.revision.clone(),
            replaces: None,
            update: purpose == Purpose::Update,
        })
    }

    fn draft(&self, doc: &Document, judged: &Judged, scope: &Scope) -> Option<InvoiceDraft> {
        let Resolution::Mapped { record } = self.vendors.get(judged.vendor.as_ref()?)? else {
            return None;
        };
        let mapping = |tag: &EffectiveTag| {
            let Some(Resolution::Mapped { record }) = self.tags.get(&tag.id) else {
                return None;
            };
            Some(TagMapping {
                tag: tag.id.clone(),
                group: tag.group_id.clone(),
                target: transfer::record_id(scope, RecordKind::TagTarget, &record.id),
            })
        };
        let mut shares = Vec::new();
        for part in judged.parts() {
            let tag = judged.tags.iter().find(|tag| tag.id == part.tag)?;
            shares.push(DraftShare {
                // A part without a record would be missing in the ERP.
                tag: mapping(tag)?,
                percent: part.percent.clone(),
                total: part.total.clone(),
                taxes: part.taxes.clone(),
            });
        }
        let whole = judged.tags.iter().filter(|tag| !judged.divides(tag));
        let mut tags: Vec<_> = whole.filter_map(mapping).collect();
        tags.sort_by(|first, second| first.tag.cmp(&second.tag));
        let kind = InvoiceKind::of(&doc.doc_type)?;
        let amount = total(doc)?;
        let currency = doc.currency.as_deref()?;
        let (total, subtotal, taxes) = draft_amounts(doc, kind, &amount, currency).ok()?;
        let credited = doc.invoice_details.fields.get(&Field::CreditedInvoice);
        Some(InvoiceDraft {
            kind,
            credited_invoice: credited
                .and_then(Option::as_ref)
                .filter(|number| !kind.is_invoice() && super::valid_id(number))
                .cloned(),
            document: doc.id.clone(),
            document_sha256: doc.pdf_sha256.clone(),
            idempotency_key: String::new(),
            expected: None,
            vendor: transfer::record_id(scope, RecordKind::Vendor, &record.id),
            tags,
            shares,
            invoice_number: judged.number.clone(),
            invoice_date: doc.date.parse().ok()?,
            posting_date: None,
            due_date: doc
                .invoice_details
                .fields
                .get(&Field::DueDate)
                .and_then(Option::as_ref)
                .and_then(|value| value.parse().ok()),
            service_period: doc
                .invoice_details
                .service_period()
                .ok()
                .flatten()
                .map(|(from, through)| DateRange { from, through }),
            total,
            subtotal,
            taxes,
            payment: reviewed_payment(doc),
        })
    }

    fn findings(&mut self, id: &str, judged: &Judged) -> Vec<Finding> {
        let mut findings = Vec::new();
        let vendor = judged.vendor.as_ref().and_then(|id| self.vendors.get(id));
        if let Some(resolution) = vendor {
            if !matches!(resolution, Resolution::Mapped { .. }) {
                findings.push(block(Reason::Vendor {
                    resolution: resolution.clone(),
                }));
            }
        }
        for tag in &judged.tags {
            let resolution = match self.tags.get(&tag.id) {
                Some(Resolution::Mapped { .. }) => continue,
                Some(resolution) => resolution.clone(),
                None => Resolution::Unmapped,
            };
            let group = tag
                .group_id
                .as_ref()
                .and_then(|group| judged.requirements.get(group));
            let level = match judged.divides(tag) {
                // The ERP would get only a part of the costs.
                true => Status::Blocked,
                false => severity(
                    group
                        .map(|(_, requirement)| *requirement)
                        .unwrap_or_default(),
                ),
            };
            findings.push(Finding {
                level,
                reason: Reason::Tag {
                    tag: tag.name.clone(),
                    group: group.map(|(name, _)| name.clone()),
                    resolution,
                },
            });
        }
        if let Some((group, parts)) = &judged.shares {
            let parts = parts.iter().map(|part| {
                let tag = judged.tags.iter().find(|tag| tag.id == part.tag);
                ShownShare {
                    tag: tag.map(|tag| tag.name.clone()).unwrap_or_default(),
                    record: match self.tags.get(&part.tag) {
                        Some(Resolution::Mapped { record }) => Some(record.label.clone()),
                        _ => None,
                    },
                    percent: part.percent.clone(),
                    total: part.total.clone(),
                    net: part.net.clone(),
                }
            });
            let group = judged.requirements.get(group);
            findings.push(Finding {
                level: Status::Ready,
                reason: Reason::Shares {
                    group: group.map(|(name, _)| name.clone()).unwrap_or_default(),
                    parts: parts.collect(),
                },
            });
        }
        match self.matches.remove(id) {
            Some(Some(matches)) => {
                let (linked, similar): (Vec<_>, Vec<_>) = matches
                    .into_iter()
                    .partition(|found| found.basis == MatchBasis::Document);
                let records = |found: Vec<InvoiceMatch>| {
                    found.into_iter().map(|entry| Existing::from(entry.invoice))
                };
                if !linked.is_empty() {
                    findings.push(Finding {
                        level: Status::InErp,
                        reason: Reason::InErp {
                            records: records(linked).collect(),
                        },
                    });
                } else if !similar.is_empty() {
                    findings.push(warn(Reason::SameNumber {
                        records: records(similar).collect(),
                    }));
                }
            }
            // Without a usable vendor, the invoice is blocked anyway.
            Some(None) if matches!(vendor, Some(Resolution::Mapped { .. })) => {
                findings.push(warn(Reason::DuplicatesNotChecked));
            }
            Some(None) | None => {}
        }
        findings
    }
}

#[cfg(test)]
mod tests;

/// Why the reviewed amounts cannot be sent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AmountError {
    Invalid,
    UnclearTaxSigns,
}

impl From<AmountError> for Reason {
    fn from(error: AmountError) -> Self {
        match error {
            AmountError::Invalid => Self::InvalidTaxOrSubtotal,
            AmountError::UnclearTaxSigns => Self::UnclearTaxSigns,
        }
    }
}

/// The amounts in the direction of the contract. Suppliers print credit notes with positive or
/// negative amounts, and sometimes only the total is negative.
fn draft_amounts(
    doc: &Document,
    kind: InvoiceKind,
    amount: &str,
    currency: &str,
) -> Result<(Money, Option<Money>, Vec<TaxLine>), AmountError> {
    let unusable = || AmountError::Invalid;
    let (mut total, mut subtotal, mut taxes) =
        read_amounts(doc, amount, currency).ok_or_else(unusable)?;
    if kind == InvoiceKind::CreditNote {
        let printed_negative = is_negative(&total.amount);
        for money in std::iter::once(&mut total).chain(&mut subtotal) {
            if money.amount.starts_with('-') {
                *money = opposite(money).ok_or_else(unusable)?;
            }
        }
        let reversed = tax_signs(printed_negative, &total, subtotal.as_ref(), &taxes)
            .ok_or_else(unusable)?
            .ok_or(AmountError::UnclearTaxSigns)?;
        // The tax lines keep their signs among each other, because one can be a correction.
        if reversed {
            for money in taxes
                .iter_mut()
                .flat_map(|line| line.taxable.iter_mut().chain(&mut line.amount))
            {
                *money = opposite(money).ok_or_else(unusable)?;
            }
        }
    }
    Ok((total, subtotal, taxes))
}

/// Whether the tax lines of a credit note have the opposite sign of its positive total. The inner
/// `None` means that they can be a correction as well. The outer one is an overflow.
fn tax_signs(
    printed_negative: bool,
    total: &Money,
    subtotal: Option<&Money>,
    taxes: &[TaxLine],
) -> Option<Option<bool>> {
    let sum = |amounts: &[&Money]| {
        amounts
            .iter()
            .try_fold(Exact::ZERO, |sum, money| sum.plus(Exact::of(money)?))
    };
    let amounts: Vec<_> = taxes
        .iter()
        .filter_map(|line| line.amount.as_ref())
        .collect();
    let bases: Vec<_> = taxes
        .iter()
        .filter_map(|line| line.taxable.as_ref())
        .collect();
    let tax = sum(&amounts)?;
    if let Some(subtotal) = subtotal.filter(|_| amounts.len() == taxes.len()) {
        let expected = Exact::of(total)?.minus(Exact::of(subtotal)?)?;
        if tax.sign().is_ne() {
            if tax.compare(expected)?.is_eq() {
                return Some(Some(false));
            }
            if tax.negated().compare(expected)?.is_eq() {
                return Some(Some(true));
            }
        }
    }
    let negative = bases
        .iter()
        .filter(|base| is_negative(&base.amount))
        .count();
    let one_direction = negative == 0 || negative == bases.len();
    let base = sum(&bases)?.sign();
    if base.is_ne() && (one_direction || bases.len() == taxes.len()) {
        return Some(Some(base.is_lt()));
    }
    Some(match tax.sign().is_lt() {
        false => Some(false),
        true => printed_negative.then_some(true),
    })
}

/// The reviewed total, subtotal and tax lines in the direction of a draft, for the read API. Without
/// a clear reading of the taxes, there is only the total. The tax lines are also missing if nobody
/// recorded them.
pub(crate) fn amounts(doc: &Document) -> (Option<Money>, Option<Money>, Option<Vec<TaxLine>>) {
    let Some(amount) = total(doc) else {
        return (None, None, None);
    };
    // The caller has the currency, which can be missing.
    let currency = "XXX";
    let kind = match doc.doc_type.as_str() {
        "refund" | "outgoing_credit_note" => InvoiceKind::CreditNote,
        _ => InvoiceKind::Invoice,
    };
    if let Ok((total, subtotal, taxes)) = draft_amounts(doc, kind, &amount, currency) {
        let recorded = doc.invoice_details.tax_breakdown.is_some();
        return (Some(total), subtotal, recorded.then_some(taxes));
    }
    let decimals = amount.split_once('.').map_or(0, |(_, digits)| digits.len());
    let total = Money {
        amount,
        currency: currency.into(),
        scale: decimals as u8,
    };
    let reversed = kind == InvoiceKind::CreditNote && total.amount.starts_with('-');
    let total = if reversed {
        opposite(&total)
    } else {
        Some(total)
    };
    (total, None, None)
}

fn read_amounts(
    doc: &Document,
    amount: &str,
    currency: &str,
) -> Option<(Money, Option<Money>, Vec<TaxLine>)> {
    let parts = doc.invoice_details.tax_breakdown.iter().flatten();
    let decimals = |text: &str| {
        text.split_once('.')
            .map_or(0, |(_, fraction)| fraction.len())
    };
    let optional = doc
        .invoice_details
        .fields
        .get(&Field::Subtotal)
        .and_then(Option::as_deref);
    let scale = parts
        .clone()
        .flat_map(|line| {
            [TaxField::TaxableAmount, TaxField::TaxAmount]
                .map(|key| line.get(&key).and_then(Option::as_deref))
        })
        .flatten()
        .chain(optional)
        .map(decimals)
        .filter(|&scale| scale <= 18)
        .fold(decimals(amount), usize::max);
    let money = |text: &str| {
        let mut amount = text.strip_prefix('+').unwrap_or(text).to_owned();
        let places = decimals(&amount);
        if places < scale {
            if !amount.contains('.') {
                amount.push('.');
            }
            amount.extend(std::iter::repeat_n('0', scale - places));
        }
        let money = Money {
            amount,
            currency: currency.to_owned(),
            scale: scale as u8,
        };
        money.is_valid().then_some(money)
    };
    let optional_money = |text| match text {
        Some(text) => Some(Some(money(text)?)),
        None => Some(None),
    };
    let mut taxes = Vec::new();
    for row in parts {
        let get = |key| row.get(&key).and_then(Option::as_deref);
        let rate =
            get(TaxField::Rate).map(|rate| rate.strip_prefix('+').unwrap_or(rate).to_owned());
        let taxable = optional_money(get(TaxField::TaxableAmount))?;
        let amount = optional_money(get(TaxField::TaxAmount))?;
        if rate.is_none() && taxable.is_none() && amount.is_none() {
            continue;
        }
        let line = TaxLine {
            rate,
            taxable,
            amount,
        };
        if !line.is_valid() {
            return None;
        }
        taxes.push(line);
    }
    Some((money(amount)?, optional_money(optional)?, taxes))
}

fn opposite(money: &Money) -> Option<Money> {
    Exact::of(money)?
        .negated()
        .money(&money.currency, money.scale)
}

/// Whether the vendor collects the amount or has it already. A printed account can then be the
/// customer's own, so only one that a person confirmed counts.
fn nothing_to_transfer(doc: &Document) -> bool {
    let method = doc.invoice_details.payment_method();
    method.is_some_and(|method| method != PaymentMethod::Transfer)
}

fn reviewed_payment(doc: &Document) -> Option<PaymentDetails> {
    let accounts = doc.invoice_details.accounts.as_deref();
    let accounts = accounts.filter(|_| !nothing_to_transfer(doc));
    let accounts = accounts.unwrap_or_default();
    let get = |field: &str,
               key: AccountField,
               rows: &[&crate::invoice_details::Fields<AccountField, String>]| {
        let normalize = |value: &str| {
            crate::payment::normalize(field, value).filter(|value| super::valid_id(value))
        };
        if let Some(saved) = doc
            .payment_review
            .as_ref()
            .and_then(|review| review.fields.get(field))
        {
            return saved.as_deref().and_then(normalize);
        }
        let values: BTreeSet<_> = rows
            .iter()
            .filter_map(|row| row.get(&key)?.as_deref())
            .filter_map(normalize)
            .collect();
        (values.len() == 1)
            .then(|| values.into_iter().next())
            .flatten()
    };
    let all: Vec<_> = accounts.iter().collect();
    let iban = get("iban", AccountField::Iban, &all);
    let matching: Vec<_> = accounts
        .iter()
        .filter(|row| {
            iban.as_ref().is_some_and(|iban| {
                row.get(&AccountField::Iban)
                    .and_then(Option::as_deref)
                    .and_then(|value| crate::payment::normalize("iban", value))
                    .as_ref()
                    == Some(iban)
            })
        })
        .collect();
    let references = if iban.is_some() { &matching } else { &all };
    let payment = PaymentDetails {
        payee: get("payee", AccountField::Payee, &matching),
        bic: get("bic", AccountField::Bic, &matching),
        reference: get("reference", AccountField::Reference, references),
        remittance: get("remittance", AccountField::Remittance, references),
        iban,
    };
    let has_details = payment.values().next().is_some();
    has_details.then_some(payment)
}

/// Include effective tags even when omitted from a draft. Eligibility can change while a key
/// is unresolved. Labels do not affect a transfer.
fn stamp(doc: &Document, judged: &Judged, choices: &Choices) -> String {
    use sha2::{Digest, Sha256};
    let mut tags: Vec<_> = judged
        .tags
        .iter()
        .map(|tag| {
            let mapping = choices.tags.get(&tag.id);
            (
                &tag.id,
                &tag.group_id,
                mapping.map(|target| (&target.id, &target.group)),
            )
        })
        .collect();
    tags.sort();
    let requirements: BTreeMap<_, _> = judged
        .requirements
        .iter()
        .map(|(id, (_, requirement))| (id, requirement))
        .collect();
    let mapped_vendor = judged
        .vendor
        .as_ref()
        .and_then(|id| choices.vendors.get(id));
    let mut value = serde_json::json!({
        "eligible": judged.status() < Status::Blocked,
        "vendor": judged.vendor,
        "vendor_mapping": mapped_vendor.map(|target| &target.id),
        "number": judged.number,
        "date": doc.date,
        "currency": doc.currency,
        "total": total(doc),
        "fields": doc.invoice_details.fields,
        "tax": doc.invoice_details.tax_breakdown,
        "payment": reviewed_payment(doc),
        "file": doc.pdf_file,
        "hash": doc.pdf_sha256,
        "tags": tags,
        "requirements": requirements,
    });
    // Invoices keep the stamp that they had before credit notes were supported.
    if doc.doc_type == "refund" {
        value["kind"] = "credit_note".into();
    }
    if !judged.parts().is_empty() {
        let parts = judged.parts().iter();
        value["shares"] = parts
            .map(|part| serde_json::json!([part.tag, part.percent, part.total, part.taxes]))
            .collect();
    }
    crate::store::hex(&Sha256::digest(value.to_string()))
}

/// What BillCraft alone knows about an invoice and the draft it would send.
pub(super) struct Local<'a> {
    pub doc: &'a Document,
    pub status: Status,
    pub findings: Vec<Finding>,
    /// Missing if the invoice's own data keeps it out of the ERP.
    pub stamp: Option<String>,
    /// Missing if the invoice cannot be sent. Assumes that mapped ERP records still exist.
    pub draft: Option<InvoiceDraft>,
}

impl Local<'_> {
    /// A tagging rule could still change the tags, so nothing is sent without a person.
    pub fn undecided(&self) -> bool {
        self.findings.iter().any(Finding::undecided)
    }

    /// It has a tag that keeps it out of the ERP, or could still get one.
    pub fn may_be_excluded(&self) -> bool {
        let open = |finding: &Finding| {
            matches!(
                finding.reason,
                Reason::AwaitingText | Reason::UndecidedRules { exclusion: Some(_) }
            )
        };
        self.status == Status::Excluded || self.findings.iter().any(open)
    }

    pub fn unsupported_type(&self) -> bool {
        let other = |finding: &Finding| matches!(finding.reason, Reason::UnsupportedType { .. });
        self.credit_notes_unsupported() || self.findings.iter().any(other)
    }

    /// A credit note, but the adapter only knows invoices.
    pub fn credit_notes_unsupported(&self) -> bool {
        let unsupported = |finding: &Finding| finding.reason == Reason::CreditNotesUnsupported;
        self.findings.iter().any(unsupported)
    }
}

impl Finding {
    fn undecided(&self) -> bool {
        matches!(self.reason, Reason::UndecidedRules { .. })
    }
}

/// Judges many invoices of an organization with its mappings read once.
pub(super) struct Locals<'a> {
    state: &'a State,
    db: &'a rusqlite::Connection,
    pub choices: Choices,
    scope: Scope,
    able: transfer::Able,
    docs: HashMap<&'a str, &'a Document>,
}

impl<'a> Locals<'a> {
    pub fn load(
        state: &'a State,
        db: &'a rusqlite::Connection,
        record: &Record,
        org: &str,
    ) -> Result<Self, Error> {
        Ok(Self {
            state,
            db,
            choices: Choices::load(db, org, record)?,
            scope: scope(org, record),
            able: transfer::able(state, org, record),
            docs: state
                .documents
                .iter()
                .filter(|doc| doc.org_id == org)
                .map(|doc| (doc.id.as_str(), doc))
                .collect(),
        })
    }

    pub fn get(&self, id: &str) -> Option<Local<'a>> {
        let doc = *self.docs.get(id)?;
        let text = || {
            crate::database::pdf_text(self.db, &doc.org_id, &doc.pdf_sha256)
                .unwrap_or(PdfText::Pending)
        };
        let judged = judge(self.state, doc, self.able, &text);
        let stamp = (judged.status() < Status::Blocked).then(|| stamp(doc, &judged, &self.choices));
        let mut findings = judged.findings.clone();
        let mut draft = None;
        if stamp.is_some() {
            let mut saved = Lookups::assumed(&self.choices, &judged);
            draft = saved.draft(doc, &judged, &self.scope);
            findings.extend(saved.findings(id, &judged));
        }
        let status = highest(&findings);
        Some(Local {
            doc,
            status,
            findings,
            stamp,
            draft: draft.filter(|_| status < Status::Blocked),
        })
    }
}

pub(super) fn local_stamp(
    state: &State,
    db: &rusqlite::Connection,
    record: &Record,
    org: &str,
    id: &str,
) -> Result<Option<String>, Error> {
    Ok(Locals::load(state, db, record, org)?
        .get(id)
        .and_then(|local| local.stamp))
}
