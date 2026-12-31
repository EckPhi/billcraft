//! Labels and their values on a page: beside each other, or the value below its label. A value that
//! could belong to two labels gets none.
use super::layout;
use crate::invoice_details::{
    balance_label, bare_total_label, label_key, printed_decimal, subtotal_label, total_label,
};
use regex::Regex;
use std::collections::BTreeSet;
use std::sync::LazyLock;

/// A text with wide gaps around it, and where it is in the line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Cell<'a> {
    pub text: &'a str,
    /// Counted in characters.
    pub start: usize,
    pub end: usize,
}

impl Cell<'_> {
    /// The two start or end at the same place, as far as the text of a PDF can tell.
    pub fn aligned(&self, other: &Self) -> bool {
        self.start.abs_diff(other.start) <= 2 || self.end.abs_diff(other.end) <= 2
    }
}

pub(super) fn cells(line: &str) -> Vec<Cell<'_>> {
    static GAP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\s{2,}|\t|\s*\|\s*").expect("gap between columns"));
    let mut found = Vec::new();
    let mut at = 0;
    let gaps = GAP.find_iter(line).map(|gap| (gap.start(), gap.end()));
    for (start, end) in gaps.chain([(line.len(), line.len())]) {
        let text = &line[at..start];
        let trimmed = text
            .trim_start_matches('#')
            .trim_matches(|c: char| c.is_whitespace() || "*_".contains(c));
        // The line below the header of a Markdown table says nothing.
        let ruler = trimmed.len() > 2 && trimmed.chars().all(|c| ":-".contains(c));
        if !trimmed.is_empty() && !ruler {
            let before = &line[..at + text.find(trimmed).unwrap_or(0)];
            let start = before.chars().count();
            found.push(Cell {
                text: trimmed,
                start,
                end: start + trimmed.chars().count(),
            });
        }
        at = end;
    }
    found
}

/// A printed label with its value.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Pair<'a> {
    /// In the form of `label_key`.
    pub label: String,
    pub value: &'a str,
    /// All other texts up to the next label in the same line.
    pub more: Vec<&'a str>,
}

impl Pair<'_> {
    /// Whether the line ends with an amount, like an entry of a list.
    pub fn entry(&self) -> bool {
        self.more.last().is_some_and(|text| money(text))
    }

    /// The only amount that the label can mean, with its currency.
    pub fn amount(&self) -> Option<String> {
        let mut texts = std::iter::once(self.value).chain(self.more.iter().copied());
        let currency = |text: &str| {
            matches!(text, "€" | "$" | "£" | "¥")
                || text.len() == 3 && text.bytes().all(|c| c.is_ascii_uppercase())
        };
        let mut amount: Option<String> = None;
        let mut code = None;
        if texts.any(|text| {
            if currency(text) {
                return code.replace(text).is_some();
            }
            amount.replace(text.to_owned()).is_some()
        }) {
            return None;
        }
        let amount = amount.filter(|amount| !cut(amount))?;
        Some(match code {
            Some(code) => format!("{code} {amount}"),
            None => amount,
        })
    }
}

