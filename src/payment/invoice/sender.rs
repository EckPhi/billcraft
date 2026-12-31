//! The company that sent an invoice, when its page has no label for it. The recipient is a company as
//! well, so a name alone is never enough: something else on the page has to belong to it.
use super::columns::{cells, Cell};
use crate::invoice_details::label_key;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

const FORMS: &str = concat!(
    r"(?:GmbH|mbH|Ges\.?\s?m\.?\s?b\.?\s?H\.?|G\.m\.b\.H\.|gGmbH|AG|KG|OG|OHG|GbR|SE|UG(?:\s\(haftungsbeschränkt\))?|KGaA",
    r"|eG|eGen|e\.\s?G\.|e\.\s?U\.|e\.\s?K\.|e\.\s?V\.|Ltd|Limited|LLP|LLC|Inc|Corp|PLC|plc|B\.V\.|BV|N\.V\.|S\.A\.|SARL|S\.à\sr\.l\.|S\.r\.l\.|DAC)"
);

/// A name with its legal form at the end, and nothing else.
static COMPANY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^(?:Firma\s|Fa\.\s)?([\p{{Lu}}\d][^:;@,]{{0,80}}?),?\s({FORMS}(?:\s?&\s?Co\.?(?:\s{FORMS})?)?)\.?$"
    ))
    .expect("company name")
});

/// The name without its legal form.
fn company(text: &str) -> Option<&str> {
    let name = COMPANY.captures(text.trim())?.get(1)?.as_str();
    // A scan can have the names of two columns in one line.
    static INSIDE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!(r"\s{FORMS}(?:\s|$)")).expect("legal form in a name"));
    if INSIDE.is_match(name) {
        return None;
    }
    // A sentence can end with a name as well.
    let small = |word: &&str| word.starts_with(char::is_lowercase);
    (name.split_whitespace().filter(small).count() <= 2).then_some(name)
}

/// Letters and digits only, so that the same name in capitals is the same company.
pub(super) fn same(text: &str) -> String {
    let letters = text.chars().filter(|c| c.is_alphanumeric());
    letters.flat_map(char::to_lowercase).collect()
}

const RECIPIENTS: &[&str] = &[
    "bill to",
    "billed to",
    "invoice to",
    "invoiced to",
    "sold to",
    "ship to",
    "shipped to",
    "deliver to",
    "customer",
    "buyer",
    "client",
    "recipient",
    "billing address",
    "shipping address",
    "delivery address",
    "customer address",
    "attention",
    "to",
    "an",
    "rechnung an",
    "rechnungsempfänger",
    "rechnungsadresse",
    "rechnungsanschrift",
    "kunde",
    "kundin",
    "kundenadresse",
    "lieferung an",
    "lieferadresse",
    "lieferanschrift",
    "auftraggeber",
    "leistungsempfänger",
    "empfänger",
    "versand an",
    "leistungsort",
    "objekt",
    "z hd",
    "zu händen",
];
const SENDERS: &[&str] = &[
    "from",
    "von",
    "absender",
    "sender",
    "supplier",
    "vendor",
    "seller",
    "sold by",
    "issued by",
    "lieferant",
    "verkäufer",
    "rechnungssteller",
    "rechnungsaussteller",
    "leistungserbringer",
    "auftragnehmer",
];

pub(super) fn is_label(key: &str) -> bool {
    RECIPIENTS.contains(&key) || SENDERS.contains(&key)
}

/// Whether the text starts with a label of the recipient, such as "Kunde: Muster GmbH".
fn to_recipient(text: &str) -> bool {
    let key = label_key(text.split_once(':').map_or(text, |(label, _)| label));
    RECIPIENTS.contains(&key.as_str())
}

/// The parts of a text between commas and dots, such as those of a printed return address.
fn parts(text: &str) -> Vec<&str> {
    static BETWEEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\s*[·•]\s*|\s[-–—*/]\s").expect("separator"));
    // "Acme, Inc." is one name.
    static COMMA: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r"^(.*?,\s{FORMS}\.?)(?:,\s*(.*))?$")).expect("name with a comma")
    });
    let mut found = Vec::new();
    for part in BETWEEN.split(text) {
        let mut rest = part;
        if let Some(name) = COMMA.captures(part) {
            let first = name.get(1).map_or("", |name| name.as_str());
            if first.matches(',').count() == 1 {
                found.push(first);
                rest = name.get(2).map_or("", |rest| rest.as_str());
            }
        }
        found.extend(rest.split(','));
    }
    let parts = found.into_iter().map(str::trim);
    parts.filter(|part| !part.is_empty()).collect()
}

