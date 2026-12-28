//! What a sync would do with invoices, without sending any. It uses the same eligibility and
//! classification rules as exports, and asks the ERP only what those rules leave open.
use super::contract::{Data, InvoiceMatch, InvoiceState, MatchBasis, Money, Request};
use super::mapping::{resolve_tags, resolve_vendor, Choices, Resolution, TagKey};
use super::service::{seen, with_org, Error, Outcome, Session};
use crate::classification::{Classification, EffectiveTag};
use crate::export::{hold, Hold};
use crate::invoice_details::{AccountField, Field};
use crate::model::{Document, Requirement, State, TagAssignments};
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
struct Row {
    id: String,
    vendor: String,
    invoice_number: String,
    date: String,
    status: Status,
    findings: Vec<Finding>,
}

/// The most important finding decides, so the order matters.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Ready,
    Warning,
    Blocked,
    InErp,
    Excluded,
}

/// A reason, and the status that it alone would give the invoice. `Ready` marks a note.
#[derive(Clone, Debug, PartialEq, Serialize)]
struct Finding {
    level: Status,
    #[serde(flatten)]
    reason: Reason,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "code", rename_all = "snake_case")]
enum Reason {
    ExcludedByTag {
        tag: String,
    },
    Deleted,
    NotAccepted,
    UnsupportedType {
        document_type: String,
    },
    /// Probably a credit note.
    NegativeTotal,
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
struct Existing {
    id: String,
    state: InvoiceState,
    url: Option<String>,
}

impl From<InvoiceMatch> for Existing {
    fn from(found: InvoiceMatch) -> Self {
        Self {
            id: found.invoice.version.record.id,
            state: found.invoice.state,
            url: found.invoice.url,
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
    findings: Vec<Finding>,
}

impl Judged {
    fn status(&self) -> Status {
        self.findings
            .iter()
            .map(|finding| finding.level)
            .max()
            .unwrap_or(Status::Ready)
    }
}

/// What tagging rules would still change if the unread part of the PDF matched them. A person's
/// choice wins over rules, so it can settle this.
fn undecided(state: &State, doc: &Document, text: &dyn Fn() -> PdfText) -> Option<Finding> {
    doc.tags.retry_text.as_ref()?;
    let catalog = Catalog::of(state);
    let effective = |tags: &TagAssignments, id: &str| {
        let tags = catalog.effective(&doc.org_id, tags);
        tags.iter().any(|tag| tag.id == id)
    };
    let found = crate::rules::evaluate(&state.tagging_rules, catalog, doc, text);
    let added: Vec<_> = found
        .possible
        .iter()
        .filter(|id| {
            let mut tags = doc.tags.clone();
            tags.automatic.push(id.to_string());
            effective(&tags, id) && !effective(&doc.tags, id)
        })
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

fn judge(state: &State, doc: &Document, text: &dyn Fn() -> PdfText) -> Judged {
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
    let findings = &mut judged.findings;
    match hold(doc) {
        Some(Hold::Deleted) => findings.push(block(Reason::Deleted)),
        Some(Hold::NotAccepted) => findings.push(block(Reason::NotAccepted)),
        // The date is checked below.
        Some(Hold::NoDate) | None => {}
    }
    if doc.doc_type != "invoice" {
        findings.push(block(Reason::UnsupportedType {
            document_type: doc.doc_type.clone(),
        }));
        return judged;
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
        Some(amount) if is_negative(&amount) => findings.push(block(Reason::NegativeTotal)),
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
fn total(doc: &Document) -> Option<String> {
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
    let record = seen(db, org, revision)?;
    let choices = Choices::load(db, org, &record)?;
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
            (doc.id.clone(), judge(state, doc, &text))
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
    let ids: HashSet<&str> = input.ids.iter().map(String::as_str).collect();
    if ids.is_empty() || ids.len() > MAX_INVOICES {
        return Err(Error::Invalid("Choose between 1 and 20 invoices"));
    }
    let revision = &input.revision;
    let (before, docs, settings) = with_org(store, org, |state, db| {
        let settings = state
            .organizations
            .iter()
            .find(|entry| entry.id == org)
            .map(|entry| entry.payment_ocr.clone())
            .unwrap_or_default();
        let docs: Vec<Document> = documents(state, org, &ids).cloned().collect();
        Ok((snapshot(state, db, org, revision, &ids)?, docs, settings))
    })?;
    // The ERP is not asked about invoices that stay in BillCraft anyway.
    let open: Vec<&String> = before
        .invoices
        .iter()
        .filter(|(_, judged)| judged.status() < Status::Blocked)
        .map(|(id, _)| id)
        .collect();
    let mut found = Lookups::default();
    if !open.is_empty() {
        let session = Session::open(store, org, revision).await?;
        found = look_up(&session, &before, &open).await?;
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
        if judged.status() < Status::Blocked {
            findings.extend(found.findings(&doc.id, judged));
            findings.extend(evidence(store, &doc, &settings)?);
        }
        let status = findings
            .iter()
            .map(|finding| finding.level)
            .max()
            .unwrap_or(Status::Ready);
        findings.sort_by_key(|finding| std::cmp::Reverse(finding.level));
        invoices.push(Row {
            id: doc.id,
            vendor: doc.vendor,
            invoice_number: doc.invoice_id,
            date: doc.date,
            status,
            findings,
        });
    }
    Ok(Preview { invoices })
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
            findings.push(Finding {
                level: severity(
                    group
                        .map(|(_, requirement)| *requirement)
                        .unwrap_or_default(),
                ),
                reason: Reason::Tag {
                    tag: tag.name.clone(),
                    group: group.map(|(name, _)| name.clone()),
                    resolution,
                },
            });
        }
        match self.matches.remove(id) {
            Some(Some(matches)) => {
                let (linked, similar): (Vec<_>, Vec<_>) = matches
                    .into_iter()
                    .partition(|found| found.basis == MatchBasis::Document);
                let records = |found: Vec<InvoiceMatch>| found.into_iter().map(Existing::from);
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
