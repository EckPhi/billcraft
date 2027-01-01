//! The text inside invoice PDFs, for tagging rules: embedded text from every page, with OCR for
//! pages that only hold an image. Extraction runs in the background and is stored per
//! organization and PDF checksum, so an unchanged PDF is read once. A failed or unavailable
//! extraction is recorded as such and never blocks collecting the invoice.
mod lines;

use crate::secrets::WithoutSecrets;
use crate::store::Store;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;

/// Bump when extraction changes enough that stored text should be read again.
pub const EXTRACTOR_VERSION: i64 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextStatus {
    /// Every page was read.
    Extracted,
    /// Some text was read, but some pages could not be (no OCR, OCR failed, or a limit).
    Partial,
    /// Every page was read and none holds text.
    Empty,
    /// The PDF could not be read.
    Failed,
    /// The tools needed to read it are not installed.
    Unavailable,
}

impl TextStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Extracted => "extracted",
            Self::Partial => "partial",
            Self::Empty => "empty",
            Self::Failed => "failed",
            Self::Unavailable => "unavailable",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "extracted" => Self::Extracted,
            "partial" => Self::Partial,
            "empty" => Self::Empty,
            "failed" => Self::Failed,
            "unavailable" => Self::Unavailable,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Extraction {
    pub status: TextStatus,
    /// The pages' text, separated by form feeds.
    pub text: String,
    pub pages: u32,
    pub ocr_pages: u32,
    /// One-based page numbers whose stored text was supplied by OCR.
    pub ocr_text_pages: Vec<u32>,
    /// The invoice data in the PDF, or in the XML file that came with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub e_invoice: Option<crate::einvoice::Reading>,
    /// Pages whose text is missing: image-only pages without OCR, or pages past a limit.
    pub unread_pages: u32,
    /// A tool was missing; extraction is tried again once the tools are installed.
    pub missing_tool: bool,
    pub error: Option<String>,
}

/// What tagging rules see of an invoice's PDF.
#[derive(Clone, Debug, PartialEq)]
pub enum PdfText {
    /// Not extracted yet.
    Pending,
    Read(Extraction),
}

impl PdfText {
    /// Whether the PDF's text satisfies a condition: `Some(true)` when the text read so far
    /// matches, `Some(false)` when every page was read and it does not, and `None` when that
    /// can't be decided (pending, failed, unavailable, or unread pages). Never a fabricated match.
    pub fn matches(&self, condition: impl Fn(&str) -> bool) -> Option<bool> {
        let Self::Read(extraction) = self else {
            return None;
        };
        if condition(&extraction.text) {
            return Some(true);
        }
        matches!(extraction.status, TextStatus::Extracted | TextStatus::Empty).then_some(false)
    }
}

/// Pages with fewer letters and digits than this hold an image (perhaps with a footer) and are
/// read with OCR.
const MIN_PAGE_TEXT: usize = 32;
/// Of one page, in bytes. A page full of small print has less than 1 MiB.
const MAX_OCR_OUTPUT: u64 = 8 << 20;

/// Where the PDF and OCR tools are and which OCR languages to use.
pub struct Tools {
    /// Folders searched first. Apps started from the macOS Finder don't see the shell's PATH,
    /// so Homebrew's folders are listed explicitly.
    pub dirs: Vec<PathBuf>,
    pub search_path: bool,
    /// Tesseract languages, such as "deu+eng". The first one leads: German first keeps umlauts
    /// and ß that English-first OCR sometimes drops, and reads English invoices as well.
    pub languages: String,
}

/// winget unpacks Poppler to `<package>/poppler-<version>/Library/bin`.
fn winget_poppler(packages: &Path) -> Vec<PathBuf> {
    let folders = |dir: &Path, start: &str| -> Vec<PathBuf> {
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
        entries
            .filter(|entry| entry.file_name().to_string_lossy().starts_with(start))
            .map(|entry| entry.path())
            .collect()
    };
    folders(packages, "oschwartz10612.Poppler")
        .iter()
        .flat_map(|package| folders(package, "poppler-"))
        .map(|version| version.join("Library/bin"))
        .collect()
}

