//! Whether an email itself is a payment reminder, with or without a PDF.
use super::{read, starts, Reminder};
use mail_parser::{HeaderValue, Message, PartType};
use regex::Regex;
use std::sync::LazyLock;

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("words of an email")
}

static FORWARDED: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)^\s*(?:(?:fwd?|wg|tr)\s*:\s*)+"));
/// A subject that says it.
static SUBJECT: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?ix)\b(?:mahnung|mahnschreiben|zahlungserinnerung|zahlungsaufforderung|dunning|payment\s+reminder)\b
          |\b(?:overdue|past[\s-]due|überfällige?)\s*[:-]?\s*(?:your\s+|ihre\s+)?(?:invoices?|payments?|rechnung(?:en)?|zahlung(?:en)?)\b
          |\b(?:invoices?|payments?|rechnung(?:en)?|zahlung)\b.{0,50}\b(?:overdue|past[\s-]due|überfällig)\b
          |\bfinal\s+demand\b
          |\b(?:reminder|erinnerung)\b.{0,40}\b(?:invoices?|payment|rechnung|zahlung)\b
          |\b(?:invoices?|payment|rechnung)\b.{0,40}\b(?:reminder|erinnerung)\b",
    )
});
/// A new invoice can have such a subject too.
static OPEN: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?ix)\b(?:unpaid|outstanding|offene|unbezahlte|ausstehende)\s+(?:invoices?|payments?|rechnung(?:en)?|zahlung(?:en)?)\b
          |\b(?:invoices?|payments?|rechnung(?:en)?|zahlung)\b.{0,50}\b(?:unpaid|outstanding|unbezahlt|ausständig|noch\s+offen|nicht\s+bezahlt)\b
          |\baccount\s+is\s+(?:now\s+)?(?:past[\s-]due|overdue)\b",
    )
});
/// A subject that can be one about an unpaid invoice.
static ABOUT: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"(?i)rechnung|zahlung|invoice|payment|reminder|erinnerung|konto|account|overdue|offen")
});
/// A sentence about an invoice that was not paid in time.
static UNPAID: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?ix)\bnoch\s+(?:kein(?:e|en)?|nicht)\b[^.!?]{0,60}\b(?:zahlung(?:seingang)?|bezahlt|beglichen|ausgeglichen|überwiesen)\b
          |\b(?:bisher|bislang|leider)\s+(?:noch\s+)?kein(?:e|en)?\b[^.!?]{0,40}\bzahlung(?:seingang)?\b
          |\b(?:noch|weiterhin|nach\s+wie\s+vor)\s+(?:immer\s+)?(?:offen|ausständig|ausstehend)\b
          |\b(?:still|remains?)\s+(?:outstanding|unpaid|open)\b
          |\b(?:ist|sind|seit)\b[^.!?]{0,40}\b(?:überfällig|unbezahlt)\b
          |\bwir\s+(?:möchten|dürfen|müssen)?[^.!?]{0,40}\berinnern\b
          |\b(?:is|are|now|remains?)\s+(?:\w+\s+){0,3}(?:overdue|past\s+due|unpaid)\b
          |\b(?:has|have)\s+not\s+(?:yet\s+)?(?:been\s+paid|received\s+(?:your\s+|the\s+|a\s+)?payment)\b
          |\bhaven[’']t\s+(?:yet\s+)?received\s+(?:your\s+|the\s+|a\s+)?payment\b",
    )
});
/// The same in a letter, about this invoice. The terms of an invoice speak of any payment.
static LATE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?ix)\bwir\b[^.!?]{0,60}\bkein(?:e|en)?\b[^.!?]{0,40}\b(?:zahlung(?:seingang)?|geldeingang)\b[^.!?]{0,40}\b(?:erhalten|feststellen|verbuchen|verzeichnen)\b
          |\bleider\b[^.!?]{0,60}\bkein(?:e|en)?\b[^.!?]{0,40}\b(?:zahlung(?:seingang)?|geldeingang)\b
          |\bwe\s+(?:still\s+)?(?:have\s+(?:still\s+)?not|haven[’']t)\s+(?:yet\s+)?received\s+(?:your\s+|the\s+|a\s+|any\s+)?payment\b
          |\b(?-i:ist)\s+(?:bisher|bislang|leider|noch)\b[^.!?]{0,40}\bkein(?:e|en)?\b[^.!?]{0,20}\b(?:zahlung(?:seingang)?|geldeingang)\b
          |\b(?:bisher|bislang)\s+ist\s+(?:noch\s+)?kein(?:e|en)?\s+(?:zahlung(?:seingang)?|geldeingang)\b
          |\binvoice\s+(?:\S*\d\S*\s+)?has\s+not\s+(?:yet\s+)?been\s+paid\b",
    )
});
/// Titles that name the invoice and the reminder.
static TITLE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?ix)^\s*(?:(?:ihre|your)\s+)?(?:offene\s+)?(?:rechnung|invoice)\b.{0,40}\b(?:mahnung|zahlungserinnerung|erinnerung|reminder|overdue|past\s+due)\s*$
          |^\s*(?:late|overdue)\s+payment\s+(?:notice|reminder)\b",
    )
});
/// The terms of an invoice also say what happens without a payment.
static CONDITION: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)\b(?:wenn|falls|sofern|sobald|sollten?|im\s+falle?|bei\s+(?:zahlungs-?)?verzug|bei\s+(?:verspätet|nicht)\w*|if|unless|in\s+case|when|once)\b[^.!?]*$|\binvoices\s+(?:that|which)\s*$|\b(?-i:Haben|Können)\s*$|\b(?:where|for\s+which)\s*$",
    )
});
static ABBREVIATION: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)\b(nr|no|inkl|zzgl|bzw|ca)\."));
static CELL_END: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)</t[dh]\s*>"));
static BLOCK_END: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)</(?:tr|p|div|li|h[1-6]|table)\s*>"));
static AMOUNT: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"(?:€|EUR|CHF|USD|GBP|£|\$)\s*[0-9]|[0-9][.,][0-9]{2}\s*(?:€|EUR|CHF|USD|GBP|£)")
});

