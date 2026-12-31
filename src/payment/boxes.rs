//! The boxes around the values of a page, from which a person fills the fields of an invoice.
//! They are only a help for picking: nothing is stored or suggested from them.
use super::{local, normalize, worker};
use crate::invoice_details::printed_decimal;
use crate::template::parse_date;
use anyhow::Result;
use local::Word;
use regex::Regex;
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::LazyLock;

#[derive(Debug, Serialize)]
pub struct Boxes {
    pub page: u32,
    /// How many pages can be shown.
    pub pages: u32,
    /// Tesseract read some of the text, so it can contain mistakes.
    pub ocr: bool,
    /// Why the page has no boxes, if it is a scan that could not be read.
    pub problem: Option<String>,
    pub boxes: Vec<ValueBox>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct ValueBox {
    pub text: String,
    /// Left, top, right and bottom as shares of the page.
    pub region: [f64; 4],
    /// The value as BillCraft saves it, for each kind of field that it fits: "date", "amount",
    /// "iban", "bic" or "email". Every text fits a text field.
    pub values: BTreeMap<&'static str, String>,
}

/// More than anyone can pick from.
const MAX_BOXES: usize = 1000;

pub async fn read(pdf: &[u8], page: u32, pages: u32) -> Result<Boxes> {
    let read = local::page_words(&worker::tools(), pdf, page).await?;
    Ok(Boxes {
        page,
        pages,
        ocr: read.ocr,
        problem: read.problem,
        boxes: group(&read.words),
    })
}

/// Joins the words that belong together. Dates, amounts, account numbers and codes get their own
/// box, and the labels in front of them get none.
fn group(words: &[Word]) -> Vec<ValueBox> {
    let mut boxes = Vec::new();
    for line in words.chunk_by(|a, b| a.line == b.line) {
        for column in columns(line) {
            let mut start = 0;
            let mut at = 0;
            while at < column.len() {
                if let Some((count, found)) = value_at(column, at) {
                    boxes.extend(text_box(&column[start..at]));
                    boxes.push(found);
                    at += count;
                    start = at;
                } else {
                    at += 1;
                    let word = column[at - 1].text.as_str();
                    if matches!(word, "·" | "•" | "|") {
                        boxes.extend(text_box(&column[start..at - 1]));
                        start = at;
                    } else if word.ends_with(':') {
                        // A label.
                        start = at;
                    }
                }
            }
            boxes.extend(text_box(&column[start..]));
        }
    }
    boxes.truncate(MAX_BOXES);
    boxes
}

/// Words with a wide gap between them are in different columns.
fn columns(line: &[Word]) -> Vec<&[Word]> {
    let letters: usize = line.iter().map(|word| word.text.chars().count()).sum();
    let width: f64 = line
        .iter()
        .map(|word| word.region[2] - word.region[0])
        .sum();
    let gap = 2. * width / letters.max(1) as f64;
    line.chunk_by(|a, b| {
        let space = b.region[0] - a.region[2];
        // Tesseract and Poppler can put words of one line in another order.
        (-gap..=gap).contains(&space)
    })
    .collect()
}

/// A value with a form that is easy to recognize, and how many words it has.
fn value_at(words: &[Word], at: usize) -> Option<(usize, ValueBox)> {
    static AMOUNT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[-+]?[€$£]?\d{1,3}(?:[.,' \u{a0}’]?\d{3})*[.,]\d{2}[€$£]?$")
            .expect("valid pattern")
    });
    static DATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(?:\d{4}-\d{1,2}-\d{1,2}|\d{1,2}\. ?\d{1,2}\. ?(?:\d{4}|\d{2})|\d{1,2}/\d{1,2}/(?:\d{4}|\d{2})",
            r"|\d{1,2}\.? \p{L}{3,9}\.? \d{4}|\p{L}{3,9}\.? \d{1,2},? \d{4})$"
        ))
        .expect("valid pattern")
    });
    let joined = |count: usize| {
        let texts = words.get(at..at + count)?.iter();
        let text = texts.map(|word| word.text.as_str()).collect::<Vec<_>>();
        Some(
            text.join(" ")
                .trim_start_matches('(')
                .trim_end_matches([',', ';', '.', ')'])
                .to_owned(),
        )
    };
    let found = |count: usize, text: String, values: BTreeMap<_, _>| {
        let region = around(&words[at..at + count]);
        let found = ValueBox {
            text,
            region,
            values,
        };
        Some((count, found))
    };
    // An IBAN is printed in groups of four, so it has up to nine words.
    for count in (1..=9).rev() {
        let Some(text) = joined(count) else { continue };
        if let Some(iban) = normalize("iban", &text) {
            return found(count, text, [("iban", iban)].into());
        }
    }
    for count in (1..=3).rev() {
        let Some(text) = joined(count) else { continue };
        if DATE.is_match(&text) {
            if let Some(date) = parse_date(&text) {
                return found(count, text, [("date", date)].into());
            }
        }
        if AMOUNT.is_match(&text) {
            if let Some(mut amount) = printed_decimal(&text) {
                // Printed with two decimals, so shown with them.
                let decimals = amount.split_once('.').map_or(0, |(_, part)| part.len());
                if decimals == 0 {
                    amount.push('.');
                }
                amount.extend(std::iter::repeat_n('0', 2_usize.saturating_sub(decimals)));
                return found(count, text, [("amount", amount)].into());
            }
        }
    }
    let text = joined(1)?;
    let after = |labels: &[&str]| {
        let before = at.checked_sub(1).map(|index| &words[index].text);
        before.is_some_and(|word| {
            let word = word.trim_end_matches(':').to_lowercase();
            word.split('/').any(|part| labels.contains(&part))
        })
    };
    if after(&["bic", "swift"]) {
        if let Some(bic) = normalize("bic", &text) {
            return found(1, text, [("bic", bic)].into());
        }
    }
    if text.contains('@') {
        if let Some(email) = super::invoice::normalize("vendor_email", &text) {
            return found(1, text, [("email", email)].into());
        }
    }
    let digits = text.bytes().filter(u8::is_ascii_digit).count();
    // Postal codes stay in their address.
    let code =
        digits >= 3 && text.chars().count() >= 5 && (digits < text.len() || at + 1 == words.len());
    (code && !text.contains(',')).then(|| found(1, text, BTreeMap::new()))?
}

