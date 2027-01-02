//! Whether a PDF from an email is an invoice. An email can also bring terms and conditions, an
//! order confirmation or a reminder. The printed text decides; the file name and the subject only
//! add to it. Without readable text the answer is always "uncertain".
use crate::iban_check::{compare, Comparison};
use crate::model::{Acceptance, DocStatus, Document, State};
use crate::payment_reminder::{self, Reminder};
use crate::pdf_text::{Extraction, PdfText, TextStatus};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

pub mod remembered;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// The PDF text is not read yet.
    #[default]
    Waiting,
    Invoice,
    NotInvoice,
    Uncertain,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MailCheck {
    pub verdict: Verdict,
    /// Why, in one sentence for people.
    pub reason: String,
    /// The vendor's Auto Accept waits for this check. Only an invoice is accepted.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub auto_accept: bool,
    /// A person decided, so the check leaves it alone.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub by_person: bool,
    /// The earlier decision of a person that changed the result, in words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remembered: Option<String>,
    /// How well the text was read. A better reading later leads to a new check.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// The IBANs in the document. Unknown for checks from before they were compared.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ibans: Option<Vec<String>>,
    /// What the document says as a payment reminder, if it is one or may be one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reminder: Option<Reminder>,
}

/// Documents that come with invoices but are none.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Other {
    Terms,
    OrderConfirmation,
    Quote,
    DeliveryNote,
    Reminder,
    Statement,
    PaymentAdvice,
    ProForma,
    Payroll,
    Report,
}

impl Other {
    fn name(self) -> &'static str {
        match self {
            Self::Terms => "terms and conditions",
            Self::OrderConfirmation => "an order confirmation",
            Self::Quote => "a quote",
            Self::DeliveryNote => "a delivery note",
            Self::Reminder => "a payment reminder",
            Self::Statement => "an account statement",
            Self::PaymentAdvice => "a notice about a payment",
            Self::ProForma => "a pro forma invoice",
            Self::Payroll => "a payroll document",
            Self::Report => "an accounting report",
        }
    }
}

/// What an accountant sends about wages, as a heading or in a file name.
const PAYROLL: &str = r"(?:jahres-?)?(?:lohn|gehalts?|verdienst)[\s-]?(?:abrechnung(?:en)?|zettel|konto|konten|journal|liste|nachweis|set)
    |lohn-?\s*(?:und|&|/)\s*gehalts[\s-]?(?:abrechnung(?:en)?|zettel|liste)
    |lohnsteuerbescheinigung|auszahlungsjournal
    |pay[\s-]?(?:slips?|stubs?)|payroll\s+(?:report|journal|register|summary)|salary\s+(?:slip|statement)";
/// The same about the books. Some of these end like an invoice.
const REPORT: &str = r"(?:kurzfristige\s+)?erfolgsrechnung|gewinn-?\s*(?:und|u\.?|&)?\s*verlust-?\s?rechnung
    |einnahmen[\s/-]*(?:und\s+)?(?:ausgaben|überschuss)[\s-]*rechnung|betriebswirtschaftliche\s+auswertung(?:en)?
    |summen-?\s*(?:und\s+)?saldenliste|kont(?:en|o)bl(?:att|ätter)|buchungsjournal|umsatzsteuer-?\s?voranmeldung
    |(?:profit\s+(?:and|&)\s+loss|income)\s+statement|balance\s+sheet|trial\s+balance|general\s+ledger";

/// What may follow the word in a heading: a number, a date, and what it is for.
const TAIL: &str = r"(?:\s*\([^()]{1,30}\))?
    (?:[\s-]*(?:nr\.?|nummer|no\.?|number|\#))?\s*:?
    (?:\s*[a-z]{0,6}[\s-]?[a-z0-9/_.-]*[0-9][a-z0-9/_.-]*)?
    (?:\s+(?:jan|feb|mär|mar|apr|mai|may|jun|jul|aug|sep|o[ck]t|nov|de[cz])[a-zä]*\.?\s+[0-9]{4})?
    (?:\s+(?:vom|dated|of|from|date)\s+[0-9a-z].{0,20})?
    (?:\s+(?:für|for|zu|zur|to)\s+.{1,60})?
    (?:[\s,|-]+(?:seite|page|blatt)\s*[0-9]{1,3}(?:\s*(?:von|of|/)\s*[0-9]{1,3})?)?$";

fn heading_pattern(words: &str) -> Regex {
    Regex::new(&format!("(?ix)^(?:{words}){TAIL}")).expect("document heading")
}

static INVOICE: LazyLock<Regex> = LazyLock::new(|| {
    heading_pattern(
        r"(?:(?:ihre|unsere|your|tax|vat|sales|commercial|online|original)[\s-]+)?
          (?:(?P<compound>[a-zäöüß]*-?)(?:rechnung|vorschreibung)(?:skopie|sduplikat|sbeleg)?
            |invoice|bill|(?:payment\s+)?receipt|faktura|honorarnote|quittung|zahlungsbeleg|kassenbon)",
    )
});
/// Yearly bills for energy and running costs. Other "Abrechnungen", such as payslips, are none.
static BILLED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:jahres|strom|gas|energie|betriebskosten|nebenkosten|heizkosten|verbrauchs)-?abrechnung")
        .expect("yearly bill")
});

