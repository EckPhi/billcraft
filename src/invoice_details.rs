use anyhow::{bail, ensure, Context, Result};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

macro_rules! field_keys {
    ($name:ident { $($(#[$note:meta])* $key:ident),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub(crate) enum $name { $($(#[$note])* $key),+ }
    };
}

field_keys!(Field {
    DueDate,
    PaymentTerms,
    PoNumber,
    Project,
    RecipientName,
    Attention,
    BillingAddress,
    Total,
    Subtotal,
    OutstandingBalance,
    /// The first and last day of the service, both or neither.
    ServiceStart,
    ServiceEnd,
    /// The number of the invoice that a credit note names.
    CreditedInvoice,
    /// One of the keys of `PaymentMethod`.
    PaymentMethod,
    /// What may be deducted from the total for an early payment ("Skonto"), such as `3%` or `12.50`.
    Discount,
    /// The last day on which that is possible.
    DiscountDate,
});

/// How an invoice gets paid. Nobody transfers money for the last two.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentMethod {
    Transfer,
    DirectDebit,
    Paid,
}

impl PaymentMethod {
    const ALL: [Self; 3] = [Self::Transfer, Self::DirectDebit, Self::Paid];

    pub fn key(self) -> &'static str {
        match self {
            Self::Transfer => "transfer",
            Self::DirectDebit => "direct_debit",
            Self::Paid => "paid",
        }
    }

    pub fn of(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|method| method.key() == key)
    }
}

/// A cash discount.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Discount {
    /// In thousandths of a percent.
    Percent(u64),
    /// In cents.
    Amount(u64),
}

impl Discount {
    /// Reads `3%`, `2,5 %` or `12.50`.
    pub fn of(raw: &str) -> Option<Self> {
        let raw = raw.trim().replace(',', ".");
        let (number, percent) = match raw.strip_suffix('%') {
            Some(number) => (number.trim_end(), true),
            None => (&*raw, false),
        };
        let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
        let digits = if percent { 3 } else { 2 };
        let plain = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
        if whole.is_empty()
            || whole.len() > 9
            || fraction.len() > digits
            || number.ends_with('.')
            || !plain(whole)
            || !plain(fraction)
        {
            return None;
        }
        let value: u64 = format!("{whole}{fraction:0<digits$}").parse().ok()?;
        match percent {
            _ if value == 0 => None,
            true => (value < 100_000).then_some(Self::Percent(value)),
            false => Some(Self::Amount(value)),
        }
    }

    pub fn text(self) -> String {
        match self {
            Self::Percent(value) => {
                let text = format!("{}.{:03}", value / 1000, value % 1000);
                format!("{}%", text.trim_end_matches('0').trim_end_matches('.'))
            }
            Self::Amount(cents) => format!("{}.{:02}", cents / 100, cents % 100),
        }
    }

    /// What is left of a total in cents.
    pub fn reduced(self, total: u64) -> Option<u64> {
        let less = match self {
            Self::Percent(value) => {
                let product = u128::from(total) * u128::from(value);
                u64::try_from((product + 50_000) / 100_000).ok()?
            }
            Self::Amount(cents) => cents,
        };
        total
            .checked_sub(less)
            .filter(|left| *left > 0 && *left < total)
    }
}
field_keys!(ItemField {
    Description,
    Quantity,
    UnitPrice,
    Amount,
    TaxRate,
    TaxAmount,
    ServiceStart,
    ServiceEnd,
});
field_keys!(TaxField {
    Rate,
    TaxableAmount,
    TaxAmount
});
field_keys!(AccountField {
    BankName,
    PaymentMethod,
    Payee,
    Iban,
    Bic,
    Reference,
    Remittance
});

pub(crate) type Fields<K, T> = BTreeMap<K, Option<T>>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, bound(deserialize = "T: Deserialize<'de>"))]
pub(crate) struct Details<T> {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: Fields<Field, T>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<Fields<ItemField, T>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_breakdown: Option<Vec<Fields<TaxField, T>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accounts: Option<Vec<Fields<AccountField, T>>>,
}

impl<T> Default for Details<T> {
    fn default() -> Self {
        Self {
            fields: BTreeMap::new(),
            items: None,
            tax_breakdown: None,
            accounts: None,
        }
    }
}

impl<T> Details<T> {
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
            && self.items.is_none()
            && self.tax_breakdown.is_none()
            && self.accounts.is_none()
    }

    pub fn apply(&mut self, patch: Self) {
        self.fields.extend(patch.fields);
        if patch.items.is_some() {
            self.items = patch.items;
        }
        if patch.tax_breakdown.is_some() {
            self.tax_breakdown = patch.tax_breakdown;
        }
        if patch.accounts.is_some() {
            self.accounts = patch.accounts;
        }
    }
}

