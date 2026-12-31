//! Asks whether an uploaded, scanned or mailed document is an invoice or a credit note. A heading or
//! a negative total only leads to the question, because a "Gutschrift" can also be an invoice that
//! the customer writes for the supplier. The type is never changed without a person.
use crate::model::{Destination, DocStatus, Document, State};
use crate::pdf_text::{Extraction, PdfText, TextStatus};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::LazyLock;

/// Older documents, and those without any sign of a credit note, have none.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TypeCheck {
    /// The PDF text is not read yet.
    Waiting {
        /// An automatic export was asked for in the meantime.
        #[serde(default)]
        export: bool,
        /// The negative total from a website. The document has it without the minus.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        collected: Option<f64>,
    },
    /// Not every page could be read, and the rest shows no signs. This does not hold the document
    /// back, or nothing could be exported without the tools that read a PDF.
    Unread {
        /// The text of that time. The check runs again when it changes.
        text: String,
        /// An automatic export was asked for. It counts for a question that comes later.
        #[serde(default)]
        export: bool,
    },
    /// A person has to decide.
    Asked {
        signs: Vec<Sign>,
        /// An automatic export waits for the answer.
        #[serde(default)]
        export: bool,
    },
    /// A person decided.
    Answered {
        /// An automatic export was asked for. A change of the type starts it again, for the
        /// destinations that do not have the document yet.
        #[serde(default)]
        export: bool,
    },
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
        Some(TypeCheck::Waiting { .. }) => Some(Open::Waiting),
        Some(TypeCheck::Asked { .. }) => Some(Open::Question),
        _ => None,
    }
}

/// A person can still confirm the type, because the check found signs or is not complete.
pub fn undecided(doc: &Document) -> bool {
    matches!(&doc.type_check, Some(check) if !matches!(check, TypeCheck::Answered { .. }))
}

/// Uploads, scans and emails are saved as invoices without knowing it. A plugin can call every
/// document of a website an invoice. A type other than that was set on purpose.
fn assumed(doc: &Document) -> bool {
    doc.doc_type == "invoice"
}

fn waiting(collected: Option<f64>) -> TypeCheck {
    TypeCheck::Waiting {
        export: false,
        collected,
    }
}

/// A website calls the document an invoice, but shows a negative total.
pub fn contradiction(total: f64) -> TypeCheck {
    waiting(Some(total))
}