static OTHERS: LazyLock<Vec<(Other, Regex)>> = LazyLock::new(|| {
    [
        (
            Other::Terms,
            r"agb|(?:unsere\s+)?(?:allgemeine[nr]?\s+)?(?:geschäfts|vertrags|nutzungs|liefer|verkaufs|zahlungs|versicherungs)-?bedingungen(?:\s+\(agb\))?
              |(?:general\s+)?terms\s+(?:and|&)\s+conditions(?:\s+of\s+\w+)?
              |(?:general\s+)?terms\s+of\s+(?:service|use|sale|business)
              |datenschutz(?:erklärung|hinweise|information(?:en)?)?|privacy\s+(?:policy|notice)
              |widerrufs(?:belehrung|recht|formular)|muster-?widerrufsformular|right\s+of\s+withdrawal",
        ),
        (
            Other::OrderConfirmation,
            r"(?:ihre\s+|unsere\s+|your\s+)?(?:auftrags|bestell|buchungs|reservierungs)-?bestätigung
              |bestellung|(?:order|booking)\s+confirmation|(?:purchase|sales)\s+order",
        ),
        (
            Other::Quote,
            r"(?:ihr\s+|unser\s+|your\s+)?(?:angebot|offert|offerte|kostenvoranschlag|quote|quotation|cost\s+estimate|estimate)",
        ),
        (
            Other::DeliveryNote,
            r"liefer(?:schein|nachweis)|packliste|packzettel|delivery\s+(?:note|slip)|packing\s+(?:slip|list)",
        ),
        (
            Other::Reminder,
            r"(?:(?:[1-4]\.|erste|zweite|dritte|vierte|letzte|letztmalige|first|second|third|final|last)\s+)?
              (?:mahnung|mahnschreiben|(?:zahlungs)?erinnerung|zahlungsaufforderung|mahnstufe(?:\s*:?\s*[1-4])?|(?:payment\s+)?reminder
                |overdue\s+(?:payment\s+)?notice|dunning\s+(?:letter|notice))
              |final\s+demand(?:\s+for\s+payment)?|demand\s+for\s+payment",
        ),
        (
            Other::Statement,
            r"konto-?auszug|saldenliste|offene\s+posten|(?:account\s+|bank\s+)?statement(?:\s+of\s+account)?",
        ),
        (
            Other::PaymentAdvice,
            r"zahlungs-?avis|überweisungs-?avis|avis|zahlungsbestätigung|remittance(?:\s+advice)?|bestätigung\s+ihrer\s+zahlung|payment\s+(?:advice|confirmation)|ankündigung\s+(?:der\s+|einer\s+)?(?:sepa-?\s?)?lastschrift|(?:sepa-?\s?)?(?:lastschrift|vorab)-?ankündigung|(?:direct\s+debit\s+)?pre-?notification",
        ),
        (
            Other::ProForma,
            r"pro-?\s?forma(?:[\s-]*(?:rechnung|invoice))?",
        ),
        (Other::Payroll, PAYROLL),
        (Other::Report, REPORT),
    ]
    .into_iter()
    .map(|(kind, words)| (kind, heading_pattern(words)))
    .collect()
});

static PAYROLL_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"(?ix)\b(?:{PAYROLL})\b")).expect("payroll file name"));
/// Some words say enough in a file name, but not in a text.
static REPORT_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?ix)\b(?:{REPORT}|bwa|auswertung(?:en)?|saldenlisten?)\b"
    ))
    .expect("accounting file name")
});

/// Words that end like an invoice. An accountant sends payslips under this title, but also bills for it.
static WAGES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:lohn|gehalts?|personal)-?\s?verrechnung").expect("payroll work")
});