/// The other text of a line, unless it only names the value next to it.
fn text_box(words: &[Word]) -> Option<ValueBox> {
    static LABEL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)(?:nummer|\bnr\.?|datum|betrag|summe|number|\bno\.?|date|total|amount|\bbis|\bam|\bdue)(?: (?:eur|chf|usd|€))?$",
            r"|^(?:iban|bic|swift|uid|ust|vat|tel|fax|e-?mail|web|eur|chf|usd|€)\b"
        ))
        .expect("valid pattern")
    });
    let text = words.iter().map(|word| word.text.as_str());
    let text = text.collect::<Vec<_>>().join(" ");
    let text = text.trim_end_matches([',', ';', ':']).to_owned();
    let digits = text.contains(|c: char| c.is_ascii_digit());
    let letters = text.chars().filter(|c| c.is_alphanumeric()).count();
    // The number of a row is no value either.
    if letters == 0
        || (letters < 3 && !text.contains(char::is_alphabetic))
        || (!digits && words.len() <= 4 && LABEL.is_match(&text))
    {
        return None;
    }
    let bic = normalize("bic", &text).filter(|bic| *bic == text);
    Some(ValueBox {
        region: around(words),
        values: bic.map(|bic| ("bic", bic)).into_iter().collect(),
        text,
    })
}

