//! Asks a person when two documents seem to be the same invoice, such as a PDF from an email and the
//! one that a collector downloaded. Identical files are recognized earlier, by their content. The
//! document that arrived later waits for the answer, and nothing is deleted without a person.
use crate::mail_check::Verdict;
use crate::model::{DocStatus, Document, State};
use crate::pdf_text::PdfText;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub const REASON: &str =
    "Another document seems to be the same invoice. Compare them in the document first";

/// How many documents from before this check are read at once.
const OLDER: usize = 50;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct SameInvoice {
    /// What BillCraft read in a document whose number nobody saved. Missing until it was read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read: Option<Values>,
    /// The documents that a person has to compare with this one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub with: Vec<String>,
    /// A person said that these are other invoices.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub different: Vec<String>,
    /// The document was accepted already, or Auto Accept would take it. The answer accepts it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub accept: bool,
}

/// The values in the PDF, where they are known.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Values {
    pub number: String,
    /// YYYY-MM-DD
    pub date: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<f64>,
    pub currency: String,
}

/// A document whose question is over.
pub struct Released {
    id: String,
    /// It was accepted with this change.
    accepted: bool,
}

/// What the worker still has to do.
#[derive(Default)]
pub(crate) struct Work {
    released: Mutex<Vec<Released>>,
    /// The organizations and checksums of PDFs with a new reading.
    again: Mutex<HashSet<(String, String)>>,
    /// The documents from before this check are read.
    older_done: AtomicBool,
}

fn lock<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    value
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Work {
    pub fn release(&self, documents: Vec<Released>) {
        lock(&self.released).extend(documents);
    }

    pub fn read_again(&self, org: &str, hash: &str) {
        lock(&self.again).insert((org.into(), hash.into()));
    }
}

/// The documents to compare with, while the question is open.
pub fn others(doc: &Document) -> Option<&[String]> {
    let found = doc.same_invoice.as_ref().map(|same| same.with.as_slice());
    found.filter(|with| !with.is_empty())
}

pub fn open(doc: &Document) -> bool {
    others(doc).is_some()
}

/// Why the document may not leave BillCraft yet.
pub fn hold(doc: &Document) -> Option<&'static str> {
    open(doc).then_some(REASON)
}

/// A new document without a number, whose text was not read yet.
pub fn unread(doc: &Document) -> bool {
    let same = doc.same_invoice.as_ref();
    doc.invoice_id.trim().is_empty() && same.is_some_and(|same| same.read.is_none())
}

/// Auto Accept reaches the document. While the question is open, it is only remembered.
pub fn accept_later(doc: &mut Document) -> bool {
    let waits = open(doc) && doc.deleted_at.is_none();
    if let Some(same) = doc.same_invoice.as_mut().filter(|_| waits) {
        same.accept = true;
    }
    waits
}

/// A person changed the document, so the answer does not accept it any more.
pub fn stop_accept(doc: &mut Document) {
    if let Some(same) = &mut doc.same_invoice {
        same.accept = false;
    }
}

/// What two documents are compared by.
#[derive(PartialEq)]
struct Facts<'a> {
    org: &'a str,
    credit_note: bool,
    outgoing: bool,
    /// Only the letters and digits, because spaces and dashes are often lost.
    number: String,
    /// A person or a website gave the number. Otherwise BillCraft read it in the PDF.
    saved: bool,
    vendor: Option<&'a str>,
    dates: Vec<&'a str>,
    total: Option<f64>,
    currency: &'a str,
}

