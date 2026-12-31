//! The printed service period of an invoice, such as "Leistungszeitraum: 01.11. – 30.11.2026".
//! Anything that is not a clear period gives none, and no other date is used instead.
use chrono::{Datelike, Months, NaiveDate};
use regex::Regex;
use std::sync::LazyLock;

const LABELS: &str = "leistungszeitraum|liefer[- ]?/ ?leistungszeitraum|abrechnungszeitraum|\
    verrechnungszeitraum|verbrauchszeitraum|lieferzeitraum|leistungsmonat|abrechnungsmonat|\
    liefer[- ]?/ ?leistungsdatum|leistungsdatum|leistungstag|service period|billing period|\
    performance period|period of service|service dates?|date of service";

const MONTHS: [&[&str]; 12] = [
    &["january", "januar", "jänner", "jan"],
    &["february", "februar", "feber", "feb"],
    &["march", "märz", "mär", "mar"],
    &["april", "apr"],
    &["may", "mai"],
    &["june", "juni", "jun"],
    &["july", "juli", "jul"],
    &["august", "aug"],
    &["september", "sept", "sep"],
    &["october", "oktober", "oct", "okt"],
    &["november", "nov"],
    &["december", "dezember", "dec", "dez"],
];

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("period pattern")
}

static LABEL: LazyLock<Regex> =
    LazyLock::new(|| regex(&format!(r"(?i)(?:^|[^\p{{L}}/-])(?:{LABELS})\s*[:*_]*\s*")));
static ONLY_LABEL: LazyLock<Regex> = LazyLock::new(|| regex(&format!(r"(?i)^(?:{LABELS})$")));
static FROM: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)^(?:vom|von|from)\s+"));
static TO: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)^\s*(?:[-–—]|(?:bis zum|bis|to|through|until)\s)\s*"));
/// The parts of a date, a month or a year. The order matters, because the first one that fits wins.
static POINT: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r"(?i)^(?:(?P<iy>\d{4})-(?P<im>\d{1,2})-(?P<id>\d{1,2})",
        r"|(?P<gd>\d{1,2})\.\s?(?P<gm>\d{1,2})\.(?:\s?(?P<gy>\d{4}|\d{2}))?",
        r"|(?P<sa>\d{1,2})/(?P<sb>\d{1,2})/(?P<sy>\d{4})",
        r"|(?P<my>\d{1,2})[/.](?P<myy>\d{4})",
        r"|(?P<wd>\d{1,2})\.?\s(?P<wdm>\p{L}{3,9})\.?(?:\s(?P<wdy>\d{4}))?",
        r"|(?P<em>\p{L}{3,9})\.?\s(?P<ed>\d{1,2})\b(?:,?\s(?P<ey>\d{4}))?",
        r"|(?P<m>\p{L}{3,9})\.?(?:\s(?P<mfy>\d{4}))?",
        r"|(?P<y>\d{4}))",
    ))
});

static ISO_NEXT: LazyLock<Regex> = LazyLock::new(|| regex(r"^[-–—]\d{4}-\d{1,2}-\d{1,2}\b"));

/// A day, month or year. The first of two points often leaves out the year.
#[derive(Clone, Copy)]
struct Point {
    year: Option<i32>,
    month: Option<u32>,
    day: Option<u32>,
}

impl Point {
    fn read(text: &str) -> Option<(Self, &str)> {
        let found = POINT.captures(text)?;
        let rest = &text[found.get(0)?.end()..];
        // A longer number or word is something else.
        let ranged = found.name("iy").is_some() && ISO_NEXT.is_match(rest);
        if ranged {
            // "2026-11-01-2026-11-30"
        } else if rest.starts_with(|next: char| next.is_alphanumeric())
            || rest.starts_with(['/', '%'])
            || rest.starts_with(['.', ',', '-'])
                && rest[1..].starts_with(|next: char| next.is_ascii_digit())
                && !text[..text.len() - rest.len()].contains('.')
        {
            return None;
        }
        let number = |name: &str| found.name(name).and_then(|part| part.as_str().parse().ok());
        let first = |names: &[&str]| names.iter().find_map(|name| number(name));
        let name = ["wdm", "em", "m"].iter().find_map(|name| found.name(name));
        let mut month = match name {
            Some(name) => Some(named(name.as_str())?),
            None => first(&["im", "gm", "my"]),
        };
        let mut day = first(&["id", "gd", "wd", "ed"]);
        if let (Some(a), Some(b)) = (number("sa"), number("sb")) {
            // 03/04/2026 can be in March or April.
            (day, month) = match (a, b) {
                (a, b) if a == b || a > 12 => (Some(a), Some(b)),
                (a, b) if b > 12 => (Some(b), Some(a)),
                _ => return None,
            };
        }
        let year = first(&["iy", "gy", "sy", "myy", "wdy", "ey", "mfy", "y"]);
        let year = year.map(|year| if year < 100 { year + 2000 } else { year });
        let point = Self {
            year: year.map(|year| year as i32),
            month,
            day,
        };
        Some((point, rest))
    }

    fn dates(self) -> Option<(NaiveDate, NaiveDate)> {
        let year = self.year.filter(|year| (1990..2100).contains(year))?;
        let from = NaiveDate::from_ymd_opt(year, self.month.unwrap_or(1), self.day.unwrap_or(1))?;
        let length = match (self.month, self.day) {
            (_, Some(_)) => return Some((from, from)),
            (Some(_), None) => 1,
            (None, None) => 12,
        };
        Some((
            from,
            from.checked_add_months(Months::new(length))?.pred_opt()?,
        ))
    }
}

