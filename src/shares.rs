//! Invoices that are divided among several tags of one group, such as an insurance for two houses.
//!
//! An invoice has at most one set of shares, for the whole invoice. It is a copy of what a person
//! entered or a tagging rule found, so changing saved shares never changes an invoice.
use crate::financial::contract::{Money, TaxLine};
use crate::model::*;
use crate::tags::Catalog;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};

const MAX_PARTS: usize = 50;
/// Odoo saves two decimal places of a percentage.
const PERCENT_DIGITS: u32 = 2;
/// The name of the folder for divided invoices, instead of that of a tag.
pub const FOLDER: &str = "Shared";

/// The decimal as a whole number of its smallest unit, such as 1250 for "12.5" with two digits.
fn units(text: &str, digits: u32) -> Option<i128> {
    let (sign, text) = match text.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, text),
    };
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let numeric = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    let fraction = fraction.trim_end_matches('0');
    if whole.is_empty() || !numeric(whole) || !numeric(fraction) {
        return None;
    }
    let missing = digits.checked_sub(u32::try_from(fraction.len()).ok()?)?;
    let found: i128 = format!("{whole}{fraction}").parse().ok()?;
    found
        .checked_mul(10_i128.checked_pow(missing)?)?
        .checked_mul(sign)
}

fn decimal(units: i128, digits: u32) -> String {
    let width = digits as usize + 1;
    let text = format!("{:0width$}", units.unsigned_abs());
    let (whole, fraction) = text.split_at(text.len() - digits as usize);
    let sign = if units < 0 { "-" } else { "" };
    let point = if fraction.is_empty() { "" } else { "." };
    format!("{sign}{whole}{point}{fraction}")
}

/// The decimal places that amounts of a currency have.
fn digits_of(currency: &str) -> u32 {
    match currency {
        "BIF" | "CLP" | "DJF" | "GNF" | "ISK" | "JPY" | "KMF" | "KRW" | "PYG" | "RWF" | "UGX"
        | "UYI" | "VND" | "VUV" | "XAF" | "XOF" | "XPF" => 0,
        "BHD" | "IQD" | "JOD" | "KWD" | "LYD" | "OMR" | "TND" => 3,
        _ => 2,
    }
}

/// Divides an amount. Each part is the rounded sum of the shares up to it, minus the one before. So
/// the parts always add up to the amount, and each is less than one smallest unit from its exact value.
fn divide_units(amount: i128, weights: &[i128]) -> Option<Vec<i128>> {
    let whole = weights
        .iter()
        .try_fold(0_i128, |sum, weight| sum.checked_add(*weight))
        .filter(|sum| *sum > 0)?;
    let (mut reached, mut given) = (0_i128, 0_i128);
    let mut parts = Vec::new();
    for weight in weights {
        reached += weight;
        let exact = amount.checked_abs()?.checked_mul(reached)?.checked_mul(2)?;
        let rounded = exact.checked_add(whole)? / whole.checked_mul(2)?;
        parts.push((rounded - given) * amount.signum());
        given = rounded;
    }
    Some(parts)
}

/// Why the shares do not fit the invoice as it is now.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Problem {
    /// Amounts were entered, and the total is different by now or missing.
    Total,
}

/// What falls on one tag.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Part {
    pub tag: String,
    pub percent: String,
    pub total: Money,
    /// `None` if a tax line has no amount.
    pub net: Option<Money>,
    /// One entry for each tax line.
    pub taxes: Vec<Option<Money>>,
}

impl Shares {
    fn digits(&self) -> u32 {
        match self.basis {
            ShareBasis::Percent => PERCENT_DIGITS,
            // More than any currency has.
            ShareBasis::Amount => 4,
        }
    }

    fn weights(&self) -> Option<Vec<i128>> {
        let digits = self.digits();
        let parts = self.parts.iter();
        parts.map(|part| units(&part.share, digits)).collect()
    }

    pub fn has(&self, tag: &str) -> bool {
        self.parts.iter().any(|part| part.tag == tag)
    }

    /// The percentages, which always add up to 100.
    pub fn percentages(&self) -> Option<Vec<String>> {
        let parts = divide_units(100 * 10_i128.pow(PERCENT_DIGITS), &self.weights()?)?;
        let parts = parts.into_iter().map(|part| {
            let text = decimal(part, PERCENT_DIGITS);
            text.trim_end_matches('0').trim_end_matches('.').to_owned()
        });
        Some(parts.collect())
    }