impl<'a> Facts<'a> {
    /// `None` for documents that are not compared.
    fn of(doc: &'a Document) -> Option<Self> {
        if doc.deleted_at.is_some()
            || doc.status == DocStatus::Ignored
            || doc.doc_type == "other"
            || no_invoice(doc)
        {
            return None;
        }
        let read = doc
            .same_invoice
            .as_ref()
            .and_then(|same| same.read.as_ref());
        let saved = !doc.invoice_id.trim().is_empty();
        let number = if saved {
            &doc.invoice_id
        } else {
            &read?.number
        };
        let number: String = number
            .chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_uppercase)
            .collect();
        if number.is_empty() {
            return None;
        }
        // Until a person saves the values, the date is the day of the email or the upload.
        let dates = saved.then_some(doc.date.as_str());
        let dates = dates.into_iter().chain(read.map(|read| read.date.as_str()));
        let currency = doc.currency.as_deref().filter(|code| !code.is_empty());
        let currency = currency.or(read.map(|read| read.currency.as_str()));
        Some(Self {
            org: &doc.org_id,
            credit_note: matches!(doc.doc_type.as_str(), "refund" | "outgoing_credit_note"),
            outgoing: doc.doc_type.starts_with("outgoing_"),
            number,
            saved,
            vendor: doc.vendor_id.as_deref(),
            dates: dates.filter(|date| !date.is_empty()).collect(),
            total: doc.amount.or(read.and_then(|read| read.total)),
            currency: currency.unwrap_or_default(),
        })
    }

    /// `None` if a date is missing.
    fn same_date(&self, other: &Self) -> Option<bool> {
        let known = !self.dates.is_empty() && !other.dates.is_empty();
        known.then(|| self.dates.iter().any(|date| other.dates.contains(date)))
    }

    fn same_total(&self, other: &Self) -> Option<bool> {
        let (a, b) = self.total.zip(other.total)?;
        let currencies = [self.currency, other.currency];
        let same = currencies.contains(&"") || currencies[0] == currencies[1];
        // A credit note can have either sign.
        Some(same && (a.abs() - b.abs()).abs() < 0.005)
    }

    /// Whether a person has to compare them.
    fn matches(&self, other: &Self) -> bool {
        if (self.org, self.credit_note, self.outgoing, &self.number)
            != (other.org, other.credit_note, other.outgoing, &other.number)
        {
            return false;
        }
        let (date, total) = (self.same_date(other), self.same_total(other));
        if self.vendor.is_none() || self.vendor != other.vendor {
            // The same number is common among vendors, but one invoice can also have two vendors:
            // the sender of an email and the name of a website.
            return date == Some(true) && total == Some(true);
        }
        if !self.saved || !other.saved {
            // It can be a customer number, which is on every invoice.
            return date != Some(false);
        }
        // A corrected invoice has another date or total. With both, it is most likely another year.
        date != Some(false) || total != Some(false)
    }
}

/// An email attachment that only names an invoice, such as an order confirmation. Once a person
/// accepted it, it counts.
fn no_invoice(doc: &Document) -> bool {
    let check = doc.email.as_ref().and_then(|email| email.check.as_ref());
    let accept = doc.same_invoice.as_ref().is_some_and(|same| same.accept);
    doc.status == DocStatus::Pending
        && !accept
        && check.is_some_and(|check| check.verdict == Verdict::NotInvoice)
}

/// Whether something changed that the comparison uses.
fn changed(before: &Document, after: &Document) -> bool {
    let read = |doc: &Document| doc.same_invoice.as_ref().and_then(|same| same.read.clone());
    // Accepted documents from before this check are only read to compare new ones with them.
    let first = before.same_invoice.is_none() && before.status == DocStatus::Accepted;
    before.invoice_id != after.invoice_id
        || before.vendor_id != after.vendor_id
        || before.date != after.date
        || before.amount != after.amount
        || before.currency != after.currency
        || before.doc_type != after.doc_type
        || before.deleted_at.is_some() != after.deleted_at.is_some()
        || (before.status == DocStatus::Ignored) != (after.status == DocStatus::Ignored)
        || no_invoice(before) != no_invoice(after)
        || !first && read(before) != read(after)
}

