//! Where a vendor prints its values, learned from what a person filled in. It is used after the text
//! of a PDF was read, so it works the same way for every text recognition. Only labels, fixed text
//! and places are kept, and no values.
use super::columns::{self, cells, Cell, DAY};
use super::{normalize, Evidence, Suggestion};
use crate::pdf_text::Extraction;
use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

/// How many layouts a vendor keeps.
const KEPT: usize = 10;
/// How many fixed texts tell a layout from others.
const FIXED: usize = 60;
/// So many corrections in a row show that a place is wrong.
const WRONG: u8 = 2;
/// So many invoices in a row that a person accepted show that a place is right.
const PROVEN: u8 = 2;

/// Never an account or anything else about a payment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Name {
    InvoiceId,
    Date,
    Amount,
    Currency,
    DueDate,
    Subtotal,
    ServiceStart,
    ServiceEnd,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Number,
    Date,
    Money,
    Currency,
}

impl Name {
    pub const ALL: [Self; 8] = [
        Self::InvoiceId,
        Self::Date,
        Self::Amount,
        Self::Currency,
        Self::DueDate,
        Self::Subtotal,
        Self::ServiceStart,
        Self::ServiceEnd,
    ];

    /// As in the saved sources of an invoice.
    pub fn path(self) -> &'static str {
        match self {
            Self::InvoiceId => "invoice_id",
            Self::Date => "date",
            Self::Amount => "amount",
            Self::Currency => "currency",
            Self::DueDate => "fields.due_date",
            Self::Subtotal => "fields.subtotal",
            Self::ServiceStart => "fields.service_start",
            Self::ServiceEnd => "fields.service_end",
        }
    }

    /// Without the group that it is in.
    pub fn key(self) -> &'static str {
        let path = self.path();
        path.strip_prefix("fields.").unwrap_or(path)
    }

    fn kind(self) -> Kind {
        match self {
            Self::InvoiceId => Kind::Number,
            Self::Amount | Self::Subtotal => Kind::Money,
            Self::Currency => Kind::Currency,
            Self::Date | Self::DueDate | Self::ServiceStart | Self::ServiceEnd => Kind::Date,
        }
    }

    pub fn same(self, a: &str, b: &str) -> bool {
        let plain = |text: &str| -> String {
            let known = text.chars().filter(|c| !c.is_whitespace());
            known.collect()
        };
        match (self.kind(), a.parse::<f64>(), b.parse::<f64>()) {
            (Kind::Money, Ok(a), Ok(b)) => (a - b).abs() < 0.005,
            _ => plain(a) == plain(b),
        }
    }
}

/// Where the value is, seen from a fixed text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    /// Behind it, without a gap.
    Behind,
    /// So many columns to the right.
    Right(u8),
    /// So many lines below, in the same column.
    Below(u8),
    Above(u8),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rule {
    pub field: Name,
    /// The fixed text, in lower case and without punctuation.
    pub anchor: String,
    pub place: Place,
    /// Which one of several values there, from 0.
    #[serde(default, skip_serializing_if = "is_zero")]
    nth: u8,
    /// A number can have spaces.
    #[serde(default, skip_serializing_if = "is_zero")]
    words: u8,
    /// What a number looks like: "A-9" for "RE-2026", so never the number itself. Empty beside a
    /// clear label, where it can look different each time.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    shape: String,
    /// How often in a row a person corrected what this suggested.
    #[serde(default, skip_serializing_if = "is_zero")]
    wrong: u8,
    /// How often in a row a person accepted what this suggested.
    #[serde(default, skip_serializing_if = "is_zero")]
    right: u8,
    /// The document that was counted last, and whether the value was right there. The same one never
    /// counts twice.
    #[serde(default)]
    counted: (String, bool),
}

fn is_zero(number: &u8) -> bool {
    *number == 0
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
    pub id: String,
    /// The file where it was learned.
    pub document: String,
    pub created_at: DateTime<Utc>,
    /// Texts without numbers on the first page. They tell this layout from others.
    pub fixed: BTreeSet<String>,
    pub rules: Vec<Rule>,
}

