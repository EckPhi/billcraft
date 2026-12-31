//! Reads PDFs with the programs on this computer, for OCR plugins that send nothing. The plugin
//! gets the words with their places, and finds out which of them belong together.
use super::plugin::Answer;
use super::{layout, plugin, worker, Analysis, Setup};
use crate::pdf_text::{has_text, ocr_page, RunError, Tools};
use anyhow::{anyhow, bail, ensure, Result};
use regex::Regex;
use serde::Serialize;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

const TIME: Duration = Duration::from_secs(200);
/// For one page that a person looks at.
const PAGE_TIME: Duration = Duration::from_secs(45);
/// What Poppler may write for a PDF of 20 pages, in bytes. A page of text needs about 50 KiB.
const MAX_OUTPUT: u64 = 16 << 20;
const MAX_WORDS: usize = 100_000;
/// Images that cover more of the page than this can contain a payment slip. Logos and QR codes
/// are smaller.
const MIN_IMAGE_SHARE: f64 = 0.1;

#[derive(Debug, Serialize)]
struct Page {
    page: u32,
    words: Vec<Word>,
    /// In square points, to compare it with the images on the page.
    #[serde(skip)]
    area: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct Word {
    pub text: String,
    /// Numbers the lines of a page as the program saw them.
    pub line: usize,
    /// Left, top, right and bottom as shares of the page.
    pub region: [f64; 4],
}

/// What is missing on this computer, for the settings.
pub async fn problem(tools: &Tools) -> Option<String> {
    let missing = |names: &[&str]| names.iter().any(|name| tools.find(name).is_none());
    if missing(&["pdfinfo", "pdftotext", "pdftoppm", "pdfimages"]) {
        return Some("Poppler is not installed, so BillCraft cannot read any PDF".into());
    }
    if missing(&["tesseract"]) {
        return Some("Tesseract is not installed, so BillCraft cannot read scans".into());
    }
    let absent = match tools.missing_languages(Duration::from_secs(5)).await {
        Ok(absent) => absent,
        Err(RunError::Missing) => return Some("Tesseract is not installed".into()),
        Err(RunError::Failed(message)) => {
            return Some(format!(
                "Tesseract does not work, so scans may not be read. {message}"
            ));
        }
    };
    (!absent.is_empty()).then(|| {
        format!(
            "Tesseract has no language data for {}, so scans are read worse or not at all",
            absent.join(" and ")
        )
    })
}

pub async fn recognize(pdf: &[u8], pages: u32, setup: &Setup) -> Result<Analysis> {
    recognize_with(&worker::tools(), pdf, pages, setup).await
}

async fn recognize_with(tools: &Tools, pdf: &[u8], pages: u32, setup: &Setup) -> Result<Analysis> {
    let (found, unread) = read(pdf, pages, tools).await?;
    let installed = setup.installed()?.clone();
    let values = setup.values();
    let answer = tokio::task::spawn_blocking(move || {
        let plugin = installed.load()?;
        plugin.read(&values, &json!({ "pages": found }))
    });
    let mut reading: plugin::Reading = match answer.await?? {
        Answer::Reading(reading) => reading,
        Answer::Failed(message) => bail!("{message}"),
        Answer::Pending => bail!("The plugin did not read the PDF"),
    };
    ensure!(
        reading.fields.is_none(),
        "The plugin returned fields, but only its text can be checked"
    );
    reading.model = format!("{}:{}", setup.settings.plugin, reading.model);
    // An unread page can contradict the others, so BillCraft must know this before it suggests anything.
    reading.uncertain |= !unread.is_empty();
    let mut analysis = layout::interpret(reading, pages)?;
    analysis.warnings.extend(unread);
    Ok(analysis)
}

/// The words of all pages, and why some pages could not be read.
async fn read(pdf: &[u8], pages: u32, tools: &Tools) -> Result<(Vec<Page>, Vec<String>)> {
    let started = Instant::now();
    let left = || TIME.saturating_sub(started.elapsed());
    let dir = tempfile::tempdir()?;
    let input = dir.path().join("input.pdf");
    tokio::fs::write(&input, pdf).await?;
    let input = input.to_string_lossy();

    let args = ["-bbox-layout", "-enc", "UTF-8", &input, "-"];
    let text = match tools
        .run_up_to("pdftotext", &args, left(), MAX_OUTPUT)
        .await
    {
        Ok(output) => String::from_utf8(output)
            .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned()),
        Err(RunError::Missing) => bail!("Install Poppler to read PDFs"),
        Err(RunError::Failed(message)) => bail!("{message}"),
    };
    let mut found = embedded(&text);
    drop(text);
    ensure!(
        found.len() == pages as usize,
        "Poppler did not read all pages"
    );
    let mut unread = Vec::new();
    let args = ["-list", input.as_ref()];
    let images = match tools
        .run_up_to("pdfimages", &args, left(), MAX_OUTPUT)
        .await
    {
        Ok(output) => image_areas(&String::from_utf8_lossy(&output)),
        Err(_) => {
            unread.push("BillCraft could not check the PDF for images with text.".into());
            BTreeMap::new()
        }
    };
    let mut total: usize = found.iter().map(|page| page.words.len()).sum();
    let mut languages = None;
    for page in &mut found {
        ensure!(total <= MAX_WORDS, "The PDF has too much text");
        let words: Vec<_> = page.words.iter().map(|word| word.text.as_str()).collect();
        let text = has_text(&words.join(" "));
        let image = images.get(&page.page).copied().unwrap_or(0.);
        if text && image < MIN_IMAGE_SHARE * page.area {
            continue;
        }
        if languages.is_none() {
            languages = Some(tools.ocr_languages(left()).await);
        }
        let number = page.page;
        let result = match languages.as_ref().and_then(Option::as_deref) {
            Some(languages) => {
                let page = number as usize;
                ocr_page(tools, &input, dir.path(), page, languages, left(), &["tsv"]).await
            }
            None => Err(RunError::Missing),
        };
        match result {
            Ok(output) => {
                let words = recognized(&output);
                total += words.len();
                if words.is_empty() && !page.words.is_empty() {
                    // The image shows the text of the PDF as well, so Tesseract must find some.
                    unread.push(format!("Tesseract found no text on page {number}."));
                } else {
                    if !add_from_images(&mut page.words, words) {
                        unread.push(format!(
                            "Page {number} has rows that are partly text and partly an image. BillCraft suggests nothing from this page."
                        ));
                    }
                }
            }
            Err(RunError::Missing) => unread.push(format!(
                "Page {number} is a scan or has a large image. Install Tesseract with its language data ({}) to read it.",
                tools.languages
            )),
            Err(RunError::Failed(message)) => {
                unread.push(format!("Page {number} could not be read: {message}."));
            }
        }
    }
    ensure!(total <= MAX_WORDS, "The PDF has too much text");
    Ok((found, unread))
}

