//! The text of a scanned page with its lines and columns, like `pdftotext -layout` prints it. The text
//! that Tesseract prints has one column after the other, which separates labels from their values.

use regex::Regex;
use std::borrow::Cow;
use std::sync::LazyLock;

#[derive(Clone)]
struct Word<'a> {
    text: Cow<'a, str>,
    /// How sure Tesseract is, up to 100.
    sure: f64,
    left: f64,
    right: f64,
    top: f64,
    bottom: f64,
}

impl Word<'_> {
    fn middle(&self) -> f64 {
        (self.top + self.bottom) / 2.
    }

    /// Whether it can be a part of a number, such as "1", "-" or "234,00".
    fn number(&self) -> bool {
        !self.text.contains(char::is_alphabetic)
            && (self.text.contains(|c: char| c.is_ascii_digit()) || self.sign())
    }

    fn sign(&self) -> bool {
        matches!(&*self.text, "-" | "–" | "—" | "+")
    }

    fn height(&self) -> f64 {
        self.bottom - self.top
    }

    /// How much higher one word is than the other one, up to 1.
    fn size_ratio(&self, other: &Word) -> f64 {
        self.height().min(other.height()) / self.height().max(other.height())
    }

    /// Whether both words show the same place of the page.
    fn covers(&self, other: &Word) -> bool {
        let wide = self.right.min(other.right) - self.left.max(other.left);
        let high = self.bottom.min(other.bottom) - self.top.max(other.top);
        let area = |word: &Word| (word.right - word.left) * word.height();
        wide > 0. && high > 0. && wide * high > 0.3 * area(self).min(area(other))
    }
}

/// Words that Tesseract found in one line of one block.
type Part<'a> = Vec<Word<'a>>;

const MAX_WORDS: usize = 10_000;
/// The longest page, in bytes, and the last column where a text can start.
const MAX_PAGE: usize = 4 << 20;
const MAX_COLUMN: usize = 1_000;
/// Tesseract finds words with little certainty in photos and lines.
const SURE: f64 = 50.;

/// Reads the tables of words that Tesseract writes as "tsv". `blocks` comes from its search for blocks,
/// which reads titles well and skips photos. `whole` comes from reading the page as one block, which
/// finds amounts that stand alone at the right. Text that is not a table stays as it is.
pub fn arrange(blocks: &str, whole: &str) -> String {
    let Some(mut parts) = parts(blocks) else {
        return blocks.to_owned();
    };
    let more = self::parts(whole).unwrap_or_default();
    let slope = slope(parts.iter().chain(&more));
    add(&mut parts, more);
    if let Some(slope) = slope {
        straighten(&mut parts, slope);
    }
    parts.iter_mut().for_each(|part| repair(part));
    let widths = parts.iter().flatten();
    let widths = widths.filter(|word| word.text.chars().count() > 2);
    let widths = widths.map(|word| (word.right - word.left) / word.text.chars().count() as f64);
    let letter = at_share(widths.collect(), 0.5).unwrap_or(1.).max(1.);
    let lines: Vec<_> = (join(parts, slope.is_some()).into_iter())
        .map(|line| Line::new(line, letter))
        .collect();
    print(&lines, letter)
}

/// The value below which this share of the values is.
fn at_share(mut values: Vec<f64>, share: f64) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    let at = (values.len() as f64 * share) as usize;
    values.get(at).copied()
}

fn parts(output: &str) -> Option<Vec<Part<'_>>> {
    let mut rows = output.lines();
    if !rows.next()?.starts_with("level\t") {
        return None;
    }
    let mut parts: Vec<Part> = Vec::new();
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
        let place = (*block, *paragraph, *line);
        if last != Some(place) {
            parts.push(Vec::new());
            last = Some(place);
        }
        parts.last_mut().expect("a line").push(Word {
            text: Cow::Borrowed(text.trim()),
            sure: number(10).unwrap_or(0.),
            left,
            right: left + width,
            top,
            bottom: top + height,
        });
    }
    Some(parts)
}