const NUMBERS: &[&str] = &[
    "rechnungsnummer",
    "rechnungsnr",
    "rechnungs nr",
    "rechnung nr",
    "rechnung nummer",
    "invoice number",
    "invoice no",
    "invoice nr",
    "invoice #",
    "invoice id",
    "bill number",
    "bill no",
    "tax invoice number",
    "tax invoice no",
];
const CREDIT_NUMBERS: &[&str] = &[
    "gutschriftsnummer",
    "gutschriftnummer",
    "gutschrift nummer",
    "gutschriftsnr",
    "gutschrifts nr",
    "gutschrift nr",
    "rechnungskorrektur nr",
    "rechnungskorrekturnummer",
    "korrekturrechnung nr",
    "stornorechnung nr",
    "credit note number",
    "credit note no",
    "credit note #",
    "credit memo number",
    "credit memo no",
    "credit memo #",
];
const DATES: &[&str] = &[
    "rechnungsdatum",
    "rechnungs datum",
    "datum der rechnung",
    "rechnung vom",
    "ausstellungsdatum",
    "ausgestellt am",
    "belegdatum",
    "gutschriftsdatum",
    "invoice date",
    "bill date",
    "billing date",
    "tax invoice date",
    "date of issue",
    "issue date",
    "date issued",
    "issued",
    "issued on",
    "credit note date",
];
const DUE: &[&str] = &[
    "due date",
    "date due",
    "due",
    "due on",
    "due by",
    "payment due",
    "payment due date",
    "payment due by",
    "pay by",
    "please pay by",
    "fälligkeitsdatum",
    "fälligkeit",
    "fällig",
    "fällig am",
    "fällig bis",
    "zahlbar bis",
    "zahlbar bis zum",
    "zahlbar bis spätestens",
    "zahlbar ohne abzug bis",
    "zu zahlen bis",
    "zu bezahlen bis",
];
/// Labels of values that BillCraft does not read, but that must not be taken for a value.
const OTHER: &[&str] = &[
    "seite",
    "page",
    "bearbeiter",
    "bearbeiterin",
    "sachbearbeiter",
    "ansprechpartner",
    "kontakt",
    "contact",
    "ihr zeichen",
    "unser zeichen",
    "zeichen",
    "referenz",
    "reference",
    "your reference",
    "our reference",
    "betrag",
    "amount",
    "projekt",
    "project",
    "währung",
    "currency",
    "kunde",
    "customer",
    "uid",
    "vat id",
    "telefon",
    "phone",
    "tel",
    "e mail",
    "email",
    "status",
    "objekt",
    "zahlungsart",
    "payment method",
    "zahlungsbedingungen",
    "payment terms",
    "terms",
    "zahlungsziel",
    "vertrag",
    "contract",
    "lieferung",
    "account",
    "konto",
];

/// What an invoice number label says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Number {
    Credit,
    Invoice,
    /// Only "Nummer", which needs a heading nearby.
    Plain,
}

pub(super) fn number_label(label: &str) -> Option<Number> {
    if CREDIT_NUMBERS.contains(&label) {
        Some(Number::Credit)
    } else if NUMBERS.contains(&label) {
        Some(Number::Invoice)
    } else {
        matches!(label, "nummer" | "number").then_some(Number::Plain)
    }
}

/// Whether the label is the date of the invoice, and whether it says so clearly.
pub(super) fn date_label(label: &str) -> Option<bool> {
    match label {
        "datum" | "date" => Some(false),
        _ => DATES.contains(&label).then_some(true),
    }
}

pub(super) fn due_label(label: &str) -> bool {
    DUE.contains(&label)
}

/// Labels of the service period that mean nothing else when they stand alone.
pub(super) fn period_label(label: &str) -> bool {
    matches!(
        label,
        "zeitraum" | "rechnungszeitraum" | "period" | "invoice period"
    )
}

/// A label whose value BillCraft reads.
fn known(label: &str) -> bool {
    number_label(label).is_some()
        || date_label(label).is_some()
        || due_label(label)
        || period_label(label)
        || super::period::is_label(label)
        || super::credit::is_label(label)
        || total_label(label)
        || subtotal_label(label)
        || balance_label(label)
}

/// Whether the text is a label and not a value.
pub(super) fn is_label(text: &str) -> bool {
    let key = label_key(text);
    if known(&key)
        || OTHER.contains(&key.as_str())
        || layout::field(text).is_some()
        || super::details::scalar(&key).is_some()
        || super::details::is_column(&key)
        || super::sender::is_label(&key)
    {
        return true;
    }
    static ENDING: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:nummer|\bnr|datum|zeitraum|zeichen|\bnumber|\bno|\bdate|\bid|period)$")
            .expect("ending of a label")
    });
    // "Invoice INV-7" is a title.
    static TITLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^(?:(?:tax )?invoice|rechnung|gutschrift|credit note)(?:(?: \w{1,6})? \S*\d\S*)?$",
        )
        .expect("title of an invoice")
    });
    TITLE.is_match(&key) || !key.contains(|c: char| c.is_ascii_digit()) && ENDING.is_match(&key)
}