/// The words of one page.
pub(super) struct PageWords {
    pub words: Vec<Word>,
    /// Tesseract read some of them.
    pub ocr: bool,
    /// Why a scan has no words.
    pub problem: Option<String>,
}

/// The words of one page for a person who picks values from it. A person checks each value, so
/// unlike `read`, this keeps the text of a page that is partly an image.
pub(super) async fn page_words(tools: &Tools, pdf: &[u8], page: u32) -> Result<PageWords> {
    let started = Instant::now();
    let left = || PAGE_TIME.saturating_sub(started.elapsed());
    let dir = tempfile::tempdir()?;
    let input = dir.path().join("input.pdf");
    tokio::fs::write(&input, pdf).await?;
    let input = input.to_string_lossy();
    let number = page.to_string();
    let failed = |error, program: &str| match error {
        RunError::Missing => format!("Install {program} to pick values from this page."),
        RunError::Failed(message) => format!("{message}."),
    };
    let found = |words, ocr, problem| PageWords {
        words,
        ocr,
        problem,
    };

    let args = [
        "-bbox-layout",
        "-enc",
        "UTF-8",
        "-f",
        &number,
        "-l",
        &number,
        &input,
        "-",
    ];
    let text = tools
        .run_up_to("pdftotext", &args, left(), MAX_OUTPUT)
        .await
        .map_err(|error| anyhow!(failed(error, "Poppler")))?;
    let turned = turned(tools, &input, page, left()).await;
    let read = one_page(&String::from_utf8_lossy(&text), turned);
    let Some(Page {
        mut words, area, ..
    }) = read
    else {
        bail!("Poppler did not read the page");
    };
    ensure!(words.len() <= MAX_WORDS, "The page has too much text");
    let text: Vec<_> = words.iter().map(|word| word.text.as_str()).collect();
    let has_text = has_text(&text.join(" "));
    if has_text {
        let args = ["-list", "-f", &number, "-l", &number, input.as_ref()];
        let images = tools
            .run_up_to("pdfimages", &args, left(), MAX_OUTPUT)
            .await
            .map(|list| image_areas(&String::from_utf8_lossy(&list)))
            .unwrap_or_default();
        if images.get(&page).copied().unwrap_or(0.) < MIN_IMAGE_SHARE * area {
            return Ok(found(words, false, None));
        }
    }
    let recognized_words = match tools.ocr_languages(left()).await {
        Some(languages) => ocr_page(
            tools,
            &input,
            dir.path(),
            page as usize,
            &languages,
            left(),
            &["tsv"],
        )
        .await
        .map(|output| recognized(&output)),
        None => Err(RunError::Missing),
    };
    match recognized_words {
        Ok(new) => {
            ensure!(new.len() <= MAX_WORDS, "The page has too much text");
            let before = words.clone();
            if !add_from_images(&mut words, new) {
                words = before;
                return Ok(found(words, false, None));
            }
            let read = words.len() > before.len();
            Ok(found(words, read, None))
        }
        // The text of the page is still useful without the text in its images.
        Err(_) if has_text => Ok(found(words, false, None)),
        Err(error) => {
            let problem = failed(error, "Tesseract with its language data");
            Ok(found(words, false, Some(problem)))
        }
    }
}

