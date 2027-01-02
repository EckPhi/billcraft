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
        r"\b(?:nicht|keine?|keinen|ohne|falls|wenn|sofern|soweit|sollten?|oder|kann|können|könnten|möchten|wünschen|künftig|zukünftig|vorteile?|teilnahme|teilnehmen|nutzen|abzüglich|bequem|sparen|jetzt|umsteigen|umstellen|einfach|erteilen|zahlen\s+sie|bezahlen\s+sie)\b",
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
        r"\büberweisung\s+ist\s+nicht\s+(?:erforderlich|notwendig|nötig)\b",
        r"\b(?:bitte\s+)?(?:be)?zahlen\s+sie\s+(?:\w+\s+)?nicht\b",
        r"\bno\s+(?:\w+\s+)?(?:payment|transfer|action)\b",
    ])
});

/// The customer has to act, whatever else the document says.
static ASKS: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&[
        r"\büberweisen\s+sie\b",
        r"\bbitte\b.{0,80}\b(?:überweisen|zahlen|bezahlen|begleichen|einzahlen)\b",
        r"\bzu\s+überweisen\b",
        r"\b(?:per|um|via|mittels|durch|mit|als)\s+(?:\w+\s+)?(?:\w+-?)?überweisung\b",
        r"\b(?:zahlungsart|zahlungsweise|zahlungsmethode|zahlung)\W+(?:\w+-?)?überweisung\b",
        r"\b(?:by|via)\s+(?:bank|wire)\s+transfer\b",
        r"\bpayment\s+method\W+(?:bank|wire)\s+transfer\b",
        r"\balternativ\w*\b.{0,60}\b(?:\w*überweis\w*|\w*zahl\w*|\w*lastschrift\w*|\w*einzug\w*|\w*pay\w*|\w*transfer\w*|\w*debit)\b",
        r"\bnicht\s+(?:abgebucht|eingezogen)\b",
        r"\bplease\s+(?:pay|transfer|remit)\b",
        r"\bplease\s+send\b.{0,60}\b(?:payments?|amount|total|balance|money|funds)\b",
    ])
});

/// Terms, deposits and earlier invoices also say "paid", and something can still be open.
static NOT_ALL: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&[
        r"\b(?:muss|müssen|bis|bitte|anzahlung\w*|abschlag\w*|abschläge|akonto\w*|teil(?:zahlung|betrag|rechnung)\w*|letzten?r?|vorherigen?r?|vorauszahlung\w*|raten?)\b",
        r"\b(?:must|shall|to\s+be|until|within|please|deposits?|previous|last|partial\w*|prepa\w+|instal\w+)\b",
        r"\bihre\s+zahlung(?:en)?\b",
        // A form that nobody filled in.
        r"_{3,}|\.{4,}|…|\b(?:am|mit|on|by|with)\W*$",
        r"\b(?:bereits\s+bezahlt|already\s+paid)\b\W{0,6}(?:eur|usd|chf|gbp)?\W{0,3}\d",
    ])
});

/// An amount such as 1.234,56. A date such as 03.12.2026 is none.
static AMOUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d[\d.,]*[.,]\d\d)(?:[^.\d]|\.?$|\.\s)").expect("amount"));

/// The document still expects money.
static REST: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&[
        r"\bzahlbar\b",
        r"\bfällig\b",
        r"\b(?:due|payable)\s+(?:on|by|date|within|upon)\b",
        r"\b(?:restbetrag|restzahlung|nachzahlung|noch\s+offen|noch\s+zu\s+zahlen|offener\s+betrag|remaining\s+balance)\b",
    ])
});

