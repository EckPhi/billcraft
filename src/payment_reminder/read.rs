//! Reads what a payment reminder says. The words around a value decide, and whatever can also mean
//! something else is left out.
use super::{Level, Reminder};
use crate::payment::invoice::{clear_date, normalize, DAY};
use chrono::{Days, NaiveDate};
use regex::Regex;
use std::sync::LazyLock;

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("words of a payment reminder")
}

/// What a reminder calls itself.
const WORDS: &str = r"(?:mahnung|mahnschreiben|zahlungserinnerung|zahlungsaufforderung|payment\s+reminder|(?:past\s+due|overdue)\s+(?:payment\s+)?notice|dunning\s+(?:letter|notice))";

/// A line that starts like a reminder.
static START: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r"(?ix)^(?:(?:betreff|betr\.|subject|re)\s*:?\s+)?
          (?:(?:[1-4]\.|erste|zweite|dritte|vierte|letzte|letztmalige|freundliche|ihre|unsere
             |first|second|third|fourth|final|last|friendly|gentle|your|our)\s+){{0,2}}
          (?:{WORDS}|reminder|(?:final|second|third|last)\s+notice)\b"
    ))
});
/// The own number of a reminder is not the one of an invoice.
static OWN_NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r"(?i)\b(?:{WORDS}|mahn|reminder)s?[\s-]*(?:nr|nummer|no|number|id)\b\.?\s*:?\s*\S+"
    ))
});

/// A number with at least one digit, such as "RE-2026/0815".
const NUMBER: &str = r"[\p{L}]{0,8}[-_/.]?[\p{L}0-9/_.-]*[0-9][\p{L}0-9/_-]*";
static LABELLED: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r"(?ix)\b(?:rechnungs?[\s-]*(?:nummern?|nrn?\b\.?|no\b\.?|\#)|rechnung(?:en)?(?:\s+(?:nummern?|nrn?\b\.?|no\b\.?|\#))?
            |faktura(?:\s*nr\b\.?)?|beleg-?(?:nummer|nr\b\.?)
            |invoices?(?:\s*(?:numbers?|nos?\b\.?|nr\b\.?|id\b|\#))?)
          \s*[:\#]?\s*(?P<list>{NUMBER}(?:\s*(?:,|;|&|\bund\b|\band\b)\s*{NUMBER})*)"
    ))
});
static ONE_NUMBER: LazyLock<Regex> = LazyLock::new(|| regex(NUMBER));
/// The head of a column with the numbers of invoices.
static COLUMN: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)^(?:rechnung(?:en)?|rechnungs?[\s-]*(?:nummer|nr\.?|no\.?)|re-?nr\.?|beleg(?:-?\s?(?:nummer|nr\.?))?|invoices?(?:\s*(?:number|no\.?|nr\.?|id|#))?)$",
    )
});
static IS_DATE: LazyLock<Regex> = LazyLock::new(|| regex(&format!("(?i)^{DAY}$")));
static HAS_DATE: LazyLock<Regex> = LazyLock::new(|| regex(&format!("(?i){DAY}")));
static IS_AMOUNT: LazyLock<Regex> =
    LazyLock::new(|| regex(r"^-?[0-9]{1,3}(?:[.,'\x20]?[0-9]{3})*[.,][0-9]{2}-?$"));
