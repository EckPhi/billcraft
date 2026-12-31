//! Whether an invoice shows another IBAN than the one saved for its vendor. A changed IBAN is a common
//! invoice fraud, so such an invoice is never accepted automatically.
use crate::model::Document;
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

fn printed(text: &str) -> Vec<String> {
    const LONGEST: usize = 34;
    let chars: Vec<char> = text.chars().collect();
    let mut found = Vec::new();
    let mut at = 0;
    while at + 4 <= chars.len() {
        let starts = chars[at..at + 2].iter().all(char::is_ascii_uppercase)
            && (at == 0 || !chars[at - 1].is_alphanumeric());
        if !starts {
            at += 1;
            continue;
        }
        let mut iban = String::new();
        let mut end = None;
        for (index, &c) in chars.iter().enumerate().skip(at) {
            if c.is_whitespace() {
                // One space or line break can separate the groups, but not two.
                if chars[index - 1].is_whitespace() {
                    break;
                }
                continue;
            }
            if !(c.is_ascii_uppercase() || c.is_ascii_digit()) || iban.len() == LONGEST {
                break;
            }
            iban.push(c);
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

/// Whether the invoice shows IBANs and none of them is the saved one.
pub fn differs(saved: &str, found: &[String]) -> bool {
    !saved.is_empty() && !found.is_empty() && !found.iter().any(|iban| iban == saved)
}

/// The same for a document whose email check may not know the IBANs, for example from an upload.
pub fn document_differs(store: &crate::store::Store, doc: &Document, saved: &str) -> bool {
    if saved.is_empty() {
        return false;
    }
    let check = doc.email.as_ref().and_then(|email| email.check.as_ref());
    if let Some(ibans) = check.and_then(|check| check.ibans.as_ref()) {
        return differs(saved, ibans);
    }
    match store.pdf_text(doc) {
        Ok(PdfText::Read(text)) => {
            let ibans: Vec<String> = found(&text).into_iter().map(|(iban, _)| iban).collect();
            differs(saved, &ibans)
        }
        Ok(PdfText::Pending) => false,
        Err(error) => {
            eprintln!("Could not read PDF text to compare the IBAN: {error:#}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ibans_are_found_without_the_text_around_them() {
        let cases: [(&str, &[&str]); 8] = [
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
        assert!(!differs("B", &found));
        assert!(differs("C", &found));
        assert!(!differs("", &found));
        assert!(!differs("C", &[]));
    }
}