    /// Divides amounts that follow each other, such as the payments of an invoice. The parts of all
    /// together are those of their sum, so several payments of the whole total give the exact parts of
    /// the invoice.
    pub fn portions<'a>(
        &self,
        amounts: impl IntoIterator<Item = &'a Money>,
    ) -> Option<Vec<Vec<Money>>> {
        let amounts: Vec<&Money> = amounts.into_iter().collect();
        let scale = amounts.iter().map(|money| u32::from(money.scale)).max()?;
        let currency = &amounts.first()?.currency;
        let digits = digits_of(currency).max(scale);
        let weights = self.weights()?;
        let (mut sum, mut given) = (0_i128, vec![0_i128; weights.len()]);
        let mut all = Vec::new();
        for money in amounts {
            if money.currency != *currency {
                return None;
            }
            sum = sum.checked_add(units(&money.amount, digits)?)?;
            let parts = divide_units(sum, &weights)?;
            let portion = parts.iter().zip(&given).map(|(part, before)| Money {
                amount: decimal(part - before, digits),
                currency: currency.clone(),
                scale: digits as u8,
            });
            all.push(portion.collect());
            given = parts;
        }
        Some(all)
    }

    /// Divides an amount in the same proportions as the invoice.
    pub fn divide(&self, money: &Money) -> Option<Vec<Money>> {
        let digits = digits_of(&money.currency).max(u32::from(money.scale));
        let parts = divide_units(units(&money.amount, digits)?, &self.weights()?)?;
        let parts = parts.into_iter().map(|part| Money {
            amount: decimal(part, digits),
            currency: money.currency.clone(),
            scale: digits as u8,
        });
        Some(parts.collect())
    }

    /// Whether the shares still add up to this total.
    pub fn problem(&self, total: Option<&Money>) -> Option<Problem> {
        if self.basis == ShareBasis::Percent {
            return None;
        }
        let sum: Option<i128> = self.weights().map(|weights| weights.iter().sum());
        let total = total.and_then(|total| units(&total.amount, self.digits()));
        (sum.is_none() || sum != total.map(i128::abs)).then_some(Problem::Total)
    }

    /// The total and the taxes are divided, and the net amount of a part is the rest.
    pub fn amounts(&self, total: &Money, taxes: &[TaxLine]) -> Option<Vec<Part>> {
        let totals = self.divide(total)?;
        let digits = u32::from(totals.first()?.scale);
        let divided: Vec<Option<Vec<Money>>> = taxes
            .iter()
            .map(|line| match &line.amount {
                Some(amount) => self.divide(amount).map(Some),
                None => Some(None),
            })
            .collect::<Option<_>>()?;
        let parts = self.parts.iter().zip(self.percentages()?).zip(totals);
        parts
            .enumerate()
            .map(|(index, ((part, percent), total))| {
                let taxes: Vec<Option<Money>> = divided
                    .iter()
                    .map(|line| line.as_ref().map(|line| line[index].clone()))
                    .collect();
                let mut net = units(&total.amount, digits);
                for tax in &taxes {
                    let tax = tax.as_ref().and_then(|tax| units(&tax.amount, digits));
                    net = net.zip(tax).map(|(net, tax)| net - tax);
                }
                Some(Part {
                    tag: part.tag.clone(),
                    percent,
                    net: net.map(|net| Money {
                        amount: decimal(net, digits),
                        ..total.clone()
                    }),
                    total,
                    taxes,
                })
            })
            .collect()
    }
}

/// The parts of a document with its amounts. An inner `None` means that the amounts are not known or
/// do not fit.
pub fn parts_of(doc: &Document, shares: &Shares) -> (Option<Vec<Part>>, Option<Problem>) {
    let (total, subtotal, taxes) = crate::financial::preview::amounts(doc);
    let problem = shares.problem(total.as_ref());
    let parts = total.filter(|_| problem.is_none()).and_then(|mut total| {
        let currency = doc.currency.as_deref().unwrap_or_default().trim();
        let known = taxes.is_some();
        let mut taxes = taxes.unwrap_or_default();
        // The amounts come without the currency, which decides about the decimal places.
        total.currency = currency.to_uppercase();
        for amount in taxes.iter_mut().filter_map(|line| line.amount.as_mut()) {
            amount.currency.clone_from(&total.currency);
        }
        let mut parts = shares.amounts(&total, &taxes)?;
        if !known {
            // The total less no taxes would be the gross amount.
            let nets = subtotal.and_then(|mut net| {
                net.currency.clone_from(&total.currency);
                shares.divide(&net)
            });
            for (index, part) in parts.iter_mut().enumerate() {
                part.net = nets.as_ref().map(|nets| nets[index].clone());
            }
        }
        Some(parts)
    });
    (parts, problem)
}

