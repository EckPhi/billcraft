//! What the bank data says about an invoice or a booking. It is calculated for each request, so it
//! never outlives the evidence. Anything that is not proven is unknown.
use super::amount::Exact;
use super::storage::{self, Account, Confirmation, Filter, Known, Read};
use crate::financial::contract::{
    Allocation, BankStatus, BankTransaction, DateRange, InvoiceKind, Money, Scope,
};
use crate::financial::link::{Link, Settled, State};
use chrono::NaiveDate;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

const HOUR: i64 = 3600;
const DAY: i64 = 24 * HOUR;

/// Recent months change often, and old ones rarely do.
pub(super) fn interval(month: NaiveDate, today: NaiveDate) -> i64 {
    match (today - month).num_days() {
        ..=75 => HOUR,
        76..=215 => DAY,
        _ => 7 * DAY,
    }
}

fn stale(read: &Read, now: i64, today: NaiveDate) -> bool {
    let limit = (3 * interval(read.month, today)).max(2 * DAY);
    read.observed().is_some_and(|at| at + limit < now)
}

/// How far the imported data of an account can be trusted.
pub(super) struct Feed {
    pub account: Account,
    pub reads: Vec<Read>,
    pub confirmations: Vec<Confirmation>,
}

impl Feed {
    pub fn all(db: &Connection, scope: &Scope) -> rusqlite::Result<Vec<Self>> {
        let confirmations = storage::confirmations(db, scope)?;
        storage::accounts(db, scope)?
            .into_iter()
            .map(|account| {
                Ok(Self {
                    reads: storage::windows(db, scope, &account.id)?,
                    confirmations: confirmations
                        .iter()
                        .filter(|entry| entry.account == account.id)
                        .cloned()
                        .collect(),
                    account,
                })
            })
            .collect()
    }

    /// Every month was read at least once.
    pub fn imported(&self) -> bool {
        !self.reads.is_empty() && self.reads.iter().all(|read| read.refreshed.is_some())
    }

    /// The oldest data of all months that were read, so nothing is older than this.
    pub fn observed(&self) -> Option<i64> {
        self.reads.iter().filter_map(Read::observed).min()
    }

    pub fn stale(&self, now: i64, today: NaiveDate) -> bool {
        self.reads.iter().any(|read| stale(read, now, today))
    }

    pub fn gap(&self, month: DateRange, now: i64, today: NaiveDate) -> Option<Gap> {
        let read = self
            .reads
            .iter()
            .find(|read| read.month == month.from && read.refreshed.is_some());
        let Some(read) = read else {
            return Some(Gap::NotImported);
        };
        let complete = self
            .covered_through(month.from)
            .is_some_and(|day| day >= month.through);
        if !complete {
            return Some(Gap::Incomplete);
        }
        stale(read, now, today).then_some(Gap::Stale)
    }

    /// The last day up to which the account is known to be complete, without a gap since `from`.
    pub fn covered_through(&self, from: NaiveDate) -> Option<NaiveDate> {
        // Bookings before the start are deleted, while the coverage stays until the next read.
        if from < self.account.start {
            return None;
        }
        let mut next = from;
        for (from, through) in self.complete() {
            if from <= next && through >= next {
                next = through.succ_opt()?;
            }
        }
        (next > from).then(|| next.pred_opt()).flatten()
    }

    /// Whether bookings are missing between `from` and the latest day that is known to be complete.
    pub fn interrupted(&self, from: NaiveDate) -> bool {
        self.covered_through(from)
            < self
                .complete()
                .into_iter()
                .map(|(_, through)| through)
                .max()
    }

    /// The periods that are known to be complete, the earliest first.
    fn complete(&self) -> Vec<(NaiveDate, NaiveDate)> {
        let mut periods = Vec::new();
        for read in &self.reads {
            let (Some(coverage), Some(observed)) = (&read.coverage, read.observed()) else {
                continue;
            };
            periods.extend(
                coverage
                    .intervals
                    .iter()
                    .map(|part| (part.from, part.through)),
            );
            // A person can only vouch for bookings that the ERP observed after the confirmation.
            for entry in &self.confirmations {
                if observed >= entry.confirmed_at.timestamp() {
                    periods.push((
                        entry.period.from.max(coverage.dates.from),
                        entry.period.through.min(coverage.dates.through),
                    ));
                }
            }
        }
        periods.retain(|(from, through)| from <= through);
        periods.sort_unstable();
        periods
    }
}

