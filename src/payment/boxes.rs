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
    /// "iban", "bic", "email", "phone" or "website". Every text fits a text field.
    pub values: BTreeMap<&'static str, String>,
}

/// More than anyone can pick from.
const MAX_BOXES: usize = 1000;

pub async fn read(pdf: &[u8], page: u32) -> Result<Boxes> {
    let read = local::page_words(&worker::tools(), pdf, page).await?;
    Ok(Boxes {
        page,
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

/// Words with no more than a normal space between them. The cells of a table can be only a little
/// further apart, and a quantity is not the start of the price next to it.
fn close_together(words: &[Word]) -> bool {
    let letters: usize = words.iter().map(|word| word.text.chars().count()).sum();
    let width: f64 = words
        .iter()
        .map(|word| word.region[2] - word.region[0])
        .sum();
    let space = 0.8 * width / letters.max(1) as f64;
    words
        .windows(2)
        .all(|pair| pair[1].region[0] - pair[0].region[2] <= space)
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
        if AMOUNT.is_match(&text) && close_together(&words[at..at + count]) {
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
            let word = word.trim_end_matches([':', '.']).to_lowercase();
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
    let website = |text: &str| {
        let site = super::invoice::normalize("vendor_website", text)?;
        text.contains('.').then_some(site)
    };
    let lower = text.to_lowercase();
    if ["www.", "http://", "https://"]
        .iter()
        .any(|start| lower.starts_with(start))
        || after(&["web", "website", "internet", "homepage"])
    {
        if let Some(site) = website(&text) {
            return found(1, text, [("website", site)].into());
        }
    }
    // The groups of a phone number, a tax number or a payment reference belong together.
    let group = |word: &Word, more: &str| {
        let text = word.text.trim_end_matches([',', ';']);
        text.contains(|c: char| c.is_ascii_digit())
            && (text.chars()).all(|c| c.is_ascii_digit() || more.contains(c))
    };
    let groups = |more: &str| {
        let rest = words[at..].iter();
        let mut count = rest.take_while(|word| group(word, more)).count();
        // A comma ends a value.
        let comma = |word: &Word| word.text.ends_with([',', ';']);
        if let Some(end) = words[at..at + count].iter().position(comma) {
            count = end + 1;
        }
        count
    };
    let phone_label = after(&[
        "tel",
        "telefon",
        "telephone",
        "phone",
        "mobil",
        "mobile",
        "fax",
        "telefax",
    ]);
    if phone_label || text.starts_with('+') || text.starts_with("(+") {
        let dash = |word: &Word| matches!(word.text.as_str(), "-" | "–" | "/");
        let count = (words[at..].iter())
            .take_while(|word| group(word, "+()./-") || dash(word))
            .count();
        for count in (1..=count).rev() {
            let text: Vec<_> = (words[at..at + count].iter())
                .map(|word| word.text.as_str())
                .collect();
            let text = text.join(" ").trim_end_matches([',', ';', '.']).to_owned();
            if let Some(phone) = phone(&text) {
                return found(count, text, [("phone", phone)].into());
            }
        }
    }
    let named = at.checked_sub(1).is_some_and(|index| {
        let name = words[index].text.trim_end_matches(['.', ':']);
        // "Rechnung: 1187 Datum: 17.12.2026" has a label on both sides.
        let label = |index: usize| {
            let word = words.get(index);
            word.is_some_and(|word| word.text.ends_with(':'))
        };
        NUMBER_NAME.is_match(name) || (label(index) && label(at + 1))
    });
    // A date or an amount after a number is not a part of it.
    let other_value = |start: usize| {
        (1..=3).any(|count| {
            let text = words.get(start..start + count).map(|words| {
                let texts = words.iter().map(|word| word.text.as_str());
                texts.collect::<Vec<_>>().join(" ")
            });
            text.is_some_and(|text| {
                let text = text.trim_end_matches([',', ';', '.', ')']);
                DATE.is_match(text) || (count == 1 && AMOUNT.is_match(text))
            })
        })
    };
    let count = groups("./-");
    let count = (1..count)
        .find(|index| other_value(at + index))
        .unwrap_or(count);
    if count > 1 && (named || at + count == words.len()) && close_together(&words[at..at + count]) {
        let text = joined(count)?;
        if text.bytes().filter(u8::is_ascii_digit).count() >= 5 {
            let values = phone(&text).map(|phone| ("phone", phone)).into_iter();
            return found(count, text, values.collect());
        }
    }
    let digits = text.bytes().filter(u8::is_ascii_digit).count();
    // Postal codes stay in their address, as in "Springfield, IL 62704" and "Ring 5, A-4020 Linz".
    // "RE-20418" is an invoice number.
    static COUNTRY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:A|AT|B|BE|CH|CZ|D|DE|DK|E|EE|ES|F|FI|FL|FR|H|HR|HU|I|IT|L|LI|LT|LU|LV|N|NL|NO|P|PL|PT|S|SE|SI|SK|SLO)-\d{4,5}$")
            .expect("valid pattern")
    });
    static ZIP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\d{5}(?:-\d{4})?$").expect("valid pattern"));
    let last = at + 1 == words.len();
    let state = at.checked_sub(1).is_some_and(|index| {
        let word = &words[index].text;
        word.ends_with(',') || (word.len() == 2 && word.bytes().all(|b| b.is_ascii_uppercase()))
    });
    let postal = (state && ZIP.is_match(&text)) || (!last && COUNTRY.is_match(&text));
    let code = digits >= 3
        && (named
            || (text.chars().count() >= 5
                && !postal
                && (digits < text.len() || digits > 5 || last)));
    let values = phone(&text).map(|phone| ("phone", phone)).into_iter();
    (code && !text.contains(',')).then(|| found(1, text, values.collect()))?
}

/// The names of numbers, such as "Rechnungsnummer" or "Kd.Nr".
static NUMBER_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:nummer|number|\bnr|\bno|^rechnung|^invoice|^#)$").expect("valid pattern")
});

