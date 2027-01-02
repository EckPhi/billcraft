//! Emails that point to an invoice but bring no file that BillCraft can read, for example only a
//! link. They are listed in the Inbox, so that a person can add the invoice. BillCraft never opens
//! a link from an email.
use crate::model::Integration;
use chrono::{DateTime, Utc};
use mail_parser::{HeaderValue, Message, MimeHeaders};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

/// How many emails an organization keeps, with those that a person dismissed.
const KEPT: usize = 500;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Reason {
    /// An attachment that BillCraft does not read, such as a ZIP file.
    File {
        name: String,
    },
    /// An image that is embedded in the text or too small for a scan.
    Image,
    Link,
    Text,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MissedMail {
    pub id: String,
    pub org_id: String,
    pub integration_id: String,
    pub message_id: String,
    pub from_name: String,
    pub from_address: String,
    pub subject: String,
    pub date: String,
    pub reason: Reason,
    #[serde(default)]
    pub dismissed: bool,
    pub created_at: DateTime<Utc>,
}

static WORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)\b(?: \w*rechnung(?:en)? | rechnungs?-?(?:nr|nummer|korrektur)
        | (?:jahres|strom|gas|energie|betriebskosten|nebenkosten|heizkosten|verbrauchs)-?abrechnung
        | invoices? | faktura | gutschrift | credit\ note | quittung | receipt )\b",
    )
    .expect("invoice in a subject")
});
/// Words that end like an invoice.
static NO_WORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\w*(?:be|ver|hoch|um|an|zu|auf|ab)rechnung(?:en)?$").expect("other words")
});
static BILLED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:jahres|strom|gas|energie|betriebskosten|nebenkosten|heizkosten|verbrauchs)-?abrechnung$")
        .expect("yearly bill")
});
/// Sentences that announce an invoice. The word alone is also used in advertising.
static ANNOUNCED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)
        \b(?:ihre|deine|eure|die|unsere)\s+(?:[\w.-]+\s+){0,3}\w*rechnung\b [^.!?]{0,80}
            \b(?:bereit|verfügbar|abrufbar|abrufen|herunterladen|online|erstellt|anbei|anhang|beigefügt)\b
        | \b(?:anbei|im\s+anhang|beiliegend)\b [^.!?]{0,60} \b\w*rechnung\b
        | \brechnung\s+(?:herunterladen|ansehen|abrufen|anzeigen|öffnen|als\s+pdf)\b
        | \b(?:view|download|see|open)\s+(?:your\s+|the\s+)?invoice\b
        | \byour\s+(?:[\w.-]+\s+){0,3}invoice\b [^.!?]{0,60} \b(?:ready|available|attached|created)\b
        | \b(?:rechnungs?-?(?:nummer|nr)\.?|invoice\s+(?:number|no\.?|\#)|receipt\s+(?:number|no\.?|\#))
            \s*[:\#]?\s*[a-z]{0,6}[-_/]?[0-9]",
    )
    .expect("announced invoice")
});
static ANSWER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*(?:re|aw|antw|antwort)\s*:").expect("answer"));
static LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<a\s[^>]*href\s*=\s*["']?(https?://[^"'\s>]+)[^>]*>(.*?)</a>"#)
        .expect("link")
});
static ADDRESS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)https?://\S+").expect("address"));

/// Whether a subject or the name of a file names an invoice.
pub fn names_invoice(text: &str) -> bool {
    // The name of a file can be "Rechnung_12.jpg".
    let text = text.replace(['_', '.'], " ");
    let found = WORD.find_iter(&text).any(|word| {
        let word = word.as_str();
        !NO_WORD.is_match(word) || BILLED.is_match(word)
    });
    found
}

/// Whether an email points to an invoice. A newsletter has to announce one, because advertising
/// uses the word too. An answer quotes another email.
pub fn points_to_invoice(message: &Message) -> bool {
    let subject = message.subject().unwrap_or("");
    if is_answer(subject) {
        return false;
    }
    let newsletter = ["List-Unsubscribe", "List-Id"]
        .iter()
        .any(|name| !matches!(message.header(*name), None | Some(HeaderValue::Empty)));
    if !newsletter && names_invoice(subject) {
        return true;
    }
    let named = |part: &mail_parser::MessagePart| part.attachment_name().is_some_and(names_invoice);
    message.attachments().any(named)
        || message
            .body_text(0)
            .is_some_and(|text| ANNOUNCED.is_match(&text))
}

