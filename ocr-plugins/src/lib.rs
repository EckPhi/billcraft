//! The OCR provider that is part of BillCraft. BillCraft reads the words on each page with local
//! programs, and this plugin finds out which of them belong together.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const READ: i32 = 1;

#[no_mangle]
pub extern "C" fn alloc(size: u32) -> u32 {
    Box::into_raw(vec![0u8; size as usize].into_boxed_slice()) as *mut u8 as u32
}

#[no_mangle]
pub extern "C" fn invoke(operation: i32, ptr: u32, len: u32) -> u64 {
    let input = unsafe { std::slice::from_raw_parts(ptr as *const u8, len as usize) };
    let output = match (env!("BILLCRAFT_OCR_PLUGIN"), operation) {
        ("local-ocr", READ) => read(input),
        _ => Err("Unsupported operation"),
    };
    let output = output.unwrap_or_else(|error| json!({ "error": error }));
    let bytes = output.to_string().into_bytes().into_boxed_slice();
    let len = bytes.len() as u64;
    let ptr = Box::into_raw(bytes) as *mut u8 as u64;
    (ptr << 32) | len
}

/// The widest gap between a label and its value, as a share of the page width. What is further
/// away can belong to another column, so the field stays empty.
const LABEL_GAP: f64 = 0.2;

#[derive(Deserialize)]
struct Input {
    response: Response,
}

#[derive(Deserialize)]
struct Response {
    pages: Vec<Page>,
}

#[derive(Deserialize)]
struct Page {
    page: u64,
    words: Vec<Word>,
    /// Where BillCraft left out something, as shares of the page height from the top.
    #[serde(default)]
    breaks: Vec<f64>,
}

/// A word as the program read it. `line` numbers its lines on the page.
#[derive(Deserialize)]
struct Word {
    text: String,
    line: u64,
    region: Region,
}

/// Left, top, right and bottom as shares of the page.
type Region = [f64; 4];

#[derive(Debug, PartialEq, Serialize)]
struct Line {
    text: String,
    region: Region,
}

fn read(input: &[u8]) -> Result<Value, &'static str> {
    let input: Input = serde_json::from_slice(input).map_err(|_| "Invalid input")?;
    let pages = input.response.pages.into_iter().map(|page| {
        let blocks = blocks(page.words, page.breaks);
        json!({"page": page.page, "blocks": blocks})
    });
    Ok(json!({"model": "local", "pages": pages.collect::<Vec<_>>()}))
}

/// The lines with the breaks between them. Nothing around a break belongs together, so the words
/// are separated there before any of them are joined.
fn blocks(mut words: Vec<Word>, mut breaks: Vec<f64>) -> Vec<Value> {
    breaks.sort_by(f64::total_cmp);
    let mut blocks = Vec::new();
    for top in breaks {
        let (above, below) = words
            .into_iter()
            .partition(|word| middle(&word.region) < top);
        words = below;
        blocks.extend(lines(above).into_iter().map(|line| json!(line)));
        blocks.push(json!({"break": true}));
    }
    blocks.extend(lines(words).into_iter().map(|line| json!(line)));
    blocks
}

/// The lines from top to bottom, with a value next to its label.
fn lines(words: Vec<Word>) -> Vec<Line> {
    let mut parts: Vec<Line> = Vec::new();
    let mut last = None;
    for word in words {
        let text = word.text.trim();
        if text.is_empty() {
            continue;
        }
        let part = parts.last_mut().filter(|part| {
            last == Some(word.line) && near(&part.region, &word.region) && !heading(&part.text)
        });
        match part {
            Some(part) => part.add(text, &word.region),
            None => parts.push(Line {
                text: text.into(),
                region: word.region,
            }),
        }
        last = Some(word.line);
    }
    rows(parts).into_iter().flat_map(join_values).collect()
}

/// Forms often have their heading and other text side by side.
fn heading(text: &str) -> bool {
    ["zahlungsanweisung", "zahlschein", "erlagschein"].contains(&text.to_lowercase().as_str())
}

fn height(region: &Region) -> f64 {
    region[3] - region[1]
}

/// A wider gap than between the words of a sentence separates columns. The shares of width and
/// height differ, but a page is not much higher than wide.
fn near(left: &Region, right: &Region) -> bool {
    let gap = right[0] - left[2];
    gap <= LABEL_GAP.min(2.5 * height(left).max(height(right)))
}

/// Parts at the same height, each row from left to right.
fn rows(mut parts: Vec<Line>) -> Vec<Vec<Line>> {
    parts.sort_by(|a, b| middle(&a.region).total_cmp(&middle(&b.region)));
    let mut rows: Vec<Vec<Line>> = Vec::new();
    for part in parts {
        match rows.last_mut() {
            Some(row) if same_row(&row[0].region, &part.region) => row.push(part),
            _ => rows.push(vec![part]),
        }
    }
    for row in &mut rows {
        row.sort_by(|a, b| a.region[0].total_cmp(&b.region[0]));
    }
    rows
}