impl Tools {
    pub fn from_env() -> Self {
        let mut dirs: Vec<PathBuf> = std::env::var_os("BC_PDF_TOOLS_DIR")
            .map(|dir| std::env::split_paths(&dir).collect())
            .unwrap_or_default();
        if cfg!(windows) {
            // The Tesseract installer does not change PATH. winget does, but a running desktop can
            // keep the old one until the next sign-in.
            let folder = |name, path| Some(PathBuf::from(std::env::var_os(name)?).join(path));
            dirs.extend(folder("ProgramFiles", "Tesseract-OCR"));
            if let Some(packages) = folder("LOCALAPPDATA", r"Microsoft\WinGet\Packages") {
                dirs.extend(winget_poppler(&packages));
            }
        } else {
            dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from));
        }
        Self {
            dirs,
            search_path: true,
            languages: std::env::var("BC_OCR_LANGUAGES")
                .ok()
                .filter(|langs| !langs.trim().is_empty())
                .unwrap_or_else(|| "deu+eng".into()),
        }
    }

    pub fn find(&self, name: &str) -> Option<PathBuf> {
        let name = format!("{name}{}", std::env::consts::EXE_SUFFIX);
        let path = self.search_path.then(|| std::env::var_os("PATH")).flatten();
        let path_dirs = path.iter().flat_map(std::env::split_paths);
        self.dirs
            .iter()
            .cloned()
            .chain(path_dirs)
            .map(|dir| dir.join(&name))
            .find(|file| file.is_file())
    }

    /// Whether everything needed for full extraction is installed.
    pub fn complete(&self) -> bool {
        ["pdfinfo", "pdftotext", "pdftoppm", "tesseract"]
            .iter()
            .all(|name| self.find(name).is_some())
    }

    pub async fn run(
        &self,
        name: &str,
        args: &[&str],
        time: Duration,
    ) -> Result<Vec<u8>, RunError> {
        self.run_up_to(name, args, time, u64::MAX).await
    }

    /// Stops the program when it writes more than `limit` bytes.
    pub async fn run_up_to(
        &self,
        name: &str,
        args: &[&str],
        time: Duration,
        limit: u64,
    ) -> Result<Vec<u8>, RunError> {
        let program = self.find(name).ok_or(RunError::Missing)?;
        let run = async {
            let mut child = tokio::process::Command::new(program)
                .without_secrets()
                .kill_on_drop(true)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .args(args)
                .spawn()?;
            let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
            let (out, mut err) = (child.stdout.take(), child.stderr.take());
            tokio::try_join!(
                async {
                    if let Some(out) = out {
                        let mut out = out.take(limit.saturating_add(1));
                        out.read_to_end(&mut stdout).await?;
                    }
                    if stdout.len() as u64 > limit {
                        return Err(std::io::Error::other("The PDF has too much content"));
                    }
                    Ok(())
                },
                async {
                    if let Some(err) = &mut err {
                        err.take(64 << 10).read_to_end(&mut stderr).await?;
                        tokio::io::copy(err, &mut tokio::io::sink()).await?;
                    }
                    Ok(())
                }
            )?;
            let status = child.wait().await?;
            Ok::<_, std::io::Error>(std::process::Output {
                status,
                stdout,
                stderr,
            })
        };
        let output = tokio::time::timeout(time, run)
            .await
            .map_err(|_| RunError::Failed(format!("{name} took too long")))?
            .map_err(|error| RunError::Failed(format!("{name}: {error}")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let message = stderr.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
            return Err(RunError::Failed(
                format!("{name} failed: {}", message.trim())
                    .chars()
                    .take(300)
                    .collect(),
            ));
        }
        #[cfg(windows)]
        let output = std::process::Output {
            // Every tool prints text, with Windows line ends.
            stdout: without_carriage_returns(output.stdout),
            ..output
        };
        Ok(output.stdout)
    }

    /// The configured OCR languages that Tesseract does not have.
    pub async fn missing_languages(&self, time: Duration) -> Result<Vec<String>, RunError> {
        let list = self.run("tesseract", &["--list-langs"], time).await?;
        let list = String::from_utf8_lossy(&list);
        let installed: Vec<&str> = list.lines().skip(1).map(str::trim).collect();
        let languages = self.languages.split('+');
        Ok(languages
            .filter(|language| !installed.contains(language))
            .map(str::to_owned)
            .collect())
    }

    /// The configured OCR languages that are installed; the configured ones when unknown.
    /// None when Tesseract lists its languages and none of the configured ones is installed.
    pub async fn ocr_languages(&self, time: Duration) -> Option<String> {
        let Ok(list) = self.run("tesseract", &["--list-langs"], time).await else {
            return Some(self.languages.clone());
        };
        let list = String::from_utf8_lossy(&list);
        let installed: Vec<&str> = list.lines().skip(1).map(str::trim).collect();
        let usable: Vec<&str> = self
            .languages
            .split('+')
            .filter(|lang| installed.contains(lang))
            .collect();
        (!usable.is_empty()).then(|| usable.join("+"))
    }
}

#[cfg(windows)]
fn without_carriage_returns(mut text: Vec<u8>) -> Vec<u8> {
    let mut bytes = text.clone().into_iter().skip(1);
    text.retain(|&byte| !(bytes.next() == Some(b'\n') && byte == b'\r'));
    text
}

#[derive(Debug)]
pub enum RunError {
    Missing,
    Failed(String),
}

pub struct Limits {
    pub max_pages: u32,
    pub max_ocr_pages: u32,
    pub max_bytes: usize,
    /// Time for one PDF, all tools together.
    pub budget: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_pages: 200,
            max_ocr_pages: 20,
            max_bytes: 1 << 20,
            budget: Duration::from_secs(60),
        }
    }
}

impl Limits {
    pub fn from_env() -> Self {
        let number = |name: &str| std::env::var(name).ok()?.trim().parse::<u32>().ok();
        let default = Self::default();
        Self {
            max_pages: number("BC_PDF_TEXT_MAX_PAGES").unwrap_or(default.max_pages),
            max_ocr_pages: number("BC_PDF_OCR_MAX_PAGES").unwrap_or(default.max_ocr_pages),
            max_bytes: default.max_bytes,
            budget: number("BC_PDF_TEXT_TIMEOUT_SECS")
                .map(|secs| Duration::from_secs(secs.into()))
                .unwrap_or(default.budget),
        }
    }
}

/// The text with real spaces. Some fonts give a control character instead, so that words and labels
/// would not be recognized.
pub(crate) fn printable(text: String) -> String {
    let hidden = |c: char| c.is_control() && !matches!(c, '\n' | '\r' | '\t' | '\u{c}');
    if text.contains(hidden) {
        text.replace(hidden, " ")
    } else {
        text
    }
}

pub(crate) fn has_text(page: &str) -> bool {
    page.chars().filter(|c| c.is_alphanumeric()).count() >= MIN_PAGE_TEXT
}

fn finish(texts: Vec<String>, pages: u32, mut read: Extraction, limits: &Limits) -> Extraction {
    let mut text = texts.join("\u{c}");
    let mut truncated = false;
    if text.len() > limits.max_bytes {
        let mut end = limits.max_bytes;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        truncated = true;
        read.error
            .get_or_insert_with(|| "The text is longer than the limit".into());
    }
    let any = !text.trim().is_empty();
    read.status = if read.unread_pages == 0 && !truncated {
        if any {
            TextStatus::Extracted
        } else {
            TextStatus::Empty
        }
    } else if any {
        TextStatus::Partial
    } else if read.missing_tool {
        TextStatus::Unavailable
    } else {
        TextStatus::Failed
    };
    read.pages = pages;
    read.text = text;
    read
}

