//! Messages in another language, for texts that leave BillCraft without the web interface, such as
//! notifications. The translations are those of `web/languages/messages.<code>.js`, and the rules
//! for finding one are those of `serverText` in `web/language.js`. docs/translations.md explains them.
use regex::{Captures, Regex};
use std::collections::HashMap;
use std::sync::LazyLock;

/// Languages that people can choose, as in `LANGUAGES` of `web/language.js`.
pub const CODES: [&str; 2] = ["en", "de"];

/// The most parts that one message has, when it is inside of a longer one.
const PARTS: usize = 6;
const SEPARATORS: [&str; 4] = ["\n", ". ", "; ", ": "];

static GERMAN: LazyLock<Texts> =
    LazyLock::new(|| Texts::read(include_str!("../web/languages/messages.de.js"), "%d.%m.%Y"));
static VALUE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{([+#]?)(\d+)\}").expect("valid pattern"));
static DATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d{4}-\d\d-\d\d)($|\. )").expect("valid pattern"));

#[derive(Clone, Copy, PartialEq)]
enum Value {
    Plain,
    Message,
    Number,
}

struct Pattern {
    regex: Regex,
    /// For each group, the number of the value in the text and what it is.
    values: Vec<(usize, Value)>,
    /// The message starts with a value.
    leads: bool,
    size: usize,
    text: String,
}

struct Texts {
    texts: HashMap<String, String>,
    patterns: Vec<Pattern>,
    date: &'static str,
}

/// A message in the language with this code. English and unknown codes change nothing, and neither
/// does a message without a translation.
pub fn translate(code: &str, message: &str) -> String {
    match code {
        "de" => GERMAN.translate(message),
        _ => message.into(),
    }
}

impl Texts {
    /// The file is a script for the browser with one object, which has one text on each line.
    fn read(file: &str, date: &'static str) -> Self {
        let lines = file.lines().map(str::trim);
        let entries: Vec<_> = lines
            .filter(|line| line.starts_with('"'))
            .map(|line| line.trim_end_matches(','))
            .collect();
        let texts: HashMap<String, String> =
            serde_json::from_str(&format!("{{{}}}", entries.join(",")))
                .expect("valid translations");
        let mut patterns: Vec<_> = texts
            .iter()
            .filter(|(key, _)| key.contains("{0}"))
            .map(|(key, text)| Pattern::new(key, text))
            .collect();
        patterns.sort_by(|a, b| (b.size, &a.text).cmp(&(a.size, &b.text)));
        Self {
            texts,
            patterns,
            date,
        }
    }

    fn translate(&self, message: &str) -> String {
        if message.is_empty() || message.len() > 10_000 {
            return message.into();
        }
        if let Some(text) = self.single(message) {
            return text;
        }
        // Several messages in one, such as a name, a failure and its cause.
        let mut parts = Vec::new();
        let (mut start, mut at) = (0, 0);
        while at < message.len() {
            let rest = &message[at..];
            match SEPARATORS.iter().find(|found| rest.starts_with(**found)) {
                Some(found) => {
                    parts.push((start, at));
                    at += found.len();
                    start = at;
                }
                None => at += rest.chars().next().map_or(1, char::len_utf8),
            }
        }
        parts.push((start, message.len()));
        let mut result = String::new();
        let mut first = 0;
        while first < parts.len() {
            let longest = parts.len().min(first + PARTS);
            let found = (first + 1..=longest).rev().find_map(|end| {
                let part = &message[parts[first].0..parts[end - 1].1];
                let whole = first == 0 && end == parts.len();
                let text = (!whole && !part.is_empty()).then(|| self.single(part))?;
                Some((text?, end))
            });
            let (text, end) = found
                .unwrap_or_else(|| (message[parts[first].0..parts[first].1].into(), first + 1));
            result += &text;
            if let Some(next) = parts.get(end) {
                result += &message[parts[end - 1].1..next.0];
            }
            first = end;
        }
        result
    }

    fn single(&self, message: &str) -> Option<String> {
        if let Some(text) = self.texts.get(message) {
            return Some(text.clone());
        }
        // Some callers leave out the full stop, and others add one.
        match message.strip_suffix('.') {
            Some(other) => {
                if let Some(text) = self.texts.get(other) {
                    return Some(format!("{text}."));
                }
            }
            None => {
                if let Some(text) = self.texts.get(&format!("{message}.")) {
                    return Some(text.strip_suffix('.').unwrap_or(text).into());
                }
            }
        }
        self.patterns.iter().find_map(|pattern| {
            let found = pattern.find(message)?;
            let fill = |place: &Captures| {
                let number: usize = place[2].parse().unwrap_or_default();
                let group = pattern.values.iter().position(|(at, _)| *at == number);
                let value = group.map_or("", |group| &found[group + 1]);
                let value = match &place[1] {
                    "+" => self.translate(value),
                    _ => value.into(),
                };
                self.local_date(&value)
            };
            Some(VALUE.replace_all(&pattern.text, fill).into_owned())
        })
    }

    /// The server writes dates as 2026-01-31.
    fn local_date(&self, value: &str) -> String {
        let local = |found: &Captures| match found[1].parse::<chrono::NaiveDate>() {
            Ok(date) => format!("{}{}", date.format(self.date), &found[2]),
            Err(_) => found[0].into(),
        };
        DATE.replace(value, local).into_owned()
    }
}

impl Pattern {
    fn new(key: &str, text: &str) -> Self {
        let (mut regex, mut values, mut size, mut at) = (String::from("^"), vec![], 0, 0);
        for found in VALUE.captures_iter(key) {
            let place = found.get(0).expect("the whole match");
            regex += &regex::escape(&key[at..place.start()]);
            size += place.start() - at;
            at = place.end();
            let number = &found[2];
            let kind = if text.contains(&format!("{{#{number}}}")) {
                Value::Number
            } else if text.contains(&format!("{{+{number}}}")) {
                Value::Message
            } else {
                Value::Plain
            };
            regex += match kind {
                Value::Number => r"([0-9]+)",
                Value::Plain | Value::Message => "((?s:.)+?)",
            };
            values.push((number.parse().expect("a number"), kind));
        }
        regex += &regex::escape(&key[at..]);
        regex += "$";
        Self {
            regex: Regex::new(&regex).expect("valid pattern"),
            leads: key.starts_with('{'),
            size: size + key.len() - at,
            values,
            text: text.into(),
        }
    }

    fn find<'a>(&self, message: &'a str) -> Option<Captures<'a>> {
        let found = self.regex.captures(message)?;
        // A value must not take another message with it.
        let fits = self.values.iter().enumerate().all(|(i, (_, kind))| {
            let within: &[&str] = match kind {
                _ if i == 0 && self.leads => &SEPARATORS,
                Value::Plain => &["\n", "; "],
                Value::Message | Value::Number => &[],
            };
            !within
                .iter()
                .any(|separator| found[i + 1].contains(separator))
        });
        fits.then_some(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_found_as_in_the_web_interface() {
        for (message, german) in [
            ("Unknown vendor", "Unbekannter Lieferant"),
            (
                "Archive: Collecting invoices failed. The mail server did not answer in time",
                "Archive: Das Abholen der Rechnungen ist fehlgeschlagen. Der Mailserver hat nicht \
                 rechtzeitig geantwortet",
            ),
            (
                "The monthly invoice expected around 2026-12-01 did not arrive. The last one is \
                 from 2026-11-01. Collecting from Hetzner failed",
                "Die monatliche Rechnung, die um den 01.12.2026 erwartet wurde, ist nicht \
                 angekommen. Die letzte ist vom 01.11.2026. Das Abholen von Hetzner ist \
                 fehlgeschlagen",
            ),
            (
                "Archive, 2026-11: The month changed since its ZIP was downloaded. Export a correction",
                "Archive, 2026-11: Der Monat hat sich geändert, seit seine ZIP-Datei \
                 heruntergeladen wurde. Exportieren Sie eine Korrektur",
            ),
            (
                "Choices loaded (Account: 3 choices; Team: 2 choices)",
                "Auswahl geladen (Account: 3 Möglichkeiten; Team: 2 Möglichkeiten)",
            ),
            (
                "On 2026-12-01 the vendor sent a payment reminder for these invoices: 4711, 4712. \
                 It is the second reminder. A fee of 5.00 EUR was added",
                "Am 01.12.2026 hat der Lieferant eine Zahlungserinnerung zu diesen Rechnungen \
                 geschickt: 4711, 4712. Es ist die zweite Mahnung. Dazu kommt eine Gebühr von \
                 5.00 EUR",
            ),
            (
                "It was paid on 2026-11-30 according to the ERP. The reminder can have crossed with the payment",
                "Laut ERP wurde sie am 30.11.2026 bezahlt. Die Zahlungserinnerung kann sich mit der \
                 Zahlung überschnitten haben",
            ),
            // Names stay, also if they are the same as a message.
            ("Missing tag: Unpaid", "Fehlendes Schlagwort: Unpaid"),
            ("The invoice is already paid", "Die Rechnung ist schon bezahlt"),
            ("Sending failed: 550 mailbox full", "Senden fehlgeschlagen: 550 mailbox full"),
            ("Ünknown: wörds. ", "Ünknown: wörds. "),
            ("", ""),
        ] {
            assert_eq!(translate("de", message), german);
            assert_eq!(translate("en", message), message);
        }
    }
}
