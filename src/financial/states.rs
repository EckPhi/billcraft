//! Where invoices stand in each ERP, in one answer for programs: sent, drafted, posted, settled, and
//! paid according to the bank. It only repeats what BillCraft already knows and asks no ERP.
use super::bank::{self, amount::Exact};
use super::contract::Money;
use super::link::{self, Link, State as Record};
use super::service::{plugin_name, scope, with_org, Error};
use super::{storage, transfer};
use crate::model::{DocStatus, Document};
use crate::store::Store;
use serde::Serialize;
use serde_json::{json, Value};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

#[derive(Serialize)]
pub struct States {
    bank_data: BankData,
    invoices: Vec<Invoice>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum BankData {
    Available,
    /// No bank account is selected, so nothing proves a payment.
    NotConnected,
    /// The sender may not see it.
    NotPermitted,
}

#[derive(Serialize)]
struct Invoice {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    vendor: String,
    invoice_number: String,
    date: String,
    erps: Vec<InErp>,
    /// What the bank bookings of the main ERP prove. `null` without bank data.
    bank: Option<Proof>,
}

#[derive(Serialize)]
struct InErp {
    connection: String,
    erp: String,
    copies: bool,
    state: Stage,
    /// The last transfer: `phase`, `error` and whether it still works.
    transfer: Option<Value>,
    record: Option<String>,
    url: Option<String>,
    /// When BillCraft last read the record.
    checked_at: Option<i64>,
    /// Whether the posted invoice is still open in the ERP. Credit notes and write-offs settle it as
    /// well, so this does not prove a payment.
    settlement: Option<Settlement>,
    total: Option<Money>,
    open: Option<Money>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Stage {
    NotSent,
    Sending,
    /// The transfer needs a person, or ended without a record.
    Stopped,
    Draft,
    Posted,
    Cancelled,
    Deleted,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Settlement {
    Open,
    PartlySettled,
    Settled,
    Overpaid,
}

#[derive(Serialize)]
struct Proof {
    status: bank::Status,
    doubt: Option<bank::Doubt>,
    remaining: Option<Money>,
}

fn settlement(total: &Money, open: &Money) -> Option<Settlement> {
    let (total, open) = (Exact::of(total)?, Exact::of(open)?);
    Some(match open.sign() {
        Ordering::Equal => Settlement::Settled,
        Ordering::Less => Settlement::Overpaid,
        Ordering::Greater if open.compare(total.abs())? == Ordering::Less => {
            Settlement::PartlySettled
        }
        Ordering::Greater => Settlement::Open,
    })
}

fn stage(link: Option<&Link>, transfer: Option<&Value>) -> Stage {
    match (link.map(|link| link.state), transfer) {
        (Some(Record::Draft), _) => Stage::Draft,
        (Some(Record::Posted), _) => Stage::Posted,
        (Some(Record::Cancelled), _) => Stage::Cancelled,
        // A new transfer can replace a deleted record.
        (Some(Record::Deleted), Some(transfer)) if transfer["working"] == true => Stage::Sending,
        (Some(Record::Deleted), Some(transfer))
            if transfer["record"].is_null() && transfer["update"] != true =>
        {
            Stage::Stopped
        }
        (Some(Record::Deleted), _) => Stage::Deleted,
        (None, None) => Stage::NotSent,
        (None, Some(transfer)) if transfer["working"] == true => Stage::Sending,
        (None, Some(transfer)) if transfer["record"].is_string() => Stage::Draft,
        (None, Some(_)) => Stage::Stopped,
    }
}

/// The states of these invoices, or of all accepted ones without IDs.
pub fn of(
    store: &Store,
    org: &str,
    ids: Option<&HashSet<String>>,
    with_bank: bool,
) -> Result<States, Error> {
    with_org(store, org, |state, db| {
        let wanted = |doc: &&Document| {
            doc.org_id == org
                && match ids {
                    Some(ids) => ids.contains(&doc.id),
                    None => {
                        doc.deleted_at.is_none()
                            && doc.status == DocStatus::Accepted
                            && !crate::test_invoices::held(doc)
                    }
                }
        };
        let mut invoices: Vec<_> = state
            .documents
            .iter()
            .filter(wanted)
            .map(|doc| Invoice {
                id: doc.id.clone(),
                kind: doc.doc_type.clone(),
                vendor: doc.vendor.clone(),
                invoice_number: doc.invoice_id.clone(),
                date: doc.date.clone(),
                erps: Vec::new(),
                bank: None,
            })
            .collect();
        if ids.is_some_and(|ids| ids.len() != invoices.len()) {
            return Err(Error::NotFound("Unknown invoice"));
        }
        for record in storage::used(db, org)? {
            let scope = scope(org, &record);
            let erp = plugin_name(state, org, &record.package);
            let links: HashMap<_, _> = link::storage::all(db, &scope, false)?
                .into_iter()
                .map(|link| (link.document.clone(), link))
                .collect();
            let jobs: HashMap<_, _> = transfer::storage::latest(db, &scope)?
                .into_iter()
                .map(|job| (job.document().to_owned(), job))
                .collect();
            for invoice in &mut invoices {
                let link = links.get(&invoice.id);
                let transfer = match jobs.get(&invoice.id) {
                    Some(job) => {
                        let available = transfer::available(state, db, job)?;
                        Some(json!(job.view(state, db, available)?))
                    }
                    None => None,
                };
                let settled = link.and_then(|link| link.settled.as_ref());
                let open = settled.and_then(|settled| Some(&settled.settlement.as_ref()?.open));
                invoice.erps.push(InErp {
                    connection: record.id.clone(),
                    erp: erp.clone(),
                    copies: record.copies,
                    state: stage(link, transfer.as_ref()),
                    record: link.map(|link| link.record.clone()),
                    url: link.and_then(|link| link.url.clone()),
                    checked_at: link.and_then(|link| link.checked_at),
                    settlement: settled
                        .zip(open)
                        .and_then(|(settled, open)| settlement(&settled.total, open)),
                    total: settled.map(|settled| settled.total.clone()),
                    open: open.cloned(),
                    transfer: transfer.map(|view| {
                        json!({"phase": view["phase"], "error": view["error"],
                            "working": view["working"], "paused": view["paused"]})
                    }),
                });
            }
        }
        let payments = match with_bank {
            true => bank::payments(state, db, org)?,
            false => None,
        };
        let bank_data = match &payments {
            _ if !with_bank => BankData::NotPermitted,
            Some(_) => BankData::Available,
            None => BankData::NotConnected,
        };
        let mut proofs: HashMap<_, _> = payments
            .into_iter()
            .flat_map(|payments| payments.invoices)
            .map(|found| {
                let proof = Proof {
                    status: found.status,
                    doubt: found.doubt,
                    remaining: found.remaining,
                };
                (found.document, proof)
            })
            .collect();
        for invoice in &mut invoices {
            invoice.bank = proofs.remove(&invoice.id);
        }
        Ok(States {
            bank_data,
            invoices,
        })
    })
}