static NUMBER_LABEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)(?:^|[^a-zäöüß])
          (?:rechnungs?[\s-]*(?:nummer|nr\b\.?|no\b\.?|\#)|(?:invoice|bill)\s*(?:number|no\b\.?|nr\b\.?|id\b|\#))
          (?:\s*[/|]\s*(?:rechnungs?[\s-]*(?:nummer|nr\.?)|invoice\s*(?:number|no\.?)))?",
    )
    .expect("invoice number label")
});
/// The value right after the label.
static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^[\s:|]*[a-z]{0,6}[-_/ ]?[a-z0-9/_.-]*[0-9]").expect("invoice number")
});
static TOTAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)(?:^|\s{2,}|\|)\s*
          (?:(?:rechnungs|gesamt|end|brutto|zahl|fakturen)-?(?:betrag|summe)|gesamt|summe|betrag\s+brutto
            |zu\s+zahlen(?:der\s+betrag)?|offener\s+betrag|restbetrag
            |(?:invoice\s+|grand\s+)?total(?:\s+amount)?(?:\s+(?:due|payable))?|amount\s+(?:due|paid|payable)|balance\s+due)
          (?:[^a-z0-9\n]|\b(?:inkl\.?|incl\.?|ust\.?|mwst\.?|vat|brutto|netto|in|eur|usd|gbp|chf|aud|cad|nzd|sek|nok|dkk|pln|czk|huf|total)\b|[0-9]{1,2}\s?%){0,12}
          -?[0-9][0-9.,'\x20]*[.,][0-9]{2}(?:[^0-9]|$)",
    )
    .expect("total")
});
static VAT_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:ATU\s?[0-9]{8}|(?:DE|GB)\s?[0-9]{9}|IT\s?[0-9]{11}|CHE[-\s]?[0-9]{3}\.?[0-9]{3}\.?[0-9]{3})\b")
        .expect("VAT number")
});
static IBAN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[A-Z]{2}[0-9]{2}(?:\s?[A-Z0-9]{4}){3,7}").expect("IBAN"));
/// "Bill to", "Invoice to" and "Bill of materials" are no heading of an invoice.
static ADDRESSED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:invoice|bill|receipt)\s+(?:to|of|from|for)\b(?:\s*[^0-9\s]|\s*$)")
        .expect("invoice address label")
});
/// "Invoice number: 12" announces a number, unlike the heading "Invoice: 12".
static NUMBER_ONLY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:nummer|number)\b.*[0-9]|\b(?:nr|no|id)\b\.?\s*:").expect("number label")
});
/// The number of a related document: "Purchase order: 45".
static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:nummer|number)\b.*[0-9]|:\s*[a-z0-9/_.-]*[0-9]").expect("reference")
});
static AMOUNT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:€|EUR|USD|GBP|CHF|AUD|CAD)\s*)?[^0-9a-z]{0,3}-?[0-9][0-9.,'\x20]*[.,][0-9]{2}(?:\s*(?:€|EUR|USD|GBP|CHF))?$")
        .expect("amount")
});
/// A column or label for how the order is paid, above its value.
static PAYMENT_COLUMN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:zahlungs?-?(?:art|weise|methode|mittel|bedingung)|zahlart|bezahlart|payment\s+(?:method|type|terms)|paid\s+by)")
        .expect("payment column")
});
static PRO_FORMA: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bpro-?\s?forma\b|proforma").expect("pro forma"));
/// A line that starts like a reminder or a notice about a payment, but is no clean heading.
static NOTICE_START: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)^(?:(?:betreff|betr\.|subject|re)\s*:?\s+)?
            (?:(?:[1-4]\.|erste|zweite|dritte|letzte|letztmalige|freundliche|ihre|first|second|third|final|friendly|gentle|your)\s+)?
            (?:mahnung|mahnschreiben|mahnstufe|(?:zahlungs)?erinnerung|zahlungsaufforderung|final\s+demand|demand\s+for\s+payment|(?:payment\s+)?reminder|(?:past\s+due|overdue)\s+(?:notice|invoice)
              |(?:final|second|third|last)\s+notice|(?:your\s+)?invoice\s+is\s+(?:now\s+)?(?:over|past\s+)due
              |zahlungsavis|zahlungsbestätigung|remittance(?:\s+advice|\s*$)|payment\s+(?:advice|confirmation))(?:\b|$)",
    )
    .expect("start of a notice")
});
/// The same for a payment that arrived, which paid invoices print as well.
static PAID_START: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:zahlungseingang|payment\s+received)\b").expect("payment that arrived")
});
/// The same for documents around an order.
static OTHER_START: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)^(?:auftragsbestätigung|bestellbestätigung|order\s+confirmation|bestellübersicht|order\s+summary
              |angebot|kostenvoranschlag|quot(?:e|ation)|kontoauszug|(?:account\s+)?statement)\b[^:]*$",
    )
    .expect("start of another document")
});
/// Suppliers do not send orders, so this only says what an invoice or a letter is about.
static ORDER_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:bestellung|purchase\s+order)\b").expect("order line"));
static DATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)[0-9]{1,4}[./-][0-9]{1,2}[./-][0-9]{2,4}|(?:[0-9]{1,2}\.?\s*)?\b(?:jan|feb|mär|mar|apr|mai|may|jun|jul|aug|sep|o[ck]t|nov|de[cz])[a-zä]*\.?\s+(?:[0-9]{1,2},?\s+)?[0-9]{4}",
    )
    .expect("printed date")
});
static PAYMENT_METHOD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:zahlung|zahlart|bezahl|payment|paid by|:$)").expect("payment method")
});

#[derive(Clone, Copy, PartialEq, Eq)]
enum Heading {
    Invoice,
    Other(Other),
}

fn heading(cell: &str) -> Option<Heading> {
    let cell = cell.trim_matches(|c: char| c.is_whitespace() || "#*_:=".contains(c));
    if cell.is_empty() || cell.chars().count() > 90 {
        return None;
    }
    // Some layouts print "R E C H N U N G".
    let letters: Vec<&str> = cell.split(' ').collect();
    if letters.len() > 4 && letters.iter().all(|part| part.chars().count() == 1) {
        return heading(&letters.concat());
    }
    let other = OTHERS
        .iter()
        .find(|(_, pattern)| pattern.is_match(cell))
        .map(|(kind, _)| Heading::Other(*kind));
    if matches!(other, Some(Heading::Other(Other::ProForma | Other::Report))) {
        return other;
    }
    let invoice = INVOICE.captures(cell).is_some_and(|found| {
        // "Berechnung" and the like only end in the same letters.
        let compound = found.name("compound").map_or("", |part| part.as_str());
        let compound = compound.to_lowercase();
        // "Invoice number" heads a column, not the document.
        let label = NUMBER_LABEL
            .find(cell)
            .is_some_and(|label| label.end() == cell.len());
        !label
            && !ADDRESSED.is_match(cell)
            && !NUMBER_ONLY.is_match(cell)
            && WAGES.find(cell).is_none_or(|wages| wages.start() > 0)
            && (BILLED.is_match(cell)
                || !compound.ends_with("ab")
                    && !["be", "ver", "an", "um", "hoch"].contains(&compound.as_str()))
    });
    if invoice || crate::payment::invoice::credit_note_heading(cell) {
        return Some(Heading::Invoice);
    }
    // "Rechnung / Lieferschein" is both, so it is an invoice.
    if let Some((first, second)) = cell.split_once('/') {
        if let (Some(first), Some(second)) = (heading(first), heading(second)) {
            return Some(if second == Heading::Invoice {
                second
            } else {
                first
            });
        }
    }
    other.filter(|_| !REFERENCE.is_match(cell))
}

/// Whether the text is the title of an invoice, and not the one of a credit note.
pub(crate) fn invoice_title(cell: &str) -> bool {
    heading(cell) == Some(Heading::Invoice) && !crate::payment::invoice::credit_note_heading(cell)
}

/// A document says what it is near the top of a page, below the letterhead and the address.
const TITLE_LINES: usize = 30;

fn cells(line: &str) -> impl Iterator<Item = &str> {
    line.split("  ")
        .map(str::trim)
        .filter(|cell| !cell.is_empty())
}

/// No printed line is this long. The rest only costs time.
fn shortened(line: &str) -> &str {
    let line = line.trim_start();
    let end = line
        .char_indices()
        .nth(500)
        .map_or(line.len(), |(end, _)| end);
    &line[..end]
}

/// Page and line of a heading, in reading order.
type Place = (usize, usize);