/// The names of a website that can be the one of a company: "wienenergie" in "www.wienenergie.at".
fn sites(text: &str) -> impl Iterator<Item = String> + '_ {
    static SITE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:^|[\s:/(|·,])((?:[a-z0-9äöü-]+\.)+[a-z]{2,})(?:[\s/)|·,;]|$)")
            .expect("website")
    });
    SITE.captures_iter(text).map(|site| domain(&site[1]))
}

fn mails(text: &str) -> impl Iterator<Item = String> + '_ {
    static MAIL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)[a-z0-9._%+-]+@((?:[a-z0-9äöü-]+\.)+[a-z]{2,})").expect("email address")
    });
    MAIL.captures_iter(text).map(|mail| domain(&mail[1]))
}

/// The part of a domain that a company chooses.
fn domain(host: &str) -> String {
    let host = host.to_lowercase();
    let mut parts: Vec<_> = host.split('.').collect();
    parts.pop();
    // As in "example.co.uk".
    if parts.len() > 1
        && matches!(
            parts.last(),
            Some(&("co" | "com" | "or" | "gv" | "ac" | "org"))
        )
    {
        parts.pop();
    }
    parts
        .last()
        .map_or(String::new(), |part| part.replace('-', ""))
}

/// Whether a company with this name would have the domain.
fn owns(name: &str, domain: &str) -> bool {
    if domain.chars().count() < 3 {
        return false;
    }
    let plain = |umlauts: [&str; 3]| {
        let name = name.to_lowercase().replace('ß', "ss");
        ["ä", "ö", "ü"]
            .iter()
            .zip(umlauts)
            .fold(name, |name, (from, to)| name.replace(from, to))
    };
    [
        plain(["ae", "oe", "ue"]),
        plain(["a", "o", "u"]),
        plain(["ä", "ö", "ü"]),
    ]
    .iter()
    .any(|name| {
        let mut start = String::new();
        let words = name.split(|c: char| !c.is_alphanumeric());
        let first = words.filter(|word| !word.is_empty()).any(|word| {
            start.push_str(word);
            start == domain
        });
        first || start.chars().count() >= 5 && domain.starts_with(&start)
    })
}

/// A company name on a page.
struct Name<'a> {
    text: &'a str,
    name: &'a str,
    line: usize,
    /// The number of parts in its cell.
    parts: usize,
}

/// The names in the lines of a page, and the lines and keys of those that belong to the sender.
#[derive(Default)]
pub(super) struct Senders {
    /// The name as it is printed, with its page and line.
    found: BTreeMap<String, (String, usize, usize)>,
    recipients: BTreeSet<String>,
}

impl Senders {
    /// The only company that can be the sender.
    pub fn only(mut self) -> Option<(String, usize, usize)> {
        self.found.retain(|key, _| !self.recipients.contains(key));
        let mut found = self.found.into_values();
        found.next().filter(|_| found.next().is_none())
    }