fn named(name: &str) -> Option<u32> {
    let name = name.to_lowercase();
    let index = MONTHS.iter().position(|names| names.contains(&&*name))?;
    Some(index as u32 + 1)
}

/// The period that a text starts with.
pub(super) fn parse(text: &str) -> Option<(NaiveDate, NaiveDate)> {
    let text = text.trim();
    let word = FROM.find(text);
    let text = word.map_or(text, |word| &text[word.end()..]);
    let (mut first, rest) = Point::read(text)?;
    let Some(to) = TO.find(rest) else {
        // "from 1 November 2026" has no end.
        return first.dates().filter(|_| word.is_none());
    };
    let (last, rest) = Point::read(&rest[to.end()..])?;
    if ISO_NEXT.is_match(rest) {
        return None;
    }
    let (_, through) = last.dates()?;
    let implied = first.year.is_none();
    first.year = first.year.or(Some(through.year()));
    let (from, _) = first.dates()?;
    // "15.12. – 14.01.2027" can start in the year before, but it does not say so.
    if from > through && implied {
        first.year = Some(through.year() - 1);
        let (from, _) = first.dates()?;
        return Some((from, through));
    }
    (from <= through).then_some((from, through))
}

/// The periods after each label in the line, and whether the line starts with a label.
pub(super) fn labelled(line: &str) -> (Vec<(NaiveDate, NaiveDate)>, bool) {
    let mut leads = false;
    let mut found = Vec::new();
    for label in LABEL.find_iter(line) {
        let before = &line[..label.start()];
        leads |= !before.contains(char::is_alphanumeric);
        found.extend(parse(&line[label.end()..]));
    }
    found.dedup();
    (found, leads)
}

pub(super) fn is_label(text: &str) -> bool {
    ONLY_LABEL.is_match(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printed_periods() {
        for (line, from, through) in [
            (
                "Service period: 2026-11-01-2026-11-30",
                "2026-11-01",
                "2026-11-30",
            ),
            (
                "Leistungszeitraum: 01.11.2026 - 30.11.2026",
                "2026-11-01",
                "2026-11-30",
            ),
            (
                "Leistungszeitraum 01.11. – 30.11.2026",
                "2026-11-01",
                "2026-11-30",
            ),
            (
                "Abrechnungszeitraum vom 1.1.2025 bis 31.12.2025",
                "2025-01-01",
                "2025-12-31",
            ),
            (
                "Kundennr. 42   Verbrauchszeitraum: 15.12.2025 bis zum 14.12.2026",
                "2025-12-15",
                "2026-12-14",
            ),
            (
                "Leistungszeitraum: 15.12. - 14.01.2027",
                "2026-12-15",
                "2027-01-14",
            ),
            (
                "Leistungszeitraum: November 2026",
                "2026-11-01",
                "2026-11-30",
            ),
            ("Leistungsmonat: 02/2028", "2028-02-01", "2028-02-29"),
            (
                "Leistungszeitraum: Jänner - März 2026",
                "2026-01-01",
                "2026-03-31",
            ),
            ("Abrechnungszeitraum: 2025", "2025-01-01", "2025-12-31"),
            ("Leistungsdatum: 03.12.2026", "2026-12-03", "2026-12-03"),
            (
                "Liefer-/Leistungsdatum: 3. Dezember 2026",
                "2026-12-03",
                "2026-12-03",
            ),
            (
                "Service period: Nov 1, 2026 to Nov 30, 2026",
                "2026-11-01",
                "2026-11-30",
            ),
            (
                "Billing period: Nov 1 - Nov 30, 2026",
                "2026-11-01",
                "2026-11-30",
            ),
            (
                "**Service period:** 2026-11-01 – 2026-11-30",
                "2026-11-01",
                "2026-11-30",
            ),
            ("Service dates: 11/01/2026 - 11/30/2026", "", ""),
            ("Date of service: 30/11/2026", "2026-11-30", "2026-11-30"),
        ] {
            let expected =
                (!from.is_empty()).then(|| (from.parse().unwrap(), through.parse().unwrap()));
            assert_eq!(labelled(line).0, Vec::from_iter(expected), "{line}");
        }
    }

    #[test]
    fn unclear_text_gives_no_period() {
        for line in [
            "Rechnungsdatum: 30.11.2026",
            "Leistungsdatum entspricht dem Rechnungsdatum 30.11.2026",
            "Leistungszeitraum: siehe Anhang",
            "Leistungszeitraum: 30.11.2026 - 01.11.2026",
            "Leistungszeitraum: 01.11.2026 - offen",
            "Leistungszeitraum: 31.02.2026",
            "Leistungszeitraum: November",
            "Leistungszeitraum: 01.11.",
            "Leistungszeitraum: 2026123",
            "Leistungszeitraum: 2025,50 EUR",
            "Abrechnungszeitraum: 12 Monate",
            "Service period: 03/04/2026",
            "Service period: From 1 November 2026",
            "Leistungszeitraum: ab 01.11.2026",
            "Service period: 2026-11-01-20",
            "Service period: 2026-11-01-2026-11-30-2026-12-31",
        ] {
            assert_eq!(labelled(line).0, [], "{line}");
        }
    }
}