#[derive(Default)]
struct Facts {
    /// The first possible invoice heading of each page, and whether it is the bare word on a line
    /// of its own, not a column or an entry of a list.
    invoices: Vec<(Place, String, bool)>,
    /// Every heading of another document near the top of a page.
    others: Vec<(Place, Other, String)>,
    number: Option<Place>,
    total: Option<Place>,
    /// The first page starts like another document, without a clean heading.
    other_start: bool,
    /// Where it starts like a reminder or a notice, and like a payment that arrived.
    notice: Option<Place>,
    paid: Option<Place>,
    /// "Invoice number" is printed with a value, not only a number in the heading.
    labelled: bool,
    pro_forma: bool,
    vat_id: bool,
    iban: bool,
}

impl Facts {
    fn read(text: &str) -> Self {
        let mut facts = Self::default();
        for (page, text) in text.split('\u{c}').enumerate() {
            let lines: Vec<&str> = text
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(shortened)
                .collect();
            for (index, line) in lines.iter().enumerate() {
                let place = (page, index);
                let line = line.replace('\t', "  ");
                let cells: Vec<&str> = cells(&line).collect();
                // "Invoice 4711   2026-10-01   100.00" is a row of a list.
                let row = cells.len() > 1 && cells[1..].iter().any(|cell| AMOUNT.is_match(cell));
                let above = index.checked_sub(1).map_or("", |above| lines[above]);
                if page == 0 && index < TITLE_LINES {
                    facts.other_start |= OTHER_START.is_match(cells[0]);
                    if NOTICE_START.is_match(cells[0]) {
                        facts.notice.get_or_insert(place);
                    }
                    if PAID_START.is_match(cells[0]) {
                        facts.paid.get_or_insert(place);
                    }
                }
                facts.pro_forma |= PRO_FORMA.is_match(&line);
                for (column, cell) in cells.iter().enumerate().filter(|_| !row) {
                    let Some(title) = heading(cell) else { continue };
                    // "Payment method   Invoice" is no heading, nor is a value below it.
                    let paid = column > 0 && PAYMENT_METHOD.is_match(cells[column - 1])
                        || PAYMENT_COLUMN.is_match(above);
                    match title {
                        Heading::Invoice => {
                            if paid
                                || facts
                                    .invoices
                                    .last()
                                    .is_some_and(|(known, ..)| known.0 == page)
                            {
                                continue;
                            }
                            // The date of "Invoice of 2026-12-01" is no number.
                            if DATE
                                .replace_all(cell, "")
                                .contains(|c: char| c.is_ascii_digit())
                            {
                                facts.number.get_or_insert(place);
                            }
                            let bare =
                                cells.len() == 1 && !cell.contains(|c: char| c.is_ascii_digit());
                            facts.invoices.push((place, (*cell).to_owned(), bare));
                        }
                        Heading::Other(kind) if index < TITLE_LINES => {
                            // Links in a footer.
                            let link = cells.len() > 1
                                && cell.chars().count() < 17
                                && kind == Other::Terms;
                            // Services in a letterhead.
                            let accounting = matches!(kind, Other::Payroll | Other::Report);
                            let service = cells.len() > 2
                                && accounting
                                && !line.contains(|c: char| c.is_ascii_digit());
                            if !link && !service {
                                // "Lohnabrechnung   November 2026" is a title with its month.
                                let end = if accounting { cells.len() } else { column + 1 };
                                let title = cells[column..end].join(" ");
                                facts.others.push((place, kind, title));
                            }
                        }
                        _ => {}
                    }
                }
                if !facts.labelled && numbered(&line, lines.get(index + 1).copied()) {
                    facts.labelled = facts.invoices.last().is_none_or(|(at, ..)| *at != place);
                    facts.number.get_or_insert(place);
                }
                if facts.total.is_none() && TOTAL.is_match(&line) {
                    facts.total = Some(place);
                }
                facts.vat_id |= VAT_ID.is_match(&line);
                facts.iban |= IBAN.is_match(&line);
            }
        }
        facts
    }
}

/// Whether the line prints an invoice number, or heads a column that does.
fn numbered(line: &str, next: Option<&str>) -> bool {
    NUMBER_LABEL.find_iter(line).any(|label| {
        let rest = &line[label.end()..];
        if NUMBER.is_match(rest) {
            return true;
        }
        let ends_cell = rest.trim().is_empty() || rest.starts_with("  ") || rest.trim() == ":";
        let starts_cell = {
            let before = &line[..label.start()];
            before.trim().is_empty() || before.ends_with(' ')
        };
        // A sentence that wraps after the word is no column.
        let alone = cells(line).any(|cell| {
            NUMBER_LABEL.find(cell).is_some_and(|m| {
                m.start() == 0 && cell[m.end()..].trim_matches([' ', ':']).is_empty()
            })
        });
        ends_cell
            && starts_cell
            && alone
            && next.is_some_and(|next| {
                next.split_whitespace().any(|word| {
                    word.len() > 1
                        && word.chars().any(|c| c.is_ascii_digit())
                        && !word.ends_with('.')
                })
            })
    })
}

const INVOICE_WORDS: [&str; 5] = ["rechnung", "invoice", "receipt", "faktura", "honorarnote"];