    pub fn read(&mut self, page: usize, lines: &[&str]) {
        let rows: Vec<_> = lines.iter().map(|line| cells(line)).collect();
        let mut names = Vec::new();
        let mut ignored = BTreeSet::new();
        for (line, row) in rows.iter().enumerate() {
            for (column, cell) in row.iter().enumerate() {
                if to_recipient(cell.text) {
                    ignored.insert((line, column));
                    ignored.extend(below(&rows, line, cell));
                    // "Kunde   Muster GmbH" and "Kunde:   Muster GmbH"
                    let next = row.get(column + 1);
                    if next.is_some_and(|next| !is_label(&label_key(next.text)))
                        && below(&rows, line, cell).is_empty()
                    {
                        ignored.insert((line, column + 1));
                    }
                }
            }
        }
        for (line, row) in rows.iter().enumerate() {
            for (column, cell) in row.iter().enumerate() {
                let text = cell
                    .text
                    .split_once(": ")
                    .map_or(cell.text, |(_, value)| value);
                let parts = parts(text);
                for part in &parts {
                    let Some(name) = company(part) else { continue };
                    if ignored.contains(&(line, column)) {
                        self.recipients.insert(same(part));
                    } else {
                        names.push(Name {
                            text: part,
                            name,
                            line,
                            parts: parts.len(),
                        });
                    }
                }
            }
        }
        let texts = || {
            let rows = rows.iter().enumerate();
            rows.flat_map(|(line, row)| {
                let cells = row.iter().enumerate();
                cells.map(move |(column, cell)| ((line, column), cell.text))
            })
            .filter(|(place, _)| !ignored.contains(place))
            .map(|(_, text)| text)
        };
        let sites: BTreeSet<_> = texts().flat_map(sites).collect();
        let mails: BTreeSet<_> = texts()
            .filter(|text| !personal(text))
            .flat_map(mails)
            .collect();
        for name in &names {
            let owns = |domain: &String| owns(name.name, domain) || owns(name.text, domain);
            // An email address can be the one of the recipient, for example in "Login: ...".
            let named =
                sites.iter().any(owns) || !mails.is_empty() && mails.iter().chain(&sites).all(owns);
            if named
                || footer(&rows, name.line)
                || return_address(&rows, &names, name)
                || labelled(&rows, name)
            {
                self.found
                    .entry(same(name.text))
                    .or_insert_with(|| (name.text.to_owned(), page, name.line));
            }
        }
    }
}

/// An address that the text itself says to be the one of the customer.
fn personal(text: &str) -> bool {
    static PERSONAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)\b(?:kunde\w*|ihre?|customer|your|login|user|benutzer\w*|an|to|sent|gesendet)\b",
        )
        .expect("words for the customer")
    });
    PERSONAL.is_match(text)
}

/// The cells of the block below a label.
fn below(rows: &[Vec<Cell>], line: usize, label: &Cell) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    for (index, row) in rows.iter().enumerate().skip(line + 1).take(8) {
        let cell = row
            .iter()
            .position(|cell| cell.start.abs_diff(label.start) <= 3);
        match cell {
            Some(column) => found.push((index, column)),
            None if found.is_empty() && index <= line + 2 => {}
            None => break,
        }
    }
    found
}

/// Below a label such as "Von".
fn labelled(rows: &[Vec<Cell>], name: &Name) -> bool {
    let Some(cell) = rows[name.line]
        .iter()
        .find(|cell| cell.text.contains(name.text))
    else {
        return false;
    };
    let mut above = rows[..name.line].iter().rev().take(2);
    let label = above.find_map(|row| {
        row.iter()
            .find(|label| label.start.abs_diff(cell.start) <= 3)
    });
    label.is_some_and(|label| SENDERS.contains(&label_key(label.text).as_str()))
}

/// Beside the bank account and the VAT ID of the sender, as at the bottom of a page.
fn footer(rows: &[Vec<Cell>], line: usize) -> bool {
    let near = rows[line.saturating_sub(2)..(line + 3).min(rows.len())]
        .iter()
        .flatten()
        .map(|cell| label_key(cell.text))
        .collect::<Vec<_>>();
    let any = |starts: &[&str]| {
        near.iter()
            .any(|cell| starts.iter().any(|start| cell.starts_with(start)))
    };
    any(&["iban "]) && any(&["uid ", "vat ", "ust id"])
}

/// The small line above the address of a letter: the name at the top, then name, street and town.
fn return_address(rows: &[Vec<Cell>], names: &[Name], name: &Name) -> bool {
    let first = rows.iter().position(|row| !row.is_empty());
    let digits = |cell: &Cell| cell.text.contains(|c: char| c.is_ascii_digit());
    name.parts >= 3
        && names.iter().any(|top| {
            let next = rows[top.line + 1..].iter().find(|row| !row.is_empty());
            Some(top.line) == first
                && top.line < name.line
                && same(top.text) == same(name.text)
                // The address of the recipient can be at the top as well, but on several lines.
                && next.is_none_or(|next| {
                    next.iter().any(|cell| cell.text.contains(name.text)) || !next.iter().any(digits)
                })
        })
}
