//! How an invoice gets paid, as far as its text says so. A person can always choose something else.
use super::details::DetailedSuggestions;
use super::Suggestion;
use crate::invoice_details::{Field, PaymentMethod};
use regex::Regex;
use std::sync::LazyLock;

fn pattern(parts: &[&str]) -> Regex {
    Regex::new(&format!("(?i){}", parts.join("|"))).expect("words about a payment")
}

/// The vendor takes the money.
static DEBIT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&[
        r"\b(?:abgebucht|abbuchen|eingezogen|einziehen|bankeinzug)\b",
        r"\bbuchen\b.{0,120}\bab\b",
        r"\bziehen\b.{0,120}\bein\b",
        r"\b(?:per|mit|mittels|durch|via)\s+(?:\w+[\s-]+)?(?:sepa-?\s?)?(?:basis-?|firmen-?)?lastschrift\b",
        r"\b(?:zahlungsart|zahlungsweise|zahlungsmethode|zahlung)\b\W{0,12}(?:sepa\W{0,2})?(?:basis-?|firmen-?)?lastschrift\b",
        r"^\W*(?:sepa\W{0,2})?(?:basis-?|firmen-?)?lastschrift\W*$",
        r"\b(?:by|via|with)\s+(?:sepa\s+)?direct\s+debit\b",
        r"\bpayment\s+(?:method|type|terms)\b\W{0,12}(?:sepa\s+)?direct\s+debit\b",
        r"^\W*(?:sepa\s+)?direct\s+debit\W*$",
        r"\bwill\s+be\s+(?:\w+\s+)?(?:debited|collected)\b",
    ])
});

/// The money was taken already.
static TAKEN: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&[
        r"\b(?:wurden?|haben)\b.{0,120}\b(?:abgebucht|eingezogen)\b",
        r"\b(?:was|were|has\s+been|have\s+been)\s+(?:\w+\s+)?(?:debited|collected|charged)\b",
    ])
});

static FUTURE: LazyLock<Regex> = LazyLock::new(|| pattern(&[r"\b(?:wird|werden|will)\b"]));

static PAID: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&[
        r"\bbereits\s+(?:\w+\s+){0,3}(?:bezahlt|beglichen)\b",
        r"\bbetrag\s+(?:\w+\s+)?(?:dankend\s+)?erhalten\b",
        r"\bdankend\s+erhalten\b",
        r"\bbezahlt\s+(?:am|mit|per|via|durch)\b",
        r"\b(?:mit|per|via)\s+(?:\w+\s+)?(?:kreditkarte|paypal|visa|mastercard|klarna|apple\s+pay|google\s+pay)\s+bezahlt\b",
        r"\bstatus\W{1,4}(?:bezahlt|paid)\b",
        r"^\W*(?:bezahlt|paid)\W*$",
        r"\balready\s+(?:been\s+)?paid\b",
        r"\bpaid\s+(?:on|with|by|via|in\s+full)\b",
    ])
});

/// Words that make a sentence an offer, a condition or the opposite.
static UNSURE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&[
        r"\b(?:nicht|keine?|keinen|ohne|falls|wenn|sofern|soweit|sollten?|oder|kann|können|könnten|möchten|wünschen|künftig|zukünftig|vorteile?|teilnahme|teilnehmen|nutzen|abzüglich)\b",
        r"\b(?:not|no|unless|if|or|can|could|may|would|should|future|less)\b",
        r"\bbei\s+(?:zahlung|bezahlung|lastschrift|bankeinzug|sepa)",
    ])
});

/// "Please do not transfer the amount" says that somebody else acts.
static NO_TRANSFER: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&[
        r"\b(?:nicht|keine)\s+(?:\w+\s+)?überweis\w*",
        r"\büberweisen\s+sie\b(?:\s+\w+){0,4}\s+nicht\b",
        r"\bdo\s+not\s+(?:pay|transfer|send)\b",
        r"\bno\s+(?:\w+\s+)?(?:payment|transfer|action)\b",
    ])
});

/// "Already paid: 50.00" can be a deposit.
static PART: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&[r"\b(?:bereits\s+bezahlt|already\s+paid)\b\W{0,6}(?:eur|€|\$|chf)?\s*-?\d"])
});

/// Whether a line is about a direct debit or an earlier payment at all.
pub(super) fn mentioned(text: &str) -> bool {
    DEBIT.is_match(text) || TAKEN.is_match(text) || PAID.is_match(text)
}

/// What a sentence says, if it is clear.
fn said(sentence: &str) -> Option<PaymentMethod> {
    let sentence = NO_TRANSFER.replace_all(sentence, " ");
    if UNSURE.is_match(&sentence) || PART.is_match(&sentence) {
        return None;
    }
    let taken = TAKEN.is_match(&sentence) && !FUTURE.is_match(&sentence);
    if taken || PAID.is_match(&sentence) {
        Some(PaymentMethod::Paid)
    } else {
        DEBIT
            .is_match(&sentence)
            .then_some(PaymentMethod::DirectDebit)
    }
}

