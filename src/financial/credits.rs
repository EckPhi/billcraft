//! Which invoice a credit note belongs to. The document can name one, and an accountant can assign
//! the credit note in the ERP. These are two facts, and neither changes a status, amount or export.
use super::contract::{InvoiceKind, Money};
use super::service::{scope, with_org, Error};
use super::{link, same_invoice_number, storage};
use crate::invoice_details::Field;
use crate::model::{DocStatus, Document, State};
use crate::store::Store;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct CreditLinks {
    kind: InvoiceKind,
    /// The number of the invoice that the credit note names.
    named: Option<String>,
    /// How many invoices of the vendor have the named number. Only a single one is linked.
    matches: usize,
    items: Vec<CreditLink>,
}

/// An invoice of a credit note, or a credit note of an invoice.
#[derive(Debug, Serialize)]
struct CreditLink {
    /// Missing if BillCraft does not have it.
    document: Option<String>,
    status: Option<DocStatus>,
    number: Option<String>,
    /// Opens the ERP record.
    url: Option<String>,
    /// Whether the credit note names the number of the invoice.
    named: bool,
    /// What the ERP has assigned.
    assigned: Option<Money>,
}

impl CreditLink {
    fn named(doc: &Document) -> Self {
        Self {
            document: Some(doc.id.clone()),
            status: Some(doc.status.clone()),
            number: Some(number(doc)).filter(|number| !number.is_empty()),
            url: None,
            named: true,
            assigned: None,
        }
    }
}

fn number(doc: &Document) -> String {
    doc.invoice_id.trim().to_owned()
}

fn credited(doc: &Document) -> Option<&str> {
    let named = doc.invoice_details.fields.get(&Field::CreditedInvoice);
    let named = named?.as_deref()?.trim();
    (!named.is_empty()).then_some(named)
}

/// Documents of the same vendor that can be the other side.
fn others<'a>(
    state: &'a State,
    doc: &'a Document,
    kind: InvoiceKind,
) -> impl Iterator<Item = &'a Document> {
    state.documents.iter().filter(move |other| {
        other.org_id == doc.org_id
            && other.id != doc.id
            && doc.vendor_id.is_some()
            && other.vendor_id == doc.vendor_id
            && other.deleted_at.is_none()
            && other.status != DocStatus::Ignored
            && InvoiceKind::of(&other.doc_type) == Some(kind)
    })
}

/// The invoices with the number that this credit note names.
fn candidates<'a>(state: &'a State, credit: &'a Document) -> Vec<&'a Document> {
    let Some(named) = credited(credit) else {
        return Vec::new();
    };
    others(state, credit, InvoiceKind::Invoice)
        .filter(|invoice| same_invoice_number(&invoice.invoice_id, named))
        .collect()
}

pub fn links(store: &Store, org: &str, document: &str) -> Result<Option<CreditLinks>, Error> {
    with_org(store, org, |state, db| {
        let doc = state
            .documents
            .iter()
            .find(|doc| doc.id == document && doc.org_id == org)
            .ok_or(Error::NotFound("Unknown invoice"))?;
        let Some(kind) = InvoiceKind::of(&doc.doc_type) else {
            return Ok(None);
        };
        let mut view = CreditLinks {
            kind,
            named: None,
            matches: 0,
            items: Vec::new(),
        };
        if kind.is_invoice() {
            let credits = others(state, doc, InvoiceKind::CreditNote).filter(|credit| {
                matches!(candidates(state, credit).as_slice(), [only] if only.id == doc.id)
            });
            view.items = credits.map(CreditLink::named).collect();
        } else {
            let found = candidates(state, doc);
            view.named = credited(doc).map(str::to_owned);
            view.matches = found.len();
            if let [only] = found.as_slice() {
                view.items.push(CreditLink::named(only));
            }
        }
        let Some(record) = storage::connection(db, org)? else {
            return Ok(Some(view));
        };
        let scope = scope(org, &record);
        // After a change of the type, the ERP record can still be of the other kind.
        let assignments = link::storage::get(db, &scope, &doc.id)?
            .filter(|link| link.kind().is_none_or(|recorded| recorded == kind))
            .and_then(|link| link.assignments)
            .unwrap_or_default();
        for assignment in assignments {
            let known = link::storage::document(db, &scope, &assignment.record.id)?;
            let known = known.and_then(|id| {
                let mut documents = state.documents.iter();
                documents.find(|other| {
                    other.id == id && other.org_id == org && other.deleted_at.is_none()
                })
            });
            let same = |number: Option<&str>| {
                let assigned = assignment.number.as_deref();
                let pair = number.zip(assigned);
                pair.is_some_and(|(one, other)| same_invoice_number(one, other))
            };
            let listed = match known {
                Some(other) => {
                    let mut items = view.items.iter();
                    items.position(|item| item.document.as_ref() == Some(&other.id))
                }
                // Somebody may have entered the invoice in the ERP by hand. Its number shows that it
                // is the named one, unless that one has another record there.
                None => {
                    let mut found = Vec::new();
                    for (index, item) in view.items.iter().enumerate() {
                        let id = item.document.as_deref().filter(|_| item.assigned.is_none());
                        if let Some(id) = id.filter(|_| same(item.number.as_deref())) {
                            if link::storage::get(db, &scope, id)?.is_none() {
                                found.push(index);
                            }
                        }
                    }
                    match found.as_slice() {
                        [only] => Some(*only),
                        _ => None,
                    }
                }
            };
            if let Some(index) = listed {
                let item = &mut view.items[index];
                (item.assigned, item.url) = (Some(assignment.amount), assignment.url);
                continue;
            }
            // The named invoice may be missing or ignored here, but not in the ERP.
            let named = view.matches == 0
                && view.named.as_deref().is_some_and(|named| {
                    let own = known.map(|other| other.invoice_id.as_str());
                    same(Some(named)) || own.is_some_and(|own| same_invoice_number(own, named))
                });
            view.items.push(CreditLink {
                document: known.map(|other| other.id.clone()),
                status: known.map(|other| other.status.clone()),
                number: known
                    .map(number)
                    .filter(|number| !number.is_empty())
                    .or(assignment.number),
                url: assignment.url,
                named,
                assigned: Some(assignment.amount),
            });
        }
        Ok(Some(view))
    })
}
