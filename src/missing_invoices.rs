//! Works out how often a vendor sends invoices, and which one should have arrived. In doubt it says
//! nothing, because a wrong warning costs more trust than a missing one.
use chrono::{Days, Months, NaiveDate};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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

    /// The periods between two invoices, and the days that the second one is late.
    fn periods(self, from: NaiveDate, to: NaiveDate, tolerance: i64) -> Option<(u32, i64)> {
        let days = (to - from).num_days();
        let months = i64::from(self.months());
        // This is asked for every pair, and the calendar takes time.
        if days < months * 28 - tolerance
            || days > months * 31 * i64::from(self.longest_gap()) + tolerance
        {
            return None;
        }
        let away = |periods| (to - self.after(from, periods)).num_days();
        let periods = (1..=self.longest_gap()).min_by_key(|periods| away(*periods).abs())?;
        Some((periods, away(periods))).filter(|(_, days)| days.abs() <= tolerance)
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

    /// The best chain of regular invoices that ends at each invoice, with the best one first.
    /// `narrow` only joins invoices with nearly the same price and day.
    fn chains(&self, pool: &[usize], rhythm: Rhythm, narrow: bool) -> Vec<Series> {
        let steady = self.steady(pool);
        let tolerance = if narrow {
            rhythm.narrow()
        } else {
            rhythm.tolerance()
        };
        // Score, length, skipped periods and the invoice before it.
        let mut best: Vec<(f64, usize, u32, Option<usize>)> = Vec::with_capacity(pool.len());
        for (index, item) in pool.iter().enumerate() {
            let mut found = (0.0, 1, 0, None);
            for before in 0..index {
                let (a, b) = (&self.list[pool[before]], &self.list[*item]);
                let Some((periods, days)) = rhythm.periods(a.date, b.date, tolerance) else {
                    continue;
                };
                let ratio = ratio(a, b);
                if narrow && ratio.is_none_or(|ratio| ratio > SIMILAR)
                    || steady && ratio.is_some_and(|ratio| ratio >= JUMP)
                {
                    continue;
                }
                let price = ratio.map_or(0.5, |ratio| 1.0 / ratio);
                let close = 1.0 - days.abs() as f64 / (tolerance + 1) as f64;
                let (score, length, skipped, _) = best[before];
                let score = score + 1.0 + (price + close) / 2.0 - f64::from(periods - 1);
                if score > found.0 {
                    found = (score, length + 1, skipped + periods - 1, Some(before));
                }
            }
            best.push(found);
        }
        let mut ends: Vec<_> = (0..pool.len())
            .filter(|end| {
                let (_, length, skipped, _) = best[*end];
                length >= rhythm.needed() && skipped as usize * 4 < length
            })
            .collect();
        ends.sort_by(|a, b| best[*b].0.total_cmp(&best[*a].0));
        ends.into_iter()
            .map(|end| {
                let mut items = Vec::new();
                let mut next = Some(end);
                while let Some(index) = next {
                    items.push(pool[index]);
                    next = best[index].3;
                }
                items.reverse();
                Series { rhythm, items }
            })
            .collect()
    }

    /// One contract that explains all of these.
    fn only(&self, pool: &[usize]) -> Option<Series> {
        self.rhythms
            .iter()
            .flat_map(|rhythm| self.chains(pool, *rhythm, false))
            .find(|series| series.items.len() == pool.len())
    }

    /// One contract with a few other invoices in between.
    fn main(&self, pool: &[usize]) -> Option<Series> {
        self.rhythms
            .iter()
            .flat_map(|rhythm| self.chains(pool, *rhythm, false))
            .filter(|series| {
                let since = pool.iter().filter(|item| **item >= series.items[0]);
                (since.count() - series.items.len()) * 4 <= series.items.len()
            })
            .max_by_key(|series| series.items.len())
    }

    /// Several contracts, each with its own price.
    fn by_price(&self, pool: &[usize]) -> Vec<Series> {
        let mut rest = pool.to_vec();
        let mut found: Vec<Series> = Vec::new();
        while let Some(series) = self
            .rhythms
            .iter()
            .filter_map(|rhythm| self.chains(&rest, *rhythm, true).into_iter().next())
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

    fn series(&self) -> Vec<Series> {
        let mut rest: Vec<_> = (0..self.list.len()).collect();
        if let Some(series) = self.only(&rest) {
            return vec![series];
        }
        let mut found = Vec::new();
        for step in [
            Self::by_tags,
            Self::by_price,
            |vendor: &Self, pool: &[usize]| vendor.main(pool).into_iter().collect(),
        ] {
            let more = step(self, &rest);
            rest.retain(|item| !more.iter().any(|series| series.items.contains(item)));
            found.extend(more);
        }
        self.continued(found, rest)
    }

    /// Joins what follows a series, such as an invoice with a new price.
    fn continued(&self, found: Vec<Series>, rest: Vec<usize>) -> Vec<Series> {
        let mut open = found;
        open.sort_by_key(|series| std::cmp::Reverse(series.items.last().copied()));
        let mut rest = rest;
        let mut done = Vec::new();
        while let Some(mut series) = open.pop() {
            let steady = self.steady(&series.items);
            loop {
                let last = &self.list[series.items[series.items.len() - 1]];
                let cost = |item: usize| {
                    let next = &self.list[item];
                    let tolerance = series.rhythm.tolerance();
                    let (periods, days) = series.rhythm.periods(last.date, next.date, tolerance)?;
                    let ratio = ratio(last, next);
                    let other = steady && ratio.is_some_and(|ratio| ratio >= JUMP);
                    let price = ratio.map_or(0.5, f64::ln);
                    let days = days.abs() as f64 / tolerance as f64;
                    (!other).then_some(f64::from(periods - 1) + price + days)
                };
                let single = rest.iter().enumerate();
                let single = single.filter_map(|(index, item)| Some((cost(*item)?, index, false)));
                let other = open.iter().enumerate();
                let other =
                    other.filter_map(|(index, next)| Some((cost(next.items[0])?, index, true)));
                match single.chain(other).min_by(|a, b| a.0.total_cmp(&b.0)) {
                    Some((_, index, false)) => series.items.push(rest.remove(index)),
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
    fn late(&self, series: &Series, today: NaiveDate) -> Vec<Late> {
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
            if periods > 1 {
                add(pair[0]);
            }
        }
        add(series.items[series.items.len() - 1]);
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

/// Whether both are the same invoice, for example from a website and from an email.
fn same(a: &Entry, b: &Entry) -> bool {
    let (one, other) = (plain(&a.number), plain(&b.number));
    if one.is_empty() || other.is_empty() {
        return a.date == b.date && a.source != b.source && a.amount == b.amount;
    }
    // Some suppliers start again with the same numbers.
    one == other && (a.date - b.date).num_days().abs() <= 10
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
    // Of two copies with the same date, the first one in the list counts.
    entries.sort_by_key(|entry| entry.date);
    let mut list: Vec<Entry> = Vec::new();
    for entry in entries {
        let near = list.iter().rev();
        let mut near = near.take_while(|other| (entry.date - other.date).num_days() <= 10);
        if !near.any(|other| same(other, &entry)) {
            list.push(entry);
        }
    }
    list.drain(..list.len().saturating_sub(LATEST));
    let rhythms = match rhythm {
        Rhythm::Automatic => Rhythm::ALL.to_vec(),
        chosen => vec![chosen],
    };
    let vendor = Vendor { list, rhythms };
    let mut series = vendor.series();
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
        .flat_map(|series| vendor.late(series, today))
        .collect()
}