static HAS_AMOUNT: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?:^|[^0-9.,])[0-9][0-9.,']*[.,][0-9]{2}(?:[^0-9.,]|[.,]?$)"));
static YEAR: LazyLock<Regex> = LazyLock::new(|| regex(r"^(?:19|20)[0-9]{2}$"));

static LEVELS: LazyLock<Vec<(Level, Regex)>> = LazyLock::new(|| {
    let words = format!(
        r"(?:{WORDS}|(?:payment\s+|overdue\s+)?reminder|erinnerung|(?:overdue\s+)?notice)\b"
    );
    let before = r"^(?:(?:betreff|subject)\s*:?\s+)?(?:(?:ihre|unsere|your|our)\s+)?";
    [
        (Level::First, "1", "erste|first|1st"),
        (Level::Second, "2", "zweite|second|2nd"),
        (Level::Third, "3", "dritte|third|3rd"),
        (Level::Fourth, "4", "vierte|fourth|4th"),
        (
            Level::Last,
            "x",
            r"(?:[1-4]\.|erste|zweite|dritte|vierte)\s+(?:und|&)\s+letzte|letzte|letztmalige|final|last",
        ),
    ]
    .into_iter()
    .map(|(level, number, name)| {
        let pattern = format!(
            r"(?i){before}(?:(?:{number}\.|{name})\s+{words}|{words}\s*\(?{number}\)?$|mahnstufe\s*:?\s*{number}\b)|\bmahnstufe\s*:?\s*{number}\b"
        );
        (level, regex(&pattern))
    })
    .collect()
});

static FEE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?ix)\b(?:mahn-?\s?(?:gebühr(?:en)?|spesen|kosten|pauschale)|(?:reminder|dunning|late(?:\s+payment)?|overdue)\s+(?:fees?|charges?))\b
          (?P<gap>[^0-9\n]{0,40}?)
          (?:(?P<before>€|EUR|CHF|USD|GBP|£|\$)\s*(?P<a>[0-9][0-9.,']*[0-9]|[0-9])
            |(?P<b>[0-9][0-9.,']*[0-9]|[0-9])\s*(?P<after>€|EUR\b|CHF\b|USD\b|GBP\b|£)
            |(?P<c>[0-9][0-9.']*[.,][0-9]{2})(?:[^0-9]|$))",
    )
});
/// A fee that only comes if the invoice stays unpaid.
static CONDITION: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)\b(?:wird|werden|würden?|könn\w*|falls|wenn|sofern|sollten?|sonst|andernfalls|ansonsten|künftig\w*|weiter\w*|nächste\w*|if|unless|will|would|may|might|could|otherwise|next|further|subsequent|future)\b",
    )
});

static DEADLINE: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r"(?ix)\b(?:(?:bis|by|until|before|no\s+later\s+than)\s+(?:(?:spätestens|längstens|zum|am|the|latest)\s+){{0,2}}
            |(?:neue[srn]?\s+(?:fälligkeit(?:sdatum)?|zahlungsfrist|zahlungsziel|frist)|new\s+due\s+date
               |zahlungsfrist|payment\s+deadline|zahlbar\s+bis)\s*:?\s*(?:bis\s+(?:zum\s+)?|is\s+)?)
          (?:(?:mo|di|mi|do|fr|sa|so|tu|we|th|su)[a-z]{{0,10}}\.?,?\s+(?:(?:den|dem|the)\s+)?)?
          (?P<day>{DAY})"
    ))
});
/// Payments that are already counted in the reminder.
static COUNTED: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)berücksichtig|eingegangen|eingänge|zahlungseingang|verbucht|gebucht|received|recorded|posted|credited",
    )
});
/// The next sentence.
static END: LazyLock<Regex> = LazyLock::new(|| regex(r"[.!?:]\s+\p{Lu}"));

/// Whether a line is the start of a reminder.
pub fn starts(line: &str) -> bool {
    let line = line.trim();
    line.chars().count() <= 120 && START.is_match(line)
}

/// Whether one of the first lines is the start of a reminder.
pub fn headed(text: &str) -> bool {
    let lines = text.lines().filter(|line| !line.trim().is_empty());
    lines
        .take(30)
        .any(|line| cells(line).any(|(_, cell)| starts(cell)))
}

/// The parts of a line with their place.
fn cells(line: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut at = 0;
    line.split("  ").filter_map(move |part| {
        let start = at + (part.len() - part.trim_start().len());
        at += part.len() + 2;
        let part = part.trim();
        (!part.is_empty()).then_some((start, part))
    })
}