/// Adds the lines that only images contain. The PDF has the exact text of the others. Whether text
/// and an image at the same height fit together is not certain, and such a row can also be the
/// heading of another form. So nothing on a page with such a row is used, and the result is false.
fn add_from_images(words: &mut Vec<Word>, recognized: Vec<Word>) -> bool {
    // How much of the width of a word another one covers.
    let covered = |word: &Word, other: &Word| {
        let ([a, b, c, d], [left, top, right, bottom]) = (word.region, other.region);
        let width = (c.min(right) - a.max(left)).max(0.);
        if b < bottom && top < d {
            width / (c - a)
        } else {
            0.
        }
    };
    let same_height = |word: &Word, other: &Word| {
        let ([_, a, _, b], [_, top, _, bottom]) = (word.region, other.region);
        b.min(bottom) - a.max(top) > 0.5 * (b - a).min(bottom - top)
    };
    let mut known = BTreeSet::new();
    let mut mixed = false;
    for line in recognized.chunk_by(|a, b| a.line == b.line) {
        let touched = |word: &Word| -> f64 { words.iter().map(|other| covered(word, other)).sum() };
        let any_known = line.iter().any(|word| touched(word) > 0.);
        if any_known {
            known.insert(line[0].line);
        }
        // Tesseract can read a label and a value next to it as one word.
        mixed |= line
            .iter()
            .filter(|word| word.text.contains(char::is_alphanumeric) && touched(word) < 0.7)
            .any(|word| any_known || words.iter().any(|other| same_height(word, other)));
    }
    if mixed {
        words.clear();
        return false;
    }
    let first = words.iter().map(|word| word.line + 1).max().unwrap_or(0);
    let new = recognized
        .into_iter()
        .filter(|word| !known.contains(&word.line));
    words.extend(new.map(|word| Word {
        line: first + word.line,
        ..word
    }));
    true
}

/// The area of all images on each page in square points, from the table of `pdfimages -list`.
fn image_areas(list: &str) -> BTreeMap<u32, f64> {
    let mut areas = BTreeMap::new();
    for row in list.lines().skip(2) {
        let columns: Vec<&str> = row.split_whitespace().collect();
        // The object can be missing, so the resolution is counted from the end.
        let [page, _, "image" | "stencil", width, height, .., x, y, _, _] = columns[..] else {
            continue;
        };
        let numbers = [width, height, x, y].map(|value| value.parse::<f64>().unwrap_or(0.));
        let [width, height, x, y] = numbers;
        if let (Ok(page), true) = (page.parse(), x > 0. && y > 0.) {
            *areas.entry(page).or_default() += (width / x * 72.) * (height / y * 72.);
        }
    }
    areas
}