/// The value that a person accepted, and what BillCraft would have suggested without a layout.
#[derive(Clone, Debug, Default)]
pub struct Fact {
    pub value: String,
    pub typed: bool,
    pub read: Option<String>,
    pub pick: Option<Pick>,
}

/// The value on the page that a person clicked: the one at `nth`, from 0, of `of` equal ones.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pick {
    pub page: u32,
    pub nth: usize,
    pub of: usize,
}

struct Line<'a> {
    page: u32,
    text: &'a str,
    cells: Vec<Cell<'a>>,
}

/// The lines with a text.
fn lines(text: &Extraction) -> Vec<Line<'_>> {
    let pages = (1..).zip(text.text.split('\u{c}').take(20));
    let lines = pages.flat_map(|(page, text)| text.lines().map(move |line| (page, line)));
    lines
        .map(|(page, text)| Line {
            page,
            text,
            cells: cells(text),
        })
        .filter(|line| !line.cells.is_empty())
        .collect()
}

/// The words of a text. "Nr.:4711" has two.
fn words(text: &str) -> Vec<String> {
    static GLUED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r":(\S)").expect("label without a space"));
    let text = GLUED.replace_all(text, ": $1");
    let words = text.split_whitespace();
    words
        .filter(|word| {
            word.chars()
                .any(|c| c.is_alphanumeric() || "€$£¥%".contains(c))
        })
        .map(str::to_owned)
        .collect()
}

fn has_digit(text: &str) -> bool {
    text.contains(|c: char| c.is_ascii_digit())
}

fn plain(word: &str) -> String {
    word.trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
}

/// A text that can be the same on every invoice. Values, currencies and months are not.
fn anchor<'a>(words: impl Iterator<Item = &'a String> + Clone) -> Option<String> {
    if words.clone().any(|word| bank_code(word)) {
        return None;
    }
    let words = words.map(|word| plain(word));
    let words: Vec<String> = words.filter(|word| !word.is_empty()).collect();
    let text = words.join(" ");
    let letters = text.chars().filter(|c| c.is_alphabetic()).count();
    let currency = ["eur", "usd", "gbp", "chf"].contains(&text.as_str());
    let month = words
        .iter()
        .any(|word| crate::mail_check::remembered::is_month(word));
    (letters >= 3 && text.chars().count() <= 60 && !has_digit(&text) && !currency && !month)
        .then_some(text)
}

fn fixed(cell: &Cell) -> Option<String> {
    anchor(words(cell.text).iter())
}

/// A bank code can have only letters. It starts with four for the bank and two for the country.
fn bank_code(word: &str) -> bool {
    const COUNTRIES: &str = "AD AT BE BG CH CY CZ DE DK EE ES FI FR GB GR HR HU IE IS IT LI LT LU LV MC MT NL NO PL PT RO SE SI SK SM US";
    let word = word.trim_matches(|c: char| !c.is_alphanumeric());
    let code = matches!(word.len(), 8 | 11)
        && word
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    let label = ["bic", "swift", "iban"].iter();
    let word = word.to_lowercase();
    code && COUNTRIES
        .split(' ')
        .any(|country| word[4..6].eq_ignore_ascii_case(country))
        || label.into_iter().any(|label| {
            word.split(|c: char| !c.is_alphanumeric())
                .any(|word| word == *label)
        })
}

fn shape(number: &str) -> String {
    let mut shape = String::new();
    for c in number.chars() {
        let class = match c {
            _ if c.is_ascii_digit() => '9',
            _ if c.is_alphabetic() => 'A',
            _ => c,
        };
        if !shape.ends_with(class) {
            shape.push(class);
        }
    }
    shape
}

