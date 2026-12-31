//! Works out how often a vendor sends invoices, and which one should have arrived. In doubt it says
//! nothing, because a wrong warning costs more trust than a missing one.
use chrono::{Days, Months, NaiveDate};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

#[cfg(test)]
mod tests;

/// How often a vendor sends invoices.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Rhythm {
    /// BillCraft works it out from the invoice dates.
    #[default]
    Automatic,
    Monthly,
    TwoMonths,
    Quarterly,
    HalfYearly,
    Yearly,
    /// No warnings, for example because the contract ended.
    Off,
}

/// An invoice of one vendor.
#[derive(Clone, Debug, Default)]
pub(crate) struct Entry {
    pub id: String,
    pub date: NaiveDate,
    pub number: String,
    pub amount: Option<f64>,
    pub currency: String,
    pub tags: Vec<String>,
    /// The integration it came from.
    pub source: String,
}

/// An invoice that should be here by now.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Late {
    /// The invoice before it.
    pub last: String,
    pub expected: NaiveDate,
    pub rhythm: Rhythm,
}

impl Rhythm {
    const ALL: [Self; 5] = [
        Self::Monthly,
        Self::TwoMonths,
        Self::Quarterly,
        Self::HalfYearly,
        Self::Yearly,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Automatic => "automatic",
            Self::Monthly => "monthly",
            Self::TwoMonths => "two-monthly",
            Self::Quarterly => "quarterly",
            Self::HalfYearly => "half-yearly",
            Self::Yearly => "yearly",
            Self::Off => "off",
        }
    }

    fn months(self) -> u32 {
        match self {
            Self::Automatic | Self::Off => 0,
            Self::Monthly => 1,
            Self::TwoMonths => 2,
            Self::Quarterly => 3,
            Self::HalfYearly => 6,
            Self::Yearly => 12,
        }
    }

    /// How many days an invoice can be away from its usual date.
    fn tolerance(self) -> i64 {
        match self.months() {
            1 => 10,
            2 => 12,
            3 => 15,
            6 => 20,
            _ => 30,
        }
    }

    /// The same for one of several contracts, where only regular dates tell them apart.
    fn narrow(self) -> i64 {
        if self.months() < 6 {
            4
        } else {
            10
        }
    }

    /// Days to wait before an invoice counts as late.
    fn grace(self) -> i64 {
        match self.months() {
            1 => 7,
            2 => 10,
            3 | 6 => 14,
            _ => 21,
        }
    }

    /// Invoices needed to see the rhythm.
    fn needed(self) -> usize {
        if self.months() < 6 {
            4
        } else {
            3
        }
    }

    /// Whether so many invoices, on average so many days away from their dates, show this rhythm.
    /// `same_price` says that they are alike in another way.
    fn shown_by(self, length: usize, days: f64, same_price: bool) -> bool {
        let chance = !same_price && days * 3.0 > self.tolerance() as f64;
        length >= self.needed() + if chance { 2 } else { 0 }
    }

    /// How many periods can pass between two invoices of the same contract.
    fn longest_gap(self) -> u32 {
        if self.months() < 6 {
            3
        } else {
            1
        }
    }

    fn after(self, date: NaiveDate, periods: u32) -> NaiveDate {
        date.checked_add_months(Months::new(self.months() * periods))
            .unwrap_or(date)
    }

    /// When BillCraft assumes that the contract ended.
    fn forgotten(self, expected: NaiveDate) -> NaiveDate {
        let months = Months::new(self.months().max(6));
        expected.checked_add_months(months).unwrap_or(expected)
    }

    /// The most days between two invoices of the same contract.
    fn furthest(self, tolerance: i64) -> i64 {
        i64::from(self.months() * self.longest_gap()) * 31 + tolerance
    }

    /// The periods between two invoices, and the days that the second one is late.
    fn periods(self, from: NaiveDate, to: NaiveDate, tolerance: i64) -> Option<(u32, i64)> {
        let days = (to - from).num_days();
        let months = i64::from(self.months());
        // This is asked for every pair, and the calendar takes time.
        if days < months * 28 - tolerance || days > self.furthest(tolerance) {
            return None;
        }
        let nearest = (days as f64 / (30.44 * months as f64)).round() as u32;
        let periods = nearest.clamp(1, self.longest_gap());
        let away = (to - self.after(from, periods)).num_days();
        (away.abs() <= tolerance).then_some((periods, away))
    }
}

