//! Offers Auto Accept for a vendor whose last invoices a person accepted without a correction.
use super::{read, unsaved_ibans};
use crate::invoice_details::PaymentMethod;
use crate::model::{Acceptance, Destination, DocStatus, Document, State, Vendor};
use crate::payment::invoice::{FieldSource, FieldSources, FIELD_SOURCES};
use crate::store::Store;
use serde::Serialize;
use std::collections::{BTreeSet, HashMap};

/// So many invoices in a row show that BillCraft reads this vendor well.
const NEEDED: usize = 3;

/// Whether a person accepted exactly what BillCraft suggested. How it is paid may come from the
/// person, because the offer also remembers that for the vendor.
fn unchanged(doc: &Document) -> bool {
    let sources = doc.metadata.get(FIELD_SOURCES);
    let sources: FieldSources = sources
        .and_then(|sources| serde_json::from_value(sources.clone()).ok())
        .unwrap_or_default();
    let mut needed = ["invoice_id", "date", "amount", "currency"].iter();
    let read = needed.all(|name| sources.get(*name).is_some_and(|s| s.page().is_some()));
    let mut typed = sources
        .iter()
        .filter(|(name, source)| **source == FieldSource::Manual && *name != PAYMENT);
    let check = doc.email.as_ref().and_then(|email| email.check.as_ref());
    read && typed.next().is_none()
        && doc.doc_type == "invoice"
        && !doc.metadata.contains_key("invoice_ocr_reviewed")
        && !doc.metadata.contains_key(super::ROWS_REMOVED)
        && check.is_none_or(|check| !check.by_person)
        && crate::required::missing(doc).is_empty()
}

const PAYMENT: &str = "fields.payment_method";

/// The last invoices that a person accepted in the Inbox, for each vendor that gets the offer.
pub fn offers<'a>(state: &'a State, org: &str) -> HashMap<&'a str, Vec<&'a Document>> {
    let wanted = |vendor: &&Vendor| {
        vendor.org_id == org
            && vendor.acceptance == Acceptance::ManualReview
            && !vendor.auto_accept_declined
    };
    let vendors = state.vendors.iter().filter(wanted);
    let mut found: HashMap<&str, Vec<&Document>> = vendors
        .map(|vendor| (vendor.id.as_str(), Vec::new()))
        .collect();
    for doc in &state.documents {
        let list = doc.vendor_id.as_deref().and_then(|id| found.get_mut(id));
        let Some(list) = list.filter(|_| {
            doc.org_id == org
                && doc.email.is_some()
                && doc.status == DocStatus::Accepted
                && doc.accepted_by_person
                && doc.deleted_at.is_none()
        }) else {
            continue;
        };
        list.push(doc);
    }
    found.retain(|_, docs| {
        docs.sort_by(|a, b| (b.created_at, &b.id).cmp(&(a.created_at, &a.id)));
        docs.truncate(NEEDED);
        let numbers: BTreeSet<_> = docs.iter().map(|doc| doc.invoice_id.trim()).collect();
        let method = |doc: &&Document| doc.invoice_details.payment_method();
        numbers.len() == NEEDED
            && docs.iter().all(|doc| unchanged(doc))
            && docs.iter().all(|doc| method(doc) == method(&docs[0]))
    });
    found
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Invoice {
    pub id: String,
    pub number: String,
    pub date: String,
    pub total: Option<f64>,
    pub currency: Option<String>,
}

/// What people see before they turn Auto Accept on.
#[derive(Debug, PartialEq, Serialize)]
pub struct Offer {
    pub invoices: Vec<Invoice>,
    /// Printed on these invoices, but not saved for the vendor. Invoices with them would wait.
    pub new_ibans: Vec<String>,
    /// How the three invoices are paid, if it is not saved for the vendor.
    pub payment: Option<PaymentMethod>,
    /// The export destinations that get accepted invoices by themselves.
    pub destinations: Vec<String>,
    /// The ERP gets a draft by itself.
    pub erp: bool,
}

pub fn of(store: &Store, org: &str, vendor: &str) -> anyhow::Result<Option<Offer>> {
    let known = store.read(|state| {
        let docs = offers(state, org).remove(vendor)?;
        let docs: Vec<Document> = docs.into_iter().cloned().collect();
        let vendor = state.vendors.iter().find(|known| known.id == vendor)?;
        let automatic = state.destinations.iter().filter(|dest| {
            dest.org_id == org
                && dest.enabled
                && !dest.manual_only
                && dest.booking.is_none()
                && crate::export::takes(dest, "invoice")
        });
        let name = |dest: &Destination| {
            let named = Some(&dest.name).filter(|name| !name.is_empty());
            named.unwrap_or(&dest.kind).clone()
        };
        Some((docs, vendor.clone(), automatic.map(name).collect()))
    });
    let Some((docs, vendor, destinations)): Option<(Vec<Document>, Vendor, Vec<String>)> = known
    else {
        return Ok(None);
    };
    let mut new_ibans = BTreeSet::new();
    for doc in &docs {
        if let Some(found) = read(store, doc)? {
            new_ibans.extend(unsaved_ibans(&vendor, doc, &found));
        }
    }
    let erps = crate::financial::storage::used(&store.db.lock().unwrap(), org)?;
    let erp = erps.iter().any(|erp| erp.unattended);
    let payment = docs[0].invoice_details.payment_method();
    Ok(Some(Offer {
        invoices: docs
            .iter()
            .map(|doc| Invoice {
                id: doc.id.clone(),
                number: doc.invoice_id.clone(),
                date: doc.date.clone(),
                total: doc.amount,
                currency: doc.currency.clone(),
            })
            .collect(),
        new_ibans: new_ibans.into_iter().collect(),
        payment: payment.filter(|_| vendor.usual_payment != payment),
        destinations,
        erp,
    }))
}