/// A printed date, with its place or weekday in front and other words behind. If the order of day and
/// month is not clear, or if it is a period, there is none.
pub(super) fn date(raw: &str) -> Option<String> {
    static DATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"(?i)^(?:\p{{L}}[\p{{L}}. ]{{1,30}},\s+)?{DAY}(?P<rest>(?:[\s.,;)].*)?)$"
        ))
        .expect("printed date")
    });
    static OTHER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"(?i)^\s*(?:[-–—]|(?:bis|to|until|through)\b)|{DAY}"
        ))
        .expect("end of a period")
    });
    let found = DATE.captures(raw.trim())?;
    let day = clear_date(found.get(1)?.as_str())?;
    (!OTHER.is_match(&found["rest"])).then_some(day)
}

/// The ways to print a day.
const DAY: &str = concat!(
    r"((?:\d{4}-\d{1,2}-\d{1,2}|\d{1,2}\.\s?\d{1,2}\.\s?(?:\d{4}|\d{2})|\d{1,2}/\d{1,2}/(?:\d{4}|\d{2})",
    r"|\d{1,2}(?:(?:st|nd|rd|th)?\.?\s|\.|-)\p{L}{3,9}(?:\.?,?\s|-)\d{4}|\p{L}{3,9}\.?\s\d{1,2}(?:st|nd|rd|th)?,?\s\d{4}))"
);

fn clear_date(day: &str) -> Option<String> {
    if let Some((first, rest)) = day.split_once('/') {
        let second = rest.split('/').next()?;
        let (first, second) = (first.parse::<u32>().ok()?, second.parse::<u32>().ok()?);
        if first <= 12 && second <= 12 && first != second {
            return None;
        }
    }
    let date = crate::template::parse_date(day)?;
    chrono::NaiveDate::parse_from_str(&date, "%Y-%m-%d").ok()?;
    Some(date)
}

/// Whether the text is about a discount. An earlier payment for it has a date of its own.
fn discount(text: &str) -> bool {
    static DISCOUNT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)skonto|discount|rabatt|\d\s*%").expect("discount"));
    DISCOUNT.is_match(text)
}

/// A due date in a sentence, such as "Zahlbar ohne Abzug bis 18.09.2026".
pub(super) fn due_sentence(text: &str) -> Option<String> {
    static SENTENCE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"(?ix)(?:^|[^\p{{L}}])
              (?:(?:(?:zahlbar|zahlen|bezahlen|überweisen|begleichen)\b[^.:;\d]{{0,60}}?\bbis
                    |(?:zahlbar|fällig)(?:\s+(?:ist|sind|wird|netto|spätestens|ohne\s+abzug|zur\s+zahlung))*\s+(?:bis|am|per|zum))
                  \s+(?:(?:zum|spätestens|einschließlich)\s+)*
                |(?:please\s+pay\b[^.:;\d]{{0,40}}?|payable|due)\s+(?:by|on|before|until)\s+(?:the\s+)?
                |due(?:\s+date)?\s+)
              {DAY}(?:[^\d/]|$)",
        ))
        .expect("due date in a sentence")
    });
    if discount(text) {
        return None;
    }
    let mut found = SENTENCE.captures_iter(text);
    let day = found.next()?.get(1)?.as_str().to_owned();
    found.next().is_none().then(|| clear_date(&day))?
}

/// The number of an invoice, without the date that can follow it. Words, labels and dates are none.
pub(crate) fn number(raw: &str) -> Option<String> {
    static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^[\p{L}0-9][\p{L}0-9._/#-]*(?:\s[/-]\s[\p{Lu}0-9][\p{Lu}0-9._/-]*",
            r"|\s[\p{Lu}0-9._/-]*[0-9][\p{Lu}0-9._/-]*)*$"
        ))
        .expect("invoice number")
    });
    let raw = raw.trim().trim_start_matches('#').trim_start();
    static COPY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\s\(\p{L}+\)$").expect("remark behind a number"));
    let raw = COPY.replace(raw, "");
    let raw = TAIL.replace(&raw, "");
    let number = raw.trim_end_matches([',', ';', '.']).trim_end();
    let first = number.split(' ').next()?;
    // "Seite 1" is not a number, but "RE 1" is.
    let word = !first.contains(|c: char| c.is_ascii_digit())
        && (first.chars().count() > 4 || first.chars().any(char::is_lowercase));
    // Two plain numbers can be two values.
    let digits = |part: &str| part.chars().all(|c| c.is_ascii_digit());
    let several = number.contains(' ') && number.split(' ').all(digits);
    let valid = number.chars().count() <= 40
        && !several
        && number.contains(|c: char| c.is_ascii_digit())
        && (!word || !number.contains(' '))
        && NUMBER.is_match(number)
        && date(number).is_none();
    valid.then(|| number.to_owned())
}