/// Any of these words can mean something else than a transfer, however they are used.
static OTHER: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&[
        r"\b(?:lastschrift\w*|\w*lastschrift|abbuch\w*|abgebucht|\w*einzug\w*|eingezogen|belastet|\w*mandat\w*|gläubiger\W?id\w*|direct\s+debit|debited|creditor\s+id\w*)\b",
        r"\b(?:\w*kreditkarte\w*|bankomat\w*|kartenzahlung|(?:ec|giro|bank|debit|maestro)\W?karte|paypal|visa|mastercard|american\s+express|klarna|stripe|sofort\W?überweisung|sofort\.com|(?:amazon|apple|google)\s+pay|barzahlung|bar|bezahlt|beglichen|credit\s+card|debit\s+card|paid|cash)\b",
    ])
});

/// The vendor stays the owner until the goods are paid, which says nothing about this payment.
static OWNERSHIP: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&[
        r"\b(?:bis|vollständig)\b.{0,60}?\bbezahlt\b",
        r"\buntil\b.{0,60}?\bpaid\b",
    ])
});

/// How the document names the way to pay, with the next words.
static NAMED: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&[
        r"\b(?:zahlungsart|zahlungsweise|zahlungsmethode|zahlungsmittel|payment\s+(?:method|type))\b(.{0,40})",
    ])
});
static LABEL: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&[
        r"\b(?:zahlungsart|zahlungsweise|zahlungsmethode|zahlungsmittel|payment\s+(?:method|type))\b",
    ])
});
static TRANSFER_NAMES: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&[r"\b(?:\w*überweisung|rechnung|vorkasse|vorauskasse|transfer|invoice)\b"])
});
static ON_INVOICE: LazyLock<Regex> =
    LazyLock::new(|| pattern(&[r"rechnung|invoice|vorkasse|vorauskasse"]));
/// "Zahlungsweise: monatlich" says when, not how.
static INTERVAL: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&[
        r"^(?:\w*monatlich|\w*jährlich|quartalsweise|einmalig|monthly|quarterly|yearly|annual\w*)\W*$",
    ])
});
/// What a label calls a direct debit.
static DEBIT_NAMES: LazyLock<Regex> =
    LazyLock::new(|| pattern(&[r"lastschrift|einzug|einzieh|abbuch|sepa.?mandat|direct\s+debit"]));
/// Ways that usually are paid before the invoice arrives.
static PAID_NAMES: LazyLock<Regex> = LazyLock::new(|| {
    pattern(&[
        r"karte|paypal|visa|mastercard|american\s+express|klarna|stripe|sofort|(?:amazon|apple|google)\s+pay|\bbar\b|barzahlung|bezahlt|paid|cash|card",
    ])
});
static BY_TRANSFER: LazyLock<Regex> =
    LazyLock::new(|| pattern(&[r"überweisung|rechnung|vorkasse|vorauskasse|transfer|invoice"]));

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

/// Whether every amount in a sentence is the total of the invoice. Another one can be a deposit.
fn whole(sentence: &str, total: Option<&str>) -> bool {
    AMOUNT.captures_iter(sentence).all(|found| {
        let amount = crate::invoice_details::printed_decimal(&found[1]);
        amount.is_some_and(|amount| Some(amount.as_str()) == total)
    })
}

/// The clear sentences about a direct debit or an earlier payment.
fn clear<'a>(
    text: &'a str,
    found: &'a DetailedSuggestions,
) -> impl Iterator<Item = (PaymentMethod, &'a super::Evidence)> {
    let total = found.details.fields.get(&Field::Total);
    let total = total.and_then(|total| Some(total.as_ref()?.value.as_str()));
    found.collection_notices.iter().flat_map(move |notice| {
        let around = around(text, &notice.quote).unwrap_or_default();
        let methods = sentences(&around).into_iter();
        methods.filter_map(move |sentence| {
            let method = said(&sentence)?;
            let counts = method != PaymentMethod::Paid || whole(&sentence, total);
            counts.then_some((method, notice))
        })
    })
}