/// Every value of this kind in a text, as an invoice saves it.
fn values(kind: Kind, words: &[String], length: u8) -> Vec<Option<String>> {
    match kind {
        Kind::Number => words
            .windows(usize::from(length.max(1)))
            .map(|words| {
                let text = words.join(" ");
                let text = text.trim_matches(|c: char| "#(),;.".contains(c));
                columns::number(text).filter(|number| number == text && !columns::money(text))
            })
            .collect(),
        Kind::Date => {
            static DATE: LazyLock<Regex> = LazyLock::new(|| {
                Regex::new(&format!(r"(?i)(?:^|[^\d.,/])(?:{DAY})")).expect("printed date")
            });
            let text = words.join(" ");
            let found = DATE.captures_iter(&text);
            found.map(|found| columns::clear_date(&found[1])).collect()
        }
        Kind::Money => {
            static CENTS: LazyLock<Regex> =
                LazyLock::new(|| Regex::new(r"[.,]\d{2}$").expect("amount with cents"));
            static ROUND: LazyLock<Regex> =
                LazyLock::new(|| Regex::new(r"(\d)[.,][-–—]{1,2}$").expect("amount like 50,-"));
            let thousands = |text: &str| {
                let text = text.trim_start_matches(|c: char| "-−+".contains(c));
                let mut groups = text.split(' ');
                groups.next().is_some_and(|group| digits(group, 1..=3))
                    && groups.all(|group| digits(group, 3..=3))
            };
            let mut amounts = Vec::new();
            // The words of a number so far, because thousands can be set apart by a space.
            let mut before = String::new();
            for word in words {
                let word = word
                    .trim_matches(|c: char| "€$£¥;()".contains(c))
                    .trim_end_matches(['.', ',']);
                let code = ["EUR", "USD", "CHF", "GBP"];
                let start = code.iter().find_map(|code| word.strip_prefix(code));
                let word = start.unwrap_or(word);
                let end = code.iter().find_map(|code| word.strip_suffix(code));
                let word = end.unwrap_or(word);
                let word = ROUND.replace(word, "$1,00");
                if CENTS.is_match(&word) {
                    let amount = if before.is_empty() {
                        crate::invoice_details::printed_decimal(&word)
                    } else if thousands(&before) && digits(&word[..word.len() - 3], 3..=3) {
                        let whole = format!("{}{word}", before.replace(' ', ""));
                        crate::invoice_details::printed_decimal(&whole)
                    } else {
                        // Another number, or a part of this one.
                        amounts.push(None);
                        before.clear();
                        continue;
                    };
                    amounts.extend(amount.map(Some));
                    before.clear();
                } else if word.contains(|c: char| c.is_ascii_digit())
                    && !word.contains(|c: char| c.is_alphabetic() || c == '%')
                {
                    if !before.is_empty() {
                        before.push(' ');
                    }
                    before.push_str(&word);
                } else {
                    before.clear();
                }
            }
            amounts
        }
        Kind::Currency => {
            let sign = |word: &String| {
                let sign = word.chars().find(|c| "€$£¥".contains(*c));
                let code = word.trim_matches(|c: char| !c.is_alphabetic());
                let code = (code.len() == 3 && code.bytes().all(|c| c.is_ascii_uppercase()))
                    .then(|| code.to_owned());
                let code = sign.map(String::from).or(code)?;
                normalize("currency", &code)
            };
            words.iter().filter_map(sign).map(Some).collect()
        }
    }
}

fn digits(text: &str, length: std::ops::RangeInclusive<usize>) -> bool {
    length.contains(&text.len()) && text.bytes().all(|c| c.is_ascii_digit())
}

/// Whether a line has an amount, such as each line of a table with the services.
fn has_money(line: &Line) -> bool {
    let mut cells = line.cells.iter();
    cells.any(|cell| !values(Kind::Money, &words(cell.text), 1).is_empty())
}

fn first_money(lines: &[Line]) -> Option<usize> {
    lines.iter().position(has_money)
}