/// Why the bookings of a month may be incomplete.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Gap {
    /// The month was never read, or the account starts later.
    NotImported,
    /// The ERP does not confirm that all bookings of the month are there.
    Incomplete,
    /// All bookings were there, but the last check is too long ago.
    Stale,
}

/// Whether an allocation proves a payment.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Standing {
    Confirmed,
    Reversed,
    Retracted,
    /// The ERP stopped reporting the allocation or its booking.
    Missing,
    /// The booking of the allocation was never reported.
    Unverified,
    /// The allocation contradicts its booking.
    Mismatched,
}

pub(super) fn booking_standing(booking: &Known<BankTransaction>) -> Standing {
    match booking.item.status {
        BankStatus::Retracted => Standing::Retracted,
        BankStatus::Reversed => Standing::Reversed,
        BankStatus::Confirmed if booking.reversed => Standing::Reversed,
        BankStatus::Confirmed if booking.missing => Standing::Missing,
        BankStatus::Confirmed => Standing::Confirmed,
    }
}

/// The confirmed part of a booking, or `None` if its allocations contradict it.
pub(super) fn allocated(
    booking: &BankTransaction,
    allocations: &[Known<Allocation>],
) -> Option<Exact> {
    let total = Exact::of(&booking.amount)?;
    let mut sum = Exact::ZERO;
    for known in allocations {
        let item = &known.item;
        if item.status != BankStatus::Confirmed || known.reversed || known.missing {
            continue;
        }
        if item.booking_date != booking.booking_date
            || item.bank_amount.currency != booking.amount.currency
        {
            return None;
        }
        let part = Exact::of(&item.bank_amount)?;
        // An opposite part would hide that the others exceed the booking.
        if part.sign() != Ordering::Equal && part.sign() != total.sign() {
            return None;
        }
        sum = sum.plus(part)?;
    }
    (sum.abs().compare(total.abs())? != Ordering::Greater).then_some(sum)
}

fn standing(
    allocation: &Known<Allocation>,
    booking: Option<&Known<BankTransaction>>,
    siblings: &[Known<Allocation>],
) -> Standing {
    match allocation.item.status {
        BankStatus::Retracted => return Standing::Retracted,
        BankStatus::Reversed => return Standing::Reversed,
        BankStatus::Confirmed if allocation.reversed => return Standing::Reversed,
        BankStatus::Confirmed if allocation.missing => return Standing::Missing,
        BankStatus::Confirmed => {}
    }
    let Some(booking) = booking else {
        return Standing::Unverified;
    };
    match booking_standing(booking) {
        Standing::Confirmed if allocated(&booking.item, siblings).is_none() => Standing::Mismatched,
        standing => standing,
    }
}

/// An allocation of an invoice with its booking.
pub(super) struct Payment {
    pub allocation: Allocation,
    pub booking: Option<BankTransaction>,
    pub standing: Standing,
}

impl Payment {
    /// What the allocation pays in the invoice's currency. Refunds are negative.
    pub fn amount(&self, currency: &str) -> Option<Exact> {
        let allocation = &self.allocation;
        [
            allocation.invoice_amount.as_ref(),
            Some(&allocation.bank_amount),
        ]
        .into_iter()
        .flatten()
        .find(|money| money.currency == currency)
        .and_then(Exact::of)
        .map(Exact::negated)
    }
}

