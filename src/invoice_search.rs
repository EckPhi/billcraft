//! The search in the invoice list. It looks at a few fields of each invoice and at the text of
//! its PDF, which `pdf_text` has already saved.
use crate::pdf_text::{TextStatus, EXTRACTOR_VERSION};
use anyhow::Result;
use regex::Regex;
use rusqlite::{params_from_iter, Connection};
use serde::Serialize;
use std::collections::HashMap;

/// Shorter searches find almost every PDF, so they only look at the fields.
const MIN_PDF_SEARCH: usize = 3;
/// Enough to recognize a longer text by its start.
const MAX_PDF_SEARCH: usize = 100;
/// Shorter numbers with a space inside are often two numbers, such as a quantity and a tax rate.
const MIN_SPACED_DIGITS: usize = 6;
/// About how many characters an excerpt shows before and after the match.
const BEFORE: usize = 30;
const AFTER: usize = 60;

/// Where a search was found in a PDF, with the words around it.
#[derive(Debug, PartialEq, Serialize)]
pub struct Excerpt {
    pub before: String,
    pub found: String,
    pub after: String,
}

#[derive(Default)]
pub struct Found {
    pub ids: Vec<String>,
    /// For invoices that only match in their PDF.
    pub excerpts: HashMap<String, Excerpt>,
    /// The search was too short to look inside the PDFs.
    pub fields_only: bool,
    /// Invoices that were not found, although their PDF text is not read yet.
    pub waiting: usize,
    /// Invoices that were not found, although their PDF could not be read or only in part.
    pub unread: usize,
}

/// Search the invoices that `filters` leaves, a condition on `documents` with its values.
///
/// This reads every text. A search index would be faster, but it would find only whole words or
/// need several times the space, and could not skip the spaces inside numbers.
pub fn find(db: &Connection, filters: &str, values: &[&str], search: &str) -> Result<Found> {
    let pattern = pattern(search);
    let search = search.to_lowercase();
    // A text from an older version of BillCraft is still good to search until it is read again.
    let sql = if pattern.is_some() {
        format!(
            "SELECT d.id, d.search_fields, t.text, t.status, t.version
             FROM (SELECT id, search_fields, org_id, pdf_hash FROM documents WHERE {filters}) d
             LEFT JOIN document_text t ON t.org_id = d.org_id AND t.pdf_sha256 = d.pdf_hash"
        )
    } else {
        format!("SELECT id, search_fields FROM documents WHERE {filters}")
    };
    let mut found = Found {
        fields_only: pattern.is_none(),
        ..Default::default()
    };
    let mut stmt = db.prepare(&sql)?;
    let mut rows = stmt.query(params_from_iter(values))?;
    while let Some(row) = rows.next()? {
        let fields: Vec<String> = serde_json::from_str(row.get_ref(1)?.as_str()?)?;
        if fields.iter().any(|field| {
            field.contains(&search) || pattern.as_ref().is_some_and(|p| p.is_match(field))
        }) {
            found.ids.push(row.get(0)?);
            continue;
        }
        let Some(pattern) = &pattern else { continue };
        let Some(text) = row.get_ref(2)?.as_str_or_null()? else {
            found.waiting += 1;
            continue;
        };
        if let Some(at) = pattern.find(text) {
            let id: String = row.get(0)?;
            found.excerpts.insert(id.clone(), excerpt(text, at.range()));
            found.ids.push(id);
            continue;
        }
        let status = TextStatus::parse(row.get_ref(3)?.as_str()?);
        if !matches!(status, Some(TextStatus::Extracted | TextStatus::Empty)) {
            if row.get::<_, i64>(4)? < EXTRACTOR_VERSION {
                found.waiting += 1;
            } else {
                found.unread += 1;
            }
        }
    }
    Ok(found)
}