fn amounts<'a>(lines: impl Iterator<Item = &'a Line<'a>>) -> Vec<f64> {
    let cells = lines.flat_map(|line| &line.cells);
    let amounts = cells.flat_map(|cell| values(Kind::Money, &words(cell.text), 1));
    let amounts = amounts.filter_map(|amount| amount?.parse().ok());
    amounts.collect()
}

fn largest(lines: &[Line]) -> Option<f64> {
    amounts(lines.iter()).into_iter().reduce(f64::max)
}

/// Whether the other amounts confirm this one. Otherwise it can be the price of a single service.
fn confirmed(lines: &[Line], name: Name, value: &str, line: usize) -> bool {
    let (Ok(value), Some(total)) = (value.parse::<f64>(), largest(lines)) else {
        return name.kind() != Kind::Money;
    };
    let same = |a: f64, b: f64| (a - b).abs() < 0.005;
    match name {
        Name::Amount => same(value, total) && first_money(lines) != Some(line),
        // With a printed tax, it makes the total.
        Name::Subtotal => {
            let about_tax = |line: &&Line| {
                let text = line.text.to_lowercase();
                let names = [
                    "ust",
                    "mwst",
                    "mehrwertsteuer",
                    "umsatzsteuer",
                    "steuer",
                    "vat",
                    "tax",
                ];
                let mut words = text.split(|c: char| !c.is_alphabetic());
                words.any(|word| names.contains(&word))
            };
            let mut taxes = amounts(lines.iter().filter(about_tax)).into_iter();
            taxes.any(|tax| tax > 0.0 && same(value + tax, total))
        }
        _ => true,
    }
}

/// Whether the amount in this cell can be only the end of one, like the second part of "1  240,50".
fn cut_off(line: &Line, cell: &Cell) -> bool {
    let mut others = line.cells.iter();
    let end = words(cell.text);
    let end = end.first().and_then(|word| word.get(..3));
    end.is_some_and(|start| digits(start, 3..=3))
        && others.any(|other| {
            let words = words(other.text);
            let last = words.last().map(String::as_str).unwrap_or_default();
            other.end < cell.start && cell.start - other.end <= 3 && digits(last, 1..=3)
        })
}

fn near(a: &Cell, b: &Cell) -> bool {
    a.aligned(b) || a.start < b.end && b.start < a.end
}

/// The cell of a line that is in the same column.
fn in_column<'a, 'b>(line: &'b Line<'a>, cell: &Cell) -> Option<&'b Cell<'a>> {
    let cells = line.cells.iter().filter(|other| near(cell, other));
    cells.min_by_key(|other| {
        let starts = other.start.abs_diff(cell.start);
        starts.min(other.end.abs_diff(cell.end))
    })
}

impl Rule {
    /// The words where the value has to be, for a cell with the fixed text.
    fn target(&self, lines: &[Line], line: usize, cell: usize) -> Option<(usize, Vec<String>)> {
        let found = &lines[line].cells[cell];
        let text = words(found.text);
        let wanted: Vec<&str> = self.anchor.split(' ').collect();
        if self.place == Place::Behind {
            let mut starts = text.windows(wanted.len());
            let start = starts.position(|words| {
                let mut both = words.iter().zip(&wanted);
                both.all(|(word, wanted)| plain(word) == **wanted)
            })?;
            return Some((line, text[start + wanted.len()..].to_vec()));
        }
        if fixed(found)? != self.anchor {
            return None;
        }
        let (line, cell) = match self.place {
            Place::Behind => return None,
            Place::Right(columns) => (line, lines[line].cells.get(cell + usize::from(columns))?),
            Place::Below(count) => {
                let at = line + usize::from(count);
                let cell = in_column(lines.get(at)?, found)?;
                (self.alone(lines, line, at, cell)?, cell)
            }
            Place::Above(count) => {
                let at = line.checked_sub(usize::from(count))?;
                let cell = in_column(&lines[at], found)?;
                (self.alone(lines, line, at, cell)?, cell)
            }
        };
        if self.field.kind() == Kind::Money && cut_off(&lines[line], cell) {
            return None;
        }
        Some((line, words(cell.text)))
    }