/// Every reported payment of an ERP record, or refund of a credit note. Only those with a confirmed
/// standing prove a booking date, so exports must ignore all others. `kind` is what the ERP says
/// that the record is, if that is known.
pub(super) fn payments(
    db: &Connection,
    scope: &Scope,
    invoice: &str,
    kind: Option<InvoiceKind>,
) -> rusqlite::Result<Vec<Payment>> {
    storage::facts::<Allocation>(db, scope, Filter::Invoice(invoice))?
        .into_iter()
        .map(|allocation| payment(db, scope, allocation, kind))
        .collect()
}

/// One reported payment. See [`payments`].
pub(super) fn payment(
    db: &Connection,
    scope: &Scope,
    allocation: Known<Allocation>,
    kind: Option<InvoiceKind>,
) -> rusqlite::Result<Payment> {
    let record = &allocation.item.transaction;
    let account = record.account.as_deref().unwrap_or_default();
    let booking =
        storage::facts::<BankTransaction>(db, scope, Filter::Record(account, &record.id))?.pop();
    let siblings = storage::facts(db, scope, Filter::Transaction(account, &record.id))?;
    let mut standing = standing(&allocation, booking.as_ref(), &siblings);
    // The ERP cannot mean this record with both answers.
    if standing == Standing::Confirmed && kind.is_some_and(|kind| kind != allocation.item.kind) {
        standing = Standing::Mismatched;
    }
    Ok(Payment {
        standing,
        booking: booking.map(|booking| booking.item),
        allocation: allocation.item,
    })
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    Unpaid,
    Partial,
    Paid,
    Overpaid,
    /// Credit notes or write-offs cover everything, so nothing is left to pay.
    Credited,
    /// The supplier still has to refund a credit note, or to settle it with an invoice.
    Open,
    PartlyRefunded,
    /// Refunds cover everything that is not assigned to invoices.
    Refunded,
    /// All of a credit note is assigned to invoices, so no money comes in.
    Assigned,
    Unknown,
}

impl Status {
    /// What a status of an invoice means for a credit note. More refunded than credited is a
    /// contradiction.
    fn for_credit_note(self) -> Result<Self, Doubt> {
        match self {
            Self::Unpaid => Ok(Self::Open),
            Self::Partial => Ok(Self::PartlyRefunded),
            Self::Paid => Ok(Self::Refunded),
            Self::Credited => Ok(Self::Assigned),
            Self::Overpaid => Err(Doubt::Mismatch),
            other => Ok(other),
        }
    }
}

/// Why the status is unknown.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Doubt {
    NotLinked,
    NotPosted,
    /// The ERP does not report what is open of a credit note. Older adapters also leave out its
    /// refunds, so this says nothing about them.
    CreditNote,
    /// The first import is not complete.
    NotImported,
    Stale,
    /// The ERP does not report the invoice's total, or neither its open amount nor a payment.
    NoAmounts,
    NoLongerReported,
    Mismatch,
    Currency,
    /// Only the ERP knows about a payment. It may still be on its way.
    Unconfirmed,
    /// No payment was found, but bookings could be missing.
    Coverage,
}

/// What is known about the payment of an invoice, or the refund of a credit note.
#[derive(Default)]
pub(super) struct Verdict {
    pub doubt: Option<Doubt>,
    pub status: Option<Status>,
    /// Refunded, for a credit note.
    pub paid: Option<Money>,
    pub remaining: Option<Money>,
    /// Paid according to the ERP, but not confirmed by a booking.
    pub pending: Option<Money>,
    pub covered_through: Option<NaiveDate>,
    /// Later bookings are known, but not all bookings before them.
    pub interrupted: bool,
}

pub(super) fn verdict(
    link: Option<&Link>,
    date: Option<NaiveDate>,
    payments: &[Payment],
    feeds: &[Feed],
    now: i64,
    today: NaiveDate,
) -> Verdict {
    let covered = date.and_then(|date| {
        let days: Option<Vec<_>> = feeds
            .iter()
            .map(|feed| feed.covered_through(date))
            .collect();
        days?.into_iter().min()
    });
    let mut verdict = Verdict {
        covered_through: covered,
        interrupted: date.is_none_or(|date| feeds.iter().any(|feed| feed.interrupted(date))),
        ..Default::default()
    };
    verdict.status = match judge(link, payments, feeds, now, today, &mut verdict) {
        Ok(status) => Some(status),
        Err(doubt) => {
            verdict.doubt = Some(doubt);
            None
        }
    };
    verdict
}