fn reason(message: &Message) -> Reason {
    let is_image = |part: &mail_parser::MessagePart| {
        part.content_type()
            .is_some_and(|kind| kind.ctype().eq_ignore_ascii_case("image"))
    };
    let mut image = false;
    for part in message.attachments() {
        if is_image(part) {
            image |= part.attachment_name().is_some_and(names_invoice);
        } else if let Some(name) = part.attachment_name() {
            // An invitation or a signature is no invoice.
            let lower = name.to_lowercase();
            if ![".ics", ".vcf", ".p7s", ".asc"]
                .iter()
                .any(|end| lower.ends_with(end))
            {
                return Reason::File { name: name.into() };
            }
        }
    }
    if image {
        return Reason::Image;
    }
    let html = message.body_html(0).unwrap_or_default();
    let text = message.body_text(0).unwrap_or_default();
    let linked = LINK
        .captures_iter(&html)
        .any(|link| names_invoice(&link[2]) || names_invoice(&link[1].replace(['/', '-'], " ")));
    if linked
        || ADDRESS
            .find_iter(&text)
            .any(|link| names_invoice(&link.as_str().replace(['/', '-'], " ")))
    {
        Reason::Link
    } else {
        Reason::Text
    }
}

/// An answer quotes the email before it.
pub fn is_answer(subject: &str) -> bool {
    ANSWER.is_match(subject)
}

/// What the list shows of an email that brought no file.
pub fn of(message: &Message, integration: &Integration, date: &str) -> Option<MissedMail> {
    if !points_to_invoice(message) {
        return None;
    }
    let from = message.from().and_then(|from| from.first());
    Some(MissedMail {
        id: crate::model::new_id(),
        org_id: integration.org_id.clone(),
        integration_id: integration.id.clone(),
        message_id: message.message_id().unwrap_or("").into(),
        from_name: from.and_then(|from| from.name()).unwrap_or("").into(),
        from_address: from
            .and_then(|from| from.address())
            .unwrap_or("")
            .to_lowercase(),
        subject: message.subject().unwrap_or("").into(),
        date: date.into(),
        reason: reason(message),
        dismissed: false,
        created_at: Utc::now(),
    })
}

/// Adds an email to the list. One that is there already, also if it was dismissed, stays as it is.
pub fn add(list: &mut Vec<MissedMail>, mail: MissedMail) -> bool {
    let same = |known: &MissedMail| {
        known.integration_id == mail.integration_id
            && known.message_id == mail.message_id
            && (!mail.message_id.is_empty()
                || (&known.from_address, &known.subject, &known.date)
                    == (&mail.from_address, &mail.subject, &mail.date))
    };
    if list.iter().any(same) {
        return false;
    }
    let org = mail.org_id.clone();
    list.push(mail);
    let mut extra = list.iter().filter(|mail| mail.org_id == org).count();
    list.retain(|mail| {
        let old = mail.org_id == org && extra > KEPT;
        extra -= usize::from(old);
        !old
    });
    true
}

/// The images of an email that can be a photo or scan of an invoice. Images that the text shows,
/// such as a logo or a signature, and small ones are left out.
pub fn scans<'a>(message: &'a Message) -> Vec<(&'a str, &'a [u8])> {
    const MIN_SIDE: u32 = 600;
    if !points_to_invoice(message) {
        return Vec::new();
    }
    let html: String = (0..message.html_body_count())
        .filter_map(|index| message.body_html(index))
        .collect();
    let mut found = Vec::new();
    for part in message.attachments() {
        let embedded = part.content_id().is_some_and(|id| {
            let id = id.trim_matches(['<', '>']);
            !id.is_empty() && html.contains(&format!("cid:{id}"))
        });
        let bytes = part.contents();
        let size = image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .ok()
            .and_then(|reader| reader.into_dimensions().ok());
        if !embedded && size.is_some_and(|(width, height)| width.min(height) >= MIN_SIDE) {
            found.push((part.attachment_name().unwrap_or(""), bytes));
        }
    }
    found
}

#[cfg(test)]
mod tests;