fn unreadable(missing_tool: bool, error: String) -> Extraction {
    Extraction {
        status: if missing_tool {
            TextStatus::Unavailable
        } else {
            TextStatus::Failed
        },
        text: String::new(),
        pages: 0,
        ocr_pages: 0,
        ocr_text_pages: Vec::new(),
        e_invoice: None,
        unread_pages: 0,
        missing_tool,
        error: Some(error),
    }
}

/// Read the text of every page, with OCR for pages that only hold an image.
pub async fn extract(pdf: &[u8], tools: &Tools, limits: &Limits) -> Extraction {
    let started = Instant::now();
    let left = || limits.budget.saturating_sub(started.elapsed());
    let fail = |error: RunError, name: &str| match error {
        RunError::Missing => unreadable(true, format!("{name} is not installed")),
        RunError::Failed(message) => unreadable(false, message),
    };
    let Ok(dir) = tempfile::tempdir() else {
        return unreadable(false, "Could not create a temporary folder".into());
    };
    let input = dir.path().join("input.pdf");
    if tokio::fs::write(&input, pdf).await.is_err() {
        return unreadable(false, "Could not write a temporary file".into());
    }
    let input = input.to_string_lossy().into_owned();

    let info = match tools.run("pdfinfo", &[&input], left()).await {
        Ok(info) => String::from_utf8_lossy(&info).into_owned(),
        Err(error) => return fail(error, "pdfinfo (Poppler)"),
    };
    let Some(pages) = info.lines().find_map(|line| {
        let count = line.strip_prefix("Pages:")?;
        count.trim().parse::<u32>().ok()
    }) else {
        return unreadable(false, "Could not count the PDF's pages".into());
    };
    let read_pages = pages.min(limits.max_pages);
    let last = read_pages.to_string();
    let args = [
        "-layout", "-enc", "UTF-8", "-f", "1", "-l", &last, &input, "-",
    ];
    let output = match tools.run("pdftotext", &args, left()).await {
        Ok(output) => String::from_utf8_lossy(&output).into_owned(),
        Err(error) => return fail(error, "pdftotext (Poppler)"),
    };
    let mut texts: Vec<String> = output
        .split('\u{c}')
        .take(read_pages as usize)
        .map(str::to_owned)
        .collect();
    texts.resize(read_pages as usize, String::new());

    let mut read = Extraction {
        status: TextStatus::Failed,
        text: String::new(),
        pages,
        ocr_pages: 0,
        ocr_text_pages: Vec::new(),
        e_invoice: None,
        unread_pages: pages - read_pages,
        missing_tool: false,
        error: (pages > read_pages)
            .then(|| format!("Read the first {read_pages} of {pages} pages")),
    };
    let scanned: Vec<usize> = (0..texts.len()).filter(|&i| !has_text(&texts[i])).collect();
    let languages = if scanned.is_empty() {
        None
    } else {
        tools.ocr_languages(left()).await
    };
    let mut found = Vec::new();
    for (n, &index) in scanned.iter().enumerate() {
        if n >= limits.max_ocr_pages as usize {
            read.unread_pages += 1;
            read.error
                .get_or_insert_with(|| format!("OCR read {} pages", limits.max_ocr_pages));
            continue;
        }
        let ocr = match &languages {
            Some(languages) => {
                Scanned::read(tools, &input, dir.path(), index + 1, languages, left()).await
            }
            None => Err(RunError::Missing),
        };
        match ocr {
            Ok(page) => {
                found.push((index, page));
                read.ocr_pages += 1;
            }
            Err(RunError::Missing) => {
                read.unread_pages += 1;
                read.missing_tool = true;
                read.error = Some(if languages.is_none() {
                    format!("OCR language data ({}) is not installed", tools.languages)
                } else {
                    "OCR tools (pdftoppm, tesseract) are not installed".into()
                });
            }
            Err(RunError::Failed(message)) => {
                read.unread_pages += 1;
                read.error.get_or_insert(message);
            }
        }
    }
    // All pages are read once before any page is read a second time.
    for (index, page) in found {
        let languages = languages.as_deref().unwrap_or_default();
        let text = page.text(tools, languages, left()).await;
        // Keep any footer the page had when OCR finds nothing.
        if !text.trim().is_empty() {
            texts[index] = text;
            read.ocr_text_pages.push(index as u32 + 1);
        }
    }
    finish(texts, pages, read, limits)
}

/// The text of a page that is an image, with its lines and columns.
pub(crate) async fn scanned_page(
    tools: &Tools,
    input: &str,
    dir: &Path,
    page: usize,
    languages: &str,
    time: Duration,
) -> Result<String, RunError> {
    let started = Instant::now();
    let page = Scanned::read(tools, input, dir, page, languages, time).await?;
    let left = time.saturating_sub(started.elapsed());
    Ok(page.text(tools, languages, left).await)
}

/// A page that was read once, by its blocks.
struct Scanned {
    image: tempfile::TempPath,
    blocks: String,
    time: Duration,
}

impl Scanned {
    async fn read(
        tools: &Tools,
        input: &str,
        dir: &Path,
        page: usize,
        languages: &str,
        time: Duration,
    ) -> Result<Self, RunError> {
        let started = Instant::now();
        let image = page_image(tools, input, dir, page, time).await?;
        let reading = Instant::now();
        let left = time.saturating_sub(started.elapsed());
        let blocks = ocr(tools, &image, languages, left, &["tsv"]).await?;
        Ok(Self {
            image,
            blocks,
            time: reading.elapsed(),
        })
    }

