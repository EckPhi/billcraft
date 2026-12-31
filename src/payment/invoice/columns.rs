//! Labels and their values on a page: beside each other, or the value below its label. A value that
//! could belong to two labels gets none.
use super::layout;
use crate::invoice_details::{
    balance_label, bare_total_label, label_key, printed_decimal, subtotal_label, total_label,
};
use regex::Regex;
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
        let trimmed = text.trim_matches(|c: char| c.is_whitespace() || "*_".contains(c));
        if !trimmed.is_empty() {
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
        let amount = amount?;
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
        || super::sender::is_label(&key)
    {
        return true;
    }
    static ENDING: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:nummer|\bnr|datum|zeitraum|zeichen|\bnumber|\bno|\bdate|\bid|period)$")
            .expect("ending of a label")
    });
    !key.contains(|c: char| c.is_ascii_digit()) && ENDING.is_match(&key)
}

/// A printed date and nothing else, except a time or the end of a sentence. If the order of day and
/// month is not clear, there is none.
pub(super) fn date(raw: &str) -> Option<String> {
    static DATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"(?i)^(?:{DAY})(?:,?\s+\d{{1,2}}:\d{{2}}.*|\s*[.,;)])?$"
        ))
        .expect("printed date")
    });
    let raw = raw.trim();
    let day = DATE.captures(raw)?.get(1)?.as_str();
    clear_date(day)
}

/// The ways to print a day.
const DAY: &str = concat!(
    r"((?:\d{4}-\d{1,2}-\d{1,2}|\d{1,2}\.\s?\d{1,2}\.\s?(?:\d{4}|\d{2})|\d{1,2}/\d{1,2}/(?:\d{4}|\d{2})",
    r"|\d{1,2}(?:st|nd|rd|th)?\.?\s\p{L}{3,9}\.?,?\s\d{4}|\p{L}{3,9}\.?\s\d{1,2}(?:st|nd|rd|th)?,?\s\d{4}))"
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

/// A due date in a sentence, such as "Zahlbar ohne Abzug bis 18.09.2026".
pub(super) fn due_sentence(text: &str) -> Option<String> {
    static SENTENCE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"(?ix)(?:^|[^\p{{L}}])
              (?:(?:(?:zahlbar|fällig)\b[^.:;\d]{{0,60}}?\b(?:bis|am|per|zum)
                  |(?:zahlen|bezahlen|überweisen|begleichen)\b[^.:;\d]{{0,60}}?\bbis)
                  \s+(?:(?:zum|spätestens|einschließlich)\s+)*
                |(?:please\s+pay|payable|payment(?:\s+is)?\s+due|due(?:\s+date)?)\b[^.:;\d]{{0,40}}?\s(?:(?:by|on|before|until)\s+(?:the\s+)?)?)
              {DAY}(?:[^\d/]|$)",
        ))
        .expect("due date in a sentence")
    });
    // A discount for an earlier payment has a date of its own.
    static DISCOUNT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)skonto|discount|rabatt|\d\s*%").expect("discount"));
    if DISCOUNT.is_match(text) {
        return None;
    }
    let mut found = SENTENCE.captures_iter(text);
    let day = found.next()?.get(1)?.as_str().to_owned();
    found.next().is_none().then(|| clear_date(&day))?
}

/// The number of an invoice, without the date that can follow it. Words, labels and dates are none.
pub(super) fn number(raw: &str) -> Option<String> {
    static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^[\p{L}0-9][\p{L}0-9._/#-]*(?:\s[/-]\s[\p{Lu}0-9][\p{Lu}0-9._/-]*",
            r"|\s[\p{Lu}0-9._/-]*[0-9][\p{Lu}0-9._/-]*)*$"
        ))
        .expect("invoice number")
    });
    let raw = raw.trim().trim_start_matches('#').trim_start();
    let raw = TAIL.replace(raw, "");
    let number = raw.trim_end_matches([',', ';', '.']).trim_end();
    let first = number.split(' ').next()?;
    // "Seite 1" is not a number, but "RE 1" is.
    let word = !first.contains(|c: char| c.is_ascii_digit())
        && (first.chars().count() > 4 || first.chars().any(char::is_lowercase));
    let valid = number.chars().count() <= 40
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
    clear_date(TAIL.captures(raw.trim())?.get(1)?.as_str())
}

static TAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?i),?\s+(?:vom|dated|of|from)\s+{DAY}\.?$")).expect("date of a number")
});

/// An amount of tax that is added to the amounts above it, not one that they already contain.
fn added_tax(cells: &[Cell]) -> bool {
    static TAX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?ix)^(?:(?:zzgl\.?|zuzüglich|plus|\+|add)\s*)?(?:\d[\d.,]*\s?%\s*)?(?:ust|mwst|umsatzsteuer|mehrwertsteuer|vat|gst|(?:sales\s+)?tax)\b")
            .expect("tax line")
    });
    cells.split_last().is_some_and(|(last, labels)| {
        labels.iter().any(|cell| TAX.is_match(cell.text))
            && !last.text.ends_with('%')
            && printed_decimal(last.text).is_some()
    })
}

pub(super) fn pairs_of_quote(quote: &str) -> Vec<Pair<'_>> {
    pairs(&quote.lines().collect::<Vec<_>>())
        .into_iter()
        .flatten()
        .collect()
}

/// The labels and values of each line. A value below its label is in the line of the value.
pub(super) fn pairs<'a>(lines: &[&'a str]) -> Vec<Vec<Pair<'a>>> {
    let rows: Vec<_> = lines.iter().map(|line| cells(line)).collect();
    let mut found: Vec<Vec<Pair>> = rows.iter().map(|row| beside(row)).collect();
    let next = |from: usize| (from..rows.len()).find(|&index| !rows[index].is_empty());
    let mut used = None;
    for (index, row) in rows.iter().enumerate() {
        if row.is_empty() {
            continue;
        }
        let Some(below) = next(index + 1).filter(|below| below - index <= 2) else {
            continue;
        };
        if !found[index].is_empty() || !row.iter().all(|cell| is_label(cell.text)) {
            continue;
        }
        // In a list of labels or a list of values, it is not clear which ones belong together.
        let above = index
            .checked_sub(1)
            .filter(|&above| !rows[above].is_empty());
        if above.is_some_and(|above| {
            let single = |cell: &Cell| {
                is_label(cell.text) || number(cell.text).is_some() || date(cell.text).is_some()
            };
            used != Some(above) && rows[above].iter().all(single) && !title(&rows[above])
        }) {
            continue;
        }
        let Some(columns) = assign(row, &rows[below]) else {
            continue;
        };
        let label = |at: usize| label_key(row[at].text);
        // More rows of the same kind are a table.
        let after = Some(below + 1).filter(|&after| after < rows.len() && !rows[after].is_empty());
        let table = after
            .and_then(|after| assign(row, &rows[after]))
            .is_some_and(|rest| {
                rest.iter()
                    .any(|&(at, cell)| known(&label(at)) && fits(&label(at), cell.text))
            });
        if table {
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
            found[below].extend(values);
        }
    }
    drop_net_totals(&rows, &mut found);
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

/// "Total" can be the sum before tax. If tax follows and no sum before tax was printed, it is not
/// clear which one it is.
fn drop_net_totals(rows: &[Vec<Cell>], found: &mut [Vec<Pair>]) {
    let mut subtotal = false;
    for index in 0..rows.len() {
        // "Total 3" can be a count.
        found[index].retain(|pair| {
            !bare_total_label(&pair.label) || pair.amount().is_some_and(|raw| money(&raw))
        });
        subtotal |= found[index].iter().any(|pair| subtotal_label(&pair.label));
        if subtotal {
            continue;
        }
        let following = rows[index + 1..].iter().filter(|row| !row.is_empty());
        if following.take(2).any(|row| added_tax(row)) {
            found[index].retain(|pair| !bare_total_label(&pair.label));
        }
    }
}