/// Adds the words that only the second reading found. Where both found text, the surer one counts.
fn add<'a>(parts: &mut Vec<Part<'a>>, more: Vec<Part<'a>>) {
    let count = |parts: &[Part]| parts.iter().map(Vec::len).sum::<usize>();
    if count(parts).max(count(&more)) > MAX_WORDS {
        return;
    }
    // What a block misread can hide words that the other reading knows for sure.
    let sure: Vec<&Word> = (more.iter().flatten())
        .filter(|word| word.sure >= SURE)
        .collect();
    for part in parts.iter_mut() {
        part.retain(|word| {
            // A "€" is often unsure.
            let kept = word.sure >= SURE || matches!(&*word.text, "€" | "$" | "£");
            kept || !sure.iter().any(|other| other.covers(word))
        });
    }
    let old: Vec<Word> = parts.iter().flatten().cloned().collect();
    let mut places: Vec<Place> = (0..old.len()).map(|at| Place::new(vec![at])).collect();
    // The place of each old word.
    let mut place_of: Vec<usize> = (0..old.len()).collect();
    let mut found = Vec::new();
    for part in more {
        let has_sure = part.iter().any(|word| word.sure >= SURE);
        let mut rest = Vec::new();
        for word in part {
            let same: Vec<usize> = (0..old.len()).filter(|&at| old[at].covers(&word)).collect();
            // One reading can split a text where the other one does not. A line or a photo is no text,
            // and a text is not in two lines.
            let texts = same.iter().map(|&at| &old[at]);
            let top = texts.clone().map(|text| text.top).fold(f64::MIN, f64::max);
            let bottom = texts.map(|text| text.bottom).fold(f64::MAX, f64::min);
            let mut texts =
                (same.iter()).filter(|&&at| bottom > top && old[at].size_ratio(&word) > 1. / 3.);
            if let Some(&first) = texts.next() {
                let place = place_of[first];
                for &at in texts {
                    let other = place_of[at];
                    if other != place {
                        let joined = std::mem::take(&mut places[other]);
                        joined.old.iter().for_each(|&at| place_of[at] = place);
                        places[place].old.extend(joined.old);
                        places[place].new.extend(joined.new);
                    }
                }
                places[place].new.push(word);
            } else if same.is_empty() && (word.sure >= SURE || word.number() && has_sure) {
                // An unsure part of a number stays, so that the rest does not look complete.
                rest.push(word);
            }
        }
        if !rest.is_empty() {
            found.push(rest);
        }
    }
    let mut chosen: Vec<Vec<Word>> = old.iter().map(|word| vec![word.clone()]).collect();
    for place in places.into_iter().filter(|place| !place.new.is_empty()) {
        let first = place.old[0];
        let words: Vec<Word> = place.old.iter().map(|&at| old[at].clone()).collect();
        place.old.iter().for_each(|&at| chosen[at].clear());
        chosen[first] = choose(words, place.new);
    }
    let mut chosen = chosen.into_iter();
    for part in parts.iter_mut() {
        *part = chosen.by_ref().take(part.len()).flatten().collect();
    }
    parts.extend(found);
    parts.retain(|part| !part.is_empty());
}

/// What both readings found at the same place: old words by their number, and new ones.
#[derive(Default)]
struct Place<'a> {
    old: Vec<usize>,
    new: Vec<Word<'a>>,
}

impl Place<'_> {
    fn new(old: Vec<usize>) -> Self {
        Self {
            old,
            new: Vec::new(),
        }
    }
}

/// The surer text of a place. If the other one has other digits, it must be much surer, or its
/// numbers are not sure.
fn choose<'a>(mut old: Vec<Word<'a>>, mut new: Vec<Word<'a>>) -> Vec<Word<'a>> {
    let digits = |words: &mut Vec<Word>| {
        words.sort_by(|a, b| a.left.total_cmp(&b.left));
        let letters = words.iter().flat_map(|word| word.text.chars());
        letters.filter(char::is_ascii_digit).collect::<String>()
    };
    let same = digits(&mut old) == digits(&mut new);
    let sure = |words: &[Word]| {
        // A "€" is often unsure.
        let texts = words
            .iter()
            .filter(|word| word.text.contains(char::is_alphanumeric));
        texts.map(|word| word.sure).fold(100., f64::min)
    };
    let height = |words: &[Word]| words.iter().map(Word::height).fold(0., f64::max);
    let sizes = (height(&old), height(&new));
    let similar = sizes.0.min(sizes.1) > 0.7 * sizes.0.max(sizes.1);
    let (mut words, other) = if similar && sure(&new) > sure(&old) {
        (new, old)
    } else {
        (old, new)
    };
    if !same && (sure(&words) < 75. || sure(&words) < sure(&other) + 10.) {
        let numbers = words
            .iter_mut()
            .filter(|word| word.text.contains(|c: char| c.is_ascii_digit()));
        numbers.for_each(|word| word.sure = 0.);
    }
    words
}