    /// Reads the page again as a whole, if the time allows it, and joins both.
    async fn text(self, tools: &Tools, languages: &str, left: Duration) -> String {
        // Reading photos as text takes very long.
        let time = left.min(4 * self.time.max(Duration::from_secs(1)));
        let whole = if time.is_zero() {
            String::new()
        } else {
            let output = ["--psm", "6", "tsv"];
            let whole = ocr(tools, &self.image, languages, time, &output).await;
            whole.unwrap_or_default()
        };
        let blocks = self.blocks;
        // A page full of small words takes a while.
        let text = tokio::task::spawn_blocking(move || lines::arrange(&blocks, &whole));
        text.await.unwrap_or_default()
    }
}

/// Extra arguments for Tesseract can choose another output than plain text.
pub(crate) async fn ocr_page(
    tools: &Tools,
    input: &str,
    dir: &Path,
    page: usize,
    languages: &str,
    time: Duration,
    output: &[&str],
) -> Result<String, RunError> {
    let started = Instant::now();
    let image = page_image(tools, input, dir, page, time).await?;
    let time = time.saturating_sub(started.elapsed());
    ocr(tools, &image, languages, time, output).await
}

/// Draws the page. The file is deleted with the result.
async fn page_image(
    tools: &Tools,
    input: &str,
    dir: &Path,
    page: usize,
    time: Duration,
) -> Result<tempfile::TempPath, RunError> {
    if time.is_zero() {
        return Err(RunError::Failed("The time limit was reached".into()));
    }
    let page = page.to_string();
    let prefix = dir.join(format!("page-{page}"));
    let prefix_arg = prefix.to_string_lossy();
    let args = [
        "-f",
        &page,
        "-l",
        &page,
        // About 300 DPI for A4, and never a bigger image whatever size the page claims.
        "-scale-to",
        "3500",
        "-gray",
        "-singlefile",
        "-png",
        input,
        &prefix_arg,
    ];
    tools.run("pdftoppm", &args, time).await?;
    let image = tempfile::TempPath::try_from_path(prefix.with_extension("png"));
    image.map_err(|error| RunError::Failed(format!("pdftoppm: {error}")))
}

async fn ocr(
    tools: &Tools,
    image: &Path,
    languages: &str,
    time: Duration,
    output: &[&str],
) -> Result<String, RunError> {
    let image = image.to_string_lossy();
    let args = [&[&image, "stdout", "-l", languages], output].concat();
    let text = tools
        .run_up_to("tesseract", &args, time, MAX_OCR_OUTPUT)
        .await?;
    // The extractor joins physical pages with form feeds after reading them.
    Ok(String::from_utf8_lossy(&text).replace('\u{c}', "\n"))
}

/// Read the text of new invoices, and of older ones that have none yet, newest first.
pub async fn worker(store: Arc<Store>) {
    run_worker(store, Tools::from_env(), Limits::from_env()).await;
}