    /// The next invoice can have more rows in a table. So an amount above or below a text must not be
    /// one of several.
    fn alone(&self, lines: &[Line], anchor: usize, at: usize, cell: &Cell) -> Option<usize> {
        if self.field.kind() != Kind::Money {
            return Some(at);
        }
        let between = anchor.min(at) + 1..anchor.max(at);
        let next = lines.get(at + 1).and_then(|line| in_column(line, cell));
        let listed = next.is_some_and(|cell| !values(Kind::Money, &words(cell.text), 1).is_empty());
        (!listed && !lines[between].iter().any(has_money)).then_some(at)
    }

    /// Whether a person accepted several invoices with it, so that Auto Accept can rely on it.
    fn proven(&self) -> bool {
        self.right >= PROVEN
    }

    /// The only value at this place, and its line. Different ones prove that the text is no anchor.
    fn apply(&self, lines: &[Line]) -> Option<(String, usize)> {
        let mut found: Option<(String, usize)> = None;
        for (index, line) in lines.iter().enumerate() {
            for cell in 0..line.cells.len() {
                let Some((at, words)) = self.target(lines, index, cell) else {
                    continue;
                };
                // The page after it can start with anything.
                if lines[at].page != line.page {
                    continue;
                }
                let values = values(self.field.kind(), &words, self.words);
                let value = values.into_iter().nth(self.nth.into()).flatten();
                let Some(value) = value.filter(|value| self.fits(value)) else {
                    continue;
                };
                // With a single service, its price can be the total or the subtotal. The next
                // invoice can have more of them, so the row of a service is no place for either.
                if self.field.kind() == Kind::Money
                    && first_money(lines) == Some(at)
                    && largest(lines) > value.parse().ok()
                {
                    continue;
                }
                match &found {
                    Some((known, _)) if !self.field.same(known, &value) => return None,
                    Some(_) => {}
                    None => found = Some((value, at)),
                }
            }
        }
        found
    }

    fn fits(&self, value: &str) -> bool {
        self.shape.is_empty() || shape(value) == self.shape
    }
}

/// Where a value is in the text: the line, the cell, its first word and the number of its words.
struct Spot {
    line: usize,
    cell: usize,
    /// Which one of the values in the cell.
    nth: usize,
    words: u8,
}

fn spots(lines: &[Line], name: Name, value: &str) -> Vec<Spot> {
    let lengths = if name.kind() == Kind::Number {
        1..=4
    } else {
        1..=1
    };
    let mut found = Vec::new();
    for (line, content) in lines.iter().enumerate() {
        for (cell, text) in content.cells.iter().enumerate() {
            let text = words(text.text);
            for length in lengths.clone() {
                let values = values(name.kind(), &text, length).into_iter().enumerate();
                let same = values.filter(|(_, found)| {
                    found.as_ref().is_some_and(|found| name.same(found, value))
                });
                found.extend(same.map(|(nth, _)| Spot {
                    line,
                    cell,
                    nth,
                    words: length,
                }));
            }
        }
    }
    found
}

