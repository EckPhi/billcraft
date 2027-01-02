//! What a person said about a vendor's documents, for the next ones of the same kind. It stays with
//! the vendor, and so with the organization.
use super::*;
use chrono::{DateTime, Utc};

/// How many decisions a vendor keeps.
const KEPT: usize = 50;

/// "It is an invoice", said about a document of this kind.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Decision {
    pub id: String,
    /// The file that the person decided about.
    pub document: String,
    #[serde(flatten)]
    pub kind: Traits,
    pub created_at: DateTime<Utc>,
}

/// What similar documents have in common.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Traits {
    /// The first heading, without its numbers.
    pub heading: String,
    /// The file name without its numbers. Empty for names such as "Scan 12.pdf".
    pub file: String,
    /// Everything else that the check found. `None` if a person always has to look at such a
    /// document: it has no heading, number or total, not all of its text was read, or it can be about
    /// a payment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signs: Option<Vec<String>>,
}

static MONTH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?x)^(?:jan(?:uary|uar)?|jänner|feb(?:ruary|ruar|er)?|märz?|mar(?:ch)?|apr(?:il)?|mai|may
            |june?|juni|july?|juli|aug(?:ust)?|sept?(?:ember)?|okt(?:ober)?|oct(?:ober)?
            |nov(?:ember)?|dez(?:ember)?|dec(?:ember)?)$",
    )
    .expect("month")
});
/// The name of a month, in lower case.
pub(crate) fn is_month(word: &str) -> bool {
    MONTH.is_match(word)
}

/// An unpaid invoice, anywhere in the text. "Mahngebühren" are also in the terms of an invoice.
static UNPAID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bmahnung|zahlungserinnerung|zahlungsaufforderung|überfällig|\breminder|\boverdue|\bpast\s+due|\bdunning")
        .expect("unpaid invoice")
});

/// Lower case letters without the names of months, with one space for everything else.
fn words(text: &str) -> String {
    let words = text.split(|c: char| !c.is_alphabetic());
    let words: Vec<String> = words
        .map(str::to_lowercase)
        .filter(|word| !word.is_empty() && !MONTH.is_match(word))
        .collect();
    words.join(" ")
}

fn file(name: &str) -> String {
    let name = name.rsplit_once('.').map_or(name, |(name, _)| name);
    let name = words(name);
    let general = [
        "scan",
        "document",
        "dokument",
        "doc",
        "datei",
        "file",
        "attachment",
        "anhang",
        "image",
        "img",
        "print",
        "pdf",
        "unbenannt",
        "untitled",
        "download",
        "beleg",
    ];
    if name
        .split(' ')
        .all(|word| word.chars().count() < 3 || general.contains(&word))
    {
        return String::new();
    }
    name
}

impl Traits {
    /// Without a text, only the file name says something.
    pub fn read(text: Option<&Extraction>, file_name: &str, subject: &str) -> Self {
        let facts = Facts::read(text.map_or("", |text| &text.text));
        let invoices = facts
            .invoices
            .iter()
            .map(|(place, title, _)| (place, title));
        let others = facts.others.iter().map(|(place, _, title)| (place, title));
        let heading = invoices.chain(others).min_by_key(|(place, _)| **place);
        let mut kinds: Vec<Other> = facts.others.iter().map(|(_, kind, _)| *kind).collect();
        for name in [file_name, subject] {
            if let Some(Heading::Other(kind)) = named(name) {
                kinds.push(kind);
            }
        }
        let payment = facts.pro_forma
            || facts.notice.is_some()
            || facts.paid.is_some()
            || text.is_some_and(|text| UNPAID.is_match(&text.text))
            || kinds.iter().any(|kind| {
                matches!(
                    kind,
                    Other::Reminder | Other::Statement | Other::PaymentAdvice | Other::ProForma
                )
            });
        let complete = text.is_some_and(|text| {
            text.status == TextStatus::Extracted
                && text.unread_pages == 0
                && text.e_invoice.is_none()
                && !text.text.trim().is_empty()
        });
        let headed = heading.is_some_and(|(_, title)| !words(title).is_empty());
        // Without a number and a total, a letter about an invoice looks the same.
        let printed = facts.number.is_some() && facts.total.is_some();
        let text = text.filter(|_| complete && headed && printed && !payment);
        let signs = text.map(|text| {
            let mut signs: Vec<String> = kinds.iter().map(|kind| kind.name().into()).collect();
            for (found, sign) in [
                (!facts.invoices.is_empty(), "an invoice"),
                (facts.other_start, "another start"),
            ] {
                if found {
                    signs.push(sign.into());
                }
            }
            // Why the check was not sure.
            signs.push(words(&judge(text, file_name, subject).1));
            signs.sort();
            signs.dedup();
            signs
        });
        Self {
            heading: heading.map_or_else(String::new, |(_, title)| words(title)),
            file: file(file_name),
            signs,
        }
    }
}

/// Remembers that a document of this kind is an invoice. Returns whether there is anything to
/// recognize the next one by.
pub fn remember(list: &mut Vec<Decision>, kind: Traits, document: &str) -> bool {
    if kind.heading.is_empty() && kind.file.is_empty() {
        return false;
    }
    list.retain(|known| known.kind != kind);
    list.push(Decision {
        id: crate::model::new_id(),
        document: document.into(),
        kind,
        created_at: Utc::now(),
    });
    let extra = list.len().saturating_sub(KEPT);
    list.drain(..extra);
    true
}

/// Adds the decisions of a merged vendor. The newest ones stay.
pub fn combine(list: &mut Vec<Decision>, others: Vec<Decision>) {
    list.extend(others);
    list.sort_by_key(|decision| std::cmp::Reverse(decision.created_at));
    let mut kept: Vec<Decision> = Vec::new();
    for decision in list.drain(..) {
        if kept.len() < KEPT && !kept.iter().any(|known| known.kind == decision.kind) {
            kept.push(decision);
        }
    }
    kept.reverse();
    *list = kept;
}

/// The verdict with what a person said earlier, and which decision that was. A document that clearly
/// is something else only moves back to the invoices to review, where Auto Accept leaves it.
pub(super) fn apply(
    verdict: Verdict,
    kind: &Traits,
    list: &[Decision],
) -> Option<(Verdict, String)> {
    let same = |known: &str, new: &str| !new.is_empty() && known == new;
    let mut decisions = list.iter().rev();
    let (decision, verdict) = match verdict {
        Verdict::NotInvoice => (
            decisions.find(|known| {
                same(&known.kind.heading, &kind.heading) || same(&known.kind.file, &kind.file)
            })?,
            Verdict::Uncertain,
        ),
        Verdict::Uncertain => (
            decisions.find(|known| {
                kind.signs.is_some()
                    && known.kind.signs == kind.signs
                    && same(&known.kind.heading, &kind.heading)
            })?,
            Verdict::Invoice,
        ),
        Verdict::Waiting | Verdict::Invoice => return None,
    };
    let common = if same(&decision.kind.heading, &kind.heading) {
        "heading"
    } else {
        "file name"
    };
    Some((
        verdict,
        format!(
            "You said that {} is an invoice. This one has the same {common}.",
            quoted(&decision.document)
        ),
    ))
}

/// The decision that changed this result no longer counts for the document. The check runs again in
/// the Inbox, for an accepted document only if it returns there.
pub fn check_again(doc: &mut Document) {
    let check = doc.email.as_mut().and_then(|email| email.check.as_mut());
    if let Some(check) = check.filter(|check| check.remembered.is_some()) {
        (check.verdict, check.remembered, check.text) = (Verdict::Waiting, None, None);
    }
}