pub async fn run_worker(store: Arc<Store>, tools: Tools, limits: Limits) {
    // Tools installed since the last start: read what they were missing for again.
    if tools.complete() {
        if let Err(error) = store.retry_missing_tools() {
            eprintln!("Could not reset PDF text extraction: {error:#}");
        }
    }
    loop {
        let jobs = match store.missing_texts(20) {
            Ok(jobs) => jobs,
            Err(error) => {
                eprintln!("Could not look up invoices without PDF text: {error:#}");
                tokio::time::sleep(Duration::from_secs(60)).await;
                continue;
            }
        };
        if jobs.is_empty() {
            store.text_wanted.notified().await;
            continue;
        }
        for job in jobs {
            let read = match read_pdf(&store, &job.pdf_file).await {
                Some(pdf) => {
                    let mut read = extract(&pdf, &tools, &limits).await;
                    // Works without the tools too.
                    let xml = tokio::fs::read(store.xml_path(&job.pdf_file)).await.ok();
                    read.e_invoice = tokio::task::spawn_blocking(move || {
                        crate::einvoice::of_document(&pdf, xml.as_deref())
                    })
                    .await
                    .ok()
                    .flatten();
                    read
                }
                None => unreadable(false, "The PDF file is missing".into()),
            };
            if let Err(error) = store.save_text(&job.org_id, &job.pdf_sha256, &read) {
                eprintln!("Could not save PDF text: {error:#}");
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
        }
    }
}

async fn read_pdf(store: &Store, file: &str) -> Option<Vec<u8>> {
    crate::store::validate_pdf_name(file).ok()?;
    tokio::fs::read(store.pdf_path(file)).await.ok()
}

#[cfg(all(test, unix))]
pub(crate) mod testing {
    use std::io::Write;
    use std::path::Path;
    use std::process::{Command, Stdio};

    /// A shell script in place of a program. Another process writes it, because a program that a
    /// different test starts at that moment would inherit the open file, and then the script can't
    /// run ("Text file busy").
    pub(crate) fn tool(dir: &Path, name: &str, body: &str) {
        let mut writer = Command::new("/bin/sh")
            .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
            .arg(dir.join(name))
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut script = writer.stdin.take().unwrap();
        write!(script, "#!/bin/sh\n{body}\n").unwrap();
        drop(script);
        assert!(writer.wait().unwrap().success());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn only_carriage_returns_at_line_ends_are_removed() {
        let text = without_carriage_returns(b"a\r\n\r\nb\rc\n\r".to_vec());
        assert_eq!(text, b"a\n\nb\rc\n\r");
        assert!(without_carriage_returns(Vec::new()).is_empty());
    }

    use crate::model::Document;
    use serde_json::json;

    fn extraction(status: TextStatus, text: &str) -> Extraction {
        Extraction {
            status,
            text: text.into(),
            pages: 1,
            ocr_pages: 0,
            ocr_text_pages: Vec::new(),
            e_invoice: None,
            unread_pages: 0,
            missing_tool: false,
            error: None,
        }
    }

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        (dir, store)
    }

    fn add(store: &Store, id: &str, org: &str, pdf: &[u8]) -> Document {
        let doc: Document = serde_json::from_value(json!({
            "id": id, "org_id": org, "type": "invoice", "date": "2026-12-01",
            "provider": "local", "pdf_file": "", "created_at": "2026-12-01T00:00:00Z"
        }))
        .unwrap();
        store.add_document(doc, pdf).unwrap()
    }

    #[test]
    fn only_complete_text_decides_a_non_match() {
        let has = |text: &str| text.contains("Projekt Apollo");
        assert_eq!(PdfText::Pending.matches(has), None);
        let read = |status, text| PdfText::Read(extraction(status, text)).matches(has);
        assert_eq!(read(TextStatus::Extracted, "Projekt Apollo"), Some(true));
        assert_eq!(read(TextStatus::Extracted, "Other"), Some(false));
        assert_eq!(read(TextStatus::Empty, ""), Some(false));
        assert_eq!(read(TextStatus::Partial, "Projekt Apollo"), Some(true));
        assert_eq!(read(TextStatus::Partial, "Other"), None);
        assert_eq!(read(TextStatus::Failed, ""), None);
        assert_eq!(read(TextStatus::Unavailable, ""), None);
    }

    #[test]
    fn counts_text_status_per_organization() {
        let (_dir, store) = store();
        let a = add(&store, "a", "org", b"%PDF-1.7 a");
        let b = add(&store, "b", "org", b"%PDF-1.7 b");
        add(&store, "c", "org", b"%PDF-1.7 c");
        add(&store, "d", "other", b"%PDF-1.7 d");
        store
            .save_text(
                "org",
                &a.pdf_sha256,
                &extraction(TextStatus::Extracted, "x"),
            )
            .unwrap();
        store
            .save_text("org", &b.pdf_sha256, &extraction(TextStatus::Failed, ""))
            .unwrap();
        assert_eq!(
            store.text_counts("org").unwrap(),
            serde_json::json!({"extracted": 1, "failed": 1, "pending": 1})
        );
    }

    #[test]
    fn stored_text_is_reused_per_organization_and_checksum() {
        let (_dir, store) = store();
        let a = add(&store, "a", "org-a", b"%PDF-1.7 same");
        let b = add(&store, "b", "org-b", b"%PDF-1.7 same");
        assert_eq!(store.pdf_text(&a).unwrap(), PdfText::Pending);

        let read = extraction(TextStatus::Extracted, "Projekt Apollo");
        store.save_text(&a.org_id, &a.pdf_sha256, &read).unwrap();
        assert_eq!(store.pdf_text(&a).unwrap(), PdfText::Read(read));
        // The same PDF in another organization is extracted on its own.
        assert_eq!(store.pdf_text(&b).unwrap(), PdfText::Pending);
    }

    #[test]
    fn text_for_a_pdf_no_invoice_uses_is_not_stored() {
        let (_dir, store) = store();
        let a = add(&store, "a", "org-a", b"%PDF-1.7 a");
        let saved = extraction(TextStatus::Extracted, "x");
        store.save_text("org-b", &a.pdf_sha256, &saved).unwrap();
        let other = Document {
            org_id: "org-b".into(),
            ..a.clone()
        };
        assert_eq!(store.pdf_text(&other).unwrap(), PdfText::Pending);
    }

    #[test]
    fn missing_text_lists_newest_first_and_skips_trash_and_extracted() {
        let (_dir, store) = store();
        let old = add(&store, "old", "org", b"%PDF-1.7 old");
        let new = add(&store, "new", "org", b"%PDF-1.7 new");
        let trashed = add(&store, "trashed", "org", b"%PDF-1.7 trashed");
        store
            .update_documents(|s| {
                let doc = s.documents.iter_mut().find(|d| d.id == trashed.id).unwrap();
                doc.deleted_at = Some(chrono::Utc::now());
            })
            .unwrap();
        let hashes = |store: &Store| -> Vec<String> {
            store
                .missing_texts(10)
                .unwrap()
                .into_iter()
                .map(|job| job.pdf_sha256)
                .collect()
        };
        assert_eq!(
            hashes(&store),
            [new.pdf_sha256.clone(), old.pdf_sha256.clone()]
        );

        let read = extraction(TextStatus::Failed, "");
        store.save_text("org", &new.pdf_sha256, &read).unwrap();
        assert_eq!(hashes(&store), std::slice::from_ref(&old.pdf_sha256));
        let job = &store.missing_texts(1).unwrap()[0];
        assert_eq!(job.org_id, "org");
        assert_eq!(job.pdf_file, old.pdf_file);
    }

    #[test]
    fn text_from_a_missing_tool_is_retried() {
        let (_dir, store) = store();
        let a = add(&store, "a", "org", b"%PDF-1.7 a");
        let b = add(&store, "b", "org", b"%PDF-1.7 b");
        let missing = Extraction {
            missing_tool: true,
            ..extraction(TextStatus::Unavailable, "")
        };
        store.save_text("org", &a.pdf_sha256, &missing).unwrap();
        store
            .save_text("org", &b.pdf_sha256, &extraction(TextStatus::Failed, ""))
            .unwrap();
        assert!(store.missing_texts(10).unwrap().is_empty());
        assert_eq!(store.retry_missing_tools().unwrap(), 1);
        assert_eq!(store.pdf_text(&a).unwrap(), PdfText::Pending);
        assert_ne!(store.pdf_text(&b).unwrap(), PdfText::Pending);
    }

    #[test]
    fn purging_the_last_invoice_with_a_pdf_removes_its_text() {
        let (_dir, store) = store();
        let a = add(&store, "a", "org", b"%PDF-1.7 a");
        let b = add(&store, "b", "org", b"%PDF-1.7 b");
        let read = extraction(TextStatus::Extracted, "x");
        store.save_text("org", &a.pdf_sha256, &read).unwrap();
        store.save_text("org", &b.pdf_sha256, &read).unwrap();
        // Trash keeps the text: the invoice can be restored.
        store
            .update_documents(|s| s.documents[0].deleted_at = Some(chrono::Utc::now()))
            .unwrap();
        assert_eq!(store.text_rows().unwrap(), 2);
        store
            .update_documents(|s| s.documents.retain(|d| d.id != a.id))
            .unwrap();
        assert_eq!(store.text_rows().unwrap(), 1);
        assert_ne!(store.pdf_text(&b).unwrap(), PdfText::Pending);
    }

    #[test]
    fn stale_extractor_versions_count_as_pending() {
        let (_dir, store) = store();
        let a = add(&store, "a", "org", b"%PDF-1.7 a");
        store
            .save_text(
                "org",
                &a.pdf_sha256,
                &extraction(TextStatus::Extracted, "x"),
            )
            .unwrap();
        store
            .db
            .lock()
            .unwrap()
            .execute("UPDATE document_text SET version = version - 1", [])
            .unwrap();
        assert_eq!(store.pdf_text(&a).unwrap(), PdfText::Pending);
        assert_eq!(store.missing_texts(10).unwrap().len(), 1);
    }

    #[test]
    fn only_scans_are_read_again_after_the_text_of_scans_changed() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let printed = add(&store, "a", "org", b"%PDF-1.7 a");
        let scan = add(&store, "b", "org", b"%PDF-1.7 b");
        for (doc, ocr_pages) in [(&printed, 0), (&scan, 1)] {
            let text = Extraction {
                ocr_pages,
                ..extraction(TextStatus::Extracted, "x")
            };
            store.save_text("org", &doc.pdf_sha256, &text).unwrap();
        }
        let sql = "UPDATE document_text SET version = 1";
        store.db.lock().unwrap().execute(sql, []).unwrap();
        drop(store);
        let store = Store::open(dir.path()).unwrap();
        assert_ne!(store.pdf_text(&printed).unwrap(), PdfText::Pending);
        assert_eq!(store.pdf_text(&scan).unwrap(), PdfText::Pending);
    }

    #[test]
    fn upgrading_fills_missing_checksums_so_old_invoices_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let hash = {
            let store = Store::open(dir.path()).unwrap();
            let doc = add(&store, "old", "org", b"%PDF-1.7 old");
            let db = store.db.lock().unwrap();
            db.execute_batch(
                "UPDATE documents SET data = json_set(data, '$.pdf_sha256', '');
                 DROP TABLE document_text; PRAGMA user_version = 2;",
            )
            .unwrap();
            doc.pdf_sha256
        };
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.read(|s| s.documents[0].pdf_sha256.clone()), hash);
        assert_eq!(store.missing_texts(10).unwrap()[0].pdf_sha256, hash);
        // The record itself carries it, so later edits keep it.
        store
            .update_documents(|s| s.documents[0].note = "edited".into())
            .unwrap();
        drop(store);
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.read(|s| s.documents[0].pdf_sha256.clone()), hash);
    }

    #[test]
    fn importing_state_json_fills_missing_checksums() {
        use sha2::Digest;
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("documents")).unwrap();
        std::fs::write(dir.path().join("documents/a.pdf"), b"%PDF-1.7 a").unwrap();
        let state = json!({"documents": [{
            "id": "a", "type": "invoice", "date": "2026-11-17", "provider": "local",
            "pdf_file": "a.pdf", "created_at": "2026-11-17T12:00:00Z"
        }]});
        std::fs::write(dir.path().join("state.json"), state.to_string()).unwrap();
        let store = Store::open(dir.path()).unwrap();
        let hash = crate::store::hex(&sha2::Sha256::digest(b"%PDF-1.7 a"));
        assert_eq!(store.read(|s| s.documents[0].pdf_sha256.clone()), hash);
        assert_eq!(store.missing_texts(10).unwrap().len(), 1);
    }

    #[test]
    fn upgrades_an_existing_database_and_keeps_its_version() {
        let dir = tempfile::tempdir().unwrap();
        {
            let store = Store::open(dir.path()).unwrap();
            let db = store.db.lock().unwrap();
            db.execute_batch("DROP TABLE document_text; PRAGMA user_version = 2;")
                .unwrap();
        }
        for _ in 0..2 {
            let store = Store::open(dir.path()).unwrap();
            let version: u32 = store
                .db
                .lock()
                .unwrap()
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .unwrap();
            assert_eq!(version, 13);
            assert_eq!(store.text_rows().unwrap(), 0);
        }
    }

    #[test]
    fn finds_poppler_from_winget() {
        let dir = tempfile::tempdir().unwrap();
        let package = "oschwartz10612.Poppler_Microsoft.Winget.Source_8wekyb3d8bbwe";
        let bin = dir.path().join(package).join("poppler-25.07.0/Library/bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(dir.path().join("Other.Package/poppler-1")).unwrap();
        assert_eq!(winget_poppler(dir.path()), [bin]);
        assert!(winget_poppler(&dir.path().join("missing")).is_empty());
    }

    // ---------- extraction, with stand-in tools ----------

    use std::path::Path;

    #[cfg(unix)]
    const LONG: &str = "Rechnung Projekt Apollo Gesamtbetrag 1.234,56 EUR";

    #[cfg(unix)]
    use super::testing::tool;

    #[cfg(unix)]
    /// Three pages: page 1 has text, pages 2 and 3 only images (a footer is not enough text).
    fn poppler(dir: &Path, pages: u32) {
        tool(dir, "pdfinfo", &format!("echo 'Pages:          {pages}'"));
        tool(
            dir,
            "pdftotext",
            &format!("printf '{LONG}\\fSeite 2\\f\\f'"),
        );
        // pdftoppm ... -f N -l N ... PREFIX writes PREFIX.png
        tool(
            dir,
            "pdftoppm",
            r#"for a; do last=$a; done; echo "$2" > "$last.png""#,
        );
    }

    #[cfg(unix)]
    fn tesseract(dir: &Path, langs: &str) {
        tool(
            dir,
            "tesseract",
            &format!(
                r#"if [ "$1" = --list-langs ]; then printf 'List of available languages (2):\n{langs}\n'; exit 0; fi
echo "Scanned page $(cat "$1") in $4""#
            ),
        );
    }

    fn tools(dir: &Path) -> Tools {
        Tools {
            dirs: vec![dir.to_path_buf()],
            search_path: false,
            languages: "eng+deu".into(),
        }
    }

    async fn run(dir: &Path, limits: Limits) -> Extraction {
        extract(b"%PDF-1.7", &tools(dir), &limits).await
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn reads_every_page_and_ocrs_only_image_pages() {
        let dir = tempfile::tempdir().unwrap();
        poppler(dir.path(), 3);
        tesseract(dir.path(), "eng\ndeu");
        let read = run(dir.path(), Limits::default()).await;
        assert_eq!(read.status, TextStatus::Extracted, "{read:?}");
        assert_eq!((read.pages, read.ocr_pages, read.unread_pages), (3, 2, 0));
        assert_eq!(read.ocr_text_pages, [2, 3]);
        let pages: Vec<&str> = read.text.split('\u{c}').collect();
        assert_eq!(pages[0].trim(), LONG);
        assert_eq!(pages[1].trim(), "Scanned page 2 in eng+deu");
        assert_eq!(pages[2].trim(), "Scanned page 3 in eng+deu");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ocr_uses_only_installed_languages() {
        let dir = tempfile::tempdir().unwrap();
        poppler(dir.path(), 3);
        tesseract(dir.path(), "eng\nosd");
        let read = run(dir.path(), Limits::default()).await;
        assert!(read.text.contains("Scanned page 2 in eng\n"), "{read:?}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn missing_ocr_keeps_the_embedded_text_as_partial() {
        let dir = tempfile::tempdir().unwrap();
        poppler(dir.path(), 3);
        let read = run(dir.path(), Limits::default()).await;
        assert_eq!(read.status, TextStatus::Partial, "{read:?}");
        assert!(read.missing_tool);
        assert_eq!((read.ocr_pages, read.unread_pages), (0, 2));
        assert!(read.text.starts_with(LONG));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_scan_without_ocr_tools_is_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        poppler(dir.path(), 3);
        tool(dir.path(), "pdftotext", "printf '\\f\\f\\f'");
        let read = run(dir.path(), Limits::default()).await;
        assert_eq!(read.status, TextStatus::Unavailable);
        assert!(read.missing_tool);
    }

    #[tokio::test]
    async fn without_any_tool_nothing_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let read = run(dir.path(), Limits::default()).await;
        assert_eq!(read.status, TextStatus::Unavailable);
        assert!(read.missing_tool && read.text.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_unreadable_pdf_fails() {
        let dir = tempfile::tempdir().unwrap();
        poppler(dir.path(), 3);
        tool(dir.path(), "pdfinfo", "echo 'Syntax Error' >&2; exit 1");
        let read = run(dir.path(), Limits::default()).await;
        assert_eq!(read.status, TextStatus::Failed);
        assert!(!read.missing_tool);
        assert!(read.error.is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn blank_scans_are_empty() {
        let dir = tempfile::tempdir().unwrap();
        poppler(dir.path(), 3);
        tool(dir.path(), "pdftotext", "printf '\\f\\f\\f'");
        tool(
            dir.path(),
            "tesseract",
            r#"[ "$1" = --list-langs ] && printf "List of available languages (1):\\neng\\n"; exit 0"#,
        );
        let read = run(dir.path(), Limits::default()).await;
        assert_eq!(read.status, TextStatus::Empty, "{read:?}");
        assert_eq!(read.ocr_pages, 3);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn limits_leave_pages_unread() {
        let dir = tempfile::tempdir().unwrap();
        poppler(dir.path(), 3);
        tesseract(dir.path(), "eng");
        let pages = run(
            dir.path(),
            Limits {
                max_pages: 2,
                ..Limits::default()
            },
        )
        .await;
        assert_eq!(pages.status, TextStatus::Partial);
        assert_eq!(
            (pages.pages, pages.ocr_pages, pages.unread_pages),
            (3, 1, 1)
        );
        let ocr = run(
            dir.path(),
            Limits {
                max_ocr_pages: 1,
                ..Limits::default()
            },
        )
        .await;
        assert_eq!(
            (ocr.status, ocr.ocr_pages, ocr.unread_pages),
            (TextStatus::Partial, 1, 1)
        );
        let bytes = run(
            dir.path(),
            Limits {
                max_bytes: 10,
                ..Limits::default()
            },
        )
        .await;
        assert_eq!(bytes.status, TextStatus::Partial);
        assert_eq!(bytes.text, &LONG[..10]);
        assert!(!bytes.missing_tool);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_time_budget_stops_extraction() {
        let dir = tempfile::tempdir().unwrap();
        poppler(dir.path(), 3);
        tool(dir.path(), "pdftotext", "sleep 5");
        let started = std::time::Instant::now();
        let limits = Limits {
            budget: std::time::Duration::from_millis(300),
            ..Limits::default()
        };
        let read = run(dir.path(), limits).await;
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
        assert_eq!(read.status, TextStatus::Failed);
    }

    #[cfg(unix)]
    async fn text_of(store: &Store, doc: &Document) -> Extraction {
        for _ in 0..200 {
            if let PdfText::Read(read) = store.pdf_text(doc).unwrap() {
                return read;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("no text for {}", doc.id);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_worker_backfills_and_reads_new_invoices() {
        let tools_dir = tempfile::tempdir().unwrap();
        poppler(tools_dir.path(), 3);
        tesseract(tools_dir.path(), "eng");
        let (_dir, store) = store();
        let store = std::sync::Arc::new(store);
        let old = add(&store, "old", "org", b"%PDF-1.7 old");
        let worker = tokio::spawn(run_worker(
            store.clone(),
            tools(tools_dir.path()),
            Limits::default(),
        ));
        assert_eq!(text_of(&store, &old).await.status, TextStatus::Extracted);

        // Added while the worker waits.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let new = add(&store, "new", "org", b"%PDF-1.7 new");
        assert!(text_of(&store, &new).await.text.starts_with(LONG));
        worker.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_worker_records_a_missing_pdf_file_as_failed() {
        let tools_dir = tempfile::tempdir().unwrap();
        poppler(tools_dir.path(), 1);
        let (dir, store) = store();
        let store = std::sync::Arc::new(store);
        let doc = add(&store, "a", "org", b"%PDF-1.7 a");
        std::fs::remove_file(dir.path().join("documents").join(&doc.pdf_file)).unwrap();
        let worker = tokio::spawn(run_worker(
            store.clone(),
            tools(tools_dir.path()),
            Limits::default(),
        ));
        let read = text_of(&store, &doc).await;
        assert_eq!(read.status, TextStatus::Failed);
        assert!(!read.missing_tool);
        worker.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_worker_reads_invoices_restored_from_the_trash() {
        let tools_dir = tempfile::tempdir().unwrap();
        poppler(tools_dir.path(), 1);
        let (_dir, store) = store();
        let store = std::sync::Arc::new(store);
        let doc = add(&store, "a", "org", b"%PDF-1.7 a");
        let trash = |deleted: bool| {
            store
                .update_documents(|s| {
                    s.documents[0].deleted_at = deleted.then(chrono::Utc::now);
                })
                .unwrap();
        };
        trash(true);
        let worker = tokio::spawn(run_worker(
            store.clone(),
            tools(tools_dir.path()),
            Limits::default(),
        ));
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(store.pdf_text(&doc).unwrap(), PdfText::Pending);
        trash(false);
        assert_eq!(text_of(&store, &doc).await.status, TextStatus::Extracted);
        worker.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ocr_renders_pages_at_a_bounded_size() {
        let dir = tempfile::tempdir().unwrap();
        poppler(dir.path(), 2);
        // Write the render options into the "image"; tesseract reads them back.
        tool(
            dir.path(),
            "pdftoppm",
            r#"for a; do last=$a; done; echo "$*" > "$last.png""#,
        );
        tool(
            dir.path(),
            "tesseract",
            r#"[ "$1" = --list-langs ] && { echo; echo eng; exit 0; }; cat "$1""#,
        );
        let read = run(dir.path(), Limits::default()).await;
        let options = read.text.split('\u{c}').nth(1).unwrap();
        assert!(options.contains("-scale-to 3500"), "{options}");
        assert!(!options.contains("-r "), "{options}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn missing_ocr_languages_count_as_a_missing_tool() {
        let dir = tempfile::tempdir().unwrap();
        poppler(dir.path(), 3);
        tesseract(dir.path(), "osd");
        let read = run(dir.path(), Limits::default()).await;
        assert_eq!(read.status, TextStatus::Partial, "{read:?}");
        assert!(read.missing_tool);
        assert_eq!((read.ocr_pages, read.unread_pages), (0, 2));
        assert!(read.error.unwrap().contains("eng+deu"));
    }

    /// Real Poppler and Tesseract, when installed (the Docker image has them; CI may not).
    #[tokio::test]
    async fn real_tools_read_text_pages_and_scans() {
        let tools = Tools::from_env();
        if !tools.complete() {
            eprintln!("skipped: Poppler or Tesseract is not installed");
            return;
        }
        let limits = Limits::default();
        let read = |pdf: &'static [u8]| extract(pdf, &tools, &limits);

        let text = read(include_bytes!(
            "../tests/fixtures/pdf-text/text-3-pages.pdf"
        ))
        .await;
        assert_eq!(text.status, TextStatus::Extracted, "{text:?}");
        assert_eq!((text.pages, text.ocr_pages), (3, 0));
        assert!(text.text.contains("Müller Bürobedarf GmbH"), "{text:?}");
        let on_page_3 = PdfText::Read(text.clone()).matches(|t| t.contains("Projekt Apollo"));
        assert_eq!(on_page_3, Some(true));
        assert_eq!(text.text.split('\u{c}').count(), 3);

        let scan = read(include_bytes!(
            "../tests/fixtures/pdf-text/scan-2-pages.pdf"
        ))
        .await;
        assert_eq!(scan.status, TextStatus::Extracted, "{scan:?}");
        assert_eq!((scan.pages, scan.ocr_pages), (2, 2));
        for expected in [
            "Müller",
            "RE-2026-0042",
            "1.234,56",
            "Projekt Gemini",
            "Jürgen Größe",
        ] {
            assert!(
                scan.text.contains(expected),
                "{expected} in {:?}",
                scan.text
            );
        }

        let english = read(include_bytes!(
            "../tests/fixtures/pdf-text/english-scan.pdf"
        ))
        .await;
        assert_eq!(
            (english.status, english.ocr_pages),
            (TextStatus::Extracted, 1)
        );
        for expected in ["Invoice number: INV-1001", "Total due: $1,234.56"] {
            assert!(
                english.text.contains(expected),
                "{expected} in {:?}",
                english.text
            );
        }

        let mixed = read(include_bytes!("../tests/fixtures/pdf-text/mixed.pdf")).await;
        assert_eq!(mixed.status, TextStatus::Extracted, "{mixed:?}");
        assert_eq!((mixed.pages, mixed.ocr_pages), (2, 1));
        assert!(
            mixed.text.contains("Gesamtbetrag: 1.234,56 EUR"),
            "{mixed:?}"
        );
        assert!(mixed.text.contains("Projekt Hermes"), "{mixed:?}");
        assert!(mixed.text.contains("Hauptstraße 5"), "{mixed:?}");
    }
}