/// Direct debit or an earlier payment, if all clear sentences agree.
fn printed(text: &str, found: &DetailedSuggestions) -> Option<Suggestion> {
    let mut clear = clear(text, found);
    let (method, notice) = clear.next()?;
    clear.all(|(other, _)| other == method).then(|| Suggestion {
        remembered: false,
        ocr: false,
        e_invoice: false,
        value: method.key().into(),
        evidence: notice.clone(),
    })
}

/// What the document says instead of an expected way to pay.
struct Against {
    document: &'static str,
    /// The words in the document.
    words: String,
}

/// What in the document speaks against the method.
fn against(method: PaymentMethod, text: &str, found: &DetailedSuggestions) -> Option<Against> {
    let text = words(text);
    let because = |document, words: &str| {
        let words = words.trim().chars().take(80).collect();
        Some(Against { document, words })
    };
    if method == PaymentMethod::Transfer {
        if let Some(notice) = found.collection_notices.first() {
            return because(OTHER_WAY, &notice.quote);
        }
        let mut named = NAMED.captures_iter(&text);
        if let Some(named) = named.find(|named| !BY_TRANSFER.is_match(&named[1])) {
            return because(OTHER_WAY, &named[0]);
        }
        let other = OWNERSHIP.replace_all(&text, " ");
        return OTHER
            .find(&other)
            .and_then(|other| because(OTHER_WAY, other.as_str()));
    }
    let asks = NO_TRANSFER.replace_all(&text, " ");
    if let Some(asks) = ASKS.find(&asks) {
        let several = asks.as_str().to_lowercase().starts_with("alternativ");
        let transfer = PaymentMethod::Transfer.key();
        return because(if several { OTHER_WAY } else { transfer }, asks.as_str());
    }
    if method != PaymentMethod::Paid {
        return None;
    }
    if let Some(rest) = REST.find(&text) {
        return because(STILL_OPEN, rest.as_str());
    }
    let balance = found.details.fields.get(&Field::OutstandingBalance)?;
    let balance = balance.as_ref()?;
    let open = balance.value.parse::<f64>().is_ok_and(|open| open > 0.0);
    open.then(|| because(STILL_OPEN, &balance.evidence.quote))
        .flatten()
}

/// A way to pay with a label, such as "Zahlungsart: Rechnung", that is not the usual one. `against`
/// already covers a transfer.
fn named_otherwise(usual: PaymentMethod, text: &str) -> Option<Against> {
    let fitting = match usual {
        PaymentMethod::Transfer => return None,
        PaymentMethod::DirectDebit => &DEBIT_NAMES,
        PaymentMethod::Paid => &PAID_NAMES,
    };
    let lines: Vec<&str> = text.lines().collect();
    let labels = lines.iter().enumerate().flat_map(|(at, line)| {
        let labels = LABEL.find_iter(line);
        labels.map(move |label| (at, *line, label))
    });
    // "Klarna Rechnung" is not paid yet.
    let fits = |value: &str| fitting.is_match(value) && !ON_INVOICE.is_match(value);
    let mut labels = labels.map(|(at, line, label)| {
        // The value is beside the label or below it. What comes after it is about something else.
        let has_text = |text: &&str| text.chars().any(char::is_alphanumeric);
        let rest = &line[label.end()..];
        let below = lines[at + 1..].iter().copied().find(has_text);
        let value = Some(rest).filter(has_text).or(below)?;
        let value = value.trim_matches(|c: char| !c.is_alphanumeric());
        let value = value.split("  ").next()?;
        if fits(value) || INTERVAL.is_match(value) {
            return None;
        }
        let transfer = TRANSFER_NAMES.is_match(value);
        // Below the heads of a table, the value is somewhere in the row.
        let head = !rest.trim_start().starts_with(':');
        let row = below.filter(|below| head && !below.contains(':'));
        if !transfer && row.is_some_and(fits) {
            return None;
        }
        Some(Against {
            document: if transfer {
                PaymentMethod::Transfer.key()
            } else {
                OTHER_WAY
            },
            words: format!("{}: {value}", label.as_str())
                .chars()
                .take(80)
                .collect(),
        })
    });
    labels.find_map(|against| against)
}