/// What a file name or a subject says about the document.
fn named(name: &str) -> Option<Heading> {
    let name = name.to_lowercase();
    let name = name.strip_suffix(".pdf").unwrap_or(&name);
    let words: Vec<&str> = name
        .split(|c: char| !c.is_alphabetic())
        .filter(|word| !word.is_empty())
        .collect();
    let text = format!(" {} ", words.join(" "));
    let has = |list: &[&str]| list.iter().any(|word| text.contains(word));
    let billed = |text: &str| INVOICE_WORDS.iter().any(|word| text.contains(word));
    let reminder = has(&["mahnung", "zahlungserinnerung", "reminder", "overdue"]);
    // "Rechnung Lohnabrechnung" is the invoice for it.
    for (kind, pattern) in [
        (Other::Payroll, &PAYROLL_NAME),
        (Other::Report, &REPORT_NAME),
    ] {
        let rest = pattern.replace_all(&text, " ");
        if rest != text && !reminder && !billed(&rest) {
            return Some(Heading::Other(kind));
        }
    }
    let other = if has(&[
        " agb ",
        "bedingungen ",
        " terms ",
        "datenschutz",
        "widerruf",
    ]) {
        Some(Other::Terms)
    } else if has(&[
        "bestätigung ",
        "bestaetigung ",
        "order confirmation",
        "orderconfirmation",
    ]) {
        Some(Other::OrderConfirmation)
    } else if has(&[
        " angebot",
        " offert",
        "kostenvoranschlag",
        " quote ",
        " quotation ",
    ]) {
        Some(Other::Quote)
    } else if has(&["lieferschein", "delivery note", "packing "]) {
        Some(Other::DeliveryNote)
    } else if reminder {
        Some(Other::Reminder)
    } else if has(&["kontoauszug", " statement "]) {
        Some(Other::Statement)
    } else if has(&[" proforma", " pro forma"]) {
        Some(Other::ProForma)
    } else {
        None
    };
    other
        .map(Heading::Other)
        .or_else(|| billed(&WAGES.replace_all(&text, " ")).then_some(Heading::Invoice))
}

/// Judge one PDF. A missed invoice is worse than an extra document, so doubt means "uncertain".
pub fn judge(text: &Extraction, file_name: &str, subject: &str) -> (Verdict, String) {
    use crate::einvoice::{Kind, Reading};
    let data = match &text.e_invoice {
        None => return judge_text(text, file_name, subject),
        Some(Reading::Error(error)) => {
            return match judge_text(text, file_name, subject) {
                (Verdict::Invoice, _) => (
                    Verdict::Uncertain,
                    format!(
                        "It looks like an invoice, but its e-invoice data can't be read: {error}"
                    ),
                ),
                other => other,
            };
        }
        Some(Reading::Data(data)) => data,
    };
    let number = quoted(&data.number);
    let uncertain = |reason: String| (Verdict::Uncertain, reason);
    match data.kind {
        Kind::CreditNote => uncertain(format!(
            "Its e-invoice data says that {number} is a credit note. Choose the type before you accept it."
        )),
        Kind::ProForma => uncertain(format!(
            "Its e-invoice data says that {number} is a pro forma invoice."
        )),
        Kind::Invoice if data.total.as_deref().is_some_and(|total| total.starts_with('-')) => {
            uncertain(format!(
                "Invoice {number} has a negative total, so it can be a credit note. Choose the type before you accept it."
            ))
        }
        Kind::Invoice if data.matches(&text.text).is_none() => uncertain(format!(
            "It contains the e-invoice data of invoice {number}, but the text of the PDF could not be read to compare them."
        )),
        Kind::Invoice if data.matches(&text.text) == Some(false) => uncertain(format!(
            "The PDF does not show the number {number} and the total of its e-invoice data."
        )),
        Kind::Invoice => (
            Verdict::Invoice,
            format!("It contains the e-invoice data of invoice {number}."),
        ),
    }
}

fn judge_text(text: &Extraction, file_name: &str, subject: &str) -> (Verdict, String) {
    match judge_pages(text, file_name, subject) {
        // The PDF can be the reminder under a title that BillCraft does not know.
        (Verdict::Invoice, _)
            if payment_reminder::reminds(subject) || payment_reminder::asks_again(&text.text) =>
        {
            (
                Verdict::Uncertain,
                "It looks like an invoice, but it or its email reads like a payment reminder."
                    .into(),
            )
        }
        other => other,
    }
}

