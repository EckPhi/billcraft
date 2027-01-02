//! Points out an invoice that costs much more than usual at its vendor. It is only a notice, and in
//! doubt there is none, because people stop to read warnings that are often wrong.
use crate::mail_check::Verdict;
use crate::missing_invoices::{unique, Entry};
use crate::model::{DocStatus, Document, Organization, State, Vendor};
use crate::tags::Catalog;
use chrono::{Months, NaiveDate};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Whether a vendor's invoices are compared.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PriceNotice {
    #[default]
    On,
    Off,
}

/// The threshold of a new organization.
pub const PERCENT: u16 = 30;
/// Fewer invoices do not show what is usual.
const NEEDED: usize = 3;
/// The latest invoices that count for what is usual.
const SHOWN: usize = 6;
/// The latest invoices that show whether the price is steady, or which prices there are. All of the
/// last year count, because a vendor can have many contracts.
const WINDOW: usize = 12;
/// The most invoices of a vendor to look at.
const LATEST: usize = 240;
/// Older invoices say nothing about the price today. Yearly ones need some years.
const MONTHS: u32 = 48;
/// Service periods with this ratio in days are of the same kind.
const SAME_PERIOD: f64 = 1.5;
/// Up to so many days, a service period is not longer than usual.
const MONTH: i64 = 45;
/// Amounts with this ratio can belong to one contract.
const SIMILAR: f64 = 1.3;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Notice {
    pub percent: u64,
    pub total: f64,
    pub usual: f64,
    pub difference: f64,
    pub currency: String,
    /// How many invoices show the usual amount.
    pub count: usize,
}

struct Price {
    /// A person accepted it. Nobody knows that for documents from before this notice.
    by_person: bool,
    entry: Entry,
    amount: f64,
    /// The length of the service period in days.
    days: Option<i64>,
}

impl Price {
    /// `None` if the document is not compared or a value is missing.
    fn of(catalog: &Catalog, doc: &Document) -> Option<Self> {
        let check = doc.email.as_ref().and_then(|email| email.check.as_ref());
        if doc.doc_type != "invoice"
            || doc.deleted_at.is_some()
            || crate::type_check::open(doc) == Some(crate::type_check::Open::Question)
            || doc.status == DocStatus::Pending
                && check.is_some_and(|check| check.verdict == Verdict::NotInvoice)
        {
            return None;
        }
        // Until the values are saved, what was read in the PDF counts.
        let read = doc
            .same_invoice
            .as_ref()
            .and_then(|same| same.read.as_ref());
        let unsaved = read.filter(|_| doc.invoice_id.trim().is_empty());
        let date = unsaved.and_then(|read| read.date.parse().ok());
        let number = unsaved.map_or(&doc.invoice_id, |read| &read.number);
        let period = doc.invoice_details.service_period().ok().flatten();
        let period = period.or(read.and_then(|read| read.period));
        let mut tags: Vec<_> = catalog
            .effective(&doc.org_id, &doc.tags)
            .into_iter()
            .map(|tag| tag.id.clone())
            .collect();
        tags.sort();
        let amount = doc.amount.or(read.and_then(|read| read.total))?;
        let currency = doc.currency.as_deref().filter(|code| !code.is_empty());
        let currency = currency.or(read.map(|read| read.currency.as_str()));
        (amount > 0.0).then_some(())?;
        let older = doc.same_invoice.as_ref().is_none_or(|same| same.older);
        Some(Self {
            by_person: doc.accepted_by_person || older && !doc.auto_accepted,
            entry: Entry {
                id: doc.id.clone(),
                date: date.or(doc.date.parse().ok())?,
                number: number.clone(),
                amount: Some(amount),
                currency: currency.unwrap_or_default().to_uppercase(),
                tags,
                source: doc.integration_id.as_ref().unwrap_or(&doc.provider).clone(),
            },
            amount,
            days: period.map(|(from, through)| (through - from).num_days() + 1),
        })
    }
}

/// The middle of sorted amounts.
fn median(sorted: &[f64]) -> f64 {
    let middle = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[middle]
    } else {
        (sorted[middle - 1] + sorted[middle]) / 2.0
    }
}

/// The usual days between the invoices with about the same price, by document. Contracts with other
/// prices have their own dates.
fn gaps<'a>(list: &[&'a Price]) -> HashMap<&'a str, f64> {
    let mut sorted = list.to_vec();
    sorted.sort_by(|a, b| a.amount.total_cmp(&b.amount));
    let mut found = HashMap::new();
    for group in sorted.chunk_by(|a, b| b.amount < a.amount * SIMILAR) {
        let mut dates: Vec<_> = group.iter().map(|other| other.entry.date).collect();
        dates.sort();
        dates.dedup();
        let days = |pair: &[NaiveDate]| (pair[1] - pair[0]).num_days() as f64;
        let mut gaps: Vec<_> = dates.windows(2).map(days).collect();
        gaps.sort_by(f64::total_cmp);
        if !gaps.is_empty() {
            let gap = median(&gaps);
            found.extend(group.iter().map(|other| (other.entry.id.as_str(), gap)));
        }
    }
    found
}