/// The document names a way to pay that is none of `PaymentMethod`, or not clearly one.
const OTHER_WAY: &str = "other";
/// The document still expects money.
const STILL_OPEN: &str = "open";

/// What the e-invoice data says about the payment.
#[derive(Clone, Default)]
pub(crate) enum Data {
    #[default]
    Nothing,
    /// It has a code that says nothing.
    Unclear,
    /// It has a card, another way or several ways.
    Several,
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
    let account = || {
        // The words that speak against a transfer are unknown without the text.
        if text.trim().is_empty() {
            return None;
        }
        let mut rows = found.details.accounts.iter().flatten();
        let iban = rows.find_map(|row| {
            let iban = row.get(&crate::invoice_details::AccountField::Iban)?;
            iban.as_ref()
        })?;
        Some(Suggestion {
            remembered: false,
            value: PaymentMethod::Transfer.key().into(),
            ..iban.clone()
        })
    };
    let method = match (data, printed) {
        (Data::Says(data), Some(printed)) => (data.value == printed.value).then_some(data),
        // Programs often write the code of a transfer, whatever the page says.
        (Data::Says(data), None) => Some(data),
        (_, Some(printed)) => Some(printed),
        (Data::Unclear | Data::Several, None) => None,
        (Data::Nothing, None) => account(),
    };
    let method = method.filter(|method| {
        let known = PaymentMethod::of(&method.value);
        known.is_some_and(|known| against(known, text, found).is_none())
    });
    if let Some(method) = method {
        let fields = &mut found.details.fields;
        fields.insert(Field::PaymentMethod, Some(method));
    }
}

/// What happens with the way that a vendor is usually paid.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum State {
    /// The document says nothing clear, so the invoice starts with it.
    Used,
    /// The document says something else, so a person has to choose.
    Differs,
    /// BillCraft could not read all of the document.
    Unread,
}

#[derive(Debug, PartialEq, serde::Serialize)]
pub(crate) struct Usual {
    pub method: PaymentMethod,
    pub state: State,
    /// What the document says instead: a method, `open` if it still expects money, or `other`.
    pub document: Option<&'static str>,
    /// The words that say so, if a page has them.
    pub words: String,
}

