//! Whether an email itself is a payment reminder, with or without a PDF.
use super::{read, starts, Reminder};
use mail_parser::{HeaderValue, Message};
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
          |\b(?:overdue|past[\s-]due|unpaid|outstanding|überfällige?|offene|unbezahlte|ausstehende)\s+(?:invoices?|payments?|rechnung(?:en)?|zahlung(?:en)?)\b
          |\b(?:invoices?|payments?|rechnung(?:en)?|zahlung)\b.{0,50}\b(?:overdue|past[\s-]due|unpaid|überfällig|unbezahlt|ausständig)\b
          |\b(?:reminder|erinnerung)\b.{0,40}\b(?:invoices?|payment|rechnung|zahlung)\b
          |\b(?:invoices?|payment|rechnung)\b.{0,40}\b(?:reminder|erinnerung)\b",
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
          |\b(?:ist|sind|seit)\b[^.!?]{0,40}\b(?:überfällig|unbezahlt)\b
          |\bwir\s+(?:möchten|dürfen|müssen)?[^.!?]{0,40}\berinnern\b
          |\b(?:is|are|now|remains?)\s+(?:\w+\s+){0,3}(?:overdue|past\s+due|unpaid)\b
          |\b(?:has|have)\s+not\s+(?:yet\s+)?(?:been\s+paid|received\s+(?:your\s+|the\s+|a\s+)?payment)\b
          |\bhaven[’']t\s+(?:yet\s+)?received\s+(?:your\s+|the\s+|a\s+)?payment\b",
    )
});
/// The terms of an invoice also say what happens without a payment.
static CONDITION: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"(?i)\b(?:wenn|falls|sofern|sollten?|if|unless|in\s+case|when|once)\b[^.!?]*$")
});
static AMOUNT: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"(?:€|EUR|CHF|USD|GBP|£|\$)\s*[0-9]|[0-9][.,][0-9]{2}\s*(?:€|EUR|CHF|USD|GBP|£)")
});

fn says_unpaid(text: &str) -> bool {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    UNPAID
        .find_iter(&text)
        .any(|found| !CONDITION.is_match(&text[..found.start()]))
}

/// What the email says, if it is a reminder or may be one. `date` is the day when it was sent.
pub fn recognize(message: &Message, date: &str) -> Option<Reminder> {
    let subject = FORWARDED.replace(message.subject().unwrap_or(""), "");
    if crate::missed_mail::is_answer(&subject) {
        return None;
    }
    let text = message.body_text(0).unwrap_or_default();
    let mut first = text.lines().filter(|line| !line.trim().is_empty()).take(8);
    let named = SUBJECT.is_match(&subject) || starts(&subject);
    let headed = first.any(starts);
    let about = ABOUT.is_match(&subject) && says_unpaid(&text);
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
