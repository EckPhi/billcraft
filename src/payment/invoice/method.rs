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
        r"\b(?:wir\s+buchen|buchen\s+wir)\b.{0,120}\bab\b",
        r"\b(?:wir\s+ziehen|ziehen\s+wir)\b.{0,120}\bein\b",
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
        r"\b(?:nicht|keine?|keinen|ohne|falls|wenn|sofern|soweit|sollten?|oder|kann|können|könnten|möchten|wünschen|künftig|zukünftig|vorteile?|teilnahme|teilnehmen|nutzen|abzüglich|bequem|einfach|erteilen|zahlen\s+sie|bezahlen\s+sie)\b",
        r"\b(?:not|no|unless|if|or|can|could|may|would|should|future|less)\b",
        r"\bbei\s+(?:zahlung|bezahlung|lastschrift|bankeinzug|sepa)",
    ])
});

/// "Please do not transfer the amount" says that somebody else acts.
static NO_TRANSFER: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&[
        r"\b(?:bitte\s+)?(?:nicht|keine)\s+(?:\w+\s+)?überweis\w*",
        r"\b(?:bitte\s+)?überweisen\s+sie\b(?:\s+\w+){0,4}\s+nicht\b",
        r"\b(?:please\s+)?do\s+not\s+(?:pay|transfer|send)\b",
        r"\bno\s+(?:\w+\s+)?(?:payment|transfer|action)\b",
    ])
});

/// The customer has to act, whatever else the document says.
static ASKS: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&[
        r"\büberweisen\s+sie\b",
        r"\bbitte\b.{0,80}\b(?:überweisen|zahlen|bezahlen|begleichen|einzahlen)\b",
        r"\bzu\s+überweisen\b",
        r"\bplease\s+(?:pay|transfer|remit|send)\b",
    ])
});

/// Terms, deposits and earlier invoices also say "paid", and something can still be open.
static NOT_ALL: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&[
        r"\b(?:muss|müssen|bis|bitte|anzahlung\w*|abschlag\w*|abschläge|akonto\w*|teil(?:zahlung|betrag|rechnung)\w*|letzten?r?|vorherigen?r?|vorauszahlung\w*|raten?)\b",
        r"\b(?:must|shall|to\s+be|until|within|please|deposits?|previous|last|partial\w*|prepa\w+|instal\w+)\b",
        // An amount after the words can be a part. A date such as 03.12.2026 is none.
        r"\b(?:bezahlt|beglichen|erhalten|paid)\b.*\d[.,]\d\d(?:[^.\d]|$)",
        r"\b(?:bereits\s+bezahlt|already\s+paid)\b\W{0,6}(?:eur|usd|chf|gbp)?\W{0,3}\d",
    ])
});

static REST: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&[
        r"\b(?:restbetrag|restzahlung|nachzahlung|noch\s+offen|noch\s+zu\s+zahlen|offener\s+betrag|remaining\s+balance)\b",
    ])
});

/// Something else than a transfer that a printed account does not rule out.
static OTHER: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&[
        r"\b(?:kreditkarte|bankomat\w*|kartenzahlung|paypal|visa|mastercard|klarna|stripe|barzahlung|bar\s+erhalten|bar\s+bezahlt|bezahlt|credit\s+card|debit\s+card|paid|cash)\b",
    ])
});

/// Whether a line is about a direct debit or an earlier payment at all.
pub(super) fn mentioned(text: &str) -> bool {
    DEBIT.is_match(text) || TAKEN.is_match(text) || PAID.is_match(text)
}

/// What a sentence says, if it is clear.
fn said(sentence: &str) -> Option<PaymentMethod> {
    let sentence = NO_TRANSFER.replace_all(sentence, " ");
    if UNSURE.is_match(&sentence) {
        return None;
    }
    let taken = TAKEN.is_match(&sentence) && !FUTURE.is_match(&sentence);
    if taken || PAID.is_match(&sentence) {
        (!NOT_ALL.is_match(&sentence)).then_some(PaymentMethod::Paid)
    } else {
        DEBIT
            .is_match(&sentence)
            .then_some(PaymentMethod::DirectDebit)
    }
}

