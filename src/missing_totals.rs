//! Accepted invoices without a total. Websites do not always tell it, and nobody sees such an invoice
//! in the Inbox, but it cannot go to the ERP. BillCraft reads the total in the PDF, and a person
//! checks it before it is saved.
use crate::invoice_details::{Details, Field};
use crate::model::{DocStatus, Document};
use crate::payment::invoice::Suggestion;
use crate::payment::Evidence;
use crate::pdf_text::PdfText;
use crate::store::Store;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};

/// The most invoices for one list. The rest follows once these are saved.
const LISTED: usize = 200;

/// Whether an accepted invoice has no total.
pub fn missing(doc: &Document) -> bool {
    doc.amount.is_none()
        && doc.status == DocStatus::Accepted
        && doc.deleted_at.is_none()
        && doc.doc_type != "other"
}

fn credit_note(doc: &Document) -> bool {
    matches!(doc.doc_type.as_str(), "refund" | "outgoing_credit_note")
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Row {
    pub id: String,
    pub vendor: String,
    pub number: String,
    pub date: String,
    #[serde(rename = "type")]
    pub doc_type: String,
    /// What the PDF shows, if it is clear.
    pub total: Option<String>,
    pub currency: Option<String>,
    /// What the PDF shows, for an invoice that was accepted without its number. Its date is the day
    /// of the email then.
    pub printed: Option<Printed>,
    /// The printed line with the total.
    pub evidence: Option<Evidence>,
    /// The total was read from a scan.
    pub ocr: bool,
    /// Why there is no total.
    pub problem: Option<&'static str>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Printed {
    pub number: String,
    pub date: String,
}

#[derive(Debug, Serialize)]
pub struct List {
    pub rows: Vec<Row>,
    /// How many invoices have no total, also those that are not listed.
    pub count: usize,
}

/// The invoices without a total. Those whose PDF shows one come first, then the newest.
pub fn list(store: &Store, org: &str) -> Result<List> {
    let mut docs: Vec<Document> = store.read(|state| {
        let docs = state.documents.iter();
        let docs = docs.filter(|doc| doc.org_id == org && missing(doc));
        docs.cloned().collect()
    });
    let count = docs.len();
    docs.sort_by(|a, b| (&b.date, &b.id).cmp(&(&a.date, &a.id)));
    // Those with a total come first, so that the others never hide them.
    let (mut rows, mut unclear) = (Vec::new(), Vec::new());
    for doc in &docs {
        let row = row(store, doc)?;
        if row.total.is_none() {
            unclear.push(row);
        } else if rows.len() < LISTED {
            rows.push(row);
        } else {
            break;
        }
    }
    rows.extend(unclear);
    rows.truncate(LISTED);
    Ok(List { rows, count })
}

fn row(store: &Store, doc: &Document) -> Result<Row> {
    let mut row = Row {
        id: doc.id.clone(),
        vendor: doc.vendor.clone(),
        number: doc.number_or_file().into(),
        date: doc.date.clone(),
        doc_type: doc.doc_type.clone(),
        total: None,
        currency: None,
        printed: None,
        evidence: None,
        ocr: false,
        problem: None,
    };
    let text = match store.pdf_text(doc)? {
        PdfText::Read(text) => text,
        PdfText::Pending => {
            row.problem = Some("BillCraft still reads this PDF");
            return Ok(row);
        }
    };
    let org = store.org(&doc.org_id);
    let analysis = store.payment_evidence(doc, &org.payment_ocr.fingerprint())?;
    let mut found =
        crate::payment::invoice::suggestions(analysis.as_ref(), Some(&text), &org.name).values;
    if doc.invoice_id.trim().is_empty() {
        let mut value = |field| found.remove(field).map(|found| found.value);
        let (number, date) = (value("invoice_id"), value("date"));
        row.printed = number.map(|number| Printed {
            number,
            date: date.unwrap_or_else(|| doc.date.clone()),
        });
    }
    let amount = found.remove("amount");
    let detailed = analysis.and_then(|mut analysis| {
        let fields = &mut analysis.detailed_invoice.details.fields;
        fields.remove(&Field::Total).flatten()
    });
    // The currency of the document can be a guess, because the website did not tell a total.
    row.currency = found.remove("currency").map(|found| found.value);
    let Some(total) = agreed(amount, detailed) else {
        row.problem = Some("The PDF shows no clear total");
        return Ok(row);
    };
    row.ocr = total.ocr;
    // The data of an e-invoice has no place on a page.
    row.evidence = (!total.e_invoice).then_some(total.evidence);
    let negative = total.value.starts_with('-');
    if credit_note(doc) {
        // The type already says that the supplier owes it.
        row.total = Some(total.value.trim_start_matches('-').into());
    } else if negative {
        row.problem = Some("The total is negative, so this may be a credit note");
    } else {
        row.total = Some(total.value);
    }
    Ok(row)
}

/// The data of an e-invoice counts first. Two different readings prove neither.
pub(crate) fn agreed(
    amount: Option<Suggestion>,
    detailed: Option<Suggestion>,
) -> Option<Suggestion> {
    match (amount, detailed) {
        (Some(amount), _) if amount.e_invoice => Some(amount),
        (Some(amount), Some(detailed)) if amount.value != detailed.value => None,
        (amount, detailed) => amount.or(detailed),
    }
}

/// A total that a person checked.
#[derive(Debug, Deserialize)]
pub struct Checked {
    pub id: String,
    pub total: String,
    pub currency: String,
    /// Only for an invoice without a number.
    #[serde(default)]
    pub number: Option<String>,
    #[serde(default)]
    pub date: Option<String>,
}

/// Saves the totals of invoices that still have none, and returns how many. Nothing is saved if one
/// of the values is not valid.
pub fn save(store: &Store, org: &str, checked: Vec<Checked>) -> Result<usize> {
    let credit_notes: HashSet<String> = store.read(|state| {
        let docs = state.documents.iter().filter(|doc| credit_note(doc));
        docs.map(|doc| doc.id.clone()).collect()
    });
    let mut values = HashMap::new();
    for Checked {
        id,
        total,
        currency,
        number,
        date,
    } in checked
    {
        let mut total = total.trim();
        if credit_notes.contains(&id) {
            total = total.trim_start_matches('-');
        }
        ensure!(
            !total.starts_with('-'),
            "Only a credit note can have a negative total. Change the type of the document first"
        );
        let details = Details::parse_patch(&json!({"fields": {"total": total}}))?;
        let exact = details.fields.get(&Field::Total).and_then(Option::as_ref);
        let amount: f64 = exact.context("Enter a total")?.parse()?;
        ensure!(amount.is_finite(), "Enter a total");
        ensure!(
            currency.len() == 3 && currency.bytes().all(|c| c.is_ascii_uppercase()),
            "The currency must have three uppercase letters, such as EUR"
        );
        let date = date.filter(|date| !date.is_empty());
        ensure!(
            date.as_ref()
                .is_none_or(|date| date.parse::<chrono::NaiveDate>().is_ok()),
            "The date must look like 2025-01-31"
        );
        values.insert(id, (details, amount, currency, number, date));
    }
    let count = store.update_documents(|state| {
        let mut count = 0;
        for doc in &mut state.documents {
            // Somebody can have saved another total since the list was opened.
            if doc.org_id != org || !missing(doc) {
                continue;
            }
            let Some((details, amount, currency, number, date)) = values.remove(&doc.id) else {
                continue;
            };
            doc.invoice_details.apply(details);
            doc.amount = Some(amount);
            doc.currency = Some(currency);
            let number = number.map(|number| number.trim().to_owned());
            if let Some(number) = number.filter(|_| doc.invoice_id.trim().is_empty()) {
                doc.invoice_id = number;
                doc.date = date.unwrap_or_else(|| std::mem::take(&mut doc.date));
            }
            count += 1;
        }
        count
    })?;
    store.rules_wanted.notify_one();
    Ok(count)
}

#[cfg(test)]
mod tests;