/// How many times larger one amount is than the other.
fn ratio(a: &Entry, b: &Entry) -> Option<f64> {
    let (one, other) = (a.amount?, b.amount?);
    (one > 0.0 && other > 0.0 && a.currency == b.currency).then(|| (one / other).max(other / one))
}

/// The same price, maybe after a small increase.
const SIMILAR: f64 = 1.1;
/// Where the price is always the same, this is about something else.
const JUMP: f64 = 3.0;

fn similar(a: &Entry, b: &Entry) -> bool {
    ratio(a, b).is_some_and(|ratio| ratio <= SIMILAR)
}

/// Regular invoices of one contract, the oldest first.
struct Series {
    rhythm: Rhythm,
    items: Vec<usize>,
    /// Invoices after which nobody can say what comes next, because the price is very different.
    unsure: Vec<usize>,
}

/// An invoice that can come before another one of the same contract.
struct Link {
    from: usize,
    score: f64,
    /// Periods without an invoice in between.
    skipped: u32,
    days: i64,
}

struct Links {
    rhythm: Rhythm,
    /// They only join invoices with a similar price, or nearly all have the same.
    same_price: bool,
    before: HashMap<usize, Vec<Link>>,
}

#[derive(Default)]
struct Chain {
    score: f64,
    length: usize,
    skipped: u32,
    days: i64,
    before: Option<usize>,
}

struct Vendor {
    /// Sorted by date.
    list: Vec<Entry>,
    rhythms: Vec<Rhythm>,
}

impl Vendor {
    /// Whether nearly all of these have the same price.
    fn steady(&self, pool: &[usize]) -> bool {
        let mut known: Vec<_> = pool
            .iter()
            .filter(|item| self.list[**item].amount.is_some())
            .collect();
        known.sort_by(|a, b| {
            let amount = |item: usize| self.list[item].amount.unwrap_or_default();
            amount(**a).total_cmp(&amount(**b))
        });
        let Some(middle) = known.get(known.len() / 2) else {
            return false;
        };
        let same = known
            .iter()
            .filter(|item| similar(&self.list[***item], &self.list[**middle]));
        known.len() >= 3 && same.count() * 4 >= known.len() * 3
    }

    /// Which invoices can follow each other. `narrow` only joins those with nearly the same price
    /// and day.
    fn links(&self, pool: &[usize], rhythm: Rhythm, narrow: bool) -> Links {
        let steady = self.steady(pool);
        let tolerance = if narrow {
            rhythm.narrow()
        } else {
            rhythm.tolerance()
        };
        let mut before = HashMap::new();
        for (index, item) in pool.iter().enumerate() {
            let mut found = Vec::new();
            for earlier in pool[..index].iter().rev() {
                let (a, b) = (&self.list[*earlier], &self.list[*item]);
                if (b.date - a.date).num_days() > rhythm.furthest(tolerance) {
                    break;
                }
                let ratio = ratio(a, b);
                if narrow && ratio.is_none_or(|ratio| ratio > SIMILAR)
                    || steady && ratio.is_some_and(|ratio| ratio >= JUMP)
                {
                    continue;
                }
                let Some((periods, days)) = rhythm.periods(a.date, b.date, tolerance) else {
                    continue;
                };
                let price = ratio.map_or(0.5, |ratio| 1.0 / ratio);
                let close = 1.0 - days.abs() as f64 / (tolerance + 1) as f64;
                found.push(Link {
                    from: *earlier,
                    score: 1.0 + (price + close) / 2.0 - f64::from(periods - 1),
                    skipped: periods - 1,
                    days: days.abs(),
                });
            }
            before.insert(*item, found);
        }
        Links {
            rhythm,
            same_price: narrow || steady,
            before,
        }
    }