/// Whether the text can be the value of the label.
fn fits(label: &str, text: &str) -> bool {
    if is_label(text) {
        false
    } else if number_label(label).is_some() || super::credit::is_label(label) {
        number(text).is_some()
    } else if date_label(label).is_some() || due_label(label) {
        date(text).is_some()
    } else if period_label(label) || super::period::is_label(label) {
        super::period::parse(text).is_some()
    } else {
        money(text)
    }
}

/// An amount with a currency or with cents, not a count or a year.
pub(super) fn money(text: &str) -> bool {
    static MONEY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"[.,]\d{2}(?:\D|$)|[€$£¥]|\b[A-Z]{3}\b").expect("amount of money")
    });
    printed_decimal(text).is_some() && MONEY.is_match(text)
}

/// The date behind an invoice number, such as in "4711 vom 01.12.2026".
pub(super) fn date_of_number(raw: &str) -> Option<String> {
    let tail = TAIL.captures(raw.trim())?;
    tail.name("of")?;
    clear_date(tail.get(2)?.as_str())
}

static TAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)(?:(?P<of>,?\s+(?:vom|dated|of|from))|\s*,|\s+[/–-]|)\s+{DAY}\.?$"
    ))
    .expect("date of a number")
});

/// "053,23" can be the rest of "1.053,23" below a stamp.
pub(crate) fn cut(raw: &str) -> bool {
    static CUT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\D*0\d").expect("rest of an amount"));
    CUT.is_match(raw)
}

fn cents(raw: &str) -> Option<f64> {
    printed_decimal(raw)?.parse::<f64>().ok().map(f64::abs)
}

static RATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d{1,2}(?:[.,]\d+)?)\s?%").expect("tax rate"));
static AMOUNT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\d{1,3}(?:[.'\x20]\d{3})+,\d{2}|\d{1,3}(?:[,'\x20]\d{3})+\.\d{2}|\d+[.,]\d{2}")
        .expect("amount")
});

/// The rate, the amount before tax and the tax of a line that is about tax. Tax that the amounts
/// above already contain has other words, such as "inkl." or "davon".
fn tax_line(line: &str) -> Option<(Option<f64>, Option<f64>, f64)> {
    static TAX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?ix)^[\s|*_]*(?:(?:zzgl\.?|zuzüglich|plus|\+|add)\s*(?:[^\d\s]+\s+){0,3}?)?(?:gesetzl\.?\s+)?",
            r"(?:\d{1,2}(?:[.,]\d+)?\s?%\s*)?(?:ust|mwst|umsatzsteuer|mehrwertsteuer|steuer|vat|gst|(?:sales\s+)?tax)\b",
            r".*[.,]\d{2}\s*(?:€|\$|£|[a-z]{3})?[\s|*_]*$"
        ))
        .expect("tax line")
    });
    if !TAX.is_match(line) {
        return None;
    }
    let rate = RATE.captures(line);
    let rate = rate.and_then(|rate| rate[1].replace(',', ".").parse().ok());
    let plain = RATE.replace_all(line, " % ");
    let amounts: Vec<_> = AMOUNT
        .find_iter(&plain)
        .filter_map(|raw| cents(raw.as_str()))
        .collect();
    match amounts[..] {
        [.., net, tax, gross] if (net + tax - gross).abs() < 0.02 => Some((rate, Some(net), tax)),
        [.., net, tax] if tax < net => Some((rate, Some(net), tax)),
        [.., tax] => Some((rate, None, tax)),
        [] => None,
    }
}