/// The rules that could describe a spot, the clearest first.
fn candidates(lines: &[Line], name: Name, value: &str, spot: &Spot) -> Vec<(u8, Rule)> {
    let line = &lines[spot.line];
    let cell = &line.cells[spot.cell];
    let number = name.kind() == Kind::Number;
    let mut found = Vec::new();
    let mut add = |rank: u8, anchor: Option<String>, place: Place, nth: usize, clear: bool| {
        let (Some(anchor), Ok(nth)) = (anchor, u8::try_from(nth)) else {
            return;
        };
        let rule = Rule {
            field: name,
            anchor,
            place,
            nth,
            words: if number { spot.words } else { 0 },
            shape: if number && !clear {
                shape(value)
            } else {
                String::new()
            },
            wrong: 0,
            right: 0,
            counted: Default::default(),
        };
        found.push((rank, rule));
    };
    // The text in front of the value, as far back as it has no numbers.
    let text = words(cell.text);
    let ends = (1..text.len()).rev().filter(|end| {
        !has_digit(&text[end - 1]) && (has_digit(&text[*end]) || number && *end == spot.nth)
    });
    for end in ends {
        let digit = text[..end].iter().rposition(|word| has_digit(word));
        let start = digit.map_or(0, |digit| digit + 1);
        let start = start.max(end.saturating_sub(4));
        let before = match number {
            true => end,
            false => values(name.kind(), &text[..end], 1).len(),
        };
        if let Some(nth) = spot.nth.checked_sub(before) {
            add(0, anchor(text[start..end].iter()), Place::Behind, nth, true);
        }
    }
    for columns in 1..=3 {
        let Some(left) = spot.cell.checked_sub(columns) else {
            break;
        };
        let place = Place::Right(columns as u8);
        let left = &line.cells[left];
        let clear = left.text.ends_with(':');
        add(columns as u8, fixed(left), place, spot.nth, clear);
    }
    let beside = |index: usize| {
        let other = lines.get(index).filter(|other| other.page == line.page)?;
        fixed(in_column(other, cell)?)
    };
    for count in 1..=6 {
        if let Some(above) = spot.line.checked_sub(count) {
            let place = Place::Below(count as u8);
            add(10 + count as u8, beside(above), place, spot.nth, false);
        }
        if count <= 3 {
            let place = Place::Above(count as u8);
            add(
                20 + count as u8,
                beside(spot.line + count),
                place,
                spot.nth,
                false,
            );
        }
    }
    found
}

/// The place of a value that a person filled in, if it is clear which one they mean.
fn learned(lines: &[Line], name: Name, value: &str, pick: Option<Pick>) -> Option<Rule> {
    let mut found = spots(lines, name, value);
    if let Some(pick) = pick {
        found.retain(|spot| lines[spot.line].page == pick.page);
        if found.len() != pick.of || pick.nth >= found.len() {
            return None;
        }
        found = vec![found.swap_remove(pick.nth)];
    }
    // The same number is the same invoice, and the same currency is right everywhere. An amount or a
    // day can be there for another reason.
    let anywhere = matches!(name.kind(), Kind::Number | Kind::Currency);
    if found.len() > 1 && !anywhere {
        return None;
    }
    let rules = found.iter();
    let mut rules: Vec<_> = rules
        .flat_map(|spot| candidates(lines, name, value, spot))
        .collect();
    rules.sort_by_key(|(rank, _)| *rank);
    let mut rules = rules.into_iter().map(|(_, rule)| rule);
    rules.find(|rule| {
        let found = rule.apply(lines);
        found.is_some_and(|(found, _)| name.same(&found, value))
    })
}

fn fixed_texts(lines: &[Line]) -> BTreeSet<String> {
    let first = lines.iter().take_while(|line| line.page == 1);
    // The services change from invoice to invoice.
    let first = first.filter(|line| !has_money(line));
    let cells = first.flat_map(|line| &line.cells);
    cells.filter_map(fixed).take(FIXED).collect()
}

/// The layout that the page has, if it is one of these.
fn recognized(layouts: &[Layout], texts: &BTreeSet<String>) -> Option<usize> {
    let share = |layout: &Layout| {
        let same = layout.fixed.intersection(texts).count();
        (same * 100).checked_div(layout.fixed.len()).unwrap_or(0)
    };
    let known = layouts.iter().map(share).enumerate();
    let best = known.max_by_key(|(_, share)| *share)?;
    (best.1 >= 60).then_some(best.0)
}