    /// The best chain of regular invoices that ends at each invoice, with the best one first.
    fn chains(&self, pool: &[usize], links: &Links) -> Vec<Series> {
        let rhythm = links.rhythm;
        let mut best: HashMap<usize, Chain> = HashMap::with_capacity(pool.len());
        for item in pool {
            let mut found = Chain {
                length: 1,
                ..Chain::default()
            };
            for link in &links.before[item] {
                // Another contract may have it already.
                let Some(chain) = best.get(&link.from) else {
                    continue;
                };
                let score = chain.score + link.score;
                if score > found.score {
                    found = Chain {
                        score,
                        length: chain.length + 1,
                        skipped: chain.skipped + link.skipped,
                        days: chain.days + link.days,
                        before: Some(link.from),
                    };
                }
            }
            best.insert(*item, found);
        }
        let mut ends: Vec<_> = pool
            .iter()
            .copied()
            .filter(|end| {
                let chain = &best[end];
                let days = chain.days as f64 / (chain.length.max(2) - 1) as f64;
                rhythm.shown_by(chain.length, days, links.same_price)
                    && chain.skipped as usize * 4 < chain.length
            })
            .collect();
        ends.sort_by(|a, b| best[b].score.total_cmp(&best[a].score));
        ends.into_iter()
            .map(|end| {
                let mut items = Vec::new();
                let mut next = Some(end);
                while let Some(item) = next {
                    items.push(item);
                    next = best[&item].before;
                }
                items.reverse();
                Series {
                    rhythm,
                    items,
                    unsure: Vec::new(),
                }
            })
            .collect()
    }

    /// One contract that explains all of these.
    fn only(&self, pool: &[usize]) -> Option<Series> {
        // Most shops end here, which saves the work below.
        let apart = |pair: &[usize]| self.list[pair[1]].date - self.list[pair[0]].date;
        if pool.windows(2).any(|pair| apart(pair).num_days() < 18) {
            return None;
        }
        self.rhythms
            .iter()
            .flat_map(|rhythm| self.chains(pool, &self.links(pool, *rhythm, false)))
            .find(|series| series.items.len() == pool.len())
    }

    /// One contract with a few other invoices in between.
    fn main(&self, pool: &[usize]) -> Option<Series> {
        self.rhythms
            .iter()
            .flat_map(|rhythm| self.chains(pool, &self.links(pool, *rhythm, false)))
            .filter(|series| {
                let since = pool.iter().filter(|item| **item >= series.items[0]);
                (since.count() - series.items.len()) * 4 <= series.items.len()
            })
            .max_by_key(|series| series.items.len())
    }

    /// Several contracts, each with its own price.
    fn by_price(&self, pool: &[usize]) -> Vec<Series> {
        let mut rest = pool.to_vec();
        let links: Vec<_> = self
            .rhythms
            .iter()
            .map(|rhythm| self.links(pool, *rhythm, true))
            .collect();
        let mut found: Vec<Series> = Vec::new();
        while let Some(series) = links
            .iter()
            .filter_map(|links| self.chains(&rest, links).into_iter().next())
            .max_by_key(|series| series.items.len())
        {
            rest.retain(|item| !series.items.contains(item));
            found.push(series);
        }
        // Among many invoices, some have the right price and day by chance. Then others with the
        // same price are left, or there are too many of them.
        found.retain(|series| {
            let length = series.items.len();
            let (first, last) = (series.items[0], series.items[length - 1]);
            let end = series.rhythm.after(self.list[last].date, 1);
            let middle = &self.list[series.items[length / 2]];
            let alike = |item: &&usize| {
                let entry = &self.list[**item];
                **item >= first && entry.date < end && similar(entry, middle)
            };
            let mut dates: Vec<_> = pool.iter().filter(alike).collect();
            dates.dedup_by_key(|item| self.list[**item].date);
            rest.iter().filter(alike).count() * 4 <= length && dates.len() * 2 <= length * 5
        });
        found
    }

    /// Several contracts, each with its own tags, such as one for each building.
    fn by_tags(&self, pool: &[usize]) -> Vec<Series> {
        let mut groups: BTreeMap<&[String], Vec<usize>> = BTreeMap::new();
        for item in pool {
            let tags = self.list[*item].tags.as_slice();
            groups.entry(tags).or_default().push(*item);
        }
        if groups.len() < 2 {
            return Vec::new();
        }
        let tagged = groups.iter().filter(|(tags, _)| !tags.is_empty());
        tagged.filter_map(|(_, items)| self.only(items)).collect()
    }

    /// The contracts, and the invoices that belong to none.
    fn series(&self) -> (Vec<Series>, Vec<usize>) {
        let mut rest: Vec<_> = (0..self.list.len()).collect();
        if let Some(series) = self.only(&rest) {
            return (vec![series], Vec::new());
        }
        let mut found = Vec::new();
        for step in [Self::by_tags, Self::by_price] {
            let more = step(self, &rest);
            rest.retain(|item| !more.iter().any(|series| series.items.contains(item)));
            found.extend(more);
        }
        // Known contracts take what follows them before the rest is seen as one of its own.
        found = self.continued(found, &mut rest);
        found.extend(self.main(&rest));
        rest.retain(|item| !found.iter().any(|series| series.items.contains(item)));
        found = self.continued(found, &mut rest);
        (found, rest)
    }