impl Details<String> {
    pub fn parse_patch(value: &Value) -> Result<Self> {
        ensure!(value.is_object(), "Invoice details must be an object");
        for key in ["items", "tax_breakdown", "accounts"] {
            ensure!(
                value.get(key).is_none_or(Value::is_array),
                "{key} must be an array"
            );
        }
        let mut details: Self = serde_json::from_value(value.clone())?;
        validate(&mut details.fields, |key, raw| match key {
            Field::DueDate => date(raw, "due date"),
            Field::DiscountDate => date(raw, "end of the cash discount"),
            Field::Discount => Discount::of(raw).map(Discount::text).context(
                "Enter the cash discount as a percentage such as 3% or as an amount such as 12.50",
            ),
            Field::ServiceStart | Field::ServiceEnd => date(raw, "service period"),
            Field::Subtotal | Field::OutstandingBalance | Field::Total => manual_decimal(raw),
            Field::BillingAddress => text(raw, true),
            Field::PaymentMethod => PaymentMethod::of(raw)
                .map(|method| method.key().into())
                .context("Unknown payment method"),
            _ => text(raw, false),
        })?;
        validate_rows(&mut details.items, 1000, |key, raw| match key {
            ItemField::Description => text(raw, true),
            ItemField::ServiceStart | ItemField::ServiceEnd => date(raw, "service period"),
            _ => manual_decimal(raw),
        })?;
        for row in details.items.iter().flatten() {
            period(row, ItemField::ServiceStart, ItemField::ServiceEnd)?;
        }
        validate_rows(&mut details.tax_breakdown, 100, |_, raw| {
            manual_decimal(raw)
        })?;
        validate_rows(&mut details.accounts, 100, |key, raw| match key {
            AccountField::Iban => bank_field("iban", raw),
            AccountField::Bic => bank_field("bic", raw),
            _ => text(raw, false),
        })?;
        Ok(details)
    }

    /// The service period of the whole invoice. A patch can contain only one of its dates, so this
    /// also checks the merged result.
    pub fn service_period(&self) -> Result<Option<(NaiveDate, NaiveDate)>> {
        period(&self.fields, Field::ServiceStart, Field::ServiceEnd)
    }

    /// How a person said that the invoice gets paid.
    pub fn payment_method(&self) -> Option<PaymentMethod> {
        PaymentMethod::of(self.fields.get(&Field::PaymentMethod)?.as_deref()?)
    }

    /// The cash discount and its last day.
    pub fn discount(&self) -> Option<(Discount, NaiveDate)> {
        let value = |key| self.fields.get(&key)?.as_deref();
        let discount = Discount::of(value(Field::Discount)?)?;
        Some((discount, value(Field::DiscountDate)?.parse().ok()?))
    }

    pub fn changes_period(&self) -> bool {
        [Field::ServiceStart, Field::ServiceEnd]
            .iter()
            .any(|key| self.fields.contains_key(key))
    }

    /// The different service periods of the line items, the earliest first.
    pub fn item_periods(&self) -> std::collections::BTreeSet<(NaiveDate, NaiveDate)> {
        self.items
            .iter()
            .flatten()
            .filter_map(|row| {
                let found = period(row, ItemField::ServiceStart, ItemField::ServiceEnd);
                found.ok().flatten()
            })
            .collect()
    }
}

fn date(raw: &str, name: &str) -> Result<String> {
    NaiveDate::parse_from_str(raw, "%Y-%m-%d")
        .ok()
        .filter(|date| date.format("%Y-%m-%d").to_string() == raw)
        .with_context(|| format!("Use YYYY-MM-DD for the {name}"))?;
    Ok(raw.into())
}

fn period<K: Ord>(
    fields: &Fields<K, String>,
    start: K,
    end: K,
) -> Result<Option<(NaiveDate, NaiveDate)>> {
    let read = |key| fields.get(&key).and_then(Option::as_ref);
    let (start, end) = match (read(start), read(end)) {
        (None, None) => return Ok(None),
        (Some(start), Some(end)) => (start.parse()?, end.parse()?),
        _ => bail!("Enter both dates of the service period. Use the same date for a single day"),
    };
    ensure!(start <= end, "The service period ends before it starts");
    Ok(Some((start, end)))
}

fn bank_field(field: &str, raw: &str) -> Result<String> {
    crate::payment::normalize(field, raw).ok_or_else(|| anyhow::anyhow!("Invalid {field}"))
}