/// A pattern that finds the search in a PDF text as a person would: it ignores case, accents and
/// the way umlauts are written, line breaks between words, and spaces inside numbers.
fn pattern(search: &str) -> Option<Regex> {
    if search.chars().filter(|c| c.is_alphanumeric()).count() < MIN_PDF_SEARCH {
        return None;
    }
    let start: String = search.trim().chars().take(MAX_PDF_SEARCH).collect();
    let search = start.trim_end().to_lowercase();
    // Accents can also be characters of their own, as in text copied on a Mac.
    let search = search
        .replace("a\u{308}", "ä")
        .replace("o\u{308}", "ö")
        .replace("u\u{308}", "ü")
        .replace(|c| ('\u{300}'..='\u{36f}').contains(&c), "");
    let words: Vec<&str> = search.split_whitespace().collect();
    let mut pattern = String::from("(?i)");
    // Words with digits that follow each other can be one number, such as "AT00 1234 567".
    let has_digit = |word: &&str| word.contains(|c: char| c.is_ascii_digit());
    let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    let mut last = None;
    for group in words.chunk_by(|a, b| has_digit(a) && has_digit(b)) {
        let digits = group.iter().flat_map(|word| word.chars());
        let spaced = digits.filter(char::is_ascii_digit).count() >= MIN_SPACED_DIGITS;
        for word in group {
            if last.is_some() {
                // "ATU 12345678" and "119,00 €" are also written without the space.
                let number = digit(last) || digit(word.chars().next());
                pattern.push_str(if number { r"\s*" } else { r"\s+" });
            }
            push_word(&mut pattern, word, spaced);
            last = word.chars().next_back();
        }
    }
    Regex::new(&pattern).ok()
}

/// `spaced`: the word belongs to a long number, which can have spaces anywhere.
fn push_word(pattern: &mut String, word: &str, spaced: bool) {
    let digit = |c: char| c.is_ascii_digit();
    let mut rest = word;
    let mut last: Option<char> = None;
    while let Some(next) = rest.chars().next() {
        if let Some(last) = last {
            let number = digit(last) || digit(next);
            if spaced && number && last.is_alphanumeric() && next.is_alphanumeric() {
                // Not a line break or a wide gap: those separate two numbers.
                pattern.push_str(r"[ \u{a0}\u{2009}\u{202f}]{0,2}");
            } else if digit(last) && digit(next) {
                // The thousands of an amount
                let following = rest.chars().take_while(|c| digit(*c)).count();
                if following % 3 == 0 {
                    pattern.push_str(r"[ \u{a0}\u{2009}\u{202f}]?");
                }
            }
        }
        let special = SPELLINGS.iter().find_map(|(spellings, matches)| {
            let written = spellings
                .iter()
                .find(|written| rest.starts_with(**written))?;
            Some((*written, *matches))
        });
        let length = match special {
            Some((written, matches)) => {
                pattern.push_str(matches);
                written.len()
            }
            None => {
                pattern.push_str(&regex::escape(&rest[..next.len_utf8()]));
                next.len_utf8()
            }
        };
        last = rest[..length].chars().next_back();
        rest = &rest[length..];
    }
}