/// The earlier invoices that are about the same thing as this one, the oldest first.
fn comparable<'a>(price: &Price, earlier: &[&'a Price]) -> Vec<&'a Price> {
    let mut list: Vec<_> = earlier.to_vec();
    if let Some(days) = price.days {
        let gaps = gaps(&list);
        list.retain(|other| match other.days {
            Some(other) => {
                let ratio = days as f64 / other as f64;
                (1.0 / SAME_PERIOD..=SAME_PERIOD).contains(&ratio)
            }
            // Without a period, the time between the invoices tells its length.
            None => {
                let gap = gaps.get(other.entry.id.as_str());
                days <= MONTH || gap.is_some_and(|gap| days as f64 <= gap * SAME_PERIOD)
            }
        });
    }
    // Tags can stand for contracts, such as one for each building.
    let tags = &price.entry.tags;
    let same = |other: &&&Price| tags.iter().all(|tag| other.entry.tags.contains(tag));
    let same: Vec<_> = list.iter().filter(same).copied().collect();
    if same.len() >= NEEDED {
        same
    } else if list.iter().all(|other| other.entry.tags.is_empty()) {
        list
    } else {
        Vec::new()
    }
}

#[derive(Debug, PartialEq)]
enum Compared {
    Usual,
    Higher(Notice),
    /// The earlier invoices do not show what is usual.
    Unclear,
}

/// `earlier` has the accepted invoices before this one, the oldest first.
fn compare(price: &Price, earlier: &[&Price], percent: u16) -> Compared {
    let limit = 1.0 + f64::from(percent) / 100.0;
    let list = comparable(price, earlier);
    // Somebody accepted about this price before, such as after an increase or for each statement.
    let near = 1.0 + (limit - 1.0).min(0.3) / 3.0;
    let since = price.entry.date - Months::new(24);
    if list.iter().any(|other| {
        let ratio = price.amount / other.amount;
        other.entry.date >= since && (1.0 / near..=near).contains(&ratio)
    }) {
        return Compared::Usual;
    }
    let year = price.entry.date - Months::new(12);
    let before = list.partition_point(|other| other.entry.date < year);
    let latest = &list[before.min(list.len().saturating_sub(WINDOW))..];
    let mut sorted: Vec<_> = latest.to_vec();
    sorted.sort_by(|a, b| a.amount.total_cmp(&b.amount));
    // A vendor can have several contracts, each with its own price.
    let mut usual: Vec<(f64, usize)> = Vec::new();
    let mut steady = 0;
    for group in sorted.chunk_by(|a, b| b.amount < a.amount * limit) {
        // One is an exception. Two can be a new price or contract, for which nothing is usual yet.
        if group.len() < NEEDED {
            if group.len() > 1 {
                usual.push((group[0].amount, 0));
            }
            continue;
        }
        let mut group = group.to_vec();
        group.sort_by_key(|other| other.entry.date);
        let shown = &group[group.len().saturating_sub(SHOWN)..];
        let mut amounts: Vec<_> = shown.iter().map(|other| other.amount).collect();
        amounts.sort_by(f64::total_cmp);
        let middle = (median(&amounts) * 100.0).round() / 100.0;
        let within = |other: &&&Price| (middle / limit..=middle * limit).contains(&other.amount);
        steady += group.iter().filter(within).count();
        usual.push((middle, shown.len()));
    }
    if steady * 4 < latest.len() * 3 {
        return Compared::Unclear;
    }
    // It belongs to the contract with the nearest price.
    let away = |usual: f64| (price.amount / usual).ln().abs();
    let nearest = usual
        .into_iter()
        .min_by(|a, b| away(a.0).total_cmp(&away(b.0)))
        .filter(|(_, count)| *count > 0);
    let Some((usual, count)) = nearest else {
        return Compared::Unclear;
    };
    let higher = (price.amount / usual - 1.0) * 100.0;
    if higher + 1e-6 < f64::from(percent) {
        return Compared::Usual;
    }
    Compared::Higher(Notice {
        percent: higher.round() as u64,
        total: price.amount,
        usual,
        difference: price.amount - usual,
        currency: price.entry.currency.clone(),
        count,
    })
}

/// The latest invoices of a vendor, each once, the oldest first.
fn latest(mut known: Vec<(&Document, Price)>) -> Vec<Price> {
    known.sort_by_key(|(_, price)| std::cmp::Reverse(price.entry.date));
    known.truncate(LATEST);
    // The same invoice from two sources counts once, and the first one stays.
    known.sort_by(|(a, _), (b, _)| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
    let entries = known.iter().map(|(_, price)| price.entry.clone()).collect();
    let first: HashSet<_> = unique(entries).into_iter().map(|entry| entry.id).collect();
    let mut known: Vec<_> = known.into_iter().map(|(_, price)| price).collect();
    known.retain(|price| first.contains(&price.entry.id));
    known.sort_by_key(|price| price.entry.date);
    known
}

/// The invoices before this one that it is compared with.
fn before<'a>(price: &Price, known: &'a [Price]) -> Vec<&'a Price> {
    let date = price.entry.date;
    let oldest = date - Months::new(MONTHS);
    let earlier = known.iter().filter(|other| {
        (oldest..date).contains(&other.entry.date) && other.entry.currency == price.entry.currency
    });
    earlier.collect()
}