/// How crooked the page is. Without a long line nobody can say.
fn slope<'a, 'b: 'a>(parts: impl Iterator<Item = &'a Part<'b>>) -> Option<f64> {
    let mut slopes: Vec<(f64, f64)> = Vec::new();
    for part in parts {
        // Short words such as "-" are not as high as the line.
        let mut words = part.iter().filter(|word| word.text.chars().count() > 1);
        let Some((first, last)) = words.next().zip(words.next_back()) else {
            continue;
        };
        let far = last.left - first.left;
        if far > 6. * first.height().max(last.height()) {
            slopes.push(((last.middle() - first.middle()) / far, far));
        }
    }
    // The long lines count more.
    slopes.sort_by(|a, b| a.0.total_cmp(&b.0));
    let half = slopes.iter().map(|(_, far)| far).sum::<f64>() / 2.;
    let mut sum = 0.;
    let slope = slopes.iter().find(|(_, far)| {
        sum += far;
        sum >= half
    });
    slope
        .map(|&(slope, _)| slope)
        .filter(|slope| slope.abs() < 0.2)
}

fn straighten(parts: &mut [Part], slope: f64) {
    for word in parts.iter_mut().flatten() {
        let (down, right) = (slope * word.left, slope * word.middle());
        word.top -= down;
        word.bottom -= down;
        word.left += right;
        word.right += right;
    }
}

/// Whether there is a wide gap in front of the word. Large letters have large spaces.
fn gap(end: f64, word: &Word, letter: f64) -> bool {
    word.left - end >= letter.max(0.5 * word.height()) * 1.3
}

/// Replaces the digits of numbers that Tesseract is not sure about, so that nobody takes them for a
/// value. A number can have several words, such as "- 1 234,00".
fn hide_unsure(words: &mut [Word], letter: f64) {
    static IBAN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[A-Z]{2}\d{2}").expect("start of an IBAN"));
    let hide = |word: &mut Word| {
        let hidden = word.text.replace(|c: char| c.is_ascii_digit(), "?");
        word.text = hidden.into();
    };
    let mut at = 0;
    while at < words.len() {
        if !words[at].number() {
            // An IBAN has its own check.
            if words[at].sure < SURE && !IBAN.is_match(&words[at].text) {
                hide(&mut words[at]);
            }
            at += 1;
            continue;
        }
        let start = at;
        at += 1;
        while at < words.len()
            && words[at].number()
            && !gap(words[at - 1].right, &words[at], letter)
        {
            at += 1;
        }
        let iban = start > 0 && IBAN.is_match(&words[start - 1].text);
        // The "-" between two dates is not a sign.
        let unsure =
            |(place, word): (usize, &Word)| word.sure < SURE && (place == 0 || !word.sign());
        if !iban && words[start..at].iter().enumerate().any(unsure) {
            words[start..at].iter_mut().for_each(hide);
        }
    }
}

/// Words that belong together, with a wide gap before the next ones.
struct Cell {
    left: f64,
    text: String,
    letters: usize,
}

struct Line {
    top: f64,
    bottom: f64,
    cells: Vec<Cell>,
    /// How wide the letters of its longer cells are.
    widths: Vec<f64>,
}

impl Line {
    fn new(mut words: Vec<Word>, letter: f64) -> Self {
        words.sort_by(|a, b| a.left.total_cmp(&b.left));
        hide_unsure(&mut words, letter);
        let tops = words.iter().map(|word| word.top);
        let bottoms = words.iter().map(|word| word.bottom);
        let (top, bottom) = (
            tops.fold(f64::INFINITY, f64::min),
            bottoms.fold(f64::NEG_INFINITY, f64::max),
        );
        let mut cells: Vec<Cell> = Vec::new();
        let mut widths = Vec::new();
        let mut end = f64::NEG_INFINITY;
        for word in words {
            let letters = word.text.chars().count();
            if !gap(end, &word, letter) {
                let cell = cells.last_mut().expect("a cell before the space");
                cell.text.push(' ');
                cell.text.push_str(&word.text);
                cell.letters += letters + 1;
            } else {
                cells.push(Cell {
                    left: word.left,
                    text: word.text.into_owned(),
                    letters,
                });
            }
            end = word.right;
            let cell = cells.last().expect("a cell");
            if cell.letters > 3 {
                widths.push((end - cell.left) / cell.letters as f64);
            }
        }
        Self {
            top,
            bottom,
            cells,
            widths,
        }
    }
}

