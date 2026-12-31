//! The text of a scanned page with its lines and columns, like `pdftotext -layout` prints it. The text
//! that Tesseract prints has one column after the other, which separates labels from their values.

use regex::Regex;
use std::borrow::Cow;
use std::sync::LazyLock;

struct Word<'a> {
    text: Cow<'a, str>,
    left: f64,
    right: f64,
    top: f64,
    bottom: f64,
}

impl Word<'_> {
    fn middle(&self) -> f64 {
        (self.top + self.bottom) / 2.
    }
}

/// Reads the table of words that Tesseract writes as "tsv". Other text stays as it is.
pub fn arrange(output: &str) -> String {
    let mut rows = output.lines();
    if !rows.next().is_some_and(|head| head.starts_with("level\t")) {
        return output.to_owned();
    }
    // Tesseract finds the lines of each block, also if the page is a little crooked.
    let mut parts: Vec<Vec<Word>> = Vec::new();
    let mut last = None;
    for row in rows {
        let cells: Vec<&str> = row.splitn(12, '\t').collect();
        let (["5", _, block, paragraph, line, ..], Some(text)) = (&cells[..], cells.get(11)) else {
            continue;
        };
        let number = |at: usize| cells[at].parse::<f64>().ok().filter(|n| n.is_finite());
        let (Some(left), Some(top), Some(width), Some(height)) =
            (number(6), number(7), number(8), number(9))
        else {
            continue;
        };
        if text.trim().is_empty() {
            continue;
        }
        let place = (block.to_string(), paragraph.to_string(), line.to_string());
        if last.as_ref() != Some(&place) {
            parts.push(Vec::new());
            last = Some(place);
        }
        parts.last_mut().expect("a line").push(Word {
            text: Cow::Borrowed(text.trim()),
            left,
            right: left + width,
            top,
            bottom: top + height,
        });
    }
    parts.iter_mut().for_each(|line| repair(line));
    let mut sizes: Vec<f64> = (parts.iter().flatten())
        .filter(|word| word.text.chars().count() > 2)
        .map(|word| (word.right - word.left) / word.text.chars().count() as f64)
        .collect();
    sizes.sort_by(f64::total_cmp);
    let letter = sizes.get(sizes.len() / 2).copied().unwrap_or(1.).max(1.);
    let lines = join(parts);
    let start = lines.iter().flatten().map(|word| word.left);
    let start = start.fold(f64::INFINITY, f64::min);
    let mut page = String::new();
    let mut above: Option<(f64, f64)> = None;
    for mut line in lines {
        line.sort_by(|a, b| a.left.total_cmp(&b.left));
        let top = line
            .iter()
            .map(|word| word.top)
            .fold(f64::INFINITY, f64::min);
        let bottom = line.iter().map(|word| word.bottom).fold(0., f64::max);
        // An empty line separates blocks.
        if above.is_some_and(|(last, height)| top - last > 1.2 * height) {
            page.push('\n');
        }
        above = Some((bottom, bottom - top));
        let mut column = 0;
        let mut end: Option<f64> = None;
        for word in line {
            let height = word.bottom - word.top;
            let place = ((word.left - start) / letter).round().max(0.) as usize;
            let spaces = match end {
                // Large letters have large spaces.
                Some(end) if word.left - end < letter.max(0.5 * height) * 1.3 => 1,
                Some(_) => place.saturating_sub(column).max(2),
                None => place,
            };
            let spaces = spaces.min(400);
            page.extend(std::iter::repeat_n(' ', spaces));
            page.push_str(&word.text);
            column += spaces + word.text.chars().count();
            end = Some(word.right);
        }
        page.push('\n');
    }
    page
}

/// German words of labels that Tesseract often reads without their dots. None of them is a word without.
const DOTS: &[(&str, &str)] = &[
    ("fallig", "fällig"),
    ("falliger", "fälliger"),
    ("falligkeit", "fälligkeit"),
    ("falligkeitsdatum", "fälligkeitsdatum"),
    ("spatestens", "spätestens"),
    ("uberweisen", "überweisen"),
    ("uberweisung", "überweisung"),
    ("wahrung", "währung"),
    ("zuzuglich", "zuzüglich"),
    ("ursprungliche", "ursprüngliche"),
    ("rechnungsempfanger", "rechnungsempfänger"),
    ("marz", "märz"),
    ("janner", "jänner"),
];