fn middle(region: &Region) -> f64 {
    (region[1] + region[3]) / 2.
}

fn same_row(a: &Region, b: &Region) -> bool {
    (middle(a) - middle(b)).abs() < 0.5 * height(a).min(height(b))
}

/// A label that ends with a colon belongs to what is next to it, unless that is a label as well.
fn join_values(row: Vec<Line>) -> Vec<Line> {
    let mut result: Vec<Line> = Vec::new();
    for part in row {
        match result.last_mut() {
            Some(label)
                if label.text.ends_with(':')
                    && !part.text.contains(':')
                    && part.region[0] - label.region[2] <= LABEL_GAP =>
            {
                label.add(&part.text, &part.region);
            }
            _ => result.push(part),
        }
    }
    result
}

impl Line {
    fn add(&mut self, text: &str, region: &Region) {
        self.text.push(' ');
        self.text.push_str(text);
        self.region = [
            self.region[0].min(region[0]),
            self.region[1].min(region[1]),
            self.region[2].max(region[2]),
            self.region[3].max(region[3]),
        ];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Words with their line, left edge and top edge. Every letter is as wide.
    fn found(words: &[(&str, u64, f64, f64)]) -> Vec<String> {
        let word = |&(text, line, left, top): &(&str, u64, f64, f64)| Word {
            text: text.into(),
            line,
            region: [left, top, left + 0.01 * text.len() as f64, top + 0.02],
        };
        let lines = lines(words.iter().map(word).collect());
        lines.into_iter().map(|line| line.text).collect()
    }

    #[test]
    fn words_of_a_sentence_stay_together_and_columns_do_not() {
        let words = [
            ("Rechnung", 1, 0.1, 0.1),
            ("Nr.", 1, 0.19, 0.1),
            ("Seite", 1, 0.8, 0.1),
        ];
        assert_eq!(found(&words), ["Rechnung Nr.", "Seite"]);
    }

    #[test]
    fn a_value_joins_the_label_on_its_left() {
        let words = [
            ("Betrag:", 1, 0.1, 0.3),
            ("IBAN:", 2, 0.1, 0.2),
            ("AT61", 3, 0.3, 0.205),
            ("1904", 3, 0.35, 0.205),
            ("12,30", 4, 0.3, 0.3),
        ];
        assert_eq!(found(&words), ["IBAN: AT61 1904", "Betrag: 12,30"]);
        // An empty field does not take the next label or a value from another row.
        let words = [
            ("Betrag:", 1, 0.1, 0.2),
            ("BIC:", 1, 0.6, 0.2),
            ("12,30", 2, 0.5, 0.3),
        ];
        assert_eq!(found(&words), ["Betrag:", "BIC:", "12,30"]);
        // The amount on the right belongs to another column.
        let words = [("Betrag:", 1, 0.1, 0.2), ("999,00", 2, 0.85, 0.2)];
        assert_eq!(found(&words), ["Betrag:", "999,00"]);
        // That also applies to large print on the same line.
        let word = |text: &str, left, right| Word {
            text: text.into(),
            line: 1,
            region: [left, 0.2, right, 0.3],
        };
        let words = vec![word("Betrag:", 0.1, 0.3), word("999,00", 0.54, 0.7)];
        assert_eq!(lines(words).len(), 2);
    }

    #[test]
    fn the_answer_has_the_lines_with_their_place() {
        let input = json!({"settings": {}, "response": {"pages": [{"page": 2, "words": [
            {"text": "IBAN:", "line": 1, "region": [0.1, 0.1, 0.2, 0.12]},
            {"text": "AT61", "line": 1, "region": [0.21, 0.1, 0.3, 0.13]},
            {"text": "Ende", "line": 2, "region": [0.1, 0.5, 0.2, 0.52]},
        ], "breaks": [0.9, 0.3]}]}});
        let output = read(input.to_string().as_bytes()).unwrap();
        let line = json!({"text": "IBAN: AT61", "region": [0.1, 0.1, 0.3, 0.13]});
        let end = json!({"text": "Ende", "region": [0.1, 0.5, 0.2, 0.52]});
        let gap = json!({"break": true});
        let expected = json!([line, gap, end, gap]);
        assert_eq!(output["pages"], json!([{"page": 2, "blocks": expected}]));
        // A break in the middle of a row separates it as well.
        let word = |text: &str, line, left, top| Word {
            text: text.into(),
            line,
            region: [left, top, left + 0.1, top + 0.02],
        };
        let close = || {
            vec![
                word("Betrag:", 1, 0.1, 0.485),
                word("12,30", 2, 0.25, 0.492),
            ]
        };
        assert_eq!(blocks(close(), vec![]).len(), 1);
        let separated = blocks(close(), vec![0.5]);
        assert_eq!(separated.len(), 3);
        assert_eq!(separated[1], gap);
        assert!(read(b"{}").is_err());
    }
}