/// Holds a new document back until `settle_now` has seen its text.
pub fn at_intake(doc: &mut Document) {
    if assumed(doc) && doc.type_check.is_none() {
        doc.type_check = Some(waiting(None));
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
    let mut plain = read.clone();
    let lines = read.text.split('\n').map(plain_minus);
    plain.text = lines.collect::<Vec<_>>().join("\n");
    let printed = crate::payment::invoice::printed_total(&plain);
    let known = data.and_then(|data| data.total.clone());
    let known = known
        .into_iter()
        .chain(total.map(|total| total.to_string()));
    if let Some(printed) = printed.filter(|printed| negative(&printed.value)) {
        found.push(Sign {
            kind: SignKind::NegativeTotal,
            page: Some(printed.evidence.page),
            text: shortened(original(&read.text, &printed.evidence)),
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

/// An amount with cents, but not a date.
static AMOUNT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[^0-9.,/])-?[0-9]{1,3}(?:[.,'\x20]?[0-9]{3})*[.,][0-9]{2}(?:[^0-9.,/]|$)")
        .expect("amount in a row")
});

/// Other ways to print a negative amount: "($5.00)", "-$5.00" and "5,00-".
static NEGATIVE: LazyLock<[(Regex, &str); 3]> = LazyLock::new(|| {
    let rule = |pattern: &str| Regex::new(pattern).expect("negative amount");
    [
        (rule(r"\(\s*([$€£]?)\s*([0-9][0-9.,'\x20]*)\)"), "$1-$2"),
        (rule(r"-\s*([$€£]|\b[A-Z]{3}\s)\s*([0-9])"), "$1-$2"),
        (
            rule(r"(^|[\s$€£])([0-9][0-9.,']*[.,][0-9]{2})\s?-(\s|$)"),
            "$1-$2$3",
        ),
    ]
});

/// The line as the page prints it.
fn original<'a>(text: &'a str, found: &'a crate::payment::Evidence) -> &'a str {
    let page = text.split('\u{c}').nth(found.page as usize - 1);
    let mut lines = page.into_iter().flat_map(str::lines);
    lines
        .find(|line| plain_minus(line).trim() == found.quote.trim())
        .unwrap_or(&found.quote)
}

fn plain_minus(line: &str) -> String {
    let mut line = line.replace('\u{2212}', "-");
    for (pattern, plain) in &*NEGATIVE {
        line = pattern.replace_all(&line, *plain).into_owned();
    }
    line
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
        let entry = || index >= 30 || cells.iter().any(|cell| AMOUNT.is_match(cell));
        let title = title.filter(|_| !invoice || !entry());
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
    if matches!(&doc.type_check, Some(TypeCheck::Unread { text, .. }) if *text == fingerprint) {
        return None;
    }
    let total = match doc.type_check {
        Some(TypeCheck::Waiting {
            collected: Some(total),
            ..
        }) => Some(total),
        _ => doc.amount,
    };
    let signs = signs(read, total);
    Some(if !signs.is_empty() {
        Some(TypeCheck::Asked {
            signs,
            export: false,
        })
    } else if complete {
        None
    } else {
        Some(TypeCheck::Unread {
            text: fingerprint,
            export: false,
        })
    })
}

fn unsettled(doc: &Document) -> bool {
    let check = &doc.type_check;
    matches!(
        check,
        Some(TypeCheck::Waiting { .. } | TypeCheck::Unread { .. })
    )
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
    // Nothing is released before its number was compared.
    crate::same_invoice::settle(store)?;
    let wanted = |doc: &Document| wanted(doc) && !crate::same_invoice::unread(doc);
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
            let wanted = export(doc).is_some_and(|export| *export);
            doc.type_check = result;
            if let Some(export) = export(doc) {
                *export = wanted;
            }
            released += usize::from(held && open(doc).is_none());
        }
    }
    released
}

fn export(doc: &mut Document) -> Option<&mut bool> {
    match &mut doc.type_check {
        Some(
            TypeCheck::Waiting { export, .. }
            | TypeCheck::Unread { export, .. }
            | TypeCheck::Asked { export, .. }
            | TypeCheck::Answered { export },
        ) => Some(export),
        _ => None,
    }
}

/// Remembers that an automatic export came, because the type can still change. A destination that
/// only takes the other type has no record of that.
pub fn export_waits(store: &crate::store::Store, id: &str) {
    let missed = |doc: &Document| {
        doc.id == id
            && matches!(
                doc.type_check,
                Some(
                    TypeCheck::Waiting { export: false, .. }
                        | TypeCheck::Unread { export: false, .. }
                        | TypeCheck::Asked { export: false, .. }
                        | TypeCheck::Answered { export: false }
                )
            )
    };
    if !store.read(|state| state.documents.iter().any(missed)) {
        return;
    }
    let saved = store.update_documents(|state| {
        let mut docs = state.documents.iter_mut();
        if let Some(export) = docs.find(|doc| missed(doc)).and_then(export) {
            *export = true;
        }
    });
    if let Err(error) = saved {
        eprintln!("Could not save that an export waits for the type: {error:#}");
    }
}

/// A person chose the type. Returns whether an automatic export waited for the answer.
pub fn answer(doc: &mut Document, doc_type: &str, destinations: &[Destination]) -> bool {
    let waited = export(doc).is_some_and(|export| *export);
    doc.doc_type = doc_type.into();
    doc.type_check = Some(TypeCheck::Answered { export: waited });
    // The question is over. An export that waits for something else, such as a tag, stays, also
    // where the destination does not take this type, because the type can change again.
    doc.exports.retain(|id, export| {
        let question = [Open::Waiting, Open::Question]
            .iter()
            .any(|open| export.error.as_deref() == Some(open.reason()));
        let mut known = destinations.iter();
        !(waited && question && export.status == crate::runner::BLOCKED)
            || known
                .find(|dest| dest.id == *id)
                .is_none_or(|dest| crate::export::takes(dest, doc_type))
    });
    waited && doc.status == DocStatus::Accepted
}

#[cfg(test)]
mod tests;