/// The number without the punctuation of its sentence, if it can be one of an invoice.
fn number(raw: &str) -> Option<&str> {
    let raw = raw.trim_matches(|c: char| !c.is_alphanumeric());
    let digits = raw.chars().filter(char::is_ascii_digit).count();
    let length = raw.chars().filter(|c| c.is_alphanumeric()).count();
    (digits > 0
        && (3..=30).contains(&length)
        && !IS_DATE.is_match(raw)
        && !IS_AMOUNT.is_match(raw)
        && !YEAR.is_match(raw))
    .then_some(raw)
}

/// The words with one space between them. An amount would look like the number of an invoice.
fn without_amounts(text: &str) -> String {
    let words = text.split_whitespace().map(|word| {
        let plain = word.trim_matches(|c: char| !c.is_alphanumeric());
        if IS_AMOUNT.is_match(plain) {
            "~"
        } else {
            word
        }
    });
    words.collect::<Vec<_>>().join(" ")
}

fn push(list: &mut Vec<String>, number: &str, most: usize) {
    use crate::same_invoice::key;
    if list.len() < most && !list.iter().any(|known| key(known) == key(number)) {
        list.push(number.into());
    }
}

/// The numbers below the head of a column. `lines` start with the head.
fn column(lines: &[&str], start: usize, found: &mut Vec<String>) {
    let mut rows = 0;
    for line in &lines[1..lines.len().min(60)] {
        let parts: Vec<_> = cells(line).collect();
        let value = |cell: &str| HAS_DATE.is_match(cell) || HAS_AMOUNT.is_match(cell);
        if parts.len() < 2 || !parts.iter().any(|(_, cell)| value(cell)) {
            // The head can have a second line.
            if rows == 0 && line == &lines[1] {
                continue;
            }
            return;
        }
        rows += 1;
        let nearest = parts.iter().min_by_key(|(at, _)| at.abs_diff(start));
        let Some((at, cell)) = nearest else { return };
        // A sum has no number.
        if at.abs_diff(start) > 12 {
            continue;
        }
        let words: Vec<_> = cell.split_whitespace().collect();
        if words.len() <= 2 {
            if let Some(number) = number(&words.join(" ")) {
                push(found, number, 50);
            }
        }
    }
}

fn level(subject: &str, text: &str) -> Option<Level> {
    let lines = text.lines().filter(|line| !line.trim().is_empty()).take(60);
    let cells = lines.flat_map(|line| cells(line).map(|(_, cell)| cell));
    let mut found = None;
    for cell in [subject.trim()].into_iter().chain(cells) {
        if cell.chars().count() > 80 {
            continue;
        }
        for (level, pattern) in LEVELS.iter() {
            if !pattern.is_match(cell) {
                continue;
            }
            match (found, *level) {
                (Some(known), level) if known == level => {}
                // "3. Mahnung" can also say that it is the last one.
                (None, level) | (Some(Level::Last), level) | (Some(level), Level::Last) => {
                    found = Some(if found.is_some() { Level::Last } else { level });
                }
                _ => return None,
            }
        }
    }
    found
}

/// The sentence around a part of the text, as far as it can be seen.
fn sentence(text: &str, start: usize, end: usize) -> &str {
    let near = |at: usize, back: bool| {
        let mut at = if back {
            at.saturating_sub(160)
        } else {
            text.len().min(at + 120)
        };
        while !text.is_char_boundary(at) {
            at += 1;
        }
        at
    };
    let (from, to) = (near(start, true), near(end, false));
    let first = END.find_iter(&text[from..start]).last();
    let first = first.map_or(from, |end| from + end.start() + 1);
    let last = END.find(&text[end..to]);
    &text[first..last.map_or(to, |found| end + found.start())]
}

