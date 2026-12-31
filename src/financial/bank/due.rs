//! What is still to pay of an invoice, for its payment code. It only stops a payment that the ERP or
//! the bank speaks against, and leaves everything unknown to the person who pays.
use super::*;
use crate::financial::link::State as Posting;

#[derive(Default)]
pub struct Due {
    /// Why nothing should be paid now.
    pub stop: Option<&'static str>,
    /// What the ERP still has open, if a part is settled.
    pub open: Option<Money>,
    pub status: Option<Status>,
    /// Why the status is unknown, if there is bank data.
    pub doubt: Option<Doubt>,
}

pub fn due(store: &Store, org: &str, doc: &Document) -> Result<Due, Error> {
    with_org(store, org, |_, db| {
        let Some(record) = crate::financial::storage::connection(db, org)? else {
            return Ok(Due::default());
        };
        let link = link::storage::get(db, &scope(org, &record), &doc.id)?;
        let view = payment_in(db, &record, org, doc)?;
        Ok(judge(link.as_ref(), view.as_ref()))
    })
}

fn judge(link: Option<&link::Link>, view: Option<&PaymentView>) -> Due {
    let status = view.map(|view| view.status);
    let mut due = Due {
        status: status.filter(|status| *status != Status::Unknown),
        doubt: view.and_then(|view| view.doubt),
        ..Default::default()
    };
    due.stop = match (link, due.status, due.doubt) {
        (Some(link), ..) if link.kind() == Some(InvoiceKind::CreditNote) => {
            Some("The ERP has this invoice as a credit note.")
        }
        (Some(link), ..) if link.state == Posting::Cancelled => {
            Some("The invoice is cancelled in the ERP.")
        }
        (_, Some(Status::Paid | Status::Overpaid), _) => Some("The invoice is paid."),
        (_, Some(Status::Credited), _) => Some("Credit notes cover the whole invoice."),
        (.., Some(Doubt::Mismatch | Doubt::NoLongerReported | Doubt::Currency)) => {
            Some("What the ERP says about a payment is not clear. Check it there first.")
        }
        _ => None,
    };
    let settled = link.and_then(|link| link.settled.as_ref());
    if due.stop.is_some() {
        return due;
    }
    if let Some((total, settlement)) =
        settled.and_then(|settled| Some((&settled.total, settled.settlement.as_ref()?)))
    {
        let open = &settlement.open;
        let less = || Exact::of(open)?.compare(Exact::of(total)?);
        if Exact::of(open).is_none_or(|open| open.sign() != Ordering::Greater) {
            due.stop = Some("The ERP has nothing open for this invoice.");
        } else if open.currency != total.currency || less() != Some(Ordering::Equal) {
            due.open = Some(open.clone());
        }
        return due;
    }
    let paid = view.and_then(|view| Exact::of(view.paid.as_ref()?));
    if paid.is_some_and(|paid| paid.sign() == Ordering::Greater) {
        due.stop = Some("A part is paid, and the ERP does not report the open amount.");
    }
    due
}