/// Reads the XHTML of `pdftotext -bbox-layout`.
fn embedded(text: &str) -> Vec<Page> {
    static TAG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r#"<page width="([\d.]+)" height="([\d.]+)"|(<line )"#,
            r#"|<word xMin="([-\d.]+)" yMin="([-\d.]+)" xMax="([-\d.]+)" yMax="([-\d.]+)">([^<]*)<"#
        ))
        .expect("valid pattern")
    });
    let mut pages: Vec<Page> = Vec::new();
    let (mut size, mut line) = ((0., 0.), 0);
    for tag in TAG.captures_iter(text) {
        let number = |index: usize| tag[index].parse::<f64>().unwrap_or(0.);
        if tag.get(1).is_some() {
            size = (number(1), number(2));
            pages.push(Page {
                page: pages.len() as u32 + 1,
                words: Vec::new(),
                area: size.0 * size.1,
            });
        } else if tag.get(3).is_some() {
            line += 1;
        } else if let Some(page) = pages.last_mut() {
            let edges = [number(4), number(5), number(6), number(7)];
            if let Some(region) = region(edges, size) {
                page.words.push(Word {
                    text: unescape(&tag[8]),
                    line,
                    region,
                });
            }
        }
    }
    pages
}

/// Where a line of the PDF text is on its page. There is no answer if the page prints it twice.
pub async fn place(pdf: &[u8], page: u32, quote: &str) -> Option<[f64; 4]> {
    let dir = tempfile::tempdir().ok()?;
    let input = dir.path().join("input.pdf");
    tokio::fs::write(&input, pdf).await.ok()?;
    let (input, number) = (input.to_string_lossy(), page.to_string());
    let args = [
        "-bbox-layout",
        "-enc",
        "UTF-8",
        "-f",
        &number,
        "-l",
        &number,
        &input,
        "-",
    ];
    let tools = worker::tools();
    let time = Duration::from_secs(10);
    let output = tools
        .run_up_to("pdftotext", &args, time, MAX_OUTPUT)
        .await
        .ok()?;
    let turned = turned(&tools, &input, page, time).await;
    let mut page = one_page(&String::from_utf8_lossy(&output), turned)?;
    find(&mut page.words, quote)
}

/// Whether the page is shown turned by a quarter. Poppler then gives the places of the words on the
/// turned page, but its size before that.
async fn turned(tools: &Tools, input: &str, page: u32, time: Duration) -> bool {
    let number = page.to_string();
    let args = ["-f", &number, "-l", &number, input];
    let Ok(info) = tools.run_up_to("pdfinfo", &args, time, MAX_OUTPUT).await else {
        return false;
    };
    let info = String::from_utf8_lossy(&info);
    let turn = info.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        (name.starts_with("Page ") && name.ends_with(" rot")).then(|| value.trim())
    });
    matches!(turn, Some("90" | "270"))
}

/// The output of Poppler for a single page.
fn one_page(text: &str, turned: bool) -> Option<Page> {
    static SIZE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"<page width="([\d.]+)" height="([\d.]+)""#).expect("valid pattern")
    });
    if turned {
        let text = SIZE.replace(text, r#"<page width="$2" height="$1""#);
        return embedded(&text).pop();
    }
    embedded(text).pop()
}