fn validate<K: Copy + Ord>(
    fields: &mut Fields<K, String>,
    normalize: impl Fn(K, &str) -> Result<String>,
) -> Result<()> {
    for (&key, value) in fields {
        *value = match value.as_deref().map(str::trim) {
            Some(raw) if !raw.is_empty() => Some(normalize(key, raw)?),
            _ => None,
        };
    }
    Ok(())
}

fn validate_rows<K: Copy + Ord>(
    rows: &mut Option<Vec<Fields<K, String>>>,
    limit: usize,
    normalize: impl Fn(K, &str) -> Result<String>,
) -> Result<()> {
    if let Some(rows) = rows {
        ensure!(rows.len() <= limit, "Too many invoice rows");
        for row in rows {
            validate(row, &normalize)?;
        }
    }
    Ok(())
}

fn text(raw: &str, multiline: bool) -> Result<String> {
    ensure!(
        raw.len() <= 2048
            && !raw
                .chars()
                .any(|c| c.is_control() && !(multiline && matches!(c, '\n' | '\r'))),
        "Invalid invoice text"
    );
    Ok(raw.into())
}

fn manual_decimal(raw: &str) -> Result<String> {
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let unsigned = raw.strip_prefix(['-', '+']).unwrap_or(raw);
    let valid = unsigned.split_once('.').map_or_else(
        || digits(unsigned),
        |(whole, fraction)| digits(whole) && digits(fraction),
    );
    if raw.len() > 128 || !valid {
        bail!("Enter a decimal number using a dot, without grouping separators");
    }
    Ok(raw.into())
}
/// A printed label without its case and punctuation, so that "Rechnungs-Nr.:" and "Rechnungs Nr" are
/// the same.
pub(crate) fn label_key(text: &str) -> String {
    let text: String = text
        .chars()
        .filter(|c| !matches!(c, '.' | '(' | ')' | '*' | '_' | ':'))
        .map(|c| if c == '-' { ' ' } else { c })
        .collect();
    let words = text.split_whitespace().collect::<Vec<_>>();
    words.join(" ").to_lowercase()
}

macro_rules! label_pattern {
    ($name:ident, $pattern:expr) => {
        static $name: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            let currency = r"(?:\s(?:in\s)?(?:eur|euro|usd|gbp|chf|€|\$|£))?";
            let tax = r"(?:\d+\s?%\s)?(?:ust|mwst|umsatzsteuer|mehrwertsteuer|vat|tax|gst)";
            let pattern = $pattern.replace("TAX", tax);
            regex::Regex::new(&format!("^(?:{pattern}){currency}$")).expect("label of an amount")
        });
    };
}

label_pattern!(
    TOTAL,
    concat!(
        r"(?:invoice total|grand total|total|total amount|total invoice amount|invoice amount|gesamt",
        r"|gesamtbetrag|gesamtsumme|gesamtpreis|rechnungsbetrag|rechnungssumme|rechnungsgesamtbetrag|endbetrag|endsumme)",
        r"(?: (?:brutto|gross|(?:inkl|inklusive|incl|inc|including) TAX))?",
        r"|(?:summe|betrag) (?:brutto|(?:inkl|inklusive) TAX)|bruttobetrag|bruttosumme|gross total|gross amount"
    )
);
label_pattern!(
    SUBTOTAL,
    concat!(
        r"subtotal|sub total|zwischensumme|nettobetrag|nettosumme|nettogesamtbetrag|net total|total net",
        r"|(?:netto gesamt|(?:gesamt|gesamtbetrag|gesamtsumme|gesamtpreis|summe|zwischensumme|rechnungsbetrag) netto)",
        r"|(?:total|subtotal|sub total) (?:before|excluding|excl|exc|ex|without) TAX",
        r"|(?:gesamt|gesamtbetrag|gesamtsumme|gesamtpreis|summe|betrag|zwischensumme) (?:exkl|exklusive|ohne|vor) TAX"
    )
);

pub(crate) fn total_label(label: &str) -> bool {
    TOTAL.is_match(&label_key(label))
}

/// A total that does not say whether it contains tax.
pub(crate) fn bare_total_label(label: &str) -> bool {
    matches!(
        label_key(label).as_str(),
        "total" | "total amount" | "gesamt" | "gesamtbetrag" | "gesamtsumme" | "gesamtpreis"
    )
}

/// The label of a total or a sum before tax that can also be the price of a single item. It counts
/// only if nothing on the page says it more clearly.
pub(crate) fn weak_label(label: &str) -> bool {
    label_key(label).starts_with("gesamtpreis")
}