/// Whether the total is the sum before tax, or if that is not clear. The lines below it tell, and the
/// sum before tax if the page has one.
pub(crate) fn before_tax<'a>(
    total: &str,
    net: Option<f64>,
    below: impl IntoIterator<Item = &'a str>,
) -> bool {
    let Some(total) = cents(total) else {
        return false;
    };
    let mut taxes = Vec::new();
    for line in below
        .into_iter()
        .filter(|line| !line.trim().is_empty())
        .take(8)
    {
        if let Some(found) = tax_line(line) {
            taxes.push(found);
            continue;
        }
        let ends = beside(&cells(line)).iter().any(|pair| {
            total_label(&pair.label) && !bare_total_label(&pair.label) || balance_label(&pair.label)
        });
        if ends {
            break;
        }
    }
    // A line without tax still counts with its base.
    taxes.retain(|(_, net, tax)| *tax > 0. || net.is_some());
    let bases: Option<f64> = taxes.iter().map(|(_, net, _)| *net).sum();
    taxes.retain(|(_, _, tax)| *tax > 0.);
    if taxes.is_empty() {
        return false;
    }
    let tax: f64 = taxes.iter().map(|(_, _, tax)| tax).sum();
    let adds_up = |net: f64| (net + tax - total).abs() < 0.03;
    // The rate tells as well whether the total already contains the tax.
    let contained = match taxes[..] {
        [(Some(rate), _, tax)] => (total * rate / (100. + rate) - tax).abs() < 0.02,
        _ => false,
    };
    !(contained || bases.is_some_and(adds_up) || net.is_some_and(adds_up))
}

pub(super) fn pairs_of_quote(quote: &str) -> Vec<Pair<'_>> {
    pairs(&quote.lines().collect::<Vec<_>>())
        .into_iter()
        .flatten()
        .collect()
}

/// The labels and values of each line. A value below its label is in the line of the value.
pub(super) fn pairs<'a>(lines: &[&'a str]) -> Vec<Vec<Pair<'a>>> {
    let mut found = all_pairs(lines);
    for line in contradictions(lines, &found) {
        found[line].retain(|pair| !sum_label(&pair.label));
    }
    found
}

fn sum_label(label: &str) -> bool {
    total_label(label) || subtotal_label(label)
}

/// The lines of totals and sums before tax that do not add up. One of them was misread, or a stamp
/// hides a part of it, and nobody can say which one.
pub(crate) fn unsure_totals(lines: &[&str]) -> BTreeSet<usize> {
    contradictions(lines, &all_pairs(lines))
}

fn contradictions(lines: &[&str], found: &[Vec<Pair>]) -> BTreeSet<usize> {
    let sums = |label: fn(&str) -> bool| -> Vec<(usize, f64)> {
        let pairs = found.iter().enumerate();
        let pairs = pairs.flat_map(|(line, pairs)| pairs.iter().map(move |pair| (line, pair)));
        pairs
            .filter(|(_, pair)| label(&pair.label))
            .filter_map(|(line, pair)| Some((line, cents(&pair.amount()?)?)))
            .collect()
    };
    let (nets, totals) = (sums(subtotal_label), sums(total_label));
    let mut wrong = BTreeSet::new();
    for (at, &(line, total)) in totals.iter().enumerate() {
        let start = at.checked_sub(1).map_or(0, |before| totals[before].0 + 1);
        let end = totals.get(at + 1).map_or(lines.len(), |next| next.0);
        let mut near: Vec<_> = (nets.iter().copied())
            .filter(|(net, _)| (start..line).contains(net))
            .collect();
        if near.is_empty() {
            // Some invoices print the parts of the total below it.
            let below = line + 1..end.min(line + 6);
            near.extend(nets.iter().copied().filter(|(net, _)| below.contains(net)));
        }
        if near.is_empty() {
            continue;
        }
        let fits = near.iter().any(|&(net_line, net)| {
            let between = if net_line < line {
                net_line + 1..line
            } else {
                line + 1..end.min(net_line + 4)
            };
            let others = near.iter().filter(|(other, _)| *other != net_line);
            let others = others.map(|&(_, value)| vec![value]);
            let between = between.filter(|at| near.iter().all(|(net, _)| net != at));
            adds_up(net, others.collect(), between.map(|at| lines[at]), total)
        });
        if !fits {
            wrong.insert(line);
            wrong.extend(near.iter().map(|(line, _)| line));
        }
    }
    wrong
}

