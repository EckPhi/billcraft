//! What a document prints about being a credit note. "Gutschrift" can also mean an invoice that the
//! customer writes for the supplier, so a heading only leads to a question.
use regex::Regex;
use std::sync::LazyLock;

/// A heading, optionally with the number, the date and the credited invoice.
static HEADING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)^[\s\#*_]*
          (?:rechnungs-?gutschrift|gutschrift|rechnungs-?korrektur|korrektur-?rechnung
            |rechnungs-?storno|storno-?rechnung|(?:tax\s+)?credit\s+(?:note|memo))
          (?:s?[\s-]*(?:nr\.?|nummer|no\.?|number)|\s*\#)?\s*:?
          (?:\s*(?-i:[A-Z]{1,4}\s)?[a-z0-9/_-]*[0-9][a-z0-9/_-]*)?
          (?:\s+(?:vom|dated|of|from)\s+(?:[0-9][0-9./-]*
            |[0-9]{1,2}\.?\s+[a-zäöü]{3,9}\.?\s+[0-9]{4}|[a-z]{3,9}\.?\s+[0-9]{1,2},?\s+[0-9]{4}))?
          (?:\s+(?:zu|zur|für|for|to|on)\s+.*)?
          [\s*_]*$",
    )
    .expect("credit note heading")
});

/// The number of the credited invoice, only after words that leave no doubt about its meaning.
/// "Korrigierte Rechnung" and "Corrected invoice" are not among them, because they also head the new
/// document.
static CREDITED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)^[\s\#*_]*
          (?:(?:rechnungsgutschrift|gutschrift|rechnungskorrektur|korrekturrechnung
              |rechnungsstorno|stornorechnung|storno|korrektur|credit\s+(?:note|memo))
              (?:\s+[^:|]*)?\s+(?:zu|zur|für|for|to|on)\s+(?:rechnung|invoice)
            |zur?\s+rechnung
            |bezug\s+rechnung|rechnungsbezug|bezugsrechnung|ursprungsrechnung|originalrechnung
            |(?:ursprüngliche|stornierte)\s+rechnung
            |(?:credited|original|cancelled)\s+invoice)
          (?:s?[\s-]*(?:nr\.?|nummer|no\.?|number|id)|\s*\#)?[\s:|*_]+
          (?P<number>[a-z0-9/_.-]*[0-9][a-z0-9/_-]*)
          (?:,?\s+(?:vom|dated|of|from)\s+(?:[0-9][0-9./-]*
            |[0-9]{1,2}\.?\s+[a-zäöü]{3,9}\.?\s+[0-9]{4}|[a-z]{3,9}\.?\s+[0-9]{1,2},?\s+[0-9]{4}))?
          [\s*_.]*$",
    )
    .expect("credited invoice")
});

/// The same words without a number, for documents that print it in the next column.
static ONLY_LABEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)^(?:zur?\s+rechnung|bezug\s+rechnung|rechnungsbezug|bezugsrechnung
            |ursprungsrechnung|originalrechnung|(?:ursprüngliche|stornierte)\s+rechnung|(?:credited|original|cancelled)\s+invoice)
          (?:s?[\s-]*(?:nr\.?|nummer|no\.?|number|id))?$",
    )
    .expect("credited invoice label")
});

/// A printed date, and nothing else.
static DATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:\d{1,2}[./-]\d{1,2}[./-](?:\d{2}|\d{4})|\d{4}[./-]\d{1,2}[./-]\d{1,2})$")
        .expect("printed date")
});

pub(super) fn heading(line: &str) -> bool {
    // "Gutschrift / Credit Note 12" says it twice.
    HEADING.is_match(line)
        || line
            .split_once('/')
            .is_some_and(|(first, second)| HEADING.is_match(first) && HEADING.is_match(second))
}

/// Whether a column of the line is the title of a credit note. With other values in the line, it can
/// be an entry of a list.
pub(super) fn title(line: &str) -> bool {
    let cells = super::columns::cells(line);
    heading(line)
        || cells.iter().any(|cell| heading(cell.text))
            && cells
                .iter()
                .all(|cell| heading(cell.text) || !cell.text.contains(|c: char| c.is_ascii_digit()))
}