/// What is left to pay. It is the total only if nothing was paid before.
pub(crate) fn payable_label(label: &str) -> bool {
    matches!(
        label_key(label).as_str(),
        "zahlbetrag" | "zu zahlender betrag" | "amount payable" | "total payable"
    )
}

/// The sum before tax.
pub(crate) fn subtotal_label(label: &str) -> bool {
    SUBTOTAL.is_match(&label_key(label))
}

pub(crate) fn balance_label(label: &str) -> bool {
    matches!(
        label_key(label).as_str(),
        "outstanding balance"
            | "balance due"
            | "total due"
            | "total amount due"
            | "amount due"
            | "amount payable"
            | "total payable"
            | "offener betrag"
            | "restbetrag"
            | "zu zahlen"
            | "zu zahlender betrag"
            | "zahlbetrag"
            | "fälliger betrag"
    )
}

/// Canonical decimal strings preserve precision and avoid implicit rounding of quantities and prices.
pub(crate) fn printed_decimal(raw: &str) -> Option<String> {
    let mut text = raw.trim().trim_end_matches('%').trim();
    let currency = |word: &str| word.len() == 3 && word.bytes().all(|c| c.is_ascii_uppercase());
    if let Some((prefix, rest)) = text.split_once(char::is_whitespace) {
        if currency(prefix) {
            text = rest.trim_start();
        }
    }
    if let Some((rest, suffix)) = text.rsplit_once(char::is_whitespace) {
        if currency(suffix) {
            text = rest.trim_end();
        }
    }
    let text = text
        .trim_matches(|c| matches!(c, '€' | '$' | '£' | '¥'))
        .trim();
    let (sign, number) = text
        .strip_prefix('-')
        .map_or(("", text), |number| ("-", number));
    let number = number.strip_prefix('+').unwrap_or(number);
    // "-€5.00" has the sign in front.
    let number = number
        .trim_start_matches(|c: char| c.is_whitespace() || "€$£¥".contains(c))
        .trim_end();
    if number.is_empty()
        || !number.chars().all(|c| {
            c.is_ascii_digit() || matches!(c, ',' | '.' | ' ' | '\u{a0}' | '\u{202f}' | '\'' | '’')
        })
    {
        return None;
    }
    let separators = number.matches([',', '.']).count();
    let last = number.rfind([',', '.']);
    let (integer, fraction, decimal_separator) = match last {
        None => (number, "", None),
        Some(pos) => {
            let (left, right) = (&number[..pos], &number[pos + 1..]);
            let sep = number.as_bytes()[pos] as char;
            if right.is_empty() || !right.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            if separators == 1 && right.len() == 3 && (1..=3).contains(&left.len()) && left != "0" {
                return None; // A single separator followed by three digits can indicate grouping.
            }
            if separators > 1 && number.matches(sep).count() == separators {
                (number, "", None)
            } else {
                (left, right, Some(sep))
            }
        }
    };
    let mut groups = integer.split(|c: char| !c.is_ascii_digit());
    let first = groups.next().unwrap_or_default();
    if first.is_empty() || decimal_separator.is_some_and(|separator| integer.contains(separator)) {
        return None;
    }
    if integer.len() != first.len() && (first.len() > 3 || !groups.all(|group| group.len() == 3)) {
        return None;
    }
    let digits: String = integer.chars().filter(char::is_ascii_digit).collect();
    let integer = digits.trim_start_matches('0');
    let fraction = fraction.trim_end_matches('0');
    let integer = if integer.is_empty() { "0" } else { integer };
    let sign = if integer == "0" && fraction.is_empty() {
        ""
    } else {
        sign
    };
    Some(if fraction.is_empty() {
        format!("{sign}{integer}")
    } else {
        format!("{sign}{integer}.{fraction}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_discount_is_exact() {
        let left = |raw: &str, total| Discount::of(raw).unwrap().reduced(total);
        assert_eq!(left("3%", 10_000), Some(9_700));
        // 2.5 % of 10.10 EUR is 0.2525 EUR.
        assert_eq!(left("2,5 %", 1_010), Some(985));
        assert_eq!(left("12.50", 10_000), Some(8_750));
        assert_eq!(left("12.50", 1_250), None);
        assert_eq!(left("0.001%", 100), None);
        for wrong in ["", "%", "0%", "100%", "-3%", "3.", "1.234", "drei", "1e3"] {
            assert_eq!(Discount::of(wrong), None, "{wrong}");
        }
        for (raw, text) in [("3,0%", "3%"), ("2.25 %", "2.25%"), ("5", "5.00")] {
            assert_eq!(Discount::of(raw).unwrap().text(), text);
        }
    }
}