/// The notices for the `wanted` documents of an organization, by document.
pub fn notices(
    state: &State,
    org: &Organization,
    wanted: impl Fn(&Document) -> bool,
) -> HashMap<String, Notice> {
    if org.price_notice_percent == 0 {
        return HashMap::new();
    }
    let compared: HashSet<_> = state
        .vendors
        .iter()
        .filter(|vendor| vendor.org_id == org.id && vendor.price_notice == PriceNotice::On)
        .map(|vendor| vendor.id.as_str())
        .collect();
    let catalog = Catalog::of(state);
    let docs = || {
        let docs = state.documents.iter().filter(|doc| doc.org_id == org.id);
        docs.filter_map(|doc| {
            let vendor = doc.vendor_id.as_deref()?;
            compared.contains(vendor).then_some((vendor, doc))
        })
    };
    let mut prices: HashMap<&str, Vec<Price>> = HashMap::new();
    for (vendor, doc) in docs() {
        if doc.status != DocStatus::Ignored && wanted(doc) {
            if let Some(price) = Price::of(&catalog, doc) {
                prices.entry(vendor).or_default().push(price);
            }
        }
    }
    if prices.is_empty() {
        return HashMap::new();
    }
    let mut history: HashMap<&str, Vec<(&Document, Price)>> = HashMap::new();
    for (vendor, doc) in docs() {
        if doc.status == DocStatus::Accepted && prices.contains_key(vendor) {
            if let Some(price) = Price::of(&catalog, doc) {
                history.entry(vendor).or_default().push((doc, price));
            }
        }
    }
    let mut found = HashMap::new();
    for (vendor, prices) in prices {
        let Some(known) = history.remove(vendor) else {
            continue;
        };
        let known = latest(known);
        for price in prices {
            let earlier = before(&price, &known);
            if let Compared::Higher(notice) = compare(&price, &earlier, org.price_notice_percent) {
                found.insert(price.entry.id, notice);
            }
        }
    }
    found
}

/// Why Auto Accept leaves an invoice to a person because of its price.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StandsOut {
    /// The notice for people says the same.
    MuchHigher,
    /// The amounts vary too much for the notice, and a person never accepted one this high.
    HigherThanAll,
}

/// Compares one invoice of a vendor, as it would be saved. A vendor whose invoices are not compared
/// has no limit.
pub fn stands_out(state: &State, vendor: &Vendor, doc: &Document) -> Option<StandsOut> {
    let mut orgs = state.organizations.iter();
    let percent = orgs.find(|org| org.id == doc.org_id)?.price_notice_percent;
    if percent == 0 || vendor.price_notice == PriceNotice::Off {
        return None;
    }
    let catalog = Catalog::of(state);
    let price = Price::of(&catalog, doc)?;
    let docs = state.documents.iter().filter(|other| {
        other.org_id == doc.org_id
            && other.id != doc.id
            && other.status == DocStatus::Accepted
            && other.vendor_id.as_ref() == Some(&vendor.id)
    });
    let known = docs.filter_map(|other| Some((other, Price::of(&catalog, other)?)));
    let known = latest(known.collect());
    match compare(&price, &before(&price, &known), percent) {
        Compared::Usual => None,
        Compared::Higher(_) => Some(StandsOut::MuchHigher),
        Compared::Unclear => {
            // An older invoice can arrive later, so the date does not matter here.
            let same = |other: &&Price| other.entry.currency == price.entry.currency;
            let highest = |by_person: bool| {
                let seen = known.iter().filter(same);
                let seen = seen.filter(|other| other.by_person || !by_person);
                seen.map(|other| other.amount).max_by(f64::total_cmp)
            };
            // Without an invoice that a person accepted, the others are the limit, so that a higher
            // one reaches a person. Only the very first invoice has none.
            let highest = highest(true).or_else(|| highest(false))?;
            (price.amount > highest + 0.005).then_some(StandsOut::HigherThanAll)
        }
    }
}

/// How long the notice stays after an invoice was accepted.
const RECENT: chrono::Days = chrono::Days::new(90);

pub fn recent(doc: &Document, today: NaiveDate) -> bool {
    let date = doc.date.parse::<NaiveDate>();
    date.is_ok_and(|date| date >= today - RECENT)
}

/// Whether an accepted invoice belongs to the open issues: a recent one that no person accepted.
pub fn unseen(doc: &Document, today: NaiveDate) -> bool {
    // Nobody knows who accepted a document from before this notice.
    let before = |same: &crate::same_invoice::SameInvoice| same.older;
    doc.status == DocStatus::Accepted
        && !doc.accepted_by_person
        && !doc.same_invoice.as_ref().is_none_or(before)
        && recent(doc, today)
}

#[cfg(test)]
mod tests;