    /// Joins what follows a series, such as an invoice with a new price.
    fn continued(&self, found: Vec<Series>, rest: &mut Vec<usize>) -> Vec<Series> {
        let mut open = found;
        open.sort_by_key(|series| std::cmp::Reverse(series.items.last().copied()));
        let mut done = Vec::new();
        while let Some(mut series) = open.pop() {
            let steady = self.steady(&series.items);
            loop {
                let last = &self.list[series.items[series.items.len() - 1]];
                let cost = |item: usize| {
                    let next = &self.list[item];
                    let tolerance = series.rhythm.tolerance();
                    let ratio = ratio(last, next);
                    let other = steady && ratio.is_some_and(|ratio| ratio >= JUMP);
                    let link = series.rhythm.periods(last.date, next.date, tolerance);
                    let (periods, days) = link.or_else(|| {
                        // It has a late date, but the next one is not here yet.
                        let due = series.rhythm.after(last.date, 1);
                        let after = series.rhythm.after(last.date, 2);
                        (!other && due < next.date && next.date < after)
                            .then(|| (1, (next.date - due).num_days()))
                    })?;
                    let price = ratio.map_or(0.5, f64::ln);
                    let days = days.abs() as f64 / tolerance as f64;
                    Some(f64::from(periods - 1) + price + days)
                };
                let single = rest.iter().enumerate();
                let single = single.filter_map(|(index, item)| Some((cost(*item)?, index, false)));
                let other = open.iter().enumerate();
                let other =
                    other.filter_map(|(index, next)| Some((cost(next.items[0])?, index, true)));
                match single.chain(other).min_by(|a, b| a.0.total_cmp(&b.0)) {
                    Some((_, index, false)) => {
                        let item = rest.remove(index);
                        let before = series.items[series.items.len() - 1];
                        let (from, next) = (&self.list[before], &self.list[item]);
                        let tolerance = series.rhythm.tolerance();
                        let link = series.rhythm.periods(from.date, next.date, tolerance);
                        let other = steady && ratio(from, next).is_some_and(|ratio| ratio >= JUMP);
                        if other
                            || series.unsure.contains(&before)
                                && link.is_none_or(|(periods, _)| periods > 1)
                        {
                            series.unsure.push(item);
                        }
                        series.items.push(item);
                    }
                    Some((_, index, true)) => {
                        let next = &mut open[index];
                        if next.rhythm == series.rhythm {
                            next.items.splice(0..0, series.items);
                        }
                        break;
                    }
                    None => {
                        done.push(series);
                        break;
                    }
                }
            }
        }
        done
    }

    /// What is missing in a series and after it.
    fn late(&self, series: &Series, others: &[usize], today: NaiveDate) -> Vec<Late> {
        let rhythm = series.rhythm;
        let mut grace = rhythm.grace();
        let mut late = Vec::new();
        let mut add = |item: usize| {
            let last = &self.list[item];
            let expected = rhythm.after(last.date, 1);
            late.push(Late {
                last: last.id.clone(),
                expected,
                rhythm,
            });
        };
        for pair in series.items.windows(2) {
            let (from, to) = (self.list[pair[0]].date, self.list[pair[1]].date);
            let link = rhythm.periods(from, to, rhythm.tolerance());
            let (periods, days) = link.unwrap_or((1, 0));
            grace = grace.max(days + 3);
            if periods > 1 && !series.unsure.contains(&pair[0]) {
                // One with a very late date may be the missing one, but not a purchase while the
                // price of the contract stays the same.
                let (one, next) = (&self.list[pair[0]], &self.list[pair[1]]);
                let same_price = similar(one, next);
                let tolerance = Days::new(rhythm.tolerance().unsigned_abs());
                let since = rhythm.after(from, 1) - tolerance;
                let between = others.iter().filter(|item| {
                    let date = self.list[**item].date;
                    let purchase =
                        ratio(one, &self.list[**item]).is_some_and(|ratio| ratio >= JUMP);
                    since <= date && date <= to + tolerance && !(same_price && purchase)
                });
                if between.count() < periods as usize - 1 {
                    add(pair[0]);
                }
            }
        }
        let last = series.items[series.items.len() - 1];
        if !series.unsure.contains(&last) {
            add(last);
        }
        late.retain(|late| {
            (today - late.expected).num_days() > grace && today <= rhythm.forgotten(late.expected)
        });
        late
    }
}

