//! Asks whether an uploaded, scanned or mailed document is an invoice or a credit note. A heading or
//! a negative total only leads to the question, because a "Gutschrift" can also be an invoice that
//! the customer writes for the supplier. The type is never changed without a person.
use crate::model::{DocStatus, Document, State};
use crate::pdf_text::{Extraction, PdfText, TextStatus};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Older documents, and those without any sign of a credit note, have none.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TypeCheck {
    /// The PDF text is not read yet.
    Waiting,
    /// Not every page could be read, and the rest shows no signs. This does not hold the document
    /// back, or nothing could be exported without the tools that read a PDF.
    Unread {
        /// The text of that time. The check runs again when it changes.
        text: String,
    },
    /// A person has to decide.
    Asked {
        signs: Vec<Sign>,
        /// Nothing was sent anywhere before the question.
        #[serde(default)]
        new: bool,
    },
    /// A person decided.
    Answered,
}

/// What looks like a credit note.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Sign {
    pub kind: SignKind,
    /// Missing if it is not printed on a page.
    pub page: Option<u32>,
    /// The printed words.
    pub text: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SignKind {
    Heading,
    NegativeTotal,
    /// The data of an e-invoice names the type.
    EInvoice,
}

/// Why a document may not leave BillCraft yet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Open {
    Waiting,
    Question,
}

impl Open {
    pub fn reason(self) -> &'static str {
        match self {
            Self::Waiting => {
                "BillCraft still reads the PDF text to check whether this is a credit note"
            }
            Self::Question => "Invoice or credit note? Answer this question in the document first",
        }
    }
}

pub fn open(doc: &Document) -> Option<Open> {
    if doc.doc_type != "invoice" {
        return None;
    }
    match doc.type_check {
        Some(TypeCheck::Waiting) => Some(Open::Waiting),
        Some(TypeCheck::Asked { .. }) => Some(Open::Question),
        _ => None,
    }
}

/// Uploads, scans and emails are saved as invoices without knowing it.
fn assumed(doc: &Document) -> bool {
    doc.doc_type == "invoice" && matches!(doc.provider.as_str(), "local" | "scan" | "email")
}

/// Holds a new document back until `settle_now` has seen its text.
pub fn at_intake(doc: &mut Document) {
    if assumed(doc) && doc.type_check.is_none() {
        doc.type_check = Some(TypeCheck::Waiting);
    }
}

/// The signs of a credit note in the text, the data and the known total of a document.
fn signs(read: &Extraction, total: Option<f64>) -> Vec<Sign> {
    let mut found = Vec::new();
    let data = read.e_invoice.as_ref().and_then(|read| read.data());
    if data.is_some_and(|data| data.kind == crate::einvoice::Kind::CreditNote) {
        found.push(Sign {
            kind: SignKind::EInvoice,
            page: None,
            text: String::new(),
        });
    }
    found.extend(heading(&read.text));
    let negative = |amount: &str| {
        amount.starts_with('-') && amount.bytes().any(|byte| matches!(byte, b'1'..=b'9'))
    };
    let printed = crate::payment::invoice::printed_total(read);
    let known = data.and_then(|data| data.total.clone());
    let known = known
        .into_iter()
        .chain(total.map(|total| total.to_string()));
    if let Some(printed) = printed.filter(|printed| negative(&printed.value)) {
        found.push(Sign {
            kind: SignKind::NegativeTotal,
            page: Some(printed.evidence.page),
            text: shortened(&printed.evidence.quote),
        });
    } else if let Some(total) = known.into_iter().find(|total| negative(total)) {
        found.push(Sign {
            kind: SignKind::NegativeTotal,
            page: None,
            text: total,
        });
    }
    found
}

/// The title of a credit note on the first page. Later pages can list credit notes, for example in
/// a statement.
fn heading(text: &str) -> Option<Sign> {
    let page = text.split('\u{c}').next()?;
    let mut invoice = false;
    let lines = page.lines().filter(|line| !line.trim().is_empty());
    for (index, line) in lines.enumerate() {
        let cells: Vec<&str> = line
            .split("  ")
            .map(str::trim)
            .filter(|cell| !cell.is_empty())
            .collect();
        let title = cells.iter().find(|cell| {
            // Some layouts print "G U T S C H R I F T".
            let letters: Vec<&str> = cell.split(' ').collect();
            let spaced = letters.len() > 4 && letters.iter().all(|part| part.chars().count() == 1);
            crate::payment::invoice::credit_note_heading(cell)
                || spaced && crate::payment::invoice::credit_note_heading(&letters.concat())
        });
        // Below the title of an invoice, it can be an entry of a list.
        let title = title.filter(|_| !invoice || (cells.len() == 1 && index < 30));
        if let Some(title) = title {
            return Some(Sign {
                kind: SignKind::Heading,
                page: Some(1),
                text: shortened(title),
            });
        }
        invoice |= cells
            .iter()
            .any(|cell| crate::mail_check::invoice_title(cell));
    }
    None
}