fn words(line: &str) -> String {
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The part of the text around a line. A condition can be in the line before it.
fn around(text: &str, quote: &str) -> Option<String> {
    let lines: Vec<String> = text.split(['\n', '\u{c}']).map(words).collect();
    let wanted = words(quote);
    let Some(at) = lines.iter().position(|line| *line == wanted) else {
        // Without the lines around it, half a sentence proves nothing.
        let whole = wanted.chars().next().is_some_and(char::is_uppercase)
            && (wanted.ends_with('.') || wanted.contains(':'));
        return whole.then_some(wanted);
    };
    let ends = |line: &str| line.is_empty() || line.ends_with(['.', '!', '?', ':']);
    // A label with its value is no part of a sentence.
    let apart = |line: &str| line.contains(':');
    let mut first = at;
    while first > 0 && at - first < 3 && !ends(&lines[first - 1]) && !apart(&lines[first - 1]) {
        first -= 1;
    }
    let mut last = at;
    while last + 1 < lines.len() && last - at < 3 && !ends(&lines[last]) && !apart(&lines[last + 1])
    {
        last += 1;
    }
    Some(lines[first..=last].join(" "))
}

/// Ends a sentence after a word, but not after "Nr." or "5."
fn sentences(text: &str) -> Vec<String> {
    let mut found = vec![String::new()];
    for word in text.split(' ') {
        let current = found.last_mut().expect("never empty");
        current.push_str(word);
        current.push(' ');
        let letters = word.chars().filter(|c| c.is_alphabetic()).count();
        if word.ends_with(['.', '!', '?']) && letters > 4 {
            found.push(String::new());
        }
    }
    found
}

/// Direct debit or an earlier payment, if everything clear in the document agrees.
fn printed(text: &str, found: &DetailedSuggestions) -> Option<Suggestion> {
    let mut clear = found.collection_notices.iter().flat_map(|notice| {
        let around = around(text, &notice.quote).unwrap_or_default();
        let methods = sentences(&around).into_iter();
        methods.filter_map(move |sentence| Some((said(&sentence)?, notice)))
    });
    let (method, notice) = clear.next()?;
    let agree = clear.all(|(other, _)| other == method);
    let text = words(text);
    let asks = ASKS.is_match(&NO_TRANSFER.replace_all(&text, " "));
    let balance = found.details.fields.get(&Field::OutstandingBalance);
    let balance = balance.and_then(|balance| balance.as_ref()?.value.parse::<f64>().ok());
    let open = method == PaymentMethod::Paid
        && (REST.is_match(&text) || balance.is_some_and(|balance| balance > 0.0));
    (agree && !asks && !open).then(|| Suggestion {
        ocr: false,
        e_invoice: false,
        value: method.key().into(),
        evidence: notice.clone(),
    })
}

/// What the e-invoice data says about the payment.
#[derive(Default)]
pub(crate) enum Data {
    #[default]
    Nothing,
    /// It has a card, several ways or a code that says nothing.
    Unclear,
    Says(Suggestion),
}

/// Suggests how the invoice gets paid, but only if nothing in the document speaks against it. An
/// invoice that only prints an account is paid by transfer.
pub(crate) fn suggest(
    found: &mut DetailedSuggestions,
    text: &str,
    ocr: impl Fn(u32) -> bool,
    data: Data,
) {
    let printed = printed(text, found).map(|mut printed| {
        printed.ocr = ocr(printed.evidence.page);
        printed
    });
    let mentioned = !found.collection_notices.is_empty();
    let transfer = PaymentMethod::Transfer.key();
    let account = || {
        if mentioned || text.trim().is_empty() || OTHER.is_match(text) {
            return None;
        }
        let mut rows = found.details.accounts.iter().flatten();
        let iban = rows.find_map(|row| {
            let iban = row.get(&crate::invoice_details::AccountField::Iban)?;
            iban.as_ref()
        })?;
        Some(Suggestion {
            value: transfer.into(),
            ..iban.clone()
        })
    };
    let method = match (data, printed) {
        (Data::Says(data), Some(printed)) => (data.value == printed.value).then_some(data),
        // Programs often write the code of a transfer, whatever the page says.
        (Data::Says(data), None) if data.value == transfer => {
            (!mentioned && !OTHER.is_match(text)).then_some(data)
        }
        (Data::Says(data), None) => Some(data),
        (_, Some(printed)) => Some(printed),
        (Data::Unclear, None) => None,
        (Data::Nothing, None) => account(),
    };
    if let Some(method) = method {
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
        with_data(lines, Data::Nothing)
    }

    fn with_data(lines: &str, data: Data) -> Option<String> {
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
        suggest(&mut found, &text, |_| false, data);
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
            "Der Betrag wurde bereits bezahlt. Falls Sie Fragen haben, rufen Sie uns an.",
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
            "This invoice must be paid by 15 January 2027.",
            "Invoices must be paid in full within 30 days.",
            "The goods remain our property until paid in full.",
            "To be paid by bank transfer",
            "Total amount to be paid on 15.01.2027",
            "Ihre Anzahlung vom 01.12.2026 haben wir dankend erhalten.\nBitte überweisen Sie den Restbetrag bis 15.01.2027.",
            "Ihre letzte Zahlung haben wir dankend erhalten.",
            "Anzahlung bezahlt am 01.12.2026   500,00",
            "Bezahlt am 01.12.2026   500,00",
            "Die Abschläge wurden von Ihrem Konto abgebucht.\nBitte überweisen Sie die Nachzahlung.",
            "Bereits bezahlt am 01.12.2026: 500,00 EUR",
            "Amount already paid  USD 50.00",
            "Der Betrag wurde bereits bezahlt.\n\nOffener Betrag: 700,00 EUR",
            "Der Betrag wird abgebucht.\n\nOhne Mandat überweisen Sie bitte den Betrag.",
            "Falls Sie ein Mandat erteilt haben,        Bankverbindung\nwird der Betrag abgebucht.",
            "Zahlen Sie bequem per Lastschrift.",
            "Zahlungsart: Kreditkarte",
            "Zahlungsart: PayPal",
            "Payment method: Credit card",
            "Rechnungsbetrag bar erhalten",
            "Bezahlt: 1.200,00 EUR",
        ] {
            assert_eq!(method(&format!("{lines}{account}")), None, "{lines}");
        }
        assert_eq!(method("Vielen Dank für Ihren Auftrag."), None);
        let booking = format!("Jetzt buchen: Zimmer ab 89 EUR{account}");
        assert_eq!(method(&booking).as_deref(), Some("transfer"));
    }

    #[test]
    fn e_invoice_data_and_the_page_have_to_agree() {
        let account = "IBAN: AT61 1904 3002 3457 3201";
        let says = |value: &str| {
            let evidence = serde_json::from_str(r#"{"page": 1, "quote": "", "region": null}"#);
            Data::Says(Suggestion {
                ocr: false,
                e_invoice: true,
                value: value.into(),
                evidence: evidence.unwrap(),
            })
        };
        let debit = "Der Betrag wird per Lastschrift von Ihrem Konto abgebucht.";
        let paid = "Der Betrag wurde bereits bezahlt.";
        for lines in [
            debit,
            paid,
            "Zahlung per Lastschrift oder Überweisung",
            "Zahlungsart: PayPal",
        ] {
            assert_eq!(with_data(lines, says("transfer")), None, "{lines}");
        }
        let found = with_data(debit, says("direct_debit"));
        assert_eq!(found.as_deref(), Some("direct_debit"));
        let found = with_data(account, says("transfer"));
        assert_eq!(found.as_deref(), Some("transfer"));
        assert_eq!(with_data(account, Data::Unclear), None);
        let found = with_data(paid, Data::Unclear);
        assert_eq!(found.as_deref(), Some("paid"));
    }

    #[test]
    fn half_a_sentence_without_its_text_says_nothing() {
        for (quote, clear) in [
            ("wird der Betrag abgebucht.", false),
            ("Der Betrag wird abgebucht.", true),
            ("Zahlungsart: Lastschrift", true),
        ] {
            let mut found = DetailedSuggestions::default();
            let notice = serde_json::json!({"page": 1, "quote": quote, "region": null});
            found.collection_notices = vec![serde_json::from_value(notice).unwrap()];
            suggest(&mut found, "", |_| false, Data::Nothing);
            let method = found.details.fields.contains_key(&Field::PaymentMethod);
            assert_eq!(method, clear, "{quote}");
        }
    }
}
