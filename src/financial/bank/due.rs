//! What is still to pay of an invoice, for its payment code. It only stops a payment that the ERP or
//! the bank speaks against, and leaves everything unknown to the person who pays.
use super::*;
use crate::financial::link::State as Posting;

#[derive(Default)]
pub struct Due {
    /// Why nothing should be paid now.
    pub stop: Option<&'static str>,
    /// Nothing is left to pay, or never was. Otherwise `stop` is something to clear up.
    pub settled: bool,
    /// What the ERP still has open.
    pub open: Option<Money>,
    /// The total in the ERP, if it reports what is open.
    pub total: Option<Money>,
    /// A part is settled already.
    pub part: bool,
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

const UNCLEAR: &str = "What the ERP says about a payment is not clear. Check it there first.";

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
        (.., Some(Doubt::Mismatch | Doubt::NoLongerReported | Doubt::Currency)) => Some(UNCLEAR),
        _ => None,
    };
    if due.stop.is_some() {
        due.settled = due.stop != Some(UNCLEAR);
        return due;
    }
    let exact = |money: Option<&Money>| money.and_then(Exact::of);
    let above = |a: Exact, b: Exact| a.compare(b) == Some(Ordering::Greater);
    let paid = exact(view.and_then(|view| view.paid.as_ref()));
    let settled = link.and_then(|link| link.settled.as_ref());
    if let Some((settled, settlement)) =
        settled.and_then(|settled| Some((settled, settled.settlement.as_ref()?)))
    {
        let open = exact(Some(&settlement.open)).filter(|open| above(*open, Exact::ZERO));
        // The bookings can know a payment that the open amount does not have yet. This must also
        // count while the bank data is old, although the status is unknown then.
        let left = exact(view.and_then(|view| view.remaining.as_ref()));
        due.stop = match (open, left) {
            (None, _) => Some("The ERP has nothing open for this invoice."),
            (Some(open), Some(left)) if above(open, left) => Some(UNCLEAR),
            _ => None,
        };
        due.settled = open.is_none();
        let total = exact(Some(&settled.total));
        due.part = open
            .zip(total)
            .is_none_or(|(open, total)| open.compare(total) != Some(Ordering::Equal));
        due.open = Some(settlement.open.clone());
        due.total = Some(settled.total.clone());
        return due;
    }
    // Without the amounts of the invoice, nobody added up its payments.
    let counts =
        |row: &PaymentRow| !matches!(row.standing, Standing::Reversed | Standing::Retracted);
    if paid.is_some_and(|paid| above(paid, Exact::ZERO)) {
        due.stop = Some("A part is paid, and the ERP does not report the open amount.");
    } else if paid.is_none() && view.is_some_and(|view| view.payments.iter().any(counts)) {
        due.stop = Some("The ERP has a payment for this invoice. Check it there first.");
    }
    due
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::financial::contract::Settlement;
    use crate::financial::link::Settled;

    fn eur(amount: &str) -> Money {
        Money {
            amount: amount.into(),
            currency: "EUR".into(),
            scale: 2,
        }
    }

    /// A posted invoice of 100 EUR.
    fn posted(open: Option<&str>) -> link::Link {
        let link = serde_json::json!({
            "document": "d", "record": "r", "number": "1", "url": null, "state": "posted",
            "revision": "1", "baseline": null, "basis": null, "edit": null, "kept": false,
            "hold": null, "checked_at": null, "problem": null, "dismissed": null,
        });
        let mut link: link::Link = serde_json::from_value(link).unwrap();
        link.settled = Some(Settled {
            kind: InvoiceKind::Invoice,
            total: eur("100.00"),
            settlement: open.map(|open| Settlement {
                open: eur(open),
                credited: eur("0.00"),
            }),
        });
        link
    }

    fn unknown(doubt: Doubt, paid: Option<&str>, remaining: Option<&str>) -> PaymentView {
        PaymentView {
            kind: InvoiceKind::Invoice,
            status: Status::Unknown,
            doubt: Some(doubt),
            total: Some(eur("100.00")),
            credited: None,
            paid: paid.map(eur),
            remaining: remaining.map(eur),
            pending: None,
            covered_through: None,
            observed_at: None,
            payments: vec![],
        }
    }

    #[test]
    fn a_known_payment_counts_even_if_the_bank_data_is_old() {
        for doubt in [Doubt::Stale, Doubt::NotImported] {
            let judged = |open, paid, remaining| {
                judge(
                    Some(&posted(Some(open))),
                    Some(&unknown(doubt, Some(paid), Some(remaining))),
                )
            };
            assert!(judged("100.00", "100.00", "0.00").stop.is_some());
            assert!(judged("100.00", "60.00", "40.00").stop.is_some());
            assert!(judged("70.00", "60.00", "40.00").stop.is_some());
            let part = judged("40.00", "60.00", "40.00");
            assert!(part.stop.is_none() && part.part);
            assert_eq!(part.open, Some(eur("40.00")));
            let all = judged("100.00", "0.00", "100.00");
            assert!(all.stop.is_none() && !all.part);
            assert_eq!(all.open, Some(eur("100.00")));
        }
    }

    #[test]
    fn a_reported_payment_counts_before_the_invoice_is_posted_again() {
        let mut link = posted(None);
        (link.state, link.settled) = (Posting::Draft, None);
        let mut view = unknown(Doubt::NotPosted, None, None);
        assert!(judge(Some(&link), Some(&view)).stop.is_none());
        for (standing, stops) in [
            (Standing::Confirmed, true),
            (Standing::Missing, true),
            (Standing::Reversed, false),
            (Standing::Retracted, false),
        ] {
            view.payments = vec![PaymentRow {
                account: "a".into(),
                transaction: "t".into(),
                allocation: "l".into(),
                booking_date: today(),
                value_date: None,
                bank_amount: eur("-100.00"),
                invoice_amount: None,
                standing,
                provider_status: String::new(),
                observed_at: Utc::now(),
                url: None,
            }];
            let stop = judge(Some(&link), Some(&view)).stop;
            assert_eq!(stop.is_some(), stops, "{standing:?}");
        }
    }
}