fn print(lines: &[Line], letter: f64) -> String {
    let start = lines.iter().flat_map(|line| &line.cells);
    let start = start.map(|cell| cell.left).fold(f64::INFINITY, f64::min);
    // Small print needs more columns, or it would push the texts behind it to the right.
    let widths = lines.iter().flat_map(|line| line.widths.iter().copied());
    let narrow = at_share(widths.collect(), 0.1).unwrap_or(letter);
    let narrow = narrow.clamp(letter / 2., letter);
    let place = |left: f64| (((left - start) / narrow).round().max(0.) as usize).min(MAX_COLUMN);

    // Texts below each other start in the same column. If a text needs more space than it has, everything
    // at its right moves, in all lines.
    let mut cells: Vec<(usize, usize)> = (0..lines.len())
        .flat_map(|line| (0..lines[line].cells.len()).map(move |cell| (line, cell)))
        .collect();
    let left = |&(line, cell): &(usize, usize)| lines[line].cells[cell].left;
    cells.sort_by(|a, b| left(a).total_cmp(&left(b)));
    let mut columns: Vec<Vec<usize>> = lines.iter().map(|_| Vec::new()).collect();
    let mut moved = 0;
    let mut at = 0;
    while at < cells.len() {
        let first = left(&cells[at]);
        let group = cells[at..].partition_point(|cell| left(cell) <= first + narrow);
        let group = &cells[at..at + group.max(1)];
        for &(line, cell) in group {
            if let Some(before) = cell.checked_sub(1).filter(|&at| at < columns[line].len()) {
                let free = columns[line][before] + lines[line].cells[before].letters + 2;
                moved = moved.max(free.saturating_sub(place(left(&(line, cell)))));
            }
        }
        for &(line, cell) in group {
            let end = columns[line]
                .last()
                .zip(lines[line].cells.get(cell.wrapping_sub(1)));
            let end = end.map_or(0, |(column, cell)| column + cell.letters + 2);
            columns[line].push((place(left(&(line, cell))) + moved).max(end));
        }
        at += group.len();
    }

    let mut page = String::new();
    let mut above: Option<&Line> = None;
    for (line, columns) in lines.iter().zip(columns) {
        // An empty line separates blocks.
        if above.is_some_and(|above| line.top - above.bottom > 1.2 * (above.bottom - above.top)) {
            page.push('\n');
        }
        above = Some(line);
        let mut end = 0;
        for (cell, column) in line.cells.iter().zip(columns) {
            page.extend(std::iter::repeat_n(' ', column - end));
            page.push_str(&cell.text);
            end = column + cell.letters;
            if page.len() > MAX_PAGE {
                return page;
            }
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
    ("zuzuglich", "zuzüglich"),
    ("ursprungliche", "ursprüngliche"),
    ("rechnungsempfanger", "rechnungsempfänger"),
];

/// These are also names, so they need a day in front or a year behind.
const MONTHS: &[(&str, &str)] = &[("marz", "märz"), ("janner", "jänner")];

/// Corrects labels that Tesseract often misreads. Values stay as they were read, except for the check
/// digits of an IBAN, which cannot be letters.
fn repair(line: &mut [Word]) {
    static JOINED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?i:(bill|invoice|due|credit|billing)(number|date|note|period))(:?)$")
            .expect("joined label")
    });
    static CHECK_DIGITS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[A-Z]{2}[0-9O]{2}").expect("start of an IBAN"));
    static DAY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{1,2}\.$").expect("day"));
    static YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^20\d\d\b").expect("year"));
    let mut iban = false;
    for at in 0..line.len() {
        let in_date = at > 0 && DAY.is_match(&line[at - 1].text)
            || line
                .get(at + 1)
                .is_some_and(|next| YEAR.is_match(&next.text));
        let word = &mut line[at];
        let end = word.text.trim_end_matches([':', '.', ',']).len();
        let key = word.text[..end].to_lowercase();
        if let Some((_, right)) =
            (DOTS.iter().chain(MONTHS.iter().filter(|_| in_date))).find(|(read, _)| *read == key)
        {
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
fn join(mut parts: Vec<Part>, straight: bool) -> Vec<Part> {
    let share = |words: &[Word], of: fn(&Word) -> f64| {
        at_share(words.iter().map(of).collect(), 0.5).unwrap_or_default()
    };
    let place = |words: &[Word]| {
        (
            share(words, |word| word.middle()),
            share(words, |word| word.height()),
        )
    };
    parts.sort_by(|a, b| place(a).0.total_cmp(&place(b).0));
    let mut lines: Vec<Part> = Vec::new();
    // The middle and height of the last line.
    let mut last = (0., 0.);
    for part in parts {
        let (middle, height) = place(&part);
        let gap = |a: &Word, b: &Word| (a.left - b.right).max(b.left - a.right);
        let same = lines.last().is_some_and(|line| {
            let gaps = line
                .iter()
                .flat_map(|a| part.iter().map(move |b| gap(a, b)));
            let nearest = gaps.fold(f64::INFINITY, f64::min);
            // On a crooked page, texts far from each other are not at the same height.
            nearest >= 0.
                && (straight || nearest < 6. * height)
                && (middle - last.0).abs() <= 0.5 * height.min(last.1)
        });
        match lines.last_mut().filter(|_| same) {
            Some(line) => line.extend(part),
            None => {
                lines.push(part);
                last = (middle, height);
            }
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
        // The other reading shows that the page is straight.
        let whole = [word(1, 1, 100, 100, "Zu"), word(1, 1, 900, 100, "120,00")];
        let page = arrange(
            &format!("{HEAD}{}", words.concat()),
            &format!("{HEAD}{}", whole.concat()),
        );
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
            let page = arrange(&format!("{HEAD}{words}"), "");
            page.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        assert_eq!(line(&["Fallig", "am:"]), "Fällig am:");
        assert_eq!(line(&["FALLIGKEIT:"]), "FÄLLIGKEIT:");
        assert_eq!(line(&["Billnumber", "INV-O1"]), "Bill number INV-O1");
        assert_eq!(line(&["IBAN:", "IEO5", "TEST"]), "IBAN: IE05 TEST");
        assert_eq!(line(&["IBAN", "ÄÖO5"]), "IBAN ÄÖO5");
        assert_eq!(line(&["Nr.", "IEO5"]), "Nr. IEO5");
        assert_eq!(line(&["1.", "Marz", "2026"]), "1. März 2026");
        assert_eq!(line(&["Marz", "GmbH"]), "Marz GmbH");
    }

    #[test]
    fn other_output_stays_as_it_is() {
        assert_eq!(arrange("Zu zahlen\n", ""), "Zu zahlen\n");
        assert_eq!(arrange(HEAD, ""), "");
        assert_eq!(arrange(&format!("{HEAD}5\t1\tx\n5\n"), ""), "");
    }

    /// A word in its own line, with the size of its letters.
    fn sized(line: u32, left: u32, top: u32, size: u32, sure: u32, text: &str) -> String {
        let width = size / 2 * text.chars().count() as u32;
        format!("5\t1\t1\t1\t{line}\t1\t{left}\t{top}\t{width}\t{size}\t{sure}\t{text}\n")
    }

    #[test]
    fn small_labels_stay_above_their_values() {
        let labels = [
            (200, "Fälligkeitsdatum"),
            (446, "Zahlungsreferenz"),
            (709, "Rechnungsdatum"),
            (974, "Bestelldatum"),
        ];
        let values = [(446, "77120"), (709, "01.12.2026"), (974, "20.11.2026")];
        let labels = labels.map(|(left, text)| sized(1, left, 100, 30, 90, text));
        let values = values.map(|(left, text)| sized(2, left, 150, 42, 90, text));
        let page = arrange(&format!("{HEAD}{}{}", labels.concat(), values.concat()), "");
        let (labels, values) = page.split_once('\n').unwrap();
        let place = |line: &str, text| line[..line.find(text).unwrap()].chars().count();
        for (label, value) in [
            ("Zahlungsreferenz", "77120"),
            ("Rechnungsdatum", "01.12.2026"),
            ("Bestelldatum", "20.11.2026"),
        ] {
            assert_eq!(place(labels, label), place(values, value), "{page}");
        }
    }

    #[test]
    fn a_crooked_page_keeps_its_lines() {
        // Two degrees clockwise: 1300 dots to the right are 45 dots lower.
        let turned = |left: u32| left * 35 / 1000;
        let long =
            (0..6).map(|n| sized(9, 100 + 250 * n, 900 + turned(250 * n), 42, 90, "Leistung"));
        let words = [
            sized(1, 1400, 100 + turned(1300), 42, 90, "01.12.2026"),
            sized(2, 100, 160, 42, 90, "Skonto"),
            sized(3, 100, 220, 42, 90, "Fristende"),
            sized(4, 1400, 220 + turned(1300), 42, 90, "15.12.2026"),
        ];
        let words = words.concat() + &long.collect::<String>();
        let page = arrange(&format!("{HEAD}{words}"), "");
        let line = |text| page.lines().find(|line| line.contains(text)).unwrap();
        assert!(line("Fristende").contains("15.12.2026"), "{page}");
        assert_eq!(line("Skonto").trim(), "Skonto");
        assert_eq!(line("01.12.2026").trim(), "01.12.2026");
    }

    #[test]
    fn the_second_reading_adds_what_the_first_one_missed() {
        let first = [
            sized(1, 100, 100, 100, 95, "Gutschrift"),
            sized(2, 100, 300, 40, 95, "Gesamt"),
            sized(3, 100, 400, 40, 60, "33.79"),
            sized(4, 100, 500, 40, 20, "ge"),
        ];
        let second = [
            sized(1, 100, 100, 100, 30, "(3"),
            sized(1, 250, 100, 100, 96, "UTSCH"),
            sized(2, 100, 300, 40, 80, "Gesarnt"),
            sized(2, 900, 300, 40, 90, "12,00"),
            sized(3, 100, 400, 40, 90, "53.79"),
            sized(4, 100, 500, 40, 90, "Summe"),
            sized(5, 100, 600, 40, 10, "~|"),
        ];
        let page = arrange(
            &format!("{HEAD}{}", first.concat()),
            &format!("{HEAD}{}", second.concat()),
        );
        let words: Vec<_> = page.split_whitespace().collect();
        assert_eq!(words, ["Gutschrift", "Gesamt", "12,00", "53.79", "Summe"]);
    }

    #[test]
    fn numbers_that_are_not_sure_are_hidden() {
        let first = [
            sized(1, 100, 100, 40, 95, "Gesamt"),
            sized(1, 900, 100, 40, 90, "234,00"),
            sized(2, 100, 200, 40, 95, "Netto"),
            sized(2, 900, 200, 40, 8, "2118198"),
            sized(3, 100, 300, 40, 95, "Nr."),
            sized(3, 180, 300, 40, 95, "4711"),
        ];
        // Only the second reading sees the "1" of "1 234,00".
        let second = [
            sized(1, 100, 100, 40, 95, "Gesamt"),
            sized(1, 870, 100, 40, 20, "1"),
            sized(1, 900, 100, 40, 80, "234,00"),
            sized(2, 900, 200, 40, 0, "2113158"),
        ];
        let page = arrange(
            &format!("{HEAD}{}", first.concat()),
            &format!("{HEAD}{}", second.concat()),
        );
        let words: Vec<_> = page.split_whitespace().collect();
        let expected = ["Gesamt", "?", "???,??", "Netto", "???????", "Nr.", "4711"];
        assert_eq!(words, expected);
    }

    #[test]
    fn the_surer_reading_counts_if_it_splits_the_text_in_another_way() {
        let read = |first: &[String], second: &[String]| {
            let table = |words: &[String]| format!("{HEAD}{}", words.concat());
            let page = arrange(&table(first), &table(second));
            page.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let joined = |sure| [sized(1, 100, 100, 40, sure, "2.371,08€")];
        let split = |sure| {
            let amount = sized(1, 100, 100, 40, sure, "2.377,08");
            [amount, sized(1, 262, 100, 40, 30, "€")]
        };
        assert_eq!(read(&joined(74), &split(95)), "2.377,08 €");
        assert_eq!(read(&split(95), &joined(74)), "2.377,08 €");
        // Nobody can say which one is right.
        assert_eq!(read(&joined(92), &split(95)), "?.???,?? €");
        let other = [sized(1, 100, 100, 40, 20, "Z,2g")];
        let amount = |sure| [sized(1, 100, 100, 40, sure, "22907")];
        assert_eq!(read(&amount(61), &other), "?????");
        assert_eq!(read(&amount(90), &other), "22907");
        assert_eq!(read(&amount(61), &[]), "22907");
    }

    #[test]
    fn a_tall_mark_does_not_join_two_lines() {
        let first = [
            sized(1, 100, 100, 40, 95, "Netto"),
            sized(1, 900, 100, 40, 95, "600,00"),
            sized(2, 100, 160, 40, 95, "Gesamt"),
            sized(2, 900, 160, 40, 95, "720,00"),
        ];
        let mark = sized(1, 900, 100, 100, 20, "E");
        let page = arrange(
            &format!("{HEAD}{}", first.concat()),
            &format!("{HEAD}{mark}"),
        );
        let words: Vec<_> = page.split_whitespace().collect();
        assert_eq!(words, ["Netto", "600,00", "Gesamt", "720,00"]);
    }
}