/// Whether the document is known outside BillCraft: at a destination, in a monthly export or in the
/// ERP.
pub fn sent(db: &Connection, doc: &Document) -> anyhow::Result<bool> {
    Ok(exported(doc).next().is_some() || in_erp(db, doc)? || !monthly_exports(db, doc)?.is_empty())
}

/// The destinations that have the document, or may have it.
pub fn exported(doc: &Document) -> impl Iterator<Item = &String> {
    let sent =
        |export: &crate::model::ExportRecord| export.status == "completed" || export.is_partial();
    let exports = doc.exports.iter();
    exports
        .filter(move |(_, export)| sent(export))
        .map(|(id, _)| id)
}

pub fn in_erp(db: &Connection, doc: &Document) -> anyhow::Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM erp_links WHERE org=?1 AND document=?2)
             OR EXISTS(SELECT 1 FROM erp_transfers WHERE org=?1 AND document=?2 AND active)",
        params![doc.org_id, doc.id],
        |row| row.get(0),
    )?)
}

/// The destinations whose monthly exports have the document.
pub fn monthly_exports(db: &Connection, doc: &Document) -> anyhow::Result<Vec<String>> {
    crate::export::booking::storage::destinations_with(db, &doc.org_id, &doc.id)
}

fn said_different(a: &Document, b: &Document) -> bool {
    let said = |doc: &Document, other: &Document| {
        let same = doc.same_invoice.as_ref();
        same.is_some_and(|same| same.different.contains(&other.id))
    };
    said(a, b) || said(b, a)
}

fn asked(doc: &Document, other: &Document) -> bool {
    others(doc).is_some_and(|with| with.contains(&other.id))
}

/// Compares a new document with the saved ones.
pub fn at_intake(state: &State, db: &Connection, doc: &mut Document) -> anyhow::Result<()> {
    if doc.invoice_id.trim().is_empty() {
        // The worker reads the number first.
        doc.same_invoice.get_or_insert_default();
        return Ok(());
    }
    let with: Vec<String> = {
        let Some(facts) = Facts::of(doc) else {
            return Ok(());
        };
        let known = state.documents.iter();
        known
            .filter(|other| Facts::of(other).is_some_and(|other| other.matches(&facts)))
            .map(|other| other.id.clone())
            .collect()
    };
    if !with.is_empty() {
        doc.same_invoice.get_or_insert_default().with = with;
        ask(db, doc)?;
    }
    Ok(())
}

/// The question starts. An accepted document returns to the Inbox, unless it already left
/// BillCraft.
fn ask(db: &Connection, doc: &mut Document) -> anyhow::Result<()> {
    if doc.status == DocStatus::Accepted && !sent(db, doc)? {
        doc.status = DocStatus::Pending;
        doc.same_invoice.get_or_insert_default().accept = true;
    }
    Ok(())
}