/// The number as it can be compared between sources.
fn plain(number: &str) -> String {
    let letters = number.chars().filter(|letter| letter.is_alphanumeric());
    letters.flat_map(char::to_lowercase).collect()
}

/// Whether both are the same invoice. The numbers are plain already.
fn same(a: &Entry, b: &Entry) -> bool {
    let days = (a.date - b.date).num_days().abs();
    let (one, other) = (&a.number, &b.number);
    // Some suppliers start again with the same numbers.
    if !one.is_empty() && one == other {
        return days <= 10;
    }
    // From a website and from an email, the values can be read in another way.
    if a.source == b.source || days > 3 {
        return false;
    }
    match (a.amount, b.amount) {
        (Some(one), Some(other)) if one != other => false,
        _ if one.is_empty() || other.is_empty() => true,
        (Some(_), Some(_)) if days == 0 => true,
        _ => one.len().min(other.len()) > 2 && (one.contains(&**other) || other.contains(&**one)),
    }
}

/// Leaves out copies. The first one that arrived stays, with what only the copy knows.
pub(crate) fn unique(entries: Vec<Entry>) -> Vec<Entry> {
    let mut list: Vec<(Entry, Vec<String>)> = Vec::new();
    for mut entry in entries {
        entry.number = plain(&entry.number);
        // Two invoices from one source are not both copies of the same one.
        let known = list.iter_mut().find(|(other, copies)| {
            same(other, &entry) && (other.number == entry.number || !copies.contains(&entry.source))
        });
        match known {
            Some((other, copies)) => {
                if other.number.is_empty() {
                    other.number = entry.number;
                }
                other.amount = other.amount.or(entry.amount);
                copies.push(entry.source);
            }
            None => list.push((entry, Vec::new())),
        }
    }
    list.into_iter().map(|(entry, _)| entry).collect()
}

/// Enough for ten years of monthly invoices.
const LATEST: usize = 120;

/// The invoices of one vendor that should have arrived. `entries` has the oldest arrival first, so
/// that a later copy of an invoice changes nothing. `rhythm` is the choice of a person.
pub(crate) fn missing(mut entries: Vec<Entry>, rhythm: Rhythm, today: NaiveDate) -> Vec<Late> {
    if rhythm == Rhythm::Off {
        return Vec::new();
    }
    // A wrong year would hide everything before it.
    entries.retain(|entry| entry.date <= today + Days::new(45));
    // A copy would push out an older invoice, so this looks at more of them first.
    let mut dates: Vec<_> = entries.iter().map(|entry| entry.date).collect();
    dates.sort();
    if let Some(first) = dates.iter().rev().nth(LATEST * 3) {
        entries.retain(|entry| entry.date > *first);
    }
    let long_ago = |last: &NaiveDate| *last + Months::new(24) < today;
    if rhythm == Rhythm::Automatic && dates.last().is_none_or(long_ago) {
        return Vec::new();
    }
    let mut list = unique(entries);
    list.sort_by_key(|entry| entry.date);
    list.drain(..list.len().saturating_sub(LATEST));
    let rhythms = match rhythm {
        Rhythm::Automatic => Rhythm::ALL.to_vec(),
        chosen => vec![chosen],
    };
    let vendor = Vendor { list, rhythms };
    let (mut series, others) = vendor.series();
    if rhythm != Rhythm::Automatic {
        series.retain(|series| {
            let last = &vendor.list[series.items[series.items.len() - 1]];
            today <= rhythm.forgotten(rhythm.after(last.date, 1))
        });
        if series.is_empty() {
            // A person knows better, so one invoice is enough and the warning stays.
            let last = vendor.list.last();
            let last = last.map(|last| Late {
                last: last.id.clone(),
                expected: rhythm.after(last.date, 1),
                rhythm,
            });
            return last
                .into_iter()
                .filter(|late| (today - late.expected).num_days() > rhythm.grace())
                .collect();
        }
    }
    series
        .iter()
        .flat_map(|series| vendor.late(series, &others, today))
        .collect()
}