/// What a letter in the search finds. The first entry that fits counts.
const SPELLINGS: &[(&[&str], &str)] = &[
    (&["ae"], r"(?:ae|ä|a\u{308})"),
    (&["oe"], r"(?:oe|ö|o\u{308})"),
    (&["ue"], r"(?:ue|ü|u\u{308})"),
    (&["ä"], r"(?:ae|ä|a\u{308}?)"),
    (&["ö"], r"(?:oe|ö|o\u{308}?)"),
    (&["ü"], r"(?:ue|ü|u\u{308}?)"),
    (&["ss", "ß"], "(?:ss|ß)"),
    (&["ffi"], "(?:ffi|ﬃ|ﬀi|fﬁ)"),
    (&["ffl"], "(?:ffl|ﬄ|ﬀl|fﬂ)"),
    (&["ff"], "(?:ff|ﬀ)"),
    (&["fi"], "(?:fi|ﬁ)"),
    (&["fl"], "(?:fl|ﬂ)"),
    (
        &["a", "à", "á", "â", "ã", "å", "ă", "ą"],
        r"[aàáâãäåăą]\p{M}?",
    ),
    (&["c", "ç", "ć", "č"], r"[cçćč]\p{M}?"),
    (&["d", "ď", "đ"], r"[dďđ]\p{M}?"),
    (
        &["e", "è", "é", "ê", "ë", "ě", "ę", "ė"],
        r"[eèéêëěęė]\p{M}?",
    ),
    (&["g", "ğ"], r"[gğ]\p{M}?"),
    (&["i", "ì", "í", "î", "ï", "ı"], r"[iìíîïı]\p{M}?"),
    (&["l", "ł", "ľ"], r"[lłľ]\p{M}?"),
    (&["n", "ñ", "ń", "ň"], r"[nñńň]\p{M}?"),
    (&["o", "ò", "ó", "ô", "õ", "ø", "ő"], r"[oòóôõöøő]\p{M}?"),
    (&["r", "ř"], r"[rř]\p{M}?"),
    (&["s", "ś", "š", "ş", "ș"], r"[sśšşș]\p{M}?"),
    (&["t", "ť", "ţ", "ț"], r"[tťţț]\p{M}?"),
    (&["u", "ù", "ú", "û", "ű", "ů"], r"[uùúûüűů]\p{M}?"),
    (&["y", "ý", "ÿ"], r"[yýÿ]\p{M}?"),
    (&["z", "ź", "ż", "ž"], r"[zźżž]\p{M}?"),
];

fn excerpt(text: &str, found: std::ops::Range<usize>) -> Excerpt {
    let mut before = around(text[..found.start].chars().rev(), BEFORE);
    before = before.chars().rev().collect();
    Excerpt {
        before,
        found: text[found.clone()]
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        after: around(text[found.end..].chars(), AFTER),
    }
}