/// The shares of a document for people and programs, with the amount of each part.
pub fn describe(catalog: Catalog<'_>, doc: &Document) -> Option<Value> {
    catalog
        .shares(&doc.org_id, &doc.tags)
        .map(|shares| show(catalog, doc, shares))
}

fn show(catalog: Catalog<'_>, doc: &Document, shares: &Shares) -> Value {
    let (amounts, problem) = parts_of(doc, shares);
    let percentages = shares.percentages();
    let text = |money: Option<&Money>| money.map(|money| money.amount.clone());
    let parts: Vec<_> = shares
        .parts
        .iter()
        .enumerate()
        .map(|(index, part)| {
            let found = amounts.as_ref().map(|amounts| &amounts[index]);
            json!({
                "tag_id": part.tag,
                "tag": catalog.tag(&doc.org_id, &part.tag).map(|tag| &tag.name),
                "share": part.share,
                "percent": percentages.as_ref().map(|all| &all[index]),
                "total": text(found.map(|part| &part.total)),
                "net": text(found.and_then(|part| part.net.as_ref())),
            })
        })
        .collect();
    json!({
        "group_id": shares.group,
        "basis": shares.basis,
        "name": shares.name,
        "saved": shares.saved,
        "parts": parts,
        "currency": doc.currency,
        "problem": problem.map(|Problem::Total| "total"),
    })
}

// ---------- what a person enters ----------

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    /// Saved shares to use, instead of the other fields.
    #[serde(default)]
    pub saved: Option<String>,
    #[serde(default)]
    pub basis: ShareBasis,
    #[serde(default)]
    pub parts: Vec<Share>,
    /// Only calculates what the parts would be.
    #[serde(default)]
    pub dry_run: bool,
}

/// Checks the parts, tidies their numbers, and returns their group.
fn check(
    catalog: Catalog<'_>,
    org: &str,
    basis: ShareBasis,
    parts: &mut [Share],
) -> Result<String, String> {
    if !(2..=MAX_PARTS).contains(&parts.len()) {
        return Err(format!("Divide the invoice among 2 to {MAX_PARTS} tags"));
    }
    let mut group: Option<&TagGroup> = None;
    let digits = match basis {
        ShareBasis::Percent => PERCENT_DIGITS,
        ShareBasis::Amount => 4,
    };
    let mut sum = 0_i128;
    for index in 0..parts.len() {
        let (before, rest) = parts.split_at_mut(index);
        let part = &mut rest[0];
        let tag = catalog
            .tag(org, &part.tag)
            .ok_or("Choose a tag for each share")?;
        if before.iter().any(|other| other.tag == part.tag) {
            return Err(format!("The tag \"{}\" is listed twice", tag.name));
        }
        let own = catalog
            .group_of(tag)
            .ok_or("Only tags of a group can share an invoice")?;
        if group.is_some_and(|group| group.id != own.id) {
            return Err("All shares need tags of the same group".into());
        }
        group = Some(own);
        let value = units(part.share.trim(), digits).filter(|value| *value > 0);
        let value = value.ok_or(match basis {
            ShareBasis::Percent => {
                "Enter each share as a percentage above 0, with at most two decimal places"
            }
            ShareBasis::Amount => "Enter each share as an amount above 0",
        })?;
        sum = sum.checked_add(value).ok_or("The shares are too large")?;
        let text = decimal(value, digits);
        part.share = match text.contains('.') {
            true => text.trim_end_matches('0').trim_end_matches('.').to_owned(),
            false => text,
        };
    }
    if basis == ShareBasis::Percent && sum != 100 * 10_i128.pow(PERCENT_DIGITS) {
        return Err("The shares have to add up to 100 %".into());
    }
    Ok(group.expect("at least two parts").id.clone())
}

/// What the input gives for this document.
fn read(
    catalog: Catalog<'_>,
    saved: &[SavedShares],
    doc: &Document,
    input: Input,
) -> Result<Shares, String> {
    if let Some(id) = &input.saved {
        let found = saved.iter().find(|s| s.id == *id && s.org_id == doc.org_id);
        return Ok(found.ok_or("These saved shares do not exist")?.shares(None));
    }
    let mut parts = input.parts;
    let group = check(catalog, &doc.org_id, input.basis, &mut parts)?;
    let shares = Shares {
        group,
        basis: input.basis,
        parts,
        name: None,
        saved: None,
        rule: None,
    };
    if shares.basis == ShareBasis::Amount {
        let (total, _, _) = crate::financial::preview::amounts(doc);
        if total.is_none() {
            return Err("The invoice has no total yet. Enter it first, or use percentages".into());
        }
        if shares.problem(total.as_ref()).is_some() {
            return Err("The shares have to add up to the total of the invoice".into());
        }
    }
    Ok(shares)
}