/// The credited invoice of a label with its value.
pub(super) fn credited_by(pair: &super::columns::Pair) -> Option<String> {
    is_label(&pair.label)
        .then(|| credited_invoice(&format!("{}: {}", pair.label, pair.value)))
        .flatten()
}

pub(super) fn credited_invoice(line: &str) -> Option<String> {
    let number = &CREDITED.captures(line)?["number"];
    // A date is not a number, such as in "zu Rechnung 01.12.2026".
    let date = DATE.is_match(number) && super::normalize("date", number).is_some();
    (!date).then(|| number.to_owned())
}

pub(super) fn is_label(text: &str) -> bool {
    ONLY_LABEL.is_match(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_of_credit_notes() {
        for line in [
            "Gutschrift",
            "GUTSCHRIFT",
            "# **Gutschrift**",
            "Gutschrift Nr. GS-2026/12",
            "Gutschriftsnummer: 4711",
            "Gutschrift-Nr.: 4711",
            "Gutschrift 4711 vom 01.12.2026",
            "Gutschrift zu Rechnung Nr. 4711",
            "Rechnungskorrektur",
            "Stornorechnung",
            "Credit note",
            "Credit Note No. CN-7",
            "Credit memo #12",
            "Gutschrift / Credit Note",
            "Gutschrift/Credit Note Nr. 12",
            "Gutschrift Nr. GS 12",
            "Gutschrift Nr. 12 vom 1. Dezember 2026",
            "Credit note 12 dated December 1, 2026",
            "Storno-Rechnung Nr. 12",
            "Tax Credit Note",
        ] {
            assert!(heading(line), "{line}");
        }
        for line in [
            "Rechnung",
            "Gutschrift 10,00",
            "Gutschrift aus dem Vormonat -10,00 EUR",
            "Die Gutschrift erfolgt auf Ihr Konto",
            "Your credit note balance is 10",
            "Gutschriften und Abzüge",
            "Rechnung / Gutschrift",
            "Gutschrift aus 2025",
        ] {
            assert!(!heading(line), "{line}");
        }
    }

    #[test]
    fn credited_invoices_need_clear_words() {
        for (line, number) in [
            ("Gutschrift zu Rechnung Nr. 4711", "4711"),
            (
                "Gutschrift Nr. 12 zu Rechnung RE-2026/7 vom 01.12.2026",
                "RE-2026/7",
            ),
            ("Rechnungskorrektur zur Rechnung 2026-0042", "2026-0042"),
            ("Zu Rechnung: 4711", "4711"),
            ("Bezug Rechnung | 4711", "4711"),
            ("Ursprungsrechnung: INV.7", "INV.7"),
            ("Original invoice number: INV-001", "INV-001"),
            ("**Credited invoice:** INV-001", "INV-001"),
            ("Credit note for invoice INV-001", "INV-001"),
            ("Original invoice no.: INV-1 of 22 August 2026", "INV-1"),
            // These contain a date or a timestamp, but are numbers.
            ("Zu Rechnung 2026004711", "2026004711"),
            ("Zu Rechnung 20261201", "20261201"),
            ("Zu Rechnung RE-2026-11-15", "RE-2026-11-15"),
            ("Zu Rechnung 2026-12-0042", "2026-12-0042"),
        ] {
            assert_eq!(credited_invoice(line).as_deref(), Some(number), "{line}");
        }
        for line in [
            "Rechnung Nr. 4711",
            "Invoice number: INV-001",
            "Original invoice: sent by mail",
            "Zu Rechnung vom 01.12.2026",
            "Zu Rechnung 01.12.2026",
            "Zu Rechnung 1/12/26",
            "Zu Rechnung 2026-12-01",
            "Rechnungen 4711 und 4712",
            "Gutschrift zu Rechnung 4711 und 4712",
            "Bitte bei Fragen zu Rechnung 4711 anrufen",
            // The heading of the new document, with its own number.
            "Korrigierte Rechnung Nr. RE-2",
            "Corrected invoice no. INV-9",
        ] {
            assert_eq!(credited_invoice(line), None, "{line}");
        }
        assert!(is_label("Original invoice no.") && !is_label("Invoice no."));
        assert!(!is_label("Corrected invoice no."));
    }
}
