//! A printed cash discount ("Skonto") with its last day, if it is clear. A wrong one means paying too
//! little or too late, so everything unusual is left to a person.
use super::columns;
use crate::invoice_details::Discount;
use chrono::{Days, NaiveDate};
use regex::Regex;
use std::sync::LazyLock;

#[derive(Debug, PartialEq)]
pub(super) enum Reading {
    /// The line says nothing about a cash discount.
    Nothing,
    /// There is one, but not a single clear one for the whole invoice.
    Unclear,
    Found(Discount, NaiveDate),
}

macro_rules! pattern {
    ($name:ident, $pattern:expr) => {
        static $name: LazyLock<Regex> =
            LazyLock::new(|| Regex::new($pattern).expect("part of a cash discount"));
    };
}

pattern!(
    WORD,
    r"(?i)skonto|skonti|(?:cash|early[- ]payment|prompt[- ]payment|settlement) discount"
);
// "Ohne Abzug" says what happens after the last day, not that there is no discount.
pattern!(
    FULL,
    r"(?i)\b(?:rein )?(?:netto )?(?:ohne (?:weiteren |jeden |jeglichen )?abzug|without (?:any )?deductions?)\b"
);
pattern!(
    NONE,
    r"(?i)\b(?:kein(?:e|en|erlei)?|ohne|nicht|no|without|not|exkl\w*|zzgl)\b|nachverrechn|nachgefordert|unberechtigt"
);
// The percentage then counts for a part of the invoice, or from another day than its date.
pattern!(
    PART,
    r"(?i)netto(?:betrag|preis|summe|waren)|(?:vom|auf|aus) (?:den |dem )?netto|warenwert|waren|skontier|skontof|skontob|material|lohn|liefer|eingang|delivery|receipt of goods|net amount|\bnet of\b"
);
// A period that is not read here, a discount that is already in the total, or the rate of a tax.
pattern!(
    OTHER,
    r"(?i)werktag|arbeitstag|woche|monat|sofort|umgehend|(?:working|business|banking) day|\bweeks?\b|\bmonths?\b|immediate|bereits|abgezogen|berücksichtigt|already|deducted|included|\b(?:ust|mwst|vat|tax)\b|umsatzst|mehrwertst"
);
// The day is then the one for the full amount.
pattern!(
    FULL_AMOUNT,
    r"(?i)\bnetto\b|\bnet\b|abzug\b|without (?:any )?deduction|fällig|faellig|\bdue\b|zahlungsziel"
);
pattern!(
    PAYABLE,
    r"(?i)zahlbar|payable|zu zahlen|zahlungsfrist|überweisen"
);
// "Bei Zahlung innerhalb von 8 Tagen, abzüglich 2 % Skonto"
pattern!(CONDITION, r"(?i)\b(?:bei|wenn|if|when)\b");
// How a sentence about the discount goes on.
pattern!(
    GOES_ON,
    r"(?i)^\s*(?:(?:bis|bei|innerhalb|binnen|in|innert|until|within|if|when|by)\b|\d{1,2}(?:[.,]\d{1,3})?\s*%)"
);
// Two columns in one line.
pattern!(NEXT_COLUMN, r"(?i)\s{3,}zahlung");
pattern!(COLUMN, r"\s{3,}\d{1,2}(?:[.,]\d{1,3})?\s*%");
pattern!(
    PERCENT,
    r"(\d{1,2}(?:[.,]\d{1,3})?)\s*(?:%|v\.\s?H\.|Prozent\b|percent\b)"
);
pattern!(
    DAYS,
    r"(?i)\b(\d{1,3})\s*(?:Kalendertage?n?|Tage?n?|calendar days?|days?)\b"
);
static DATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("(?i){}", columns::DAY)).expect("printed date"));
// "14 Tage 3 % Skonto, 30 Tage netto" has two parts.
pattern!(
    BREAK,
    r"(?i)[,;]\s|\.\s+(?:\p{Lu}|$)|\s(?:oder|or|danach|sonst|otherwise)\s"
);