/// What the layouts of a vendor say about a document.
/// Each comes with whether Auto Accept can rely on it.
pub fn suggest(layouts: &[Layout], text: &Extraction) -> BTreeMap<Name, (Suggestion, bool)> {
    if layouts.is_empty() {
        return BTreeMap::new();
    }
    let lines = lines(text);
    let Some(index) = recognized(layouts, &fixed_texts(&lines)) else {
        return BTreeMap::new();
    };
    let found = layouts[index].rules.iter().filter_map(|rule| {
        let (value, line) = rule.apply(&lines)?;
        let sure = confirmed(&lines, rule.field, &value, line);
        let line = &lines[line];
        let evidence = Evidence {
            page: line.page,
            quote: line.text.trim().to_owned(),
            region: None,
        };
        let suggestion = Suggestion {
            ocr: text.ocr_text_pages.contains(&line.page),
            e_invoice: false,
            remembered: true,
            value,
            evidence,
        };
        Some((rule.field, (suggestion, rule.proven() && sure)))
    });
    found.collect()
}

/// Learns from an invoice that a person accepted, with its id and file name. Returns whether anything changed.
pub fn learn(
    layouts: &mut Vec<Layout>,
    text: &Extraction,
    document: (&str, &str),
    facts: &BTreeMap<Name, Fact>,
) -> bool {
    let before = layouts.clone();
    let lines = lines(text);
    let texts = fixed_texts(&lines);
    let index = recognized(layouts, &texts);
    let mut layout = index.map_or_else(
        || Layout {
            id: crate::model::new_id(),
            document: document.1.to_owned(),
            created_at: Utc::now(),
            fixed: texts.clone(),
            rules: Vec::new(),
        },
        |index| layouts[index].clone(),
    );
    for (name, fact) in facts {
        // The review can leave out a field.
        if fact.value.is_empty() && !fact.typed {
            continue;
        }
        let known = layout.rules.iter().position(|rule| rule.field == *name);
        if let Some(known) = known {
            let rule = &mut layout.rules[known];
            if let Some((value, _)) = rule.apply(&lines) {
                let right = name.same(&value, &fact.value);
                let again = rule.counted.0 == document.0;
                if again && rule.counted.1 == right {
                    continue;
                }
                // The value that taught this place was a mistake.
                let mistake = again && !right && rule.right == 0;
                rule.counted = (document.0.to_owned(), right);
                if right {
                    rule.wrong = 0;
                    rule.right = rule.right.saturating_add(1);
                    continue;
                }
                rule.right = 0;
                rule.wrong += 1;
                if rule.wrong < WRONG && !mistake {
                    continue;
                }
                layout.rules.remove(known);
            }
        }
        let read = fact.read.as_ref();
        let missed = !read.is_some_and(|read| name.same(read, &fact.value));
        if fact.typed && missed && !fact.value.is_empty() {
            if let Some(mut rule) = learned(&lines, *name, &fact.value, fact.pick) {
                rule.counted = (document.0.to_owned(), true);
                layout.rules.retain(|rule| rule.field != *name);
                layout.rules.push(rule);
            }
        }
    }
    // What changes from invoice to invoice is no fixed text.
    let common: BTreeSet<_> = layout.fixed.intersection(&texts).cloned().collect();
    if common.len() >= 3 {
        layout.fixed = common;
    }
    match index {
        Some(index) if layout.rules.is_empty() => {
            layouts.remove(index);
        }
        Some(index) => layouts[index] = layout,
        None if layout.rules.is_empty() => {}
        None => {
            layouts.sort_by_key(|layout| layout.created_at);
            let oldest = (layouts.len() + 1).saturating_sub(KEPT);
            layouts.drain(..oldest);
            layouts.push(layout);
        }
    }
    *layouts != before
}

/// Adds the layouts of a vendor that is merged into this one.
pub fn combine(layouts: &mut Vec<Layout>, others: Vec<Layout>) {
    for other in others {
        let known = layouts
            .iter()
            .any(|known| known.fixed == other.fixed && known.rules == other.rules);
        if !known && layouts.len() < KEPT {
            layouts.push(other);
        }
    }
}

#[cfg(test)]
mod tests;