fn around(words: &[Word]) -> [f64; 4] {
    words.iter().skip(1).fold(words[0].region, |all, word| {
        let [left, top, right, bottom] = word.region;
        [
            all[0].min(left),
            all[1].min(top),
            all[2].max(right),
            all[3].max(bottom),
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Words of 0.01 per letter with a space of 0.005. "|" starts another column.
    fn texts(line: &str) -> Vec<(String, Vec<(&'static str, String)>)> {
        let mut left = 0.;
        let mut words = Vec::new();
        for text in line.split(' ') {
            if text == "|" {
                left += 0.1;
                continue;
            }
            let right = left + 0.01 * text.chars().count() as f64;
            words.push(Word {
                text: text.into(),
                line: 1,
                region: [left, 0.1, right, 0.12],
            });
            left = right + 0.005;
        }
        let found = group(&words).into_iter();
        found
            .map(|found| (found.text, found.values.into_iter().collect()))
            .collect()
    }

    fn one(line: &str, kind: &'static str, text: &str, value: &str) {
        let expected = vec![(text.to_owned(), vec![(kind, value.to_owned())])];
        assert_eq!(texts(line), expected, "{line}");
    }

    #[test]
    fn typed_values_get_their_own_box_and_labels_none() {
        one("Fällig am 17.12.2026", "date", "17.12.2026", "2026-12-17");
        one(
            "Rechnungsdatum: | 3. Dezember 2026",
            "date",
            "3. Dezember 2026",
            "2026-12-03",
        );
        one("Gesamtbetrag | 1.234,56", "amount", "1.234,56", "1234.56");
        one("Rechnungsbetrag EUR 999,00", "amount", "999,00", "999.00");
        one("Invoice total €342.00", "amount", "€342.00", "342.00");
        one("BIC BKAUATWW", "bic", "BKAUATWW", "BKAUATWW");
        one(
            "E-Mail: office@alpenstrom.example",
            "email",
            "office@alpenstrom.example",
            "office@alpenstrom.example",
        );
        one(
            "IBAN AT61 1904 3002 3457 3201",
            "iban",
            "AT61 1904 3002 3457 3201",
            "AT611904300234573201",
        );
    }

    #[test]
    fn text_stays_together_and_codes_are_separate() {
        let plain = |line: &str| {
            texts(line)
                .into_iter()
                .map(|(text, _)| text)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            plain("Bahnhofstraße 12, 4020 Linz"),
            ["Bahnhofstraße 12, 4020 Linz"]
        );
        assert_eq!(plain("Rechnungsnummer RE-2026-1187"), ["RE-2026-1187"]);
        assert_eq!(plain("Kundennummer: 20418"), ["20418"]);
        assert_eq!(
            plain("Alpenstrom Service GmbH | Seite 1"),
            ["Alpenstrom Service GmbH", "Seite 1"]
        );
        assert_eq!(
            plain("01.11.2026 - 30.11.2026"),
            ["01.11.2026", "30.11.2026"]
        );
        assert_eq!(
            plain("Müller & Co | UID: ATU12345675 · Tel. +43 732 555 010"),
            ["Müller & Co", "ATU12345675", "Tel. +43 732 555 010"]
        );
        // An amount of another column is not the end of a number.
        assert_eq!(plain("2 | 180,00 | 360,00"), ["180,00", "360,00"]);
    }

    #[test]
    fn a_box_surrounds_all_its_words() {
        let word = |text: &str, left, right, bottom| Word {
            text: text.into(),
            line: 1,
            region: [left, 0.1, right, bottom],
        };
        let words = [
            word("Linz", 0.1, 0.14, 0.12),
            word("Nord", 0.145, 0.185, 0.13),
        ];
        assert_eq!(group(&words)[0].region, [0.1, 0.1, 0.185, 0.13]);
    }

    /// With the real program, if it is installed. The browser job in CI has it.
    #[tokio::test]
    async fn a_page_of_a_pdf_gives_boxes() -> Result<()> {
        if worker::tools().find("pdftotext").is_none() {
            eprintln!("skipped: Poppler is not installed");
            return Ok(());
        }
        let pdf = include_bytes!("../../tests/fixtures/payment-slips/attached.pdf");
        let pages = crate::payment::qr::page_count(pdf).await?;
        let read = read(pdf, pages, pages).await?;
        let has = |kind, value: &str| {
            let mut values = read.boxes.iter().filter_map(|found| found.values.get(kind));
            values.any(|found| found == value)
        };
        assert!(has("iban", "AT611904300234573201"));
        assert!(has("amount", "12.30"));
        Ok(())
    }
}