fn judge_pages(text: &Extraction, file_name: &str, subject: &str) -> (Verdict, String) {
    let uncertain = |reason: String| (Verdict::Uncertain, reason);
    if text.text.trim().is_empty() {
        return uncertain(
            match text.status {
                TextStatus::Extracted | TextStatus::Empty => "The PDF has no readable text.",
                TextStatus::Unavailable => {
                    "The PDF text could not be read, because a tool for it is not installed."
                }
                TextStatus::Partial | TextStatus::Failed => "The PDF text could not be read.",
            }
            .into(),
        );
    }
    let facts = Facts::read(&text.text);
    let printed = match (facts.number, facts.total) {
        (Some(_), Some(_)) => Some("an invoice number and a total"),
        (Some(_), None) => Some("an invoice number"),
        (None, Some(_)) => Some("a total"),
        (None, None) => None,
    };
    let (file, subject) = (named(file_name), named(subject));
    let names_other = |name| matches!(name, Some(Heading::Other(_)));
    let unread = text.unread_pages > 0;
    // Reminders and statements list invoices on the same page.
    let about_payment = |kind: &Other| {
        matches!(
            kind,
            Other::Reminder | Other::Statement | Other::PaymentAdvice
        )
    };
    let listed = |place: &Place, bare: bool| {
        !bare
            && facts
                .others
                .iter()
                .any(|(other, kind, _)| about_payment(kind) && other < place && other.0 == place.0)
    };
    let mut headings = facts.invoices.iter();
    if let Some((place, title, bare)) = headings.find(|(at, _, bare)| !listed(at, *bare)) {
        // "Invoice 4711" can also be the subject of a reminder or of an order confirmation.
        let subject_of = facts.others.iter().find(|(other, kind, _)| {
            let above_total = facts.total.is_none_or(|total| *other < total);
            let order = title.contains(':')
                && above_total
                && matches!(kind, Other::OrderConfirmation | Other::Quote);
            // Many invoices end with a slip for the payment.
            let slip = (*bare || facts.labelled) && !above_total && *kind == Other::PaymentAdvice;
            let payment = about_payment(kind) && !slip;
            other > place && other.0 == place.0 && (payment || order)
        });
        let above = || {
            let others = facts.others.iter();
            // An accountant's letterhead names payroll as a service.
            let billed = facts.number.is_some()
                && facts.total.is_some()
                && (*bare || facts.labelled || facts.vat_id);
            let service = move |(other, kind, title): &&(Place, Other, String)| {
                billed
                    && matches!(kind, Other::Payroll | Other::Report)
                    && other.0 == place.0
                    && !title.contains(|c: char| c.is_ascii_digit())
            };
            others.filter(move |found| {
                found.0 < *place && !ORDER_LINE.is_match(&found.2) && !service(found)
            })
        };
        let above = above()
            .find(|(_, kind, _)| about_payment(kind))
            .or_else(|| above().find(|(_, kind, _)| *kind != Other::Terms));
        let title = quoted(title);
        let Some(printed) = printed else {
            return uncertain(format!(
                "It is headed {title}, but prints neither an invoice number nor a total."
            ));
        };
        return match above {
            _ if facts.pro_forma => {
                uncertain("It calls itself an invoice and also a pro forma invoice.".into())
            }
            _ if facts.total.is_none() && facts.number == Some(*place) => {
                uncertain(format!("It is headed {title}, but prints no total."))
            }
            _ if unread && place.0 > 0 => uncertain(format!(
                "Page {} is headed {title}, but not every page could be read.",
                place.0 + 1
            )),
            _ if facts.notice.is_some_and(|notice| notice < *place)
                || !bare && facts.paid.is_some_and(|paid| paid < *place) =>
            {
                uncertain(format!(
                    "It is headed {title}, but starts like a notice about a payment."
                ))
            }
            _ if [file, subject].contains(&Some(Heading::Other(Other::Reminder))) => uncertain(
                format!("It is headed {title}, but came with a payment reminder."),
            ),
            _ if subject_of.is_some_and(|(_, _, other)| !ORDER_LINE.is_match(other)) => {
                uncertain(format!(
                    "It is headed {title}, but may be {}.",
                    subject_of.map_or("another document", |(_, kind, _)| kind.name())
                ))
            }
            // An invoice can name its order or delivery, and carry the terms.
            Some((other, kind, other_title))
                if !(matches!(
                    kind,
                    Other::OrderConfirmation | Other::Quote | Other::DeliveryNote
                ) && other.0 == place.0
                    && facts.number.is_some_and(|number| number != *place)
                    && facts.total.is_some()) =>
            {
                uncertain(format!(
                    "It is headed {} and also {title}, so it may contain an invoice.",
                    quoted(other_title)
                ))
            }
            _ if facts.number.is_none() && names_other(file) => uncertain(format!(
                "It is headed {title}, but the file name suggests another document."
            )),
            _ => (
                Verdict::Invoice,
                format!("It is headed {title} and prints {printed}."),
            ),
        };
    }
    // Payslips and reports print sums, but no VAT number. An accountant's invoice does.
    let fee = facts.total.is_some() && facts.vat_id;
    // Words below the invoice number or the total are a label, such as "Offene Posten   0,00".
    let title = facts.others.iter().find(|(place, kind, _)| {
        let above = |fact: Option<Place>| fact.is_some_and(|fact| fact < *place);
        let number = above(facts.number) && !matches!(kind, Other::Reminder | Other::PaymentAdvice);
        !number && !above(facts.total)
    });
    if let Some(((page, _), kind, title)) = title {
        let is = format!(
            "It is headed {}, so it looks like {}",
            quoted(title),
            kind.name()
        );
        // Reminders and statements name the invoices they are about.
        let expected = match kind {
            kind if about_payment(kind) => true,
            Other::OrderConfirmation | Other::Quote => facts.number.is_none(),
            Other::Payroll | Other::Report => facts.number.is_none() && !fee,
            Other::Terms | Other::DeliveryNote => printed.is_none(),
            _ => false,
        };
        return if unread {
            uncertain(format!("{is}, but not every page could be read."))
        } else if *page > 0 {
            uncertain(format!(
                "Page {} looks like {}, but the first page does not say what it is.",
                page + 1,
                kind.name()
            ))
        } else if file == Some(Heading::Invoice) {
            uncertain(format!("{is}, but the file name says invoice."))
        } else if ORDER_LINE.is_match(title) {
            uncertain(format!(
                "It names an order ({}), but not what it is.",
                quoted(title)
            ))
        } else if expected {
            (Verdict::NotInvoice, format!("{is}."))
        } else {
            uncertain(match printed {
                Some(printed) => format!("{is}, but it prints {printed}."),
                None => format!("{is}."),
            })
        };
    }
    if let Some(Heading::Other(kind @ (Other::Payroll | Other::Report))) = file {
        if !unread && facts.number.is_none() && !fee {
            return (
                Verdict::NotInvoice,
                format!("The file name suggests {}.", kind.name()),
            );
        }
    }
    let payment = facts.others.iter().any(|(_, kind, _)| about_payment(kind));
    if unread
        || facts.pro_forma
        || facts.other_start
        || payment
        || facts.notice.is_some()
        || facts.paid.is_some()
    {
        return uncertain(match printed {
            _ if unread => {
                "Not every page could be read, and the rest does not say what it is.".into()
            }
            Some(printed) => format!("It prints {printed}, but may be another kind of document."),
            None => "It prints neither an invoice number nor a total.".into(),
        });
    }
    match (printed, file) {
        (Some(printed), _)
            if facts.number.is_some()
                && facts.total.is_some()
                && !names_other(file)
                && !names_other(subject) =>
        {
            (Verdict::Invoice, format!("It prints {printed}."))
        }
        (Some(printed), Some(Heading::Invoice))
            if facts.number.is_some() || (facts.vat_id && facts.iban) =>
        {
            (
                Verdict::Invoice,
                format!("It prints {printed}, and the file name says invoice."),
            )
        }
        (Some(printed), None)
            if facts.number.is_some() && subject == Some(Heading::Invoice) =>
        {
            (
                Verdict::Invoice,
                format!("It prints {printed}, and the subject says invoice."),
            )
        }
        (Some(printed), _) => uncertain(format!("It prints {printed}, but no heading says what it is.")),
        (None, Some(Heading::Other(kind))) => (
            Verdict::NotInvoice,
            format!(
                "The file name suggests {}, and the PDF prints neither an invoice number nor a total.",
                kind.name()
            ),
        ),
        (None, _) => uncertain(
            "It prints no invoice heading, no invoice number and no total.".into(),
        ),
    }
}