/// Runs with every change of documents: a number can become known later, and a question ends when a
/// person corrects or deletes one of the documents.
pub fn refresh(
    db: &Connection,
    before: &[Document],
    docs: &mut [Document],
) -> anyhow::Result<Vec<Released>> {
    let known: HashMap<&str, &Document> = before.iter().map(|doc| (doc.id.as_str(), doc)).collect();
    let is_changed = |doc: &Document| {
        let previous = known.get(doc.id.as_str());
        previous.is_some_and(|previous| changed(previous, doc))
    };
    let answers = |doc: &Document| doc.same_invoice.as_ref().map(|same| same.different.len());
    let relevant = docs.len() < before.len()
        || docs.iter().any(|doc| {
            is_changed(doc)
                || known
                    .get(doc.id.as_str())
                    .is_some_and(|previous| answers(previous) != answers(doc))
        });
    if !relevant {
        return Ok(Vec::new());
    }
    let changed: Vec<bool> = docs.iter().map(is_changed).collect();
    let mut results = Vec::new();
    {
        let facts: Vec<_> = docs.iter().map(|doc| Facts::of(doc)).collect();
        let mut groups: HashMap<(&str, &str), Vec<usize>> = HashMap::new();
        for (index, facts) in facts.iter().enumerate() {
            if let Some(facts) = facts {
                let group = groups.entry((facts.org, &facts.number)).or_default();
                group.push(index);
            }
        }
        let mut found: HashMap<usize, Vec<String>> = HashMap::new();
        for group in groups.values().filter(|group| group.len() > 1) {
            let concerns = |index: &usize| changed[*index] || open(&docs[*index]);
            if !group.iter().any(concerns) {
                continue;
            }
            // What already left BillCraft stays, and otherwise the first document does.
            let mut order = Vec::new();
            for index in group {
                order.push((!sent(db, &docs[*index])?, *index));
            }
            order.sort_unstable();
            for (position, (_, later)) in order.iter().enumerate() {
                for (_, earlier) in &order[..position] {
                    let (a, b) = (&docs[*earlier], &docs[*later]);
                    let wanted = changed[*earlier] || changed[*later] || asked(a, b) || asked(b, a);
                    let mut pair = facts[*earlier].iter().zip(&facts[*later]);
                    if wanted && !said_different(a, b) && pair.any(|(a, b)| a.matches(b)) {
                        found.entry(*later).or_default().push(a.id.clone());
                    }
                }
            }
        }
        for (index, doc) in docs.iter().enumerate() {
            let with = found.remove(&index).unwrap_or_default();
            let waits = doc.same_invoice.as_ref().is_some_and(|same| same.accept);
            if with != others(doc).unwrap_or_default() || waits && with.is_empty() {
                results.push((index, with));
            }
        }
    }
    let mut released = Vec::new();
    for (index, with) in results {
        let doc = &mut docs[index];
        let was_open = open(doc);
        let is_open = !with.is_empty();
        doc.same_invoice.get_or_insert_default().with = with;
        if is_open {
            if !was_open {
                ask(db, doc)?;
            }
        } else if doc.deleted_at.is_none() {
            let accept = doc.same_invoice.as_mut();
            let accept = accept.is_some_and(|same| std::mem::take(&mut same.accept));
            let accepted = accept && doc.status == DocStatus::Pending;
            if accepted {
                doc.status = DocStatus::Accepted;
            }
            let id = doc.id.clone();
            released.push(Released { id, accepted });
        }
    }
    Ok(released)
}

/// Reads the numbers of documents that have none. Runs before anything is released or accepted.
pub fn settle(store: &crate::store::Store) -> anyhow::Result<()> {
    let again = std::mem::take(&mut *lock(&store.same_invoice.again));
    let done = store.same_invoice.older_done.load(Ordering::Relaxed);
    let is_older = |doc: &Document| doc.same_invoice.is_none() && doc.status == DocStatus::Accepted;
    let (mut wanted, older): (Vec<Document>, Vec<Document>) = store.read(|state| {
        let without = |doc: &&Document| {
            let read = doc
                .same_invoice
                .as_ref()
                .and_then(|same| same.read.as_ref());
            doc.invoice_id.trim().is_empty()
                && doc.deleted_at.is_none()
                && (read.is_none() && !(done && is_older(doc))
                    || !again.is_empty()
                        && again.contains(&(doc.org_id.clone(), doc.pdf_sha256.clone())))
        };
        let docs = state.documents.iter().filter(without).cloned();
        docs.partition(|doc| !is_older(doc))
    });
    let mut left = OLDER;
    let mut found = HashMap::new();
    let count = wanted.len();
    let mut complete = true;
    wanted.extend(older);
    for (index, doc) in wanted.iter().enumerate() {
        if index >= count && left == 0 {
            // The rest follows with the next round.
            store.rules_wanted.notify_one();
            complete = false;
            break;
        }
        match read(store, doc) {
            Ok(Some(values)) => {
                left -= usize::from(index >= count);
                let same = doc.same_invoice.as_ref();
                if same.and_then(|same| same.read.as_ref()) != Some(&values) {
                    found.insert(doc.id.clone(), values);
                }
            }
            Ok(None) => {}
            Err(error) => eprintln!("Could not read the number of a document: {error:#}"),
        }
    }
    store
        .same_invoice
        .older_done
        .store(done || complete, Ordering::Relaxed);
    if found.is_empty() {
        return Ok(());
    }
    let saved = store.update_documents(|state| {
        for doc in &mut state.documents {
            if let Some(values) = found.remove(&doc.id) {
                doc.same_invoice.get_or_insert_default().read = Some(values);
            }
        }
    });
    if saved.is_err() {
        lock(&store.same_invoice.again).extend(again);
    }
    saved
}