/// Reads one line. The next one only completes a sentence that goes on there.
pub(super) fn read(line: &str, next: &str, issued: Option<NaiveDate>) -> Reading {
    let Some(word) = WORD.find(line) else {
        return Reading::Nothing;
    };
    if NONE.is_match(line) {
        // "Zahlbar ohne Abzug" in the same line is about the payment after the last day.
        let before = &line[..word.start()];
        let last = before.split_whitespace().last().unwrap_or_default();
        let after = FULL.replace_all(&line[word.end()..], " ");
        let denied = NONE.is_match(last) || NONE.is_match(&after);
        if denied && PERCENT.find_iter(line).count() != 1 {
            return Reading::Nothing;
        }
        if denied {
            return Reading::Unclear;
        }
    }
    let found = whole(line, issued);
    if found != Reading::Unclear || PART.is_match(line) || WORD.is_match(next) {
        return found;
    }
    // Only if the line itself has one half of it.
    let percent = PERCENT.find_iter(line).count();
    let day = DATE.find_iter(line).count() + DAYS.find_iter(line).count();
    if matches!((percent, day), (1, 0) | (0, 1)) && GOES_ON.is_match(next) {
        return whole(&format!("{} {}", line.trim(), next.trim()), issued);
    }
    match (percent, day) {
        // A heading or the label of an amount.
        (0, 0) => Reading::Nothing,
        _ => Reading::Unclear,
    }
}

fn whole(text: &str, issued: Option<NaiveDate>) -> Reading {
    if PART.is_match(text) || OTHER.is_match(text) {
        return Reading::Unclear;
    }
    // Two percentages are two steps.
    let mut percents = PERCENT.captures_iter(text);
    let (Some(percent), None) = (percents.next(), percents.next()) else {
        return Reading::Unclear;
    };
    let Some(value) = Discount::of(&format!("{}%", &percent[1])) else {
        return Reading::Unclear;
    };
    // A higher one is a mistake, or not for an early payment.
    if !matches!(value, Discount::Percent(1..=10_000)) {
        return Reading::Unclear;
    }
    let mut start = 0;
    let mut parts = Vec::new();
    for gap in BREAK.find_iter(text) {
        parts.push(&text[start..gap.start()]);
        // A capital letter belongs to the next part.
        start = gap.end() - usize::from(gap.as_str().ends_with(|c: char| c.is_ascii_uppercase()));
    }
    parts.push(&text[start..]);
    let own = parts
        .iter()
        .find(|part| WORD.is_match(part) && PERCENT.is_match(part));
    let until = own.and_then(|part| {
        let word = WORD.find(part)?.start();
        let due = PAYABLE.find(part).is_some_and(|payable| {
            payable.start() > word || COLUMN.is_match(&part[payable.start()..])
        });
        if due || NEXT_COLUMN.is_match(&part[word..]) || FULL_AMOUNT.is_match(part) {
            return None;
        }
        last_day(part, issued).or_else(|| {
            // The day is in another part, which then has to be about the discount too.
            let mut days = parts
                .iter()
                .filter(|part| DATE.is_match(part) || DAYS.is_match(part));
            let (day, None) = (days.next()?, days.next()) else {
                return None;
            };
            let about = CONDITION.is_match(day) && !PAYABLE.is_match(day);
            last_day(day, issued).filter(|_| about && !FULL_AMOUNT.is_match(day))
        })
    });
    match until {
        Some(until) if issued.is_none_or(|issued| until >= issued) => Reading::Found(value, until),
        _ => Reading::Unclear,
    }
}