/// Whether the amounts can lead from the sum before tax to the total. A line can add its amount or
/// take it away, or it only informs. Also `true` if the lines do not say enough.
fn adds_up<'a>(
    net: f64,
    mut parts: Vec<Vec<f64>>,
    lines: impl Iterator<Item = &'a str>,
    total: f64,
) -> bool {
    static TAX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:ust|mwst|umsatzsteuer|mehrwertsteuer|vat|gst|(?:sales )?tax)\b")
            .expect("tax")
    });
    let mut taxed = false;
    for line in lines {
        let tax = TAX.is_match(line);
        let plain = RATE.replace_all(line, " % ");
        let amounts = AMOUNT.find_iter(&plain);
        let mut amounts: Vec<_> = amounts.filter_map(|raw| cents(raw.as_str())).collect();
        if amounts.is_empty() {
            let Some(rate) = RATE.captures(line) else {
                continue;
            };
            let rate = rate[1].replace(',', ".").parse::<f64>();
            let Some(rate) = rate.ok().filter(|_| tax) else {
                // A discount without its amount.
                return true;
            };
            amounts.push((net * rate).round() / 100.);
        }
        taxed |= tax;
        parts.push(amounts);
    }
    if !taxed {
        return true;
    }
    let mut sums = vec![net];
    for part in parts {
        if sums.len() * (2 * part.len() + 1) > 20_000 {
            return true;
        }
        let changes = part.iter().flat_map(|amount| [*amount, -amount]);
        let changes: Vec<f64> = changes.chain([0.]).collect();
        sums = (sums.iter())
            .flat_map(|sum| changes.iter().map(move |change| sum + change))
            .collect();
    }
    // Each tax rate can be rounded.
    sums.iter().any(|sum| (sum - total).abs() < 0.05)
}

fn all_pairs<'a>(lines: &[&'a str]) -> Vec<Vec<Pair<'a>>> {
    let rows: Vec<_> = lines.iter().map(|line| cells(line)).collect();
    let mut found: Vec<Vec<Pair>> = rows.iter().map(|row| beside(row)).collect();
    let next = |from: usize| (from..rows.len()).find(|&index| !rows[index].is_empty());
    // Boxes can stand beside each other with their lines at different heights. If the label has a value
    // below it as well, the one beside it can belong to the other box.
    for (index, row) in rows.iter().enumerate() {
        let Some(below) = next(index + 1).filter(|below| below - index <= 2) else {
            continue;
        };
        found[index].retain(|pair| {
            let label = row.iter().find(|cell| label_key(cell.text) == pair.label);
            let dated = date_label(&pair.label).is_some() || due_label(&pair.label);
            !label.filter(|_| dated).is_some_and(|label| {
                let mut values = rows[below].iter().filter(|cell| label.aligned(cell));
                values.any(|cell| fits(&pair.label, cell.text) && cell.text != pair.value)
            })
        });
    }
    let mut used = None;
    // Labels above that still have no value.
    let mut open: Vec<usize> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        if row.is_empty() {
            continue;
        }
        let Some(below) = next(index + 1).filter(|below| below - index <= 2) else {
            continue;
        };
        let column = |cell: &Cell| super::details::is_item_column(&label_key(cell.text));
        if !found[index].is_empty()
            || !row.iter().all(|cell| is_label(cell.text))
            || row.iter().any(column)
        {
            continue;
        }
        let waiting = open.last().is_some_and(|&last| index - last <= 8);
        let named = |cell: &Cell| known(&label_key(cell.text));
        if row.iter().any(named) && !title(row) {
            open.push(index);
        }
        // In a list of labels or a list of values, it is not clear which ones belong together.
        let above = (index.saturating_sub(2)..index).rfind(|&above| !rows[above].is_empty());
        let value = |cell: &Cell| number(cell.text).is_some() || date(cell.text).is_some();
        if waiting
            || above.is_some_and(|above| used != Some(above) && rows[above].iter().all(value))
        {
            continue;
        }
        let Some(columns) = assign(row, &rows[below]) else {
            continue;
        };
        let label = |at: usize| label_key(row[at].text);
        // More rows of the same kind are a table.
        let after = next(below + 1).filter(|after| after - below <= 2);
        let table = after
            .and_then(|after| assign(row, &rows[after]))
            .is_some_and(|rest| {
                rest.iter()
                    .any(|&(at, cell)| known(&label(at)) && fits(&label(at), cell.text))
            });
        // "Datum" can also head a list of payments or services.
        let clear = row.len() == 1
            || row.iter().any(|cell| {
                let label = label_key(cell.text);
                number_label(&label).is_some() || date_label(&label) == Some(true)
            });
        if table || !clear {
            continue;
        }
        let values = columns
            .into_iter()
            .filter(|&(at, cell)| known(&label(at)) && fits(&label(at), cell.text))
            .map(|(at, cell)| Pair {
                label: label(at),
                value: cell.text,
                more: Vec::new(),
            })
            .collect::<Vec<_>>();
        if !values.is_empty() {
            used = Some(below);
            open.clear();
            found[below].extend(values);
        }
    }
    let mut net = None;
    for (index, pairs) in found.iter_mut().enumerate() {
        let subtotal = pairs.iter().find(|pair| subtotal_label(&pair.label));
        net = subtotal.and_then(|pair| cents(&pair.amount()?)).or(net);
        pairs.retain(|pair| {
            if due_label(&pair.label) {
                return !discount(lines[index]);
            }
            if !bare_total_label(&pair.label) {
                return true;
            }
            let Some(raw) = pair.amount() else {
                return false;
            };
            // "Total 3" can be a count.
            let count = matches!(pair.label.as_str(), "total" | "gesamt") && !money(&raw);
            !count && !before_tax(&raw, net, lines[index + 1..].iter().copied())
        });
    }
    found
}