fn fee(text: &str) -> Option<(String, Option<String>)> {
    let mut found: Option<(String, Option<String>)> = None;
    for value in FEE.captures_iter(text) {
        let whole = value.get(0)?;
        let raw = ["a", "b", "c"].iter().find_map(|name| value.name(name))?;
        let amount = normalize("amount", raw.as_str())?;
        let amount: f64 = amount.parse().ok()?;
        if amount == 0.0 || CONDITION.is_match(sentence(text, whole.start(), whole.end())) {
            continue;
        }
        let sign = value.name("before").or(value.name("after"));
        let currency = sign.and_then(|sign| normalize("currency", sign.as_str()));
        let fee = (format!("{amount:.2}"), currency);
        match &found {
            Some(known) if known.0 != fee.0 => return None,
            Some(known) if known.1.is_some() => {}
            _ => found = Some(fee),
        }
    }
    found
}

fn deadline(text: &str, arrived: NaiveDate) -> Option<NaiveDate> {
    let mut found = None;
    for value in DEADLINE.captures_iter(text) {
        let whole = value.get(0)?;
        let Some(day) = clear_date(&value["day"]).and_then(|day| day.parse().ok()) else {
            continue;
        };
        // An earlier day is when the invoice was due.
        if day <= arrived
            || day > arrived + Days::new(120)
            || COUNTED.is_match(sentence(text, whole.start(), whole.end()))
        {
            continue;
        }
        if found.is_some_and(|known| known != day) {
            return None;
        }
        found = Some(day);
    }
    found
}

/// Reads a reminder that arrived on this day.
pub fn read(subject: &str, text: &str, arrived: &str) -> Reminder {
    // No reminder is that long. The rest only costs time.
    let end = text
        .char_indices()
        .nth(60_000)
        .map_or(text.len(), |(at, _)| at);
    let text = text[..end].replace(['\u{c}', '\r'], "\n");
    let text = text.replace('\t', "  ").replace('\u{a0}', " ");
    let own = |text: &str| OWN_NUMBER.replace_all(text, " ").into_owned();
    let (subject_rest, rest) = (own(subject), own(&text));
    let mut reminder = Reminder::default();
    // Lines of a PDF can have columns, but a sentence of an email goes on in the next line.
    let joined = without_amounts(&rest);
    let subject_rest = without_amounts(&subject_rest);
    for source in [&subject_rest, &joined] {
        for found in LABELLED.captures_iter(source) {
            for part in ONE_NUMBER.find_iter(&found["list"]) {
                if let Some(number) = number(part.as_str()) {
                    push(&mut reminder.numbers, number, 50);
                }
            }
        }
    }
    let lines: Vec<&str> = rest
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    for (index, line) in lines.iter().enumerate() {
        let parts: Vec<_> = cells(line).collect();
        let head = parts.iter().find(|(_, cell)| COLUMN.is_match(cell));
        if let Some((start, _)) = head.filter(|_| parts.len() > 1) {
            column(&lines[index..], *start, &mut reminder.numbers);
        }
    }
    let mut before = "";
    for word in subject_rest
        .split_whitespace()
        .chain(joined.split_whitespace())
    {
        if let Some(number) = number(word) {
            // "RE 2026-001" can be one number.
            let prefix = before.len() <= 4 && !before.is_empty();
            if prefix && before.chars().all(|c| c.is_ascii_uppercase()) {
                let both = format!("{before} {number}");
                push(&mut reminder.mentioned, &both, 80);
            }
            if number.chars().filter(|c| c.is_alphanumeric()).count() >= 5 {
                push(&mut reminder.mentioned, number, 80);
            }
        }
        before = word;
    }
    reminder.level = level(subject, &text);
    let sentences = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((fee, currency)) = fee(&sentences) {
        (reminder.fee, reminder.currency) = (Some(fee), currency);
    }
    reminder.deadline = arrived
        .parse()
        .ok()
        .and_then(|arrived| deadline(&sentences, arrived));
    reminder
}