/// Divides the document, or only shows what would come out.
pub fn apply(
    catalog: Catalog<'_>,
    saved: &[SavedShares],
    doc: &mut Document,
    input: Input,
) -> Result<Value, String> {
    let dry_run = input.dry_run;
    let shares = read(catalog, saved, doc, input)?;
    if let Some(other) = catalog.shares(&doc.org_id, &doc.tags) {
        if other.group != shares.group {
            let name = catalog
                .group(&doc.org_id, &other.group)
                .map_or("", |group| &group.name);
            return Err(format!(
                "The invoice is already divided by \"{name}\". An invoice can only be divided by one group"
            ));
        }
    }
    let shown = show(catalog, doc, &shares);
    if !dry_run {
        catalog.set_shares(doc, shares);
    }
    Ok(shown)
}

// ---------- saved shares ----------

impl SavedShares {
    /// A copy for an invoice.
    pub fn shares(&self, rule: Option<&str>) -> Shares {
        Shares {
            group: self.group.clone(),
            basis: ShareBasis::Percent,
            parts: self.parts.clone(),
            name: Some(self.name.clone()),
            saved: Some(self.id.clone()),
            rule: rule.map(str::to_owned),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedInput {
    pub name: String,
    pub parts: Vec<Share>,
}

/// Creates saved shares, or changes those with this ID. Invoices keep the shares that they have.
pub fn save(
    s: &mut State,
    org: &str,
    id: Option<&str>,
    input: SavedInput,
) -> Result<SavedShares, String> {
    let SavedInput { name, mut parts } = input;
    let name = name.trim().to_owned();
    if name.is_empty() {
        return Err("Enter a name for the shares".into());
    }
    let same = |saved: &&SavedShares| {
        saved.org_id == org
            && id != Some(&saved.id)
            && saved.name.to_lowercase() == name.to_lowercase()
    };
    if s.saved_shares.iter().any(|saved| same(&saved)) {
        return Err(format!("Shares named \"{name}\" already exist"));
    }
    let group = check(Catalog::of(s), org, ShareBasis::Percent, &mut parts)?;
    if let Some(id) = id {
        let index = s
            .saved_shares
            .iter()
            .position(|saved| saved.id == id && saved.org_id == org)
            .ok_or("Not found")?;
        if s.saved_shares[index].group != group {
            return Err(
                "Saved shares cannot move to another group. Create new ones instead".into(),
            );
        }
        let saved = &mut s.saved_shares[index];
        (saved.name, saved.parts) = (name, parts);
        return Ok(saved.clone());
    }
    let saved = SavedShares {
        id: new_id(),
        org_id: org.into(),
        name,
        group,
        parts,
        created_at: Utc::now(),
    };
    s.saved_shares.push(saved.clone());
    Ok(saved)
}

pub fn delete(s: &mut State, org: &str, id: &str) -> Result<(), String> {
    let known = |saved: &SavedShares| saved.id == id && saved.org_id == org;
    if !s.saved_shares.iter().any(known) {
        return Err("Not found".into());
    }
    let rules = s.tagging_rules.iter();
    let users: Vec<_> = rules
        .filter(|rule| rule.shares.as_deref() == Some(id))
        .map(|rule| format!("\"{}\"", rule.name))
        .collect();
    if !users.is_empty() {
        return Err(format!(
            "Tagging rules use these shares: {}. Change them first",
            users.join(", ")
        ));
    }
    s.saved_shares.retain(|saved| !known(saved));
    Ok(())
}

/// Why a tag or a group cannot be deleted. Without it, the amounts of its invoices would be unknown.
/// Nobody can change an ignored invoice, so its shares do not count and go away with the tag.
pub fn in_use(s: &State, org: &str, uses: impl Fn(&str, &[Share]) -> bool) -> Option<String> {
    let mut saved = s.saved_shares.iter().filter(|saved| saved.org_id == org);
    if let Some(saved) = saved.find(|saved| uses(&saved.group, &saved.parts)) {
        return Some(format!(
            "The saved shares \"{}\" use it. Change or delete them first",
            saved.name
        ));
    }
    let catalog = Catalog::of(s);
    let docs = s
        .documents
        .iter()
        .filter(|doc| doc.org_id == org && doc.status != DocStatus::Ignored);
    let count = docs
        .filter_map(|doc| catalog.shares(org, &doc.tags))
        .filter(|shares| uses(&shares.group, &shares.parts))
        .count();
    (count > 0).then(|| {
        format!("Invoices are divided with it: {count}, including those in Recently Deleted. Change their shares first")
    })
}

#[cfg(test)]
mod tests;
