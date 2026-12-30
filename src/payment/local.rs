//! Reads PDFs with the programs on this computer, for OCR plugins that send nothing. The plugin
//! gets the words with their places, and finds out which of them belong together.
use super::plugin::Answer;
use super::{layout, plugin, worker, Analysis, Setup};
use crate::pdf_text::{has_text, ocr_page, RunError, Tools};
use anyhow::{bail, ensure, Result};
use regex::Regex;
use serde::Serialize;
use serde_json::json;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

const TIME: Duration = Duration::from_secs(200);

#[derive(Serialize)]
struct Page {
    page: u32,
    words: Vec<Word>,
}

#[derive(Debug, PartialEq, Serialize)]
struct Word {
    text: String,
    /// Numbers the lines of a page as the program saw them.
    line: usize,
    /// Left, top, right and bottom as shares of the page.
    region: [f64; 4],
}

/// What is missing on this computer, for the settings.
pub async fn problem(tools: &Tools) -> Option<String> {
    let missing = |names: &[&str]| names.iter().any(|name| tools.find(name).is_none());
    if missing(&["pdfinfo", "pdftotext", "pdftoppm"]) {
        return Some("Poppler is not installed, so BillCraft cannot read any PDF".into());
    }
    if missing(&["tesseract"]) {
        return Some("Tesseract is not installed, so BillCraft cannot read scans".into());
    }
    let absent = tools.missing_languages(Duration::from_secs(5)).await;
    (!absent.is_empty()).then(|| {
        format!(
            "Tesseract has no language data for {}, so scans are read worse or not at all",
            absent.join(" and ")
        )
    })
}

pub async fn recognize(pdf: &[u8], pages: u32, setup: &Setup) -> Result<Analysis> {
    let tools = worker::tools();
    let (found, unread) = read(pdf, pages, &tools).await?;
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
    let mut analysis = layout::interpret(reading, pages)?;
    if !unread.is_empty() {
        analysis.partial = true;
        analysis.classification = "uncertain".into();
        analysis.warnings.extend(unread);
    }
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
    let text = match tools.run("pdftotext", &args, left()).await {
        Ok(output) => String::from_utf8_lossy(&output).into_owned(),
        Err(RunError::Missing) => bail!("Install Poppler to read PDFs"),
        Err(RunError::Failed(message)) => bail!("{message}"),
    };
    let mut found = embedded(&text);
    ensure!(
        found.len() == pages as usize,
        "Poppler did not read all pages"
    );
    let scanned = |page: &Page| {
        let words: Vec<_> = page.words.iter().map(|word| word.text.as_str()).collect();
        !has_text(&words.join(" "))
    };
    let mut unread = Vec::new();
    let mut languages = None;
    for page in found.iter_mut().filter(|page| scanned(page)) {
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
            // Keep any footer the page had when OCR finds nothing.
            Ok(output) => {
                let words = recognized(&output);
                if !words.is_empty() {
                    page.words = words;
                }
            }
            Err(RunError::Missing) => unread.push(format!(
                "Page {number} is a scan. Install Tesseract with its language data ({}) to read it.",
                tools.languages
            )),
            Err(RunError::Failed(message)) => {
                unread.push(format!("Page {number} could not be read: {message}."));
            }
        }
    }
    Ok((found, unread))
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

    #[tokio::test]
    async fn the_settings_name_what_is_missing() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let tools = Tools {
            dirs: vec![dir.path().into()],
            search_path: false,
            languages: "deu+eng".into(),
        };
        assert!(problem(&tools).await.unwrap().starts_with("Poppler"));
        for name in ["pdfinfo", "pdftotext", "pdftoppm"] {
            std::fs::write(dir.path().join(name), "")?;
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
        }
        Ok(())
    }
}