/// Whether the document looks like a payment reminder. `Some(false)` if only a part of it does.
/// The subject does not count, because a reminder often comes with a copy of its invoice.
fn looks_like_reminder(text: &Extraction, file_name: &str) -> Option<bool> {
    let facts = Facts::read(&text.text);
    let first = facts.others.first().map(|(_, kind, _)| *kind);
    let named = named(file_name) == Some(Heading::Other(Other::Reminder));
    if first == Some(Other::Reminder) || first.is_none() && named {
        return Some(true);
    }
    let other = facts
        .others
        .iter()
        .any(|(_, kind, _)| *kind == Other::Reminder);
    let maybe = named
        || other
        || payment_reminder::headed(&text.text)
        || payment_reminder::asks_again(&text.text);
    maybe.then_some(false)
}

/// What a document says as a payment reminder, whatever the check makes of it.
pub fn reminder(doc: &Document, text: &Extraction) -> Option<Reminder> {
    let subject = doc.email.as_ref().map_or("", |email| &email.subject);
    looks_like_reminder(text, doc.file_name()).map(|sure| Reminder {
        unsure: !sure,
        ..payment_reminder::read(subject, &text.text, &doc.date)
    })
}

/// Printed words for a sentence, shortened.
fn quoted(title: &str) -> String {
    let title = title.trim_matches(|c: char| c.is_whitespace() || "#*_:=".contains(c));
    let short: String = title.chars().take(60).collect();
    let more = if short.len() < title.len() { "…" } else { "" };
    format!("“{}{more}”", short.trim_end())
}

/// A person changed the document, so its vendor's Auto Accept no longer applies to it.
pub fn stop_auto_accept(doc: &mut Document) {
    if let Some(check) = doc.email.as_mut().and_then(|email| email.check.as_mut()) {
        check.auto_accept = false;
    }
    crate::same_invoice::stop_auto_accept(doc);
}

/// A person works on an invoice that Auto Accept left in the Inbox, for example because of its price.
/// Then a corrected value must not accept it before they are done.
pub fn keep_for_person(doc: &mut Document) {
    let check = doc.email.as_ref().and_then(|email| email.check.as_ref());
    if check.is_some_and(|check| check.verdict == Verdict::Invoice && check.auto_accept) {
        stop_auto_accept(doc);
    }
}

/// The vendor's Auto Accept reaches a document in the Inbox. Returns whether it is accepted now.
/// An email attachment has to be an invoice; one that is not checked yet waits for its text.
/// With another IBAN than the vendor's, or if it is `held` for its price, a person has to look at it.
pub fn auto_accept(doc: &mut Document, iban: Comparison, held: bool) -> bool {
    if let Some(email) = &mut doc.email {
        let check = email.check.get_or_insert_default();
        // The price is compared again with every check, for example once the service period is read.
        let price = held && iban == Comparison::Fine;
        if check.verdict != Verdict::Invoice || iban == Comparison::Unknown || price {
            check.auto_accept = true;
            return false;
        }
        check.auto_accept = false;
    }
    if iban != Comparison::Fine || held || crate::same_invoice::accept_later(doc) {
        return false;
    }
    doc.status = DocStatus::Accepted;
    true
}

/// Checked before BillCraft read what reminders say.
fn older_reminder(check: &MailCheck) -> bool {
    let called = ["looks like", "may be", "suggests"].iter().any(|words| {
        let words = format!("{words} {}", Other::Reminder.name());
        check.reason.contains(&words)
    });
    called && check.reminder.is_none()
}

/// Whether the document still needs a check: none yet, or its text was not fully read back then.
fn unsettled(doc: &Document) -> bool {
    doc.status == DocStatus::Pending
        && doc.email.as_ref().is_some_and(|email| {
            email.check.as_ref().is_none_or(|check| {
                // Auto Accept waits for the text to compare the IBAN, or because of the price.
                check.verdict == Verdict::Invoice && check.auto_accept
                    || !check.by_person
                        && (check.verdict == Verdict::Waiting
                            || check.text.is_some()
                            || older_reminder(check))
            })
        })
}