/// Corrects labels that Tesseract often misreads. Values stay as they were read, except for the check
/// digits of an IBAN, which cannot be letters.
fn repair(line: &mut [Word]) {
    static JOINED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?i:(bill|invoice|due|credit|billing)(number|date|note|period))(:?)$")
            .expect("joined label")
    });
    static CHECK_DIGITS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[A-Z]{2}[0-9O]{2}").expect("start of an IBAN"));
    let mut iban = false;
    for word in line {
        let end = word.text.trim_end_matches([':', '.', ',']).len();
        let key = word.text[..end].to_lowercase();
        if let Some((_, right)) = DOTS.iter().find(|(read, _)| *read == key) {
            let mut fixed = String::new();
            for (read, right) in word.text.chars().zip(right.chars()) {
                if read.is_uppercase() {
                    fixed.extend(right.to_uppercase());
                } else {
                    fixed.push(right);
                }
            }
            fixed.push_str(&word.text[end..]);
            word.text = fixed.into();
        } else if let Some(parts) = JOINED.captures(&word.text) {
            word.text = format!("{} {}{}", &parts[1], &parts[2], &parts[3]).into();
        } else if iban && CHECK_DIGITS.is_match(&word.text) {
            let digits = word.text[2..4].replace('O', "0");
            word.text = format!("{}{digits}{}", &word.text[..2], &word.text[4..]).into();
        }
        iban = key == "iban";
    }
}

/// Joins the parts of a line that are in different blocks, from the top to the bottom.
fn join(mut parts: Vec<Vec<Word>>) -> Vec<Vec<Word>> {
    let middle =
        |words: &[Word]| words.iter().map(Word::middle).sum::<f64>() / words.len().max(1) as f64;
    let height = |words: &[Word]| {
        let mut heights: Vec<f64> = words.iter().map(|word| word.bottom - word.top).collect();
        heights.sort_by(f64::total_cmp);
        heights.get(heights.len() / 2).copied().unwrap_or(0.)
    };
    parts.sort_by(|a, b| middle(a).total_cmp(&middle(b)));
    let mut lines: Vec<Vec<Word>> = Vec::new();
    for part in parts {
        let same = lines.last().is_some_and(|line| {
            let near = height(line).min(height(&part)) * 0.5;
            let apart = |a: &Word, b: &Word| a.right <= b.left || b.right <= a.left;
            // The nearest words count, because a crooked page moves the far ones.
            let gap = |a: &Word| {
                let words = part.iter().min_by(|x, y| {
                    let far = |w: &Word| (w.left - a.left).abs();
                    far(x).total_cmp(&far(y))
                });
                words.map_or(f64::INFINITY, |w| (w.middle() - a.middle()).abs())
            };
            line.iter().all(|a| part.iter().all(|b| apart(a, b)))
                && line.iter().map(gap).fold(f64::INFINITY, f64::min) <= near
        });
        match lines.last_mut().filter(|_| same) {
            Some(line) => line.extend(part),
            None => lines.push(part),
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str =
        "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n";

    fn word(block: u32, line: u32, left: u32, top: u32, text: &str) -> String {
        let width = 20 * text.chars().count();
        format!("5\t1\t{block}\t1\t{line}\t1\t{left}\t{top}\t{width}\t30\t95\t{text}\n")
    }

    #[test]
    fn blocks_beside_each_other_share_their_lines() {
        let words = [
            word(1, 1, 100, 100, "Zu"),
            word(1, 1, 160, 100, "zahlen"),
            word(1, 2, 100, 160, "Datum"),
            // The same lines, a little lower.
            word(2, 1, 900, 108, "120,00"),
            word(2, 1, 1040, 108, "EUR"),
            word(2, 2, 900, 168, "01.12.2026"),
        ];
        let page = arrange(&format!("{HEAD}{}", words.concat()));
        let lines: Vec<_> = page.lines().filter(|line| !line.is_empty()).collect();
        let gap = " ".repeat(31);
        assert_eq!(lines[0], format!("Zu zahlen{gap}120,00 EUR"));
        assert_eq!(lines[1].find("01.12.2026"), lines[0].find("120,00"));
    }

    #[test]
    fn misread_labels_are_corrected_and_values_are_not() {
        let line = |texts: &[&str]| {
            let words = texts.iter().zip(1..);
            let words: String = words
                .map(|(text, at)| word(1, 1, at * 400, 100, text))
                .collect();
            let page = arrange(&format!("{HEAD}{words}"));
            page.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        assert_eq!(line(&["Fallig", "am:"]), "Fällig am:");
        assert_eq!(line(&["FALLIGKEIT:"]), "FÄLLIGKEIT:");
        assert_eq!(line(&["Billnumber", "INV-O1"]), "Bill number INV-O1");
        assert_eq!(line(&["IBAN:", "IEO5", "TEST"]), "IBAN: IE05 TEST");
        assert_eq!(line(&["IBAN", "ÄÖO5"]), "IBAN ÄÖO5");
        assert_eq!(line(&["Nr.", "IEO5"]), "Nr. IEO5");
    }

    #[test]
    fn other_output_stays_as_it_is() {
        assert_eq!(arrange("Zu zahlen\n"), "Zu zahlen\n");
        assert_eq!(arrange(HEAD), "");
        assert_eq!(arrange(&format!("{HEAD}5\t1\tx\n5\n")), "");
    }
}