fn shortened(line: &str) -> String {
    let words: Vec<&str> = line.split_whitespace().collect();
    words.join(" ").chars().take(200).collect()
}

/// The result for a document. `None` if nothing changes.
fn check(doc: &Document, text: &PdfText) -> Option<Option<TypeCheck>> {
    let PdfText::Read(read) = text else {
        return None;
    };
    let complete = matches!(read.status, TextStatus::Extracted | TextStatus::Empty);
    let fingerprint = crate::rules::text_fingerprint(text);
    if matches!(&doc.type_check, Some(TypeCheck::Unread { text }) if *text == fingerprint) {
        return None;
    }
    let signs = signs(read, doc.amount);
    Some(if !signs.is_empty() {
        let new = doc.type_check == Some(TypeCheck::Waiting);
        Some(TypeCheck::Asked { signs, new })
    } else if complete {
        None
    } else {
        Some(TypeCheck::Unread { text: fingerprint })
    })
}

fn unsettled(doc: &Document) -> bool {
    let check = &doc.type_check;
    matches!(check, Some(TypeCheck::Waiting | TypeCheck::Unread { .. }))
}

/// Check the documents whose text was read. Runs whenever text is saved, before the tagging rules
/// and the check of email attachments, so that an export never overtakes the question.
pub fn settle_now(app: &crate::runner::App) {
    match settle(&app.store) {
        Ok(released) if released > 0 => {
            crate::web::requeue_unblocked(app);
        }
        Ok(_) => {}
        Err(error) => eprintln!("Could not save the check for credit notes: {error:#}"),
    }
}

/// Returns how many documents are not held back any more.
pub fn settle(store: &crate::store::Store) -> anyhow::Result<usize> {
    Ok(run(store, unsettled)?.0)
}

/// How many documents were checked on request.
#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Requested {
    pub checked: usize,
    pub questions: usize,
    /// The text could not be read, or not completely.
    pub unread: usize,
}

/// Check the accepted documents from before this check. Only those with signs are held back.
pub fn check_older(store: &crate::store::Store, org: &str) -> anyhow::Result<Requested> {
    let wanted = |doc: &Document| {
        doc.org_id == org
            && doc.deleted_at.is_none()
            && doc.status == DocStatus::Accepted
            && assumed(doc)
            && doc.type_check.is_none()
    };
    Ok(run(store, wanted)?.1)
}

fn run(
    store: &crate::store::Store,
    wanted: impl Fn(&Document) -> bool,
) -> anyhow::Result<(usize, Requested)> {
    let docs: Vec<Document> = store.read(|state| {
        state
            .documents
            .iter()
            .filter(|doc| wanted(doc))
            .cloned()
            .collect()
    });
    let mut requested = Requested::default();
    let mut results = HashMap::new();
    for doc in docs {
        let text = match store.pdf_text(&doc) {
            Ok(text) => text,
            Err(error) => {
                eprintln!("Could not read PDF text to check for a credit note: {error:#}");
                PdfText::Pending
            }
        };
        let Some(result) = check(&doc, &text) else {
            requested.unread += 1;
            continue;
        };
        match &result {
            Some(TypeCheck::Asked { .. }) => requested.questions += 1,
            Some(_) => requested.unread += 1,
            None => {}
        }
        requested.checked += 1;
        if result != doc.type_check {
            results.insert(doc.id, result);
        }
    }
    if results.is_empty() {
        return Ok((0, requested));
    }
    let released = store.update_documents(|state| save(state, results, &wanted))?;
    Ok((released, requested))
}

fn save(
    state: &mut State,
    mut results: HashMap<String, Option<TypeCheck>>,
    wanted: &impl Fn(&Document) -> bool,
) -> usize {
    let mut released = 0;
    // A person may have decided in the meantime.
    for doc in state.documents.iter_mut().filter(|doc| wanted(doc)) {
        if let Some(result) = results.remove(&doc.id) {
            let held = open(doc).is_some();
            doc.type_check = result;
            released += usize::from(held && open(doc).is_none());
        }
    }
    released
}

/// A person chose the type. Returns whether the automatic export may start only now.
pub fn answer(doc: &mut Document, doc_type: &str) -> bool {
    let new = matches!(
        doc.type_check,
        Some(TypeCheck::Waiting | TypeCheck::Asked { new: true, .. })
    );
    doc.doc_type = doc_type.into();
    doc.type_check = Some(TypeCheck::Answered);
    // The destination may not take this type.
    if doc_type != "invoice" {
        doc.exports
            .retain(|_, export| export.status != crate::runner::BLOCKED);
    }
    new && doc.status == DocStatus::Accepted
}

#[cfg(test)]
mod tests;