fn phone(text: &str) -> Option<String> {
    super::invoice::normalize("vendor_phone", &text.replace('–', "-"))
}

/// The other text of a line, unless it only names the value next to it.
fn text_box(words: &[Word]) -> Option<ValueBox> {
    static LABEL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)(?:nummer|\bnr\.?|datum|betrag|summe|number|\bno\.?|date|total|amount|\bbis|\bam|\bdue)(?: (?:eur|chf|usd|€))?$",
            r"|^(?:iban|bic|swift|uid|ust|vat|tel\w*|phone|mobile?|fax|e-?mail|web|eur|chf|usd|€)\b"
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
            ["Müller & Co", "ATU12345675", "+43 732 555 010"]
        );
        // Groups of digits are one number.
        assert_eq!(
            plain("Referenz 21 00000 00003 13947 14300 09017"),
            ["Referenz", "21 00000 00003 13947 14300 09017"]
        );
        assert_eq!(plain("Steuernummer: 09 123/4567"), ["09 123/4567"]);
        assert_eq!(plain("Steuernummer 09 123/4567"), ["09 123/4567"]);
        assert_eq!(
            plain("Kundennummer 20418 Rechnungsnummer 2026001187"),
            ["20418", "2026001187"]
        );
        assert_eq!(
            plain("Rechnung Nr. 1187 17. Dezember 2026"),
            ["1187", "17. Dezember 2026"]
        );
        for (line, number) in [
            ("Rechnung RE-20418 vom 17.12.2026", "RE-20418"),
            ("Invoice INV-1042 from 17.12.2026", "INV-1042"),
            ("Invoice: INV-1042 Date: 17.12.2026", "INV-1042"),
            ("Rechnung 2026001187 vom 17.12.2026", "2026001187"),
            ("Rechnung: 2026001187 Datum: 17.12.2026", "2026001187"),
            ("Rechnung 1187", "1187"),
            ("Invoice # 1042", "1042"),
            ("Rechnung 20418 vom 17.12.2026", "20418"),
            ("Rechnung: 1187 Datum: 17.12.2026", "1187"),
        ] {
            assert!(plain(line).iter().any(|text| text == number), "{line}");
        }
        for address in [
            "Springfield, IL 62704",
            "Springfield, IL 62704-1234",
            "Ring 5, A-4020 Linz",
            "D-80331 München",
            "FR-75008 Paris",
        ] {
            assert_eq!(plain(address), [address]);
        }
        assert_eq!(
            plain("Wien 12, Ring 5 1010 Wien"),
            ["Wien 12, Ring 5 1010 Wien"]
        );
        // An amount of another column is not the end of a number.
        assert_eq!(plain("2 | 180,00 | 360,00"), ["180,00", "360,00"]);
    }

    #[test]
    fn phone_numbers_and_websites_are_without_their_label() {
        let phone = |line, value| one(line, "phone", value, value);
        phone("Tel. +43 1 5123456", "+43 1 5123456");
        phone("Telefon: 0732 / 555 010", "0732 / 555 010");
        phone("Phone (555) 010-2030", "(555) 010-2030");
        one(
            "www.alpenstrom.example",
            "website",
            "www.alpenstrom.example",
            &crate::payment::invoice::normalize("vendor_website", "www.alpenstrom.example")
                .unwrap(),
        );
    }

    #[test]
    fn a_quantity_is_not_the_start_of_the_price_next_to_it() {
        let word = |text: &str, left: f64| Word {
            text: text.into(),
            line: 1,
            region: [left, 0.1, left + 0.01 * text.len() as f64, 0.12],
        };
        // A little more than a letter apart.
        let found = group(&[word("10", 0.1), word("180,00", 0.133)]);
        assert_eq!(found.last().unwrap().text, "180,00");
        let found = group(&[word("10", 0.1), word("180,00", 0.125)]);
        assert_eq!(found[0].values["amount"], "10180.00");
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
        let read = read(pdf, pages).await?;
        let has = |kind, value: &str| {
            let mut values = read.boxes.iter().filter_map(|found| found.values.get(kind));
            values.any(|found| found == value)
        };
        assert!(has("iban", "AT611904300234573201"));
        assert!(has("amount", "12.30"));
        Ok(())
    }
}