/// Whether the subject of an email calls it a reminder, or says that an invoice is open.
pub fn reminds(subject: &str) -> bool {
    let subject = FORWARDED.replace(subject, "");
    SUBJECT.is_match(&subject) || OPEN.is_match(&subject) || starts(&subject)
}

/// Whether a PDF with the values of an invoice asks for its payment once more.
pub fn asks_again(text: &str) -> bool {
    let titles = text.lines().filter(|line| !line.trim().is_empty()).take(15);
    let mut titles = titles.flat_map(|line| line.split("  "));
    titles.any(|title| title.chars().count() <= 80 && TITLE.is_match(title)) || says(&LATE, text)
}

/// The text of an email. Cells and rows of a table in HTML stay apart.
fn text_of(message: &Message) -> String {
    let html = message.text_bodies().next().and_then(|part| {
        let PartType::Html(html) = &part.body else {
            return None;
        };
        let html = CELL_END.replace_all(html, "\u{e000}$0");
        let html = BLOCK_END.replace_all(&html, "$0<br>");
        Some(mail_parser::decoders::html::html_to_text(&html).replace('\u{e000}', "  "))
    });
    html.unwrap_or_else(|| message.body_text(0).unwrap_or_default().into_owned())
}

fn says_unpaid(text: &str) -> bool {
    says(&UNPAID, text)
}

/// Whether the text says it, and not only what happens without a payment.
fn says(words: &Regex, text: &str) -> bool {
    // The dot of "Nr. 4711" ends no sentence.
    let text = ABBREVIATION.replace_all(text, "$1");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    words
        .find_iter(&text)
        .any(|found| !CONDITION.is_match(&text[..found.start()]))
}

/// What the email says, if it is a reminder or may be one. `date` is the day when it was sent.
pub fn recognize(message: &Message, date: &str) -> Option<Reminder> {
    let subject = FORWARDED.replace(message.subject().unwrap_or(""), "");
    if crate::missed_mail::is_answer(&subject) {
        return None;
    }
    let text = text_of(message);
    let mut first = text.lines().filter(|line| !line.trim().is_empty()).take(8);
    let named = reminds(&subject);
    let headed = first.any(starts);
    let about = ABOUT.is_match(&subject) && (says_unpaid(&subject) || says_unpaid(&text));
    if !(named || headed || about) {
        return None;
    }
    let mut reminder = read(&subject, &text, date);
    let proven = !reminder.numbers.is_empty() || AMOUNT.is_match(&text);
    let newsletter = ["List-Unsubscribe", "List-Id"]
        .iter()
        .any(|name| !matches!(message.header(*name), None | Some(HeaderValue::Empty)));
    // "Reminder: our webinar" and tips about unpaid invoices.
    if !proven && (newsletter || !SUBJECT.is_match(&subject)) {
        return None;
    }
    reminder.unsure = !(proven && SUBJECT.is_match(&subject) && !newsletter);
    Some(reminder)
}