/// Compares how the vendor is usually paid with the document, after `suggest`. `None` if the
/// document says the same. Otherwise the suggestion of the document is removed: it was only a
/// guess, or a person has to choose.
pub(crate) fn weigh_usual(
    found: &mut DetailedSuggestions,
    text: &str,
    complete: bool,
    data: &Data,
    usual: PaymentMethod,
) -> Option<Usual> {
    let suggested = found.details.fields.get(&Field::PaymentMethod);
    let suggested = suggested.and_then(Option::as_ref);
    if suggested.is_some_and(|suggested| suggested.value == usual.key()) {
        return None;
    }
    let differs = |document, words: &str| (State::Differs, Some(document), words.to_owned());
    let same_on_page = printed(text, found).is_some_and(|printed| printed.value == usual.key());
    let other = clear(text, found).find(|(method, _)| *method != usual);
    let (state, document, words) = if let Some((method, notice)) = other {
        differs(method.key(), &notice.quote)
    } else if let Some(against) =
        against(usual, text, found).or_else(|| named_otherwise(usual, text))
    {
        differs(against.document, &against.words)
    } else {
        match data {
            // Programs often write the code of a transfer, whatever the page says.
            Data::Says(data) if data.value != usual.key() => match PaymentMethod::of(&data.value) {
                Some(PaymentMethod::Transfer) if same_on_page => (State::Used, None, String::new()),
                Some(method) => differs(method.key(), ""),
                None => differs(OTHER_WAY, ""),
            },
            Data::Several if !same_on_page => differs(OTHER_WAY, ""),
            _ if !complete || text.trim().is_empty() => (State::Unread, None, String::new()),
            _ => (State::Used, None, String::new()),
        }
    };
    found.details.fields.remove(&Field::PaymentMethod);
    Some(Usual {
        method: usual,
        state,
        document,
        words,
    })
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
            "Der Betrag wird von Ihrem Konto abgebucht, eine Überweisung ist nicht erforderlich.",
            "Bitte zahlen Sie nicht, der Betrag wird abgebucht.",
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
            "Total: $20.00\n$20.00 paid on December 3, 2026",
            "Your card has been charged.\nPaid with Visa",
            "Der Betrag wurde bereits bezahlt. Falls Sie Fragen haben, rufen Sie uns an.",
            "Already paid by direct debit",
        ] {
            assert_eq!(method(lines).as_deref(), Some("paid"), "{lines}");
        }
        let account = "IBAN: AT61 1904 3002 3457 3201";
        for lines in [
            "Zahlungsart: Überweisung",
            "Zahlbar innerhalb von 14 Tagen ohne Abzug.",
            "Zahlbar sofort ohne Abzug.",
            "Die Ware bleibt unser Eigentum, bis sie vollständig bezahlt ist.",
            "1   Speicherkarte   20,00",
        ] {
            let found = method(&format!("{lines}\n\n{account}"));
            assert_eq!(found.as_deref(), Some("transfer"), "{lines}");
        }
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
            "Sparen Sie Zeit mit SEPA-Lastschrift.",
            "Zahlungsart: Kreditkarte",
            "Zahlungsart: PayPal",
            "Payment method: Credit card",
            "Rechnungsbetrag bar erhalten",
            "Bezahlt: 1.200,00 EUR",
            "Die Abbuchung erfolgt am 05.01.2027.",
            "Der Einzug erfolgt am 05.01.2027 von Ihrem Konto.",
            "Der Betrag wird Ihrem Konto belastet.",
            "Mandatsreferenz: M-123",
            "SEPA-Mandat: M-123",
            "Zahlungsart: EC-Karte",
            "Zahlungsart: Amazon Pay",
            "Zahlungsart: Sofortüberweisung",
            "Zahlungsart: Bar",
            "Zahlungsart: Irgendwas",
            "Ihre Zahlung vom 03.12.2026 haben wir dankend erhalten.\nZahlbar bis 15.01.2027 ohne Abzug.",
            "Der Betrag für November wurde am 03.12.2026 abgebucht.\nWir bitten um Überweisung bis 15.01.2027.",
            "500,00 EUR bezahlt am 01.12.2026",
            "Es wurden bereits 500,00 EUR abgebucht.",
            "Bezahlt am: ____________",
            "Betrag dankend erhalten: ________ Unterschrift",
            "Zahlungsart: Überweisung\n\nZahlungsart: Lastschrift",
            "Zahlbar per Überweisung bis 15.01.2027.\nAlternativ per Lastschrift.",
            "Payment options:\nBy bank transfer\nBy direct debit",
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
                remembered: false,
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
        for data in ["direct_debit", "paid"] {
            let lines = "Bitte überweisen Sie den Restbetrag von 700,00 EUR.";
            assert_eq!(with_data(lines, says(data)), None, "{data}");
        }
        assert_eq!(
            with_data("Der Betrag wird nicht abgebucht.", says("direct_debit")),
            None
        );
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

    /// What happens with the usual way of the vendor, and what is suggested in the end.
    fn usual(lines: &str, data: Data, method: PaymentMethod) -> (Option<Usual>, Option<String>) {
        let text = format!("Rechnung\nRechnungsnummer: 1\n\n{lines}");
        let text = if lines.is_empty() { "" } else { &text };
        let lines = text.lines().map(|text| layout::Line {
            text: text.into(),
            region: None,
        });
        let page = layout::Page {
            number: 1,
            lines: lines.collect(),
        };
        let mut found = invoice::details_from_layout(&[page]);
        suggest(&mut found, text, |_| false, data.clone());
        let usual = weigh_usual(&mut found, text, true, &data, method);
        let method = found.details.fields.remove(&Field::PaymentMethod);
        (usual, method.flatten().map(|method| method.value))
    }

    const IBAN: &str = "IBAN: AT61 1904 3002 3457 3201";

    fn says(value: PaymentMethod) -> Data {
        let evidence = serde_json::from_str(r#"{"page": 1, "quote": "", "region": null}"#);
        Data::Says(Suggestion {
            remembered: false,
            ocr: false,
            e_invoice: true,
            value: value.key().into(),
            evidence: evidence.unwrap(),
        })
    }

    #[test]
    fn the_usual_way_counts_if_the_document_says_nothing_clear() {
        use PaymentMethod::{DirectDebit, Paid, Transfer};
        for (lines, method) in [
            // Only an account is no clear sign of a transfer.
            (IBAN, DirectDebit),
            (IBAN, Paid),
            ("Vielen Dank für Ihren Auftrag.", Transfer),
            ("Mandatsreferenz: M-123", DirectDebit),
            ("Zahlbar bis 15.01.2027.", DirectDebit),
            ("Die Abbuchung erfolgt am 05.01.2027.", DirectDebit),
            ("Zahlungsart: Kreditkarte", Paid),
            ("Zahlungsart: Einzug", DirectDebit),
            (
                "Zahlungsart\nEinzug\nRechnungsdatum: 01.12.2026",
                DirectDebit,
            ),
            ("Zahlungsweise: monatlich", DirectDebit),
            ("Zahlungsart   Fällig am\nEinzug   05.01.2027", DirectDebit),
            ("Kundennummer   Zahlungsart\n12345   Einzug", DirectDebit),
            (
                "Informationen zur alternativen Streitbeilegung",
                DirectDebit,
            ),
            ("Please send questions to info@example.com", DirectDebit),
        ] {
            let (usual, suggested) = usual(lines, Data::Nothing, method);
            assert_eq!(usual.unwrap().state, State::Used, "{lines}");
            assert_eq!(suggested, None, "{lines}");
        }
        assert_eq!(
            usual(IBAN, Data::Unclear, Transfer).0.unwrap().state,
            State::Used
        );
    }

    #[test]
    fn a_document_that_says_the_same_needs_no_usual_way() {
        use PaymentMethod::{DirectDebit, Transfer};
        let debit = "Der Betrag wird von Ihrem Konto abgebucht.";
        for (lines, data, method) in [
            (debit, Data::Nothing, DirectDebit),
            (IBAN, Data::Nothing, Transfer),
            (IBAN, says(DirectDebit), DirectDebit),
        ] {
            let (usual, suggested) = usual(lines, data, method);
            assert_eq!(usual, None, "{lines}");
            assert_eq!(suggested.as_deref(), Some(method.key()), "{lines}");
        }
        // Programs often write the code of a transfer, so the page and the vendor count.
        let (usual, _) = usual(debit, says(Transfer), DirectDebit);
        assert_eq!(usual.unwrap().state, State::Used);
    }

    #[test]
    fn the_usual_way_never_wins_against_the_document() {
        use PaymentMethod::{DirectDebit, Paid, Transfer};
        let paid = "Der Betrag wurde bereits bezahlt.";
        for (lines, data, method, document) in [
            (
                "Zahlungsweise: jährlich per Rechnung",
                Data::Nothing,
                DirectDebit,
                "transfer",
            ),
            (
                "Zahlungsweise: monatlich   Zahlungsart: Rechnung",
                Data::Nothing,
                DirectDebit,
                "transfer",
            ),
            (
                "Zahlungsart: PayPal Rechnungskauf",
                Data::Nothing,
                Paid,
                "other",
            ),
            (
                "Zahlungsart: Lastschrift",
                Data::Nothing,
                Transfer,
                "direct_debit",
            ),
            (paid, Data::Nothing, DirectDebit, "paid"),
            (paid, Data::Nothing, Transfer, "paid"),
            (
                "Bitte überweisen Sie den Betrag.",
                Data::Nothing,
                DirectDebit,
                "transfer",
            ),
            ("Zahlungsart: Überweisung", Data::Nothing, Paid, "transfer"),
            (IBAN, says(Transfer), DirectDebit, "transfer"),
            (IBAN, says(DirectDebit), Transfer, "direct_debit"),
            (IBAN, Data::Several, Transfer, "other"),
            ("Zahlungsart: Kreditkarte", Data::Nothing, Transfer, "other"),
            (
                "Die Abbuchung erfolgt am 05.01.2027.",
                Data::Nothing,
                Transfer,
                "other",
            ),
            (
                "Zahlungsart: Lastschrift\n\nBezahlt am 03.12.2026",
                Data::Nothing,
                DirectDebit,
                "paid",
            ),
            ("Offener Betrag: 700,00 EUR", Data::Nothing, Paid, "open"),
            (
                "Zahlungsart: Rechnung",
                Data::Nothing,
                DirectDebit,
                "transfer",
            ),
            ("Zahlungsart: Vorkasse", Data::Nothing, Paid, "transfer"),
            (
                "Zahlungsart: Kreditkarte",
                Data::Nothing,
                DirectDebit,
                "other",
            ),
            ("Zahlungsart: Bar", Data::Nothing, DirectDebit, "other"),
            (
                "Zahlungsart: Kreditkarte\nRechnungsdatum: 01.12.2026",
                Data::Nothing,
                DirectDebit,
                "other",
            ),
            (
                "Payment method: Visa 1234\nInvoice date: 1 Dec 2026",
                Data::Nothing,
                DirectDebit,
                "other",
            ),
            (
                "Zahlungsart: SEPA   Rechnung 12",
                Data::Nothing,
                DirectDebit,
                "other",
            ),
            (
                "Zahlungsart: Rechnung\nKundenkarte: 12",
                Data::Nothing,
                Paid,
                "transfer",
            ),
            (
                "Zahlungsart: Rechnung\nEinzugsermächtigung: nein",
                Data::Nothing,
                DirectDebit,
                "transfer",
            ),
            (
                "Zahlungsart:\n\nVorkasse",
                Data::Nothing,
                DirectDebit,
                "transfer",
            ),
            (
                "Payment method: Credit card",
                Data::Nothing,
                DirectDebit,
                "other",
            ),
            ("Alternativ per Überweisung.", Data::Nothing, Paid, "other"),
        ] {
            let (usual, suggested) = usual(lines, data, method);
            let usual = usual.unwrap();
            assert_eq!(usual.state, State::Differs, "{lines}");
            assert_eq!(usual.document, Some(document), "{lines}");
            assert_eq!(suggested, None, "{lines}");
        }
        let (usual, _) = usual(
            "Bitte überweisen Sie den Betrag.",
            Data::Nothing,
            DirectDebit,
        );
        assert_eq!(usual.unwrap().words, "Bitte überweisen");
    }

    #[test]
    fn a_document_without_text_stays_open() {
        let (usual, suggested) = usual("", Data::Nothing, PaymentMethod::DirectDebit);
        assert_eq!((usual.unwrap().state, suggested), (State::Unread, None));
        // A page that nobody read can ask for a transfer.
        let mut found = DetailedSuggestions::default();
        let debit = PaymentMethod::DirectDebit;
        let usual = weigh_usual(&mut found, "Rechnung", false, &Data::Nothing, debit);
        assert_eq!(usual.unwrap().state, State::Unread);
    }
}