/// The next characters on one line, up to the end of a word where possible.
fn around(chars: impl Iterator<Item = char>, length: usize) -> String {
    let mut line = String::new();
    let mut count = 0;
    let mut gap = false;
    for c in chars {
        if c.is_whitespace() {
            gap = true;
            continue;
        }
        if (gap && count >= length) || count >= length + 20 {
            line.push('…');
            return line;
        }
        if std::mem::take(&mut gap) {
            line.push(' ');
            count += 1;
        }
        line.push(c);
        count += 1;
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finds(search: &str, text: &str) -> bool {
        pattern(search).is_some_and(|pattern| pattern.is_match(text))
    }

    #[test]
    fn case_umlauts_and_accents_do_not_matter() {
        for search in ["müller", "MÜLLER", "Mueller", "muller", "mu\u{308}ller"] {
            for text in ["Müller", "MÜLLER", "Mueller", "Mu\u{308}ller", "Muller"] {
                // "treue" should not find "treu", so "ue" and a plain "u" are not the same.
                let differ = matches!(
                    (search, text),
                    ("Mueller", "Muller") | ("muller", "Mueller")
                );
                assert_eq!(finds(search, text), !differ, "{search} in {text}");
            }
        }
        for search in ["Hauptstraße", "hauptstrasse", "HAUPTSTRASSE"] {
            assert!(finds(search, "Hauptstraße 5"), "{search}");
            assert!(finds(search, "HAUPTSTRASSE 5"), "{search}");
        }
        assert!(finds("cafe", "Café Central"));
        assert!(finds("café", "CAFE\u{301} Central"));
        assert!(finds("cafe\u{301}", "Café Central"));
        assert!(finds("skoda", "ŠKODA Service"));
        assert!(finds("Škoda", "Skoda Service"));
        assert!(finds("kovacevic", "Kovačević"));
        assert!(finds("office", "Oﬃce chair"));
        assert!(finds("zählernum", "Stromzählernummer"));
        assert!(!finds("miller", "Müller"));
    }

    #[test]
    fn spaces_inside_numbers_do_not_matter() {
        for text in ["AT001234567", "AT 0012 34567", "AT00 1234\u{a0}567"] {
            for search in ["AT001234567", "at00 1234 567", "1234567", "1234 567"] {
                assert!(finds(search, text), "{search} in {text}");
            }
        }
        assert!(finds("1010 Wien", "1010   Wien"));
        assert!(finds("1010 wien", "Weg 5, 1010\nWien"));
        // Two columns or two lines are two numbers.
        assert!(!finds("123456", "123     456"));
        assert!(!finds("123456", "123\n456"));
        // So are short numbers next to each other.
        assert!(!finds("119", "Beratung  1 19% 100,00"));
        assert!(!finds("1010", "10 10"));
        assert!(!finds("2026", "20 26"));
        assert!(!finds("101", "Pos 10  1 Stk"));
        assert!(finds("1234,56", "1 234,56 EUR"));
        assert!(finds("GB29NWBK601613", "GB29 NWBK 6016 13"));
        assert!(finds("straße 5 1010 wien", "Straße 5\n1010 Wien"));
        // A space before or after a number is optional.
        assert!(finds("ATU 12345678", "UID: ATU12345678"));
        assert!(finds("119,00 €", "119,00€"));
        assert!(finds("€ 119,00", "€119,00"));
        assert!(finds("GB29 NWBK 6016 13", "GB29NWBK601613"));
        // Letters keep their spaces.
        assert!(finds("green power", "Green\n   Power"));
        assert!(!finds("green power", "Greenpower"));
        assert!(!finds("greenpower", "green power"));
    }

    #[test]
    fn a_search_is_text_and_not_a_pattern() {
        assert!(finds("a.b (c)", "A.B (C)"));
        assert!(!finds("a.b.c", "axbxc"));
        assert!(pattern("ab").is_none());
        assert!(pattern(" - ").is_none());
        assert!(finds(&"ä1 ".repeat(100_000), &"ä1 ".repeat(100)));
    }

    #[test]
    fn an_excerpt_is_one_line_around_the_match() {
        let text = format!(
            "{}\n\nMeter   number:  12 34 5678    kWh\n{}",
            "x ".repeat(50),
            "word ".repeat(50)
        );
        let at = pattern("12345678").unwrap().find(&text).unwrap();
        let shown = excerpt(&text, at.range());
        assert_eq!(shown.found, "12 34 5678");
        assert!(shown.before.starts_with("…x x"), "{shown:?}");
        assert!(shown.before.ends_with("x Meter number: "), "{shown:?}");
        assert!(shown.after.starts_with(" kWh word word"), "{shown:?}");
        assert!(shown.after.ends_with("word…"), "{shown:?}");
        let at = pattern("wort").unwrap().find("Antworten").unwrap();
        let shown = excerpt("Antworten", at.range());
        assert_eq!((shown.before.as_str(), shown.after.as_str()), ("Ant", "en"));
    }

    /// Invoices of two organizations with the PDF named after them.
    fn library(invoices: &[(&str, &str)]) -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let (db, _) = crate::database::open(dir.path(), crate::secrets::Keys::None).unwrap();
        for (id, org) in invoices {
            let doc = serde_json::from_value(serde_json::json!({
                "id": id, "type": "invoice", "org_id": org, "vendor": "Bürohaus Beispiel",
                "status": "accepted", "date": "2026-12-01", "provider": "plugin",
                "pdf_file": "test.pdf", "pdf_sha256": format!("pdf-{id}"),
                "created_at": "2026-12-01T12:00:00Z"
            }))
            .unwrap();
            crate::database::write_document(&db, &doc, false).unwrap();
        }
        (dir, db)
    }

    fn read(db: &Connection, org: &str, id: &str, status: TextStatus, text: &str) {
        let text = crate::pdf_text::Extraction {
            status,
            text: text.into(),
            pages: 1,
            ocr_pages: 0,
            ocr_text_pages: Vec::new(),
            e_invoice: None,
            unread_pages: 0,
            missing_tool: false,
            error: None,
        };
        crate::database::save_text(db, org, &format!("pdf-{id}"), &text).unwrap();
    }

    fn list(db: &Connection, org: &str, search: &str) -> serde_json::Value {
        let query = crate::database::InvoiceQuery {
            search: search.into(),
            ..Default::default()
        };
        crate::database::invoices(db, org, &query).unwrap()
    }

    #[test]
    fn invoices_are_found_by_fields_and_by_the_text_of_the_pdf() {
        let (_dir, db) = library(&[("a", "org"), ("b", "org"), ("c", "org"), ("x", "other")]);
        read(&db, "org", "a", TextStatus::Extracted, "Zähler 12 345 678");
        read(&db, "org", "b", TextStatus::Partial, "Seite 1");
        read(&db, "other", "x", TextStatus::Extracted, "Zähler 12345678");

        let page = list(&db, "org", "zaehler 12345678");
        assert_eq!(page["total"], 1);
        assert_eq!(page["docs"][0]["id"], "a");
        let search = &page["pdf_search"];
        assert_eq!(search["excerpts"]["a"]["found"], "Zähler 12 345 678");
        // One is not read yet, and one only in part.
        assert_eq!(
            (&search["waiting"], &search["unread"]),
            (&1.into(), &1.into())
        );

        // A match in the fields needs no text and no excerpt.
        for search in ["bürohaus", "ROHAUS B", "buerohaus"] {
            let page = list(&db, "org", search);
            assert_eq!(page["total"], 3, "{search}");
            assert_eq!(page["pdf_search"]["excerpts"], serde_json::json!({}));
            assert_eq!(page["pdf_search"]["waiting"], 0);
        }
        // Two letters only look at the fields, as before.
        assert_eq!(list(&db, "org", "ro")["total"], 3);
        let page = list(&db, "org", "12");
        assert_eq!(
            (&page["total"], &page["pdf_search"]["fields_only"]),
            (&0.into(), &true.into())
        );
        assert!(list(&db, "org", "").get("pdf_search").is_none());
    }

    #[test]
    fn a_text_from_an_older_version_is_searched_until_it_is_read_again() {
        let (_dir, db) = library(&[("a", "org"), ("b", "org")]);
        read(
            &db,
            "org",
            "a",
            TextStatus::Extracted,
            "Lieferadresse Beispielweg",
        );
        read(&db, "org", "b", TextStatus::Failed, "");
        db.execute("UPDATE document_text SET version = version - 1", [])
            .unwrap();
        let page = list(&db, "org", "beispielweg");
        assert_eq!(
            (&page["total"], &page["pdf_search"]["waiting"]),
            (&1.into(), &1.into())
        );
    }

    /// Run with `cargo test --release -- --ignored --nocapture speed`.
    #[test]
    #[ignore = "measures the time"]
    fn speed_with_many_invoices() {
        let ids: Vec<String> = (0..10_000).map(|n| n.to_string()).collect();
        let invoices: Vec<_> = ids.iter().map(|id| (id.as_str(), "org")).collect();
        let (_dir, db) = library(&invoices);
        db.execute_batch("BEGIN").unwrap();
        for (n, id) in ids.iter().enumerate() {
            // Two pages of text, about 6 kB
            let line = format!("Position {n} Verbrauch Zähler 40 {n:06} Übertrag 1.234,56 EUR\n");
            read(&db, "org", id, TextStatus::Extracted, &line.repeat(100));
        }
        db.execute_batch("COMMIT").unwrap();
        for search in [
            "40009999",
            "zähler 40 009999",
            "übertrag",
            "aaaaaaa",
            "not there",
        ] {
            let start = std::time::Instant::now();
            let total = list(&db, "org", search)["total"].clone();
            println!("{search}: {total} found in {:?}", start.elapsed());
        }
    }
}