/// The only date, or the only number of days after the date of the invoice.
fn last_day(text: &str, issued: Option<NaiveDate>) -> Option<NaiveDate> {
    let mut dates = DATE.find_iter(text);
    let mut days = DAYS.captures_iter(text);
    match (dates.next(), dates.next(), days.next(), days.next()) {
        (Some(date), None, None, None) => columns::clear_date(date.as_str())?.parse().ok(),
        (None, None, Some(days), None) => {
            let days: u64 = days[1].parse().ok()?;
            issued?
                .checked_add_days(Days::new(days))
                .filter(|_| days > 0)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str) -> String {
        match read(text, "", Some("2026-12-01".parse().unwrap())) {
            Reading::Nothing => "nothing".into(),
            Reading::Unclear => "unclear".into(),
            Reading::Found(value, until) => format!("{} {until}", value.text()),
        }
    }

    #[test]
    fn a_clear_discount_is_read() {
        for (text, expected) in [
            ("3 % Skonto bis 12.12.2026", "3% 2026-12-12"),
            ("Zahlbar bis 12.12.2026 mit 2,5% Skonto", "2.5% 2026-12-12"),
            ("14 Tage 3 % Skonto, 30 Tage netto", "3% 2026-12-15"),
            (
                "Zahlbar innerhalb von 14 Tagen mit 3 % Skonto oder 30 Tagen netto",
                "3% 2026-12-15",
            ),
            (
                "Bei Zahlung innerhalb von 8 Tagen, abzüglich 2 % Skonto",
                "2% 2026-12-09",
            ),
            (
                "Zahlbar bis 10.12.2026    97,00 € (3 % Skonto)",
                "3% 2026-12-10",
            ),
            (
                "2% cash discount if paid within 10 days, net 30",
                "2% 2026-12-11",
            ),
            (
                "3 % Skonto bis 12.12.2026, ohne Abzug bis 31.12.2026",
                "3% 2026-12-12",
            ),
        ] {
            assert_eq!(line(text), expected, "{text}");
        }
    }

    #[test]
    fn an_unclear_discount_is_left_to_a_person() {
        for text in [
            "8 Tage 3 % Skonto, 14 Tage 2 % Skonto",
            "3 % Skonto vom Nettobetrag bis 12.12.2026",
            "3 % Skonto auf den Warenwert bis 12.12.2026",
            "3 % Skonto bis 14 Tage nach Lieferung",
            "3 % Skonto bis 12.11.2026",
            "30 % Skonto bis 12.12.2026",
            "3 % Skonto nicht möglich bis 12.12.2026",
            "3 % Skonto bis 05/06/2026",
            // The only day is the one for the full amount.
            "30 Tage netto, 3 % Skonto",
            "Zahlbar bis 31.12.2026 netto, 3 % Skonto",
            "Zahlbar innerhalb von 30 Tagen, 3 % Skonto",
            "Zahlbar bis 31.12.2026      3 % Skonto",
            "3 % Skonto      Zahlbar bis 31.12.2026",
            "Zahlungsbedingungen: 3 % Skonto      Fällig am: 31.12.2026",
            "10 Werktage 3 % Skonto, 30 Tage netto",
            "3 % Skonto innerhalb einer Woche, 30 Tage netto",
            "2% cash discount within one week, net 30 days",
            "3 % Skonto      Zahlung bis: 31.12.2026",
            "Zahlbar bis 12.12.2026 mit Skonto 97,00 EUR inkl. 10 % USt",
            "3 % Skonto bereits abgezogen, zahlbar bis 31.12.2026",
        ] {
            assert_eq!(line(text), "unclear", "{text}");
        }
        for text in [
            "Kein Skonto",
            "Skonto",
            "Zahlbar ohne Skonto bis 12.12.2026",
            "3 % Rabatt",
        ] {
            assert_eq!(line(text), "nothing", "{text}");
        }
        assert_eq!(read("14 Tage 3 % Skonto", "", None), Reading::Unclear);
    }

    #[test]
    fn a_sentence_can_go_on_in_the_next_line() {
        let issued = Some("2026-12-01".parse().unwrap());
        for (line, next) in [
            ("Skonto bis 12.12.2026: 3,60 EUR", "10 % USt von 100,00 EUR"),
            ("Skonto bei Zahlung bis 12.12.2026", "7 % MwSt 7,00"),
        ] {
            assert_eq!(read(line, next, issued), Reading::Unclear, "{next}");
        }
        let found = read("Bei Zahlung mit 3 % Skonto", "bis zum 12.12.2026.", issued);
        let until = "2026-12-12".parse().unwrap();
        assert_eq!(found, Reading::Found(Discount::Percent(3_000), until));
        for next in [
            "Danke für Ihren Auftrag",
            "30 Tage netto",
            "Zahlbar bis 31.12.2026 ohne Abzug",
            "Zahlbar bis 31.12.2026",
            "bis 31.12.2026 ohne Abzug",
        ] {
            assert_eq!(read("3 % Skonto", next, issued), Reading::Unclear, "{next}");
        }
    }
}