/// Check the Inbox attachments whose text was read, and accept the invoices that waited for it.
/// Runs whenever text is saved.
pub fn settle_now(app: &crate::runner::App) {
    let store = &app.store;
    // Auto Accept never takes an invoice before its number was compared.
    if let Err(error) = crate::same_invoice::settle(store) {
        eprintln!("Could not compare invoice numbers: {error:#}");
        return;
    }
    let ready = |doc: &&Document| unsettled(doc) && !crate::same_invoice::unread(doc);
    let waiting: Vec<Document> =
        store.read(|state| state.documents.iter().filter(ready).cloned().collect());
    let mut checks = std::collections::HashMap::new();
    for doc in waiting {
        let Some(email) = &doc.email else { continue };
        let text = match store.pdf_text(&doc) {
            Ok(PdfText::Read(text)) => text,
            Ok(PdfText::Pending) => continue,
            Err(error) => {
                eprintln!("Could not read PDF text to check an email attachment: {error:#}");
                continue;
            }
        };
        let complete = matches!(text.status, TextStatus::Extracted | TextStatus::Empty);
        let text = PdfText::Read(text);
        let fingerprint = (!complete).then(|| crate::rules::text_fingerprint(&text));
        let known = email.check.as_ref();
        let same = |check: &MailCheck| {
            check.text == fingerprint && !check.auto_accept && !older_reminder(check)
        };
        if fingerprint.is_some() && known.is_some_and(same) {
            continue;
        }
        let PdfText::Read(text) = &text else { continue };
        let (mut verdict, mut reason) = judge(text, doc.file_name(), &email.subject);
        if verdict == Verdict::Invoice && crate::einvoice::is_xml_name(doc.file_name()) {
            match same_invoice(store, &doc, text) {
                Ok(None) => {}
                Ok(Some(other)) => {
                    verdict = Verdict::Uncertain;
                    reason = format!(
                        "{} from the same email shows the same invoice. Keep only one of them.",
                        quoted(&other)
                    );
                }
                // The other file is read soon, and then this runs again.
                Err(()) => continue,
            }
        }
        let ibans = crate::iban_check::decisive(text);
        let kind = remembered::Traits::read(Some(text), doc.file_name(), &email.subject);
        let reminder = match verdict {
            Verdict::NotInvoice | Verdict::Uncertain => reminder(&doc, text),
            Verdict::Invoice | Verdict::Waiting => None,
        };
        let result = Checked {
            reminder,
            verdict,
            reason,
            text: fingerprint,
            ibans,
            kind,
        };
        checks.insert(doc.id, result);
    }
    if checks.is_empty() {
        return;
    }
    match store.update_documents(|state| settle(state, checks)) {
        Ok(accepted) => {
            for id in accepted {
                app.auto_export(id);
            }
        }
        Err(error) => eprintln!("Could not save the check of email attachments: {error:#}"),
    }
}

/// The other file of the same email that shows the invoice of this XML file. `Err` while a file
/// is not read yet.
fn same_invoice(
    store: &crate::store::Store,
    doc: &Document,
    text: &Extraction,
) -> Result<Option<String>, ()> {
    let data = text.e_invoice.as_ref().and_then(|read| read.data());
    let (Some(data), Some(email)) = (data, &doc.email) else {
        return Ok(None);
    };
    let siblings: Vec<Document> = store.read(|state| {
        let docs = state.documents.iter().filter(|other| {
            other.id != doc.id
                && other.org_id == doc.org_id
                && other.deleted_at.is_none()
                && !email.message_id.is_empty()
                && other
                    .email
                    .as_ref()
                    .is_some_and(|other| other.message_id == email.message_id)
        });
        docs.cloned().collect()
    });
    for other in siblings {
        match store.pdf_text(&other) {
            Ok(PdfText::Read(read)) if data.matches(&read.text) == Some(true) => {
                return Ok(Some(other.label().to_owned()));
            }
            Ok(PdfText::Pending) => return Err(()),
            _ => {}
        }
    }
    Ok(None)
}

/// Whether the file name says that it is something else than an invoice.
pub fn names_other_document(file_name: &str) -> bool {
    matches!(named(file_name), Some(Heading::Other(_)))
}

struct Checked {
    verdict: Verdict,
    reason: String,
    text: Option<String>,
    ibans: Vec<String>,
    kind: remembered::Traits,
    reminder: Option<Reminder>,
}
type Checks = std::collections::HashMap<String, Checked>;

/// Returns the documents that are accepted now.
fn settle(state: &mut State, mut checks: Checks) -> Vec<String> {
    let mut accepted = Vec::new();
    let held = crate::price_notice::held(state, |doc| checks.contains_key(&doc.id));
    for doc in &mut state.documents {
        // A person may have decided in the meantime.
        if !unsettled(doc) {
            continue;
        }
        let Some(found) = checks.remove(&doc.id) else {
            continue;
        };
        let Some(email) = &mut doc.email else {
            continue;
        };
        let mut vendors = state.vendors.iter();
        let vendor = vendors.find(|vendor| doc.vendor_id.as_ref() == Some(&vendor.id));
        let check = email.check.get_or_insert_default();
        if !check.by_person {
            let earlier = vendor.and_then(|vendor| {
                remembered::apply(found.verdict, &found.kind, &vendor.mail_decisions)
            });
            let (verdict, remembered) = earlier.unzip();
            check.verdict = verdict.unwrap_or(found.verdict);
            (check.reason, check.text) = (found.reason, found.text);
            check.remembered = remembered;
            let earlier = check.reminder.take();
            let found = found.reminder;
            check.reminder = found.map(|found| found.with_decisions(earlier));
        }
        let ibans = found.ibans;
        let vendor = vendor.filter(|vendor| vendor.acceptance == Acceptance::AutoAccepted);
        let wanted = check.auto_accept && doc.deleted_at.is_none();
        let iban = vendor.map(|vendor| compare(&vendor.profile, Some(&ibans)));
        check.ibans = Some(ibans);
        let held = held.contains(&doc.id);
        if wanted && iban.is_some_and(|iban| auto_accept(doc, iban, held)) {
            accepted.push(doc.id.clone());
        }
    }
    accepted
}

/// A person says that the document is an invoice. It stays in the Inbox.
pub fn confirm_invoice(doc: &mut Document) -> bool {
    let Some(email) = doc
        .email
        .as_mut()
        .filter(|_| doc.status == DocStatus::Pending)
    else {
        return false;
    };
    let ibans = email.check.take().and_then(|check| check.ibans);
    email.check = Some(MailCheck {
        ibans,
        verdict: Verdict::Invoice,
        reason: "You said that it is an invoice.".into(),
        by_person: true,
        ..MailCheck::default()
    });
    true
}

#[cfg(test)]
mod tests;