fn judge(
    link: Option<&Link>,
    payments: &[Payment],
    feeds: &[Feed],
    now: i64,
    today: NaiveDate,
    verdict: &mut Verdict,
) -> Result<Status, Doubt> {
    let link = link.ok_or(Doubt::NotLinked)?;
    if link.state != State::Posted {
        return Err(Doubt::NotPosted);
    }
    let settled = link.settled.as_ref().ok_or(Doubt::NoAmounts)?;
    match settled.kind {
        InvoiceKind::Invoice => compare(settled, payments, feeds, now, today, verdict),
        InvoiceKind::CreditNote => {
            compare(settled, payments, feeds, now, today, verdict)?.for_credit_note()
        }
    }
}

/// Compares the total with the bookings and the open amount in the ERP. A credit note follows the
/// same rules as an invoice, with the money in the other direction.
fn compare(
    settled: &Settled,
    payments: &[Payment],
    feeds: &[Feed],
    now: i64,
    today: NaiveDate,
    verdict: &mut Verdict,
) -> Result<Status, Doubt> {
    let credit_note = settled.kind == InvoiceKind::CreditNote;
    let total = &settled.total;
    let exact = |money| Exact::of(money).ok_or(Doubt::Mismatch);
    let mut paid = Exact::ZERO;
    let mut confirmed = 0;
    for payment in payments {
        match payment.standing {
            Standing::Confirmed => {}
            Standing::Reversed | Standing::Retracted => continue,
            Standing::Missing | Standing::Unverified => return Err(Doubt::NoLongerReported),
            Standing::Mismatched => return Err(Doubt::Mismatch),
        }
        let amount = payment.amount(&total.currency).ok_or(Doubt::Currency)?;
        let amount = if credit_note {
            amount.negated()
        } else {
            amount
        };
        paid = paid.plus(amount).ok_or(Doubt::Mismatch)?;
        confirmed += 1;
    }
    let show = |amount: Exact| amount.money(&total.currency, total.scale);
    verdict.paid = show(paid);
    let current = || {
        if !feeds.iter().all(Feed::imported) {
            return Err(Doubt::NotImported);
        }
        if feeds.iter().any(|feed| feed.stale(now, today)) {
            return Err(Doubt::Stale);
        }
        Ok(())
    };
    let Some(settlement) = &settled.settlement else {
        // The rest can be a discount, a credit or still open. Without any payment, the ERP could
        // know one that no booking confirms, so this must not become "unpaid".
        if paid.sign() != Ordering::Greater {
            if credit_note {
                // The adapter may not report refunds at all, so not even zero is known.
                verdict.paid = None;
                return Err(Doubt::CreditNote);
            }
            return Err(Doubt::NoAmounts);
        }
        current()?;
        return match paid.compare(exact(total)?).ok_or(Doubt::Mismatch)? {
            Ordering::Less => Ok(Status::Partial),
            Ordering::Equal => Ok(Status::Paid),
            Ordering::Greater => Ok(Status::Overpaid),
        };
    };
    let payable = exact(total)?
        .minus(exact(&settlement.credited)?)
        .ok_or(Doubt::Mismatch)?;
    let remaining = payable.minus(paid).ok_or(Doubt::Mismatch)?;
    verdict.remaining = show(remaining);
    let open = exact(&settlement.open)?;
    let pending = remaining.minus(open).ok_or(Doubt::Mismatch)?;
    if remaining.sign() == Ordering::Greater && pending.sign() == Ordering::Greater {
        verdict.pending = show(pending);
    }
    current()?;
    // The ERP considers more open than the bookings leave, or more was refunded than paid.
    if pending.sign() == Ordering::Less && open.sign() == Ordering::Greater
        || paid.sign() == Ordering::Less
    {
        return Err(Doubt::Mismatch);
    }
    Ok(match (paid.sign(), remaining.sign()) {
        (Ordering::Equal, Ordering::Equal) if confirmed == 0 => Status::Credited,
        (_, Ordering::Equal) => Status::Paid,
        (_, Ordering::Less) if paid.sign() == Ordering::Greater => Status::Overpaid,
        (_, Ordering::Less) => return Err(Doubt::Mismatch),
        (Ordering::Greater, _) => Status::Partial,
        // "Unpaid" could lead to a second payment.
        _ if pending.sign() == Ordering::Greater => return Err(Doubt::Unconfirmed),
        _ if verdict.covered_through.is_none() || verdict.interrupted => {
            return Err(Doubt::Coverage)
        }
        _ => Status::Unpaid,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::financial::bank::Coverage;
    use crate::financial::contract::CoverageState;
    use chrono::{DateTime, Utc};

    fn day(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    fn range(from: &str, through: &str) -> DateRange {
        DateRange {
            from: day(from),
            through: day(through),
        }
    }

    fn read(dates: DateRange, intervals: Vec<DateRange>, refreshed: i64) -> Read {
        Read {
            month: dates.from,
            refreshed: Some(refreshed),
            coverage: Some(Coverage {
                dates,
                state: CoverageState::Partial,
                intervals,
                source: None,
                last_successful_at: None,
            }),
            problem: None,
        }
    }

    #[test]
    fn coverage_stops_at_the_first_gap_and_needs_a_read_after_a_confirmation() {
        let november = range("2026-11-01", "2026-11-30");
        let december = range("2026-12-01", "2026-12-20");
        let mut feed = Feed {
            account: Account {
                id: "a".into(),
                label: "A".into(),
                detail: None,
                start: november.from,
            },
            reads: vec![
                read(november, vec![november], 100),
                read(december, vec![range("2026-12-05", "2026-12-10")], 100),
            ],
            confirmations: vec![],
        };
        assert_eq!(
            feed.covered_through(day("2026-11-10")),
            Some(november.through)
        );
        assert_eq!(feed.covered_through(day("2026-10-31")), None);
        assert_eq!(feed.covered_through(day("2026-12-02")), None);
        // Bookings from 1 to 4 December can be missing.
        assert!(feed.interrupted(day("2026-11-10")));
        assert!(!feed.interrupted(day("2026-12-05")));
        // The confirmation joins the reported parts, but not beyond what was read.
        feed.confirmations.push(Confirmation {
            id: "c".into(),
            account: "a".into(),
            period: range("2026-12-01", "2026-12-31"),
            note: "Compared with the statement".into(),
            confirmed_at: DateTime::<Utc>::from_timestamp(200, 0).unwrap(),
        });
        assert_eq!(
            feed.covered_through(day("2026-11-10")),
            Some(november.through)
        );
        // An answer from later does not help if its data is from before.
        feed.reads[1].refreshed = Some(200);
        let source = |at| DateTime::<Utc>::from_timestamp(at, 0);
        feed.reads[1].coverage.as_mut().unwrap().last_successful_at = source(199);
        assert_eq!(
            feed.covered_through(day("2026-11-10")),
            Some(november.through)
        );
        feed.reads[1].coverage.as_mut().unwrap().last_successful_at = source(200);
        assert_eq!(
            feed.covered_through(day("2026-11-10")),
            Some(december.through)
        );
    }

    #[test]
    fn old_months_are_read_less_often_and_go_stale_later() {
        let today = day("2026-12-20");
        let month = |from: &str| read(range(from, from), vec![], 0);
        assert_eq!(interval(day("2026-12-01"), today), HOUR);
        assert_eq!(interval(day("2026-08-01"), today), DAY);
        assert_eq!(interval(day("2025-08-01"), today), 7 * DAY);
        assert!(!stale(&month("2026-12-01"), 2 * DAY, today));
        assert!(stale(&month("2026-12-01"), 2 * DAY + 1, today));
        assert!(!stale(&month("2025-08-01"), 20 * DAY, today));
        assert!(stale(&month("2025-08-01"), 22 * DAY, today));
    }
}
