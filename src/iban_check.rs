//! Whether an invoice shows another IBAN than those saved for its vendor. A changed IBAN is a common
//! invoice fraud, so such an invoice is never accepted automatically.
use crate::model::{Document, VendorProfile};
use crate::pdf_text::{Extraction, PdfText};

/// Every valid IBAN in the text and in the e-invoice data, each once, with its page. Data has no page.
/// It does not matter whose account it is, because a label can be missing or misleading.
pub fn found(text: &Extraction) -> Vec<(String, Option<u32>)> {
    let mut found: Vec<(String, Option<u32>)> = Vec::new();
    let mut add = |iban: String, page| {
        if !found.iter().any(|(known, _)| *known == iban) {
            found.push((iban, page));
        }
    };
    for (page, text) in (1..).zip(text.text.split('\u{c}')) {
        for iban in printed(text) {
            add(iban, Some(page));
        }
    }
    let data = text.e_invoice.as_ref().and_then(|read| read.data());
    for account in data.iter().flat_map(|data| &data.accounts) {
        if let Some(iban) = crate::payment::normalize("iban", &account.iban) {
            add(iban, None);
        }
    }
    found
}

/// Ignores case and accepts the ways to separate the groups: spaces, one line break, dots and hyphens.
fn printed(text: &str) -> Vec<String> {
    const LONGEST: usize = 34;
    let chars: Vec<char> = text.chars().collect();
    let mut found = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        if !chars[at].is_ascii_alphabetic() || at > 0 && chars[at - 1].is_alphanumeric() {
            at += 1;
            continue;
        }
        let mut iban = String::new();
        let mut line_breaks = 0;
        let mut end = None;
        for (index, &c) in chars.iter().enumerate().skip(at) {
            if c.is_whitespace() || matches!(c, '-' | '.') {
                line_breaks += usize::from(c == '\n');
                if line_breaks > 1 {
                    break;
                }
                continue;
            }
            // Two letters for the country and two check digits come first.
            let fits = match iban.len() {
                0 | 1 => c.is_ascii_alphabetic(),
                2 | 3 => c.is_ascii_digit(),
                length => c.is_ascii_alphanumeric() && length < LONGEST,
            };
            if !fits {
                break;
            }
            iban.push(c.to_ascii_uppercase());
            // Each country has one length, and the checksum has to fit. So other text after the IBAN
            // is not taken for a part of it.
            if iban.len() >= 15 && crate::payment::normalize("iban", &iban).is_some() {
                end = Some(index + 1);
                break;
            }
        }
        match end {
            Some(end) => {
                found.push(iban);
                at = end;
            }
            None => at += 1,
        }
    }
    found
}

/// The IBANs that count for Auto Accept. What a page shows is what people pay, so e-invoice data only
/// counts if no page shows an IBAN.
pub fn decisive(text: &Extraction) -> Vec<String> {
    let found = found(text);
    let on_page = found.iter().any(|(_, page)| page.is_some());
    let found = found
        .into_iter()
        .filter(|(_, page)| page.is_some() == on_page);
    found.map(|(iban, _)| iban).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Comparison {
    /// Nothing speaks against the saved IBANs, or none is saved.
    Fine,
    /// The invoice shows IBANs, and none of them is saved.
    Differs,
    /// The text is not read yet.
    Unknown,
}

pub fn compare(vendor: &VendorProfile, found: Option<&[String]>) -> Comparison {
    let saved = |iban: &String| vendor.ibans().any(|saved| saved == iban);
    match found {
        _ if vendor.ibans().next().is_none() => Comparison::Fine,
        None => Comparison::Unknown,
        Some(found) if found.is_empty() || found.iter().any(saved) => Comparison::Fine,
        Some(_) => Comparison::Differs,
    }
}

/// The IBANs in the text as it is read now. An earlier reading can have missed some.
pub fn of_document(store: &crate::store::Store, doc: &Document) -> Option<Vec<String>> {
    match store.pdf_text(doc) {
        Ok(PdfText::Read(text)) => Some(decisive(&text)),
        Ok(PdfText::Pending) => None,
        Err(error) => {
            eprintln!("Could not read PDF text to compare the IBAN: {error:#}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::BankAccount;

    #[test]
    fn ibans_are_found_without_the_text_around_them() {
        let cases: [(&str, &[&str]); 13] = [
            (
                "IBAN: AT61 1904 3002 3457 3201 BIC: GIBAATWWXXX",
                &["AT611904300234573201"],
            ),
            (
                "IBAN AT61 1904 3002 3457 3201 GIBA ATWW",
                &["AT611904300234573201"],
            ),
            (
                "AT611904300234573201/DE89370400440532013000",
                &["AT611904300234573201", "DE89370400440532013000"],
            ),
            (
                "AT61\u{a0}1904\u{a0}3002\n3457 3201",
                &["AT611904300234573201"],
            ),
            (
                "RECHNUNG AT UID AT61 1904 3002 3457 3201",
                &["AT611904300234573201"],
            ),
            ("de89 3704 0044 0532 0130 00", &["DE89370400440532013000"]),
            (
                "I B A N  D E 8 9 3 7 0 4 0 0 4 4 0 5 3 2 0 1 3 0 0 0",
                &["DE89370400440532013000"],
            ),
            (
                "IBAN  DE89  3704  0044  0532  0130  00  BIC",
                &["DE89370400440532013000"],
            ),
            ("DE89-3704-0044-0532-0130-00", &["DE89370400440532013000"]),
            (
                "DE89 3704 0044 \n  0532 0130 00",
                &["DE89370400440532013000"],
            ),
            ("AT61 1904 3002 3457 3202", &[]),
            ("AT61 XXXX XXXX XXXX 3201", &[]),
            ("ATU12345678", &[]),
        ];
        for (text, expected) in cases {
            assert_eq!(printed(text), expected, "{text}");
        }
    }

    #[test]
    fn only_another_iban_differs() {
        let found = ["A".to_owned(), "B".to_owned()];
        let vendor = |ibans: &[&str]| {
            let mut vendor = VendorProfile::default();
            for iban in ibans {
                vendor.add_account(BankAccount {
                    iban: (*iban).into(),
                    ..Default::default()
                });
            }
            vendor
        };
        assert_eq!(compare(&vendor(&["B"]), Some(&found)), Comparison::Fine);
        assert_eq!(
            compare(&vendor(&["C", "B"]), Some(&found)),
            Comparison::Fine
        );
        assert_eq!(
            compare(&vendor(&["C", "D"]), Some(&found)),
            Comparison::Differs
        );
        assert_eq!(compare(&vendor(&["C"]), Some(&[])), Comparison::Fine);
        assert_eq!(compare(&vendor(&["C"]), None), Comparison::Unknown);
        assert_eq!(compare(&vendor(&[]), None), Comparison::Fine);
    }
}