/// The sentence around a line. A condition can be in the line before it.
fn sentence(text: &str, quote: &str) -> String {
    let lines: Vec<&str> = text.split(['\n', '\u{c}']).map(str::trim).collect();
    let words = |line: &str| line.split_whitespace().collect::<Vec<_>>().join(" ");
    let wanted = words(quote);
    let Some(at) = lines.iter().position(|line| words(line) == wanted) else {
        return wanted;
    };
    let ends = |line: &str| line.is_empty() || line.ends_with(['.', '!', '?', ':']);
    // A label with its value, or a line of a table, is no part of a sentence.
    let apart = |line: &str| line.contains("  ") || line.contains(':');
    let mut first = at;
    while first > 0 && at - first < 3 && !ends(lines[first - 1]) && !apart(lines[first - 1]) {
        first -= 1;
    }
    let mut last = at;
    while last + 1 < lines.len() && last - at < 3 && !ends(lines[last]) && !apart(lines[last + 1]) {
        last += 1;
    }
    words(&lines[first..=last].join(" "))
}

/// Direct debit or an earlier payment, if everything clear in the document agrees.
fn printed(text: &str, found: &DetailedSuggestions) -> Option<Suggestion> {
    let mut clear = found.collection_notices.iter().filter_map(|notice| {
        let method = said(&sentence(text, &notice.quote))?;
        Some((method, notice))
    });
    let (method, notice) = clear.next()?;
    clear.all(|(other, _)| other == method).then(|| Suggestion {
        ocr: false,
        e_invoice: false,
        value: method.key().into(),
        evidence: notice.clone(),
    })
}

/// Suggests how the invoice gets paid. `data` is what the e-invoice data says, which counts first. An
/// invoice that only prints an account is paid by transfer.
pub(crate) fn suggest(
    found: &mut DetailedSuggestions,
    text: &str,
    ocr: impl Fn(u32) -> bool,
    data: Option<Suggestion>,
) {
    let account = || {
        if !found.collection_notices.is_empty() {
            return None;
        }
        let mut rows = found.details.accounts.iter().flatten();
        let iban = rows.find_map(|row| {
            let iban = row.get(&crate::invoice_details::AccountField::Iban)?;
            iban.as_ref()
        })?;
        Some(Suggestion {
            value: PaymentMethod::Transfer.key().into(),
            ..iban.clone()
        })
    };
    let printed = || {
        let mut printed = printed(text, found)?;
        printed.ocr = ocr(printed.evidence.page);
        Some(printed)
    };
    if let Some(method) = data.or_else(printed).or_else(account) {
        let fields = &mut found.details.fields;
        fields.insert(Field::PaymentMethod, Some(method));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::payment::{invoice, layout};

    /// What is suggested for an invoice with these lines.
    fn method(lines: &str) -> Option<String> {
        let text = format!("Rechnung\nRechnungsnummer: 1\n\n{lines}");
        let page = layout::Page {
            number: 1,
            lines: text
                .lines()
                .map(|text| layout::Line {
                    text: text.into(),
                    region: None,
                })
                .collect(),
        };
        let mut found = invoice::details_from_layout(&[page]);
        suggest(&mut found, &text, |_| false, None);
        let method = found.details.fields.remove(&Field::PaymentMethod)?;
        Some(method?.value)
    }

    #[test]
    fn clear_sentences_say_how_an_invoice_gets_paid() {
        for lines in [
            "Der Betrag wird von Ihrem Konto abgebucht.",
            "Der Rechnungsbetrag wird am 05.01.2027 von Ihrem Konto\nAT61 1904 3002 3457 3201 abgebucht.",
            "Wir buchen den Betrag am 05.01.2027 von Ihrem Konto ab.",
            "Den Betrag ziehen wir in den nächsten Tagen ein.",
            "Bitte nicht überweisen, der Betrag wird eingezogen.",
            "Bitte überweisen Sie den Betrag nicht. Er wird per SEPA-Lastschrift eingezogen.",
            "Zahlungsart: SEPA-Lastschrift",
            "Zahlungsart   Lastschrift",
            "We will collect the amount from your account by direct debit.",
            "Payment method: Direct debit",
            // Another sentence about the same thing takes nothing back.
            "Zahlungsart: Lastschrift\n\nBei einer Rücklastschrift fallen 5 EUR an.",
        ] {
            assert_eq!(method(lines).as_deref(), Some("direct_debit"), "{lines}");
        }
        for lines in [
            "Der Betrag wurde bereits bezahlt.",
            "Betrag dankend erhalten",
            "Der Betrag wurde am 03.12.2026 von Ihrem Konto abgebucht.",
            "Bezahlt mit Visa 1234",
            "$20.00 paid on December 3, 2026",
            "Your card has been charged.\nPaid with Visa",
            "Already paid by direct debit",
        ] {
            assert_eq!(method(lines).as_deref(), Some("paid"), "{lines}");
        }
        let account = "IBAN: AT61 1904 3002 3457 3201";
        assert_eq!(method(account).as_deref(), Some("transfer"));
    }

    #[test]
    fn offers_conditions_and_contradictions_suggest_nothing() {
        let account = "\n\nIBAN: AT61 1904 3002 3457 3201";
        for lines in [
            "Falls Sie uns ein Mandat erteilt haben,\nwird der Betrag abgebucht.",
            "Sie können auch per Lastschrift bezahlen.",
            "Nutzen Sie die Vorteile des Bankeinzugs per Lastschrift",
            "Der Betrag wird nicht abgebucht.",
            "Zahlung per Lastschrift oder Überweisung",
            "Bereits bezahlt: 50,00 EUR",
            "Sollten Sie bereits bezahlt haben, ist dieses Schreiben gegenstandslos.",
            "If you have already paid, ignore this letter.",
            "Zahlungsart: Lastschrift\n\nBezahlt am 03.12.2026",
        ] {
            assert_eq!(method(&format!("{lines}{account}")), None, "{lines}");
        }
        assert_eq!(method("Vielen Dank für Ihren Auftrag."), None);
    }
}