fn title(row: &[Cell]) -> bool {
    row.iter().any(|cell| {
        matches!(label_key(cell.text).as_str(), "rechnung" | "invoice")
            || super::credit::heading(cell.text)
    })
}

/// Gives each value to the label of its column. `None` if one fits to no label or to several.
fn assign<'a, 'b>(labels: &[Cell], values: &'b [Cell<'a>]) -> Option<Vec<(usize, &'b Cell<'a>)>> {
    let mut found: Vec<(usize, &Cell)> = Vec::new();
    for value in values {
        let mut columns = (0..labels.len()).filter(|&at| labels[at].aligned(value));
        let column = columns.next()?;
        if columns.next().is_some() || found.iter().any(|(at, _)| *at == column) {
            return None;
        }
        found.push((column, value));
    }
    Some(found)
}

fn beside<'a>(row: &[Cell<'a>]) -> Vec<Pair<'a>> {
    let mut found: Vec<Pair> = Vec::new();
    let mut open = false;
    for cell in row {
        let colon = cell.text.split_once(':').filter(|(label, rest)| {
            // Not the colon of a time or an address of a website.
            !label.ends_with(|c: char| c.is_ascii_digit()) && !rest.starts_with("//")
        });
        if let Some((label, value)) = colon {
            open = true;
            found.push(Pair {
                label: label_key(label),
                value: value.trim_matches(|c: char| c.is_whitespace() || "*_".contains(c)),
                more: Vec::new(),
            });
        } else if open && !is_label(cell.text) && within(cell.text).is_none() {
            let last = found.last_mut().expect("an open label");
            if last.value.is_empty() {
                last.value = cell.text;
            } else {
                last.more.push(cell.text);
            }
        } else {
            open = true;
            let (label, value) = within(cell.text).unwrap_or((label_key(cell.text), ""));
            found.push(Pair {
                label,
                value,
                more: Vec::new(),
            });
        }
    }
    found.retain(|pair| !pair.value.is_empty());
    found
}

/// A label and its value with only a space between them, such as "Rechnung Nr. 4711".
fn within(text: &str) -> Option<(String, &str)> {
    let spaces = text.match_indices(' ').take(5).map(|(at, _)| at);
    let spaces: Vec<_> = spaces.collect();
    spaces.into_iter().rev().find_map(|at| {
        let (label, value) = (label_key(&text[..at]), text[at..].trim());
        (known(&label) && fits(&label, value)).then_some((label, value))
    })
}