/// Compares without spaces, because a quote keeps the columns of its line apart with them.
fn find(words: &mut [Word], quote: &str) -> Option<[f64; 4]> {
    let compact = |text: &str| -> String { text.split_whitespace().collect() };
    let quote = compact(quote);
    if quote.is_empty() || words.len() > MAX_WORDS {
        return None;
    }
    // Poppler can put the label and the value of a row into different blocks.
    let middle = |word: &Word| (word.region[1] + word.region[3]) / 2.;
    words.sort_by(|a, b| middle(a).total_cmp(&middle(b)));
    let mut row = 0;
    let mut bottom = f64::NEG_INFINITY;
    for word in words.iter_mut() {
        if middle(word) > bottom {
            row += 1;
            bottom = word.region[3];
        }
        word.line = row;
    }
    words.sort_by(|a, b| {
        a.line
            .cmp(&b.line)
            .then(a.region[0].total_cmp(&b.region[0]))
    });
    let mut text = String::new();
    let mut ends = Vec::with_capacity(words.len());
    for word in words.iter() {
        text += &compact(&word.text);
        ends.push(text.len());
    }
    let mut found = text.match_indices(&quote);
    let (start, _) = found.next()?;
    if found.next().is_some() {
        return None;
    }
    let first = ends.partition_point(|end| *end <= start);
    let last = ends.partition_point(|end| *end < start + quote.len());
    words[first..=last]
        .iter()
        .map(|word| word.region)
        .reduce(|a, b| {
            [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ]
        })
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

/// Reads the table that Tesseract writes for one page.
fn recognized(output: &str) -> Vec<Word> {
    let mut words = Vec::new();
    let (mut size, mut line) = ((0., 0.), 0);
    for row in output.lines() {
        let columns: Vec<&str> = row.splitn(12, '\t').collect();
        let [level, _, _, _, _, _, left, top, width, height, _, text] = columns[..] else {
            continue;
        };
        let numbers = [left, top, width, height].map(|value| value.parse::<f64>());
        let [Ok(left), Ok(top), Ok(width), Ok(height)] = numbers else {
            continue;
        };
        match level {
            "1" => size = (width, height),
            "4" => line += 1,
            "5" if !text.trim().is_empty() => {
                let edges = [left, top, left + width, top + height];
                words.extend(region(edges, size).map(|region| Word {
                    text: text.trim().into(),
                    line,
                    region,
                }));
            }
            _ => {}
        }
    }
    words
}

/// Text outside of the page is not visible.
fn region(edges: [f64; 4], (width, height): (f64, f64)) -> Option<[f64; 4]> {
    let [left, top, right, bottom] = edges;
    let points = [(left, top), (right, bottom)];
    layout::bounds(&points, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_words_keep_their_line_and_place() {
        let pages = embedded(concat!(
            r#"<page width="100.0" height="200.0"><flow><block><line xMin="1">"#,
            r#"<word xMin="10.0" yMin="20.0" xMax="30.0" yMax="40.0">A&amp;lt;</word>"#,
            r#"<word xMin="-90.0" yMin="20.0" xMax="-30.0" yMax="40.0">hidden</word></line>"#,
            r#"<line xMin="1"><word xMin="10.0" yMin="50.0" xMax="30.0" yMax="60.0">B</word></line>"#,
            r#"</block></flow></page><page width="100.0" height="200.0"></page>"#
        ));
        assert_eq!((pages.len(), pages[1].page), (2, 2));
        let word = |text: &str, line, region| Word {
            text: text.into(),
            line,
            region,
        };
        assert_eq!(
            pages[0].words,
            [
                word("A&lt;", 1, [0.1, 0.1, 0.3, 0.2]),
                word("B", 2, [0.1, 0.25, 0.3, 0.3])
            ]
        );
    }

    #[test]
    fn a_quote_is_found_across_the_columns_of_its_row() {
        let word = |text: &str, line, left, top| Word {
            text: text.into(),
            line,
            region: [left, top, left + 0.1, top + 0.02],
        };
        // The values are in a block of their own, slightly lower than their labels.
        let mut words = vec![
            word("Datum", 1, 0.1, 0.1),
            word("Betrag", 2, 0.1, 0.2),
            word("Summe", 3, 0.1, 0.3),
            word("03.12.2026", 4, 0.6, 0.101),
            word("342,00", 5, 0.6, 0.201),
            word("342,00", 6, 0.6, 0.301),
        ];
        let place = find(&mut words, "Datum          03.12.2026").unwrap();
        assert_eq!(
            place.map(|edge| (edge * 1000.).round()),
            [100., 100., 700., 121.]
        );
        assert!(find(&mut words, "Betrag 342,00").is_some());
        assert!(find(&mut words, "342,00").is_none(), "printed twice");
        assert!(find(&mut words, "Rechnung").is_none());
        assert!(find(&mut words, " ").is_none());
    }

    #[test]
    fn recognized_words_keep_their_line_and_place() {
        let words = recognized(concat!(
            "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n",
            "1\t1\t0\t0\t0\t0\t0\t0\t100\t200\t-1\t\n",
            "4\t1\t1\t1\t1\t0\t10\t20\t50\t10\t-1\t\n",
            "5\t1\t1\t1\t1\t1\t10\t20\t20\t10\t96.1\tIBAN:\n",
            "5\t1\t1\t1\t1\t2\t40\t20\t20\t10\t95.0\t \n",
        ));
        assert_eq!(words.len(), 1);
        assert_eq!((words[0].text.as_str(), words[0].line), ("IBAN:", 1));
        assert_eq!(words[0].region, [0.1, 0.1, 0.3, 0.15]);
    }

    /// With the real programs, if they are installed. The browser job in CI has them.
    #[tokio::test]
    async fn the_included_plugin_reads_a_slip_without_a_key_or_an_address() -> Result<()> {
        if worker::tools().find("pdftotext").is_none() || worker::tools().find("pdfinfo").is_none()
        {
            eprintln!("skipped: Poppler is not installed");
            return Ok(());
        }
        let settings = json!({"enabled": true, "plugin": plugin::testing::LOCAL});
        // It is part of BillCraft, so it does not need to be installed.
        let setup = Setup::new(serde_json::from_value(settings)?, &[]);
        setup.validate()?;
        assert!(setup.credentials_configured() && !setup.needs_key());
        assert_eq!((setup.address(), setup.approval_required()), (None, false));
        let pdf = include_bytes!("../../tests/fixtures/payment-slips/attached.pdf");
        let analysis = worker::analyze(
            pdf,
            &setup,
            None,
            |_| panic!("There is nothing to continue"),
            &|| Ok(()),
            &|_| panic!("Local pages do not count"),
        )
        .await?;
        assert_eq!(analysis.classification, "attached_slip");
        assert_eq!(analysis.model, "billcraft-local-ocr:local");
        let mut slips = analysis
            .instructions
            .iter()
            .filter(|slip| !slip.invoice_text);
        let printed = &slips.next().unwrap().printed;
        assert_eq!(
            printed["iban"].value.as_deref(),
            Some("AT611904300234573201")
        );
        assert_eq!(printed["amount"].value.as_deref(), Some("12.30"));
        assert!(printed["amount"].evidence.region.is_some());
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_few_words_of_a_scan_that_are_text_are_not_replaced() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        let row = |line, left, width, text| {
            format!("5\t1\t1\t1\t{line}\t1\t{left}\t20\t{width}\t10\t96\t{text}\n")
        };
        let table = [
            "1\t1\t0\t0\t0\t0\t0\t0\t100\t200\t-1\t\n4\t1\t1\t1\t1\t0\t10\t20\t50\t10\t-1\t\n",
            &row(1, 10, 20, "Betrag:"),
            &row(1, 32, 18, "12,30"),
            &row(1, 60, 10, "EUR"),
        ]
        .concat();
        std::fs::write(dir.path().join("table"), table)?;
        let page = concat!(
            r#"<page width="100" height="200"><line >"#,
            r#"<word xMin="10" yMin="20" xMax="30" yMax="30">Betrag:</word>"#,
            r#"<word xMin="31" yMin="20" xMax="50" yMax="30">112,30</word></line></page>"#
        );
        std::fs::write(dir.path().join("page"), page)?;
        for (name, script) in [
            ("pdftotext", "cat \"$(dirname \"$0\")/page\""),
            ("pdfimages", ""),
            ("pdftoppm", "for last; do :; done; touch \"$last.png\""),
            ("tesseract", "[ \"$1\" = --list-langs ] && printf 'List\\neng\\n' || cat \"$(dirname \"$0\")/table\""),
        ] {
            let program = dir.path().join(name);
            std::fs::write(&program, format!("#!/bin/sh\n{script}\n"))?;
            std::fs::set_permissions(&program, PermissionsExt::from_mode(0o755))?;
        }
        let tools = Tools {
            dirs: vec![dir.path().into()],
            search_path: false,
            languages: "eng".into(),
        };
        let (pages, unread) = read(b"%PDF-", 1, &tools).await?;
        assert!(unread[0].contains("partly an image"), "{unread:?}");
        let words: Vec<_> = pages[0]
            .words
            .iter()
            .map(|word| word.text.as_str())
            .collect();
        assert_eq!(words, Vec::<&str>::new());
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn words_of_a_turned_page_are_where_they_are_shown() -> Result<()> {
        if worker::tools().find("pdftotext").is_none() || worker::tools().find("pdfinfo").is_none()
        {
            eprintln!("skipped: Poppler is not installed");
            return Ok(());
        }
        // Upright on the turned page: 500 of 842 from the left and 100 of 595 from the top.
        let content = "BT /F1 12 Tf 0 1 -1 0 100 500 Tm (Rechnung 2026) Tj ET";
        let pdf = format!(
            "%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n\
             2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n\
             3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 595 842]/Rotate 90/Contents 4 0 R\
             /Resources<</Font<</F1 5 0 R>>>>>>endobj\n\
             4 0 obj<</Length {}>>stream\n{content}\nendstream endobj\n\
             5 0 obj<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>endobj\n\
             trailer<</Root 1 0 R>>\n%%EOF",
            content.len()
        );
        let read = page_words(&worker::tools(), pdf.as_bytes(), 1).await?;
        let [left, _, _, bottom] = read.words[0].region;
        assert!((left - 500. / 842.).abs() < 0.01, "{left}");
        assert!((bottom - 100. / 595.).abs() < 0.01, "{bottom}");
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_scan_gives_words_to_pick_or_says_what_is_missing() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        let install = |name: &str, script: &str| -> Result<()> {
            let program = dir.path().join(name);
            std::fs::write(&program, format!("#!/bin/sh\n{script}\n"))?;
            Ok(std::fs::set_permissions(
                &program,
                PermissionsExt::from_mode(0o755),
            )?)
        };
        let tools = Tools {
            dirs: vec![dir.path().into()],
            search_path: false,
            languages: "eng".into(),
        };
        assert!(page_words(&tools, b"%PDF-", 2).await.is_err());
        install(
            "pdftotext",
            r#"echo '<page width="100" height="200"></page>'"#,
        )?;
        let read = page_words(&tools, b"%PDF-", 2).await?;
        assert!(read.problem.unwrap().contains("Install Tesseract"));

        install("pdftoppm", "for last; do :; done; touch \"$last.png\"")?;
        let rows = [
            "1\t1\t0\t0\t0\t0\t0\t0\t100\t200\t-1\t",
            "4\t1\t1\t1\t1\t0\t10\t20\t50\t10\t-1\t",
            "5\t1\t1\t1\t1\t1\t10\t20\t40\t10\t96\t17.12.2026",
        ];
        std::fs::write(dir.path().join("table"), rows.join("\n"))?;
        install(
            "tesseract",
            r#"[ "$1" = --list-langs ] && printf 'List\neng\n' || cat "$(dirname "$0")/table""#,
        )?;
        let read = page_words(&tools, b"%PDF-", 2).await?;
        assert_eq!((read.ocr, read.problem), (true, None));
        assert_eq!(read.words[0].text, "17.12.2026");
        assert_eq!(read.words[0].region, [0.1, 0.1, 0.5, 0.15]);
        Ok(())
    }

    #[test]
    fn images_count_with_their_size_on_the_page() {
        let areas = image_areas(concat!(
            "page   num  type   width height color comp bpc  enc interp  object ID x-ppi y-ppi size ratio\n",
            "--------------------------------------------------------------------------------------------\n",
            "   1     0 image    1240   600  rgb     3   8  jpeg   no         8  0   150   150 90.1K 1.3%\n",
            "   1     1 smask    1240   600  gray    1   8  image  no         8  0   150   150 90.1K 1.3%\n",
            "   3     2 stencil   300   300  -       1   1  ccitt  no   [inline]     300   300 1K 1.3%\n",
            "   4     3 image     300   300  rgb     3   8  jpeg   no         9  0     0     0 1K 1.3%\n",
        ));
        assert_eq!(areas.keys().collect::<Vec<_>>(), [&1, &3]);
        assert!((areas[&1] - 595.2 * 288.).abs() < 0.1);
        assert!((areas[&3] - 72. * 72.).abs() < 0.1);
    }

    #[test]
    fn lines_are_never_combined_from_text_and_an_image() {
        let word = |text: &str, line, left: f64, top: f64| Word {
            text: text.into(),
            line,
            region: [left, top, left + 0.1, top + 0.02],
        };
        let merged = |recognized: Vec<Word>| {
            let mut words = vec![
                word("Rechnung", 3, 0.1, 0.05),
                word("Betrag:", 4, 0.1, 0.1),
                word("1", 4, 0.21, 0.1),
            ];
            let complete = add_from_images(&mut words, recognized);
            let texts = words.iter().map(|word| word.text.clone());
            (texts.collect::<Vec<_>>().join(" "), complete)
        };
        let all = "Rechnung Betrag: 1";
        // The same line again, with a mark that is not text.
        let same = vec![word("Betrag:l", 1, 0.102, 0.1), word("|", 1, 0.9, 0.1)];
        assert_eq!(merged(same), (all.into(), true));
        // Only a part of the amount is text, whether Tesseract sees one line or two.
        for line in [1, 2] {
            let amount = vec![
                word("Betrag:", 1, 0.1, 0.1),
                word("234,56", line, 0.33, 0.101),
            ];
            assert_eq!(merged(amount), (String::new(), false));
        }
        let both = Word {
            region: [0.1, 0.1, 0.5, 0.12],
            ..word("Betrag:1234,56", 1, 0.1, 0.1)
        };
        assert_eq!(merged(vec![both]), (String::new(), false));
        let other = vec![word("IBAN:", 2, 0.1, 0.6), word("AT61", 2, 0.3, 0.6)];
        assert_eq!(merged(other), (format!("{all} IBAN: AT61"), true));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn nothing_is_suggested_for_the_invoice_when_a_page_was_not_read() -> Result<()> {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let Some(program) = worker::tools().find("pdftotext") else {
            eprintln!("skipped: Poppler is not installed");
            return Ok(());
        };
        let dir = tempfile::tempdir()?;
        symlink(program, dir.path().join("pdftotext"))?;
        let tools = Tools {
            dirs: vec![dir.path().into()],
            search_path: false,
            languages: "eng".into(),
        };
        let settings = json!({"enabled": true, "plugin": plugin::testing::LOCAL});
        let setup = Setup::new(serde_json::from_value(settings)?, &[]);
        let pdf = include_bytes!("../../tests/fixtures/payment-slips/detailed-invoice.pdf");
        let images = dir.path().join("pdfimages");
        for (row, partial) in [
            ("", false),
            ("1 0 image 999 999 rgb 3 8 jpeg no 8 0 150 150 1K 1%", true),
        ] {
            std::fs::write(&images, format!("#!/bin/sh\necho\necho\necho '{row}'\n"))?;
            std::fs::set_permissions(&images, PermissionsExt::from_mode(0o755))?;
            let analysis = recognize_with(&tools, pdf, 1, &setup).await?;
            assert_eq!(analysis.partial, partial);
            assert_eq!(analysis.instructions.is_empty(), partial);
            let unread = |warning: &String| warning.contains("has a large image");
            assert_eq!(analysis.warnings.iter().any(unread), partial);
        }
        // Tesseract can also succeed without a word.
        for (name, script) in [
            ("tesseract", "echo List; echo eng"),
            ("pdftoppm", "for last; do :; done; touch \"$last.png\""),
        ] {
            let program = dir.path().join(name);
            std::fs::write(&program, format!("#!/bin/sh\n{script}\n"))?;
            std::fs::set_permissions(&program, PermissionsExt::from_mode(0o755))?;
        }
        let analysis = recognize_with(&tools, pdf, 1, &setup).await?;
        assert!(analysis.partial && analysis.instructions.is_empty());
        let found = |warning: &String| warning.contains("found no text on page 1");
        assert!(
            analysis.warnings.iter().any(found),
            "{:?}",
            analysis.warnings
        );
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_program_that_writes_too_much_is_stopped() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        let tools = Tools {
            dirs: vec![dir.path().into()],
            search_path: false,
            languages: "eng".into(),
        };
        let program = dir.path().join("pdftotext");
        std::fs::write(&program, "#!/bin/sh\nwhile :; do echo text; done\n")?;
        std::fs::set_permissions(&program, PermissionsExt::from_mode(0o755))?;
        let result = read(b"%PDF-", 1, &tools).await;
        assert!(result.unwrap_err().to_string().contains("too much"));
        Ok(())
    }

    #[tokio::test]
    async fn the_settings_name_what_is_missing() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let tools = Tools {
            dirs: vec![dir.path().into()],
            search_path: false,
            languages: "deu+eng".into(),
        };
        assert!(problem(&tools).await.unwrap().starts_with("Poppler"));
        for name in ["pdfinfo", "pdftotext", "pdftoppm", "pdfimages"] {
            let program = format!("{name}{}", std::env::consts::EXE_SUFFIX);
            std::fs::write(dir.path().join(program), "")?;
        }
        assert!(problem(&tools)
            .await
            .unwrap()
            .starts_with("Tesseract is not"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let program = dir.path().join("tesseract");
            for (languages, expected) in [("eng", Some("data for deu,")), ("deu\neng", None)] {
                std::fs::write(
                    &program,
                    format!("#!/bin/sh\necho List\nprintf '{languages}\\n'\n"),
                )?;
                std::fs::set_permissions(&program, PermissionsExt::from_mode(0o755))?;
                let found = problem(&tools).await;
                match expected {
                    Some(expected) => assert!(found.unwrap().contains(expected)),
                    None => assert_eq!(found, None),
                }
            }
            std::fs::write(&program, "#!/bin/sh\necho broken >&2\nexit 1\n")?;
            assert!(problem(&tools).await.unwrap().contains("broken"));
        }
        Ok(())
    }
}