/// `None` while the text is not read.
fn read(store: &crate::store::Store, doc: &Document) -> anyhow::Result<Option<Values>> {
    use crate::invoice_details::Field;
    let PdfText::Read(text) = store.pdf_text(doc)? else {
        return Ok(None);
    };
    let org = store.org(&doc.org_id);
    let analysis = store.payment_evidence(doc, &org.payment_ocr.fingerprint())?;
    let found =
        crate::payment::invoice::suggestions(analysis.as_ref(), Some(&text), &org.name).values;
    let value = |field: &str| found.get(field).map(|found| found.value.trim().to_owned());
    let data = text.e_invoice.as_ref().and_then(|read| read.data());
    let detailed = analysis.as_ref().and_then(|analysis| {
        let fields = &analysis.detailed_invoice.details.fields;
        let total = fields.get(&Field::Total)?.as_ref()?;
        Some(total.value.clone())
    });
    let total = data.and_then(|data| data.total.clone());
    let total = total.or(detailed).or_else(|| value("amount"));
    Ok(Some(Values {
        number: value("invoice_id").unwrap_or_default(),
        date: value("date").unwrap_or_default(),
        total: total.and_then(|total| total.parse().ok()),
        currency: value("currency").unwrap_or_default(),
    }))
}

/// Reads numbers, and sends on the documents whose question is over.
pub fn settle_now(app: &crate::runner::App) {
    if let Err(error) = settle(&app.store) {
        eprintln!("Could not compare invoice numbers: {error:#}");
    }
    let released = std::mem::take(&mut *lock(&app.store.same_invoice.released));
    for Released { id, accepted } in released {
        if accepted {
            app.auto_export(id);
        } else {
            crate::web::requeue_document(app, &id);
        }
    }
}

/// Whether one of the documents waits for this comparison.
fn compared(state: &State, org: &str, a: &str, b: &str) -> bool {
    let find = |id: &str| {
        let mut docs = state.documents.iter();
        docs.find(|doc| doc.id == id && doc.org_id == org && doc.deleted_at.is_none())
    };
    let pair = find(a).zip(find(b));
    pair.is_some_and(|(a, b)| asked(a, b) || asked(b, a))
}

/// A person says that these are two invoices. Returns whether there was a question.
pub fn differ(state: &mut State, org: &str, a: &str, b: &str) -> bool {
    if !compared(state, org, a, b) {
        return false;
    }
    for (id, other) in [(a, b), (b, a)] {
        let mut docs = state.documents.iter_mut();
        if let Some(doc) = docs.find(|doc| doc.id == id) {
            let same = doc.same_invoice.get_or_insert_default();
            same.different.push(other.into());
        }
    }
    true
}

/// A person keeps one document. The other one goes to the trash. Returns whether there was a
/// question.
pub fn keep(state: &mut State, org: &str, kept: &str, other: &str) -> bool {
    if !compared(state, org, kept, other) {
        return false;
    }
    let mut docs = state.documents.iter_mut();
    if let Some(doc) = docs.find(|doc| doc.id == other) {
        doc.deleted_at = Some(chrono::Utc::now());
    }
    true
}

#[cfg(test)]
mod tests;
