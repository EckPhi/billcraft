//! Local QR decoding is independent of model annotations.
use super::{normalize, Candidate, Evidence, Instruction};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};

mod swiss;

pub(super) const ADDITIONAL_DATA_WARNING: &str =
    "Swiss QR-bill has malformed additional data. Payment fields are available.";
use anyhow::{bail, ensure, Result};
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Epc,
    Swiss,
    Unrelated,
    Unsupported,
    Invalid,
    Unreadable,
    Notification,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Observation {
    pub status: Status,
    pub payload_base64: Option<String>,
    pub evidence: Evidence,
}

struct PaymentDetails<'a> {
    payee: &'a str,
    iban: &'a str,
    bic: Option<&'a str>,
    currency: &'a str,
    amount: Option<&'a str>,
    reference: Option<&'a str>,
    remittance: Option<&'a str>,
}

impl PaymentDetails<'_> {
    fn candidates(self, evidence: &Evidence) -> BTreeMap<String, Candidate> {
        [
            ("payee", Some(self.payee)),
            ("iban", Some(self.iban)),
            ("bic", self.bic),
            ("currency", Some(self.currency)),
            ("amount", self.amount),
            ("reference", self.reference),
            ("remittance", self.remittance),
        ]
        .into_iter()
        .filter_map(|(field, raw)| {
            let raw = raw.filter(|value| !value.is_empty())?;
            let mut candidate = Candidate::decoded(field, raw, evidence.page);
            candidate.evidence = evidence.clone();
            Some((field.into(), candidate))
        })
        .collect()
    }
}

fn epc_text(bytes: &[u8]) -> Result<std::borrow::Cow<'_, str>> {
    ensure!(bytes.len() <= 331, "Oversize EPC QR");
    let charset = header_lines(bytes).nth(2).unwrap_or_default();
    if charset == b"2" {
        return Ok(bytes
            .iter()
            .map(|b| char::from(*b))
            .collect::<String>()
            .into());
    }
    let encoding = match charset {
        b"1" => encoding_rs::UTF_8,
        b"3" => encoding_rs::ISO_8859_2,
        b"4" => encoding_rs::ISO_8859_4,
        b"5" => encoding_rs::ISO_8859_5,
        b"6" => encoding_rs::ISO_8859_7,
        b"7" => encoding_rs::ISO_8859_10,
        b"8" => encoding_rs::ISO_8859_15,
        _ => bail!("Unsupported EPC encoding"),
    };
    encoding
        .decode_without_bom_handling_and_without_replacement(bytes)
        .ok_or_else(|| anyhow::anyhow!("Invalid EPC encoding"))
}

fn parse_epc_text(text: &str) -> Result<PaymentDetails<'_>> {
    ensure!(!text.ends_with('\n'), "Unexpected EPC trailing separator");
    let lines: Vec<_> = text.lines().collect();
    ensure!(
        lines.len() >= 7
            && lines.len() <= 12
            && lines[0] == "BCD"
            && ["001", "002"].contains(&lines[1])
            && lines[3] == "SCT",
        "Unsupported QR format"
    );
    ensure!(
        !lines[5].trim().is_empty() && lines[5].chars().count() <= 70 && valid_iban(lines[6]),
        "Invalid EPC payee or IBAN"
    );
    ensure!(
        lines[4].is_empty() && lines[1] == "002"
            || [8, 11].contains(&lines[4].len())
                && lines[4].as_bytes()[..6].iter().all(u8::is_ascii_uppercase)
                && lines[4]
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()),
        "Invalid EPC BIC"
    );
    let at = |n| lines.get(n).copied().unwrap_or("");
    let amount = if at(7).is_empty() {
        None
    } else {
        let amount = at(7)
            .strip_prefix("EUR")
            .ok_or_else(|| anyhow::anyhow!("EPC amount must use EUR"))?;
        ensure!(valid_amount(amount, false), "Invalid EPC amount");
        Some(amount)
    };
    ensure!(
        at(8).len() <= 4
            && at(8).bytes().all(|b| b.is_ascii_alphanumeric())
            && (at(9).is_empty() || at(10).is_empty()),
        "Invalid EPC remittance"
    );
    ensure!(
        at(9).chars().count() <= 35
            && at(10).chars().count() <= 140
            && at(11).chars().count() <= 70,
        "EPC field too long"
    );
    if at(9).get(..2).is_some_and(|s| s.eq_ignore_ascii_case("RF")) {
        ensure!(valid_rf(at(9)), "Invalid EPC RF reference");
    }
    ensure!(
        !lines.iter().any(|line| line.chars().any(char::is_control)),
        "Invalid EPC characters"
    );
    Ok(PaymentDetails {
        payee: lines[5],
        iban: lines[6],
        bic: Some(lines[4]),
        currency: "EUR",
        amount,
        reference: Some(at(9)),
        remittance: Some(at(10)),
    })
}

#[cfg(test)]
pub fn parse_epc(bytes: &[u8], page: u32) -> Result<BTreeMap<String, Candidate>> {
    let text = epc_text(bytes)?;
    Ok(
        parse_epc_text(&text)?
            .candidates(&Instruction::new(page, "Decoded EPC QR".into()).evidence),
    )
}

fn valid_iban(value: &str) -> bool {
    value
        .bytes()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        && normalize("iban", value).is_some()
}

fn valid_rf(value: &str) -> bool {
    let value = value.to_ascii_uppercase();
    let bytes = value.as_bytes();
    if !(5..=25).contains(&bytes.len())
        || !bytes.starts_with(b"RF")
        || !bytes[2..4].iter().all(u8::is_ascii_digit)
        || !bytes.iter().all(u8::is_ascii_alphanumeric)
    {
        return false;
    }
    bytes[4..]
        .iter()
        .chain(&bytes[..4])
        .fold(0u32, |remainder, b| {
            if b.is_ascii_digit() {
                (remainder * 10 + u32::from(b - b'0')) % 97
            } else {
                (remainder * 100 + u32::from(b - b'A' + 10)) % 97
            }
        })
        == 1
}

fn valid_amount(amount: &str, swiss: bool) -> bool {
    let (whole, fraction) = amount.split_once('.').unwrap_or((amount, ""));
    (1..=9).contains(&whole.len())
        && whole.bytes().all(|b| b.is_ascii_digit())
        && fraction.bytes().all(|b| b.is_ascii_digit())
        && whole.bytes().chain(fraction.bytes()).any(|b| b != b'0')
        && if swiss {
            fraction.len() == 2 && (whole.len() == 1 || !whole.starts_with('0'))
        } else {
            fraction.len() <= 2 && !amount.ends_with('.')
        }
}

fn header_lines(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes
        .split(|b| *b == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
}

fn payment(
    payload: &[u8],
    evidence: &mut Evidence,
    warnings: &mut Vec<String>,
) -> (Status, BTreeMap<String, Candidate>) {
    let mut header = header_lines(payload);
    let kind = header.next();
    let version = header.next();
    let charset = header.next();
    match kind {
        Some(b"BCD") => {
            if version.is_some_and(|v| !matches!(v, b"001" | b"002"))
                || charset.is_some_and(|cs| {
                    !matches!(cs, b"1" | b"2" | b"3" | b"4" | b"5" | b"6" | b"7" | b"8")
                })
                || header.next().is_some_and(|scheme| scheme != b"SCT")
            {
                return (Status::Unsupported, BTreeMap::new());
            }
            evidence.quote = "Decoded EPC QR".into();
            match epc_text(payload).and_then(|text| Ok(parse_epc_text(&text)?.candidates(evidence)))
            {
                Ok(fields) => (Status::Epc, fields),
                Err(_) => (Status::Invalid, BTreeMap::new()),
            }
        }
        Some(b"SPC") => {
            evidence.quote = "Decoded Swiss QR-bill".into();
            match swiss::parse(payload) {
                Ok((details, bad_suffix)) => {
                    if bad_suffix {
                        warnings.push(ADDITIONAL_DATA_WARNING.into());
                    }
                    (Status::Swiss, details.candidates(evidence))
                }
                Err(status) => (status, BTreeMap::new()),
            }
        }
        _ => (Status::Unrelated, BTreeMap::new()),
    }
}

pub(super) fn observe(payload: Option<&[u8]>, mut evidence: Evidence) -> Instruction {
    let mut warnings = Vec::new();
    let (status, fields) = match payload {
        Some(payload) => payment(payload, &mut evidence, &mut warnings),
        None => (Status::Unreadable, BTreeMap::new()),
    };
    let mut instruction = Instruction::new(evidence.page, evidence.quote.clone());
    instruction.evidence = evidence.clone();
    instruction.qr = fields;
    instruction.warnings = warnings;
    instruction.qr_code = Some(Observation {
        status,
        payload_base64: payload.map(|bytes| STANDARD.encode(bytes)),
        evidence,
    });
    instruction
}

pub async fn page_count(pdf: &[u8]) -> Result<u32> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("input.pdf");
    tokio::fs::write(&path, pdf).await?;
    let bytes = super::worker::tools()
        .run(
            "pdfinfo",
            &[path.to_str().unwrap()],
            Duration::from_secs(10),
        )
        .await
        .map_err(|_| anyhow::anyhow!("Cannot read PDF page count; install Poppler"))?;
    let text = String::from_utf8_lossy(&bytes);
    let pages = text
        .lines()
        .find_map(|line| {
            line.strip_prefix("Pages:")
                .and_then(|n| n.trim().parse::<u32>().ok())
        })
        .ok_or_else(|| anyhow::anyhow!("Cannot read PDF pages"))?;
    ensure!(
        (1..=20).contains(&pages),
        "Payment analysis supports 1–20 PDF pages"
    );
    Ok(pages)
}

pub async fn render_page(pdf: &[u8], page: u32) -> Result<Vec<u8>> {
    ensure!((1..=20).contains(&page), "Invalid source page");
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("input.pdf");
    let prefix = dir.path().join("page");
    tokio::fs::write(&path, pdf).await?;
    let n = page.to_string();
    super::worker::tools()
        .run(
            "pdftoppm",
            &[
                "-f",
                &n,
                "-l",
                &n,
                "-scale-to",
                "2400",
                "-singlefile",
                "-png",
                path.to_str().unwrap(),
                prefix.to_str().unwrap(),
            ],
            Duration::from_secs(15),
        )
        .await
        .map_err(|_| anyhow::anyhow!("Cannot render source page; install Poppler"))?;
    Ok(tokio::fs::read(prefix.with_extension("png")).await?)
}

pub fn decode_image(bytes: &[u8], page: u32) -> Result<Vec<Instruction>> {
    let image = crate::scan::decode_image(bytes)?.into_luma8();
    let largest = image.width().max(image.height());
    // Retain the original pixels for one bounded retry if a page render enlarged
    // a low-resolution scan enough to obscure its module boundaries.
    let mut results = detect(image.clone(), page);
    if largest > 640 && (results.is_empty() || results.iter().any(is_unreadable)) {
        let scale = 320.0 / f64::from(largest);
        let reduced = image::imageops::resize(
            &image,
            ((f64::from(image.width()) * scale).round() as u32).max(1),
            ((f64::from(image.height()) * scale).round() as u32).max(1),
            image::imageops::FilterType::Triangle,
        );
        for code in detect(reduced, page) {
            if let Some(prior) = results.iter_mut().find(|prior| overlaps(prior, &code)) {
                if is_unreadable(prior) && !is_unreadable(&code) {
                    *prior = code;
                }
            } else {
                results.push(code);
            }
        }
    }
    Ok(results)
}

fn is_unreadable(code: &Instruction) -> bool {
    code.qr_code
        .as_ref()
        .is_some_and(|code| code.status == Status::Unreadable)
}

fn overlaps(a: &Instruction, b: &Instruction) -> bool {
    let (Some(a), Some(b)) = (a.evidence.region, b.evidence.region) else {
        return false;
    };
    let intersection =
        (a[2].min(b[2]) - a[0].max(b[0])).max(0.) * (a[3].min(b[3]) - a[1].max(b[1])).max(0.);
    let union = (a[2] - a[0]) * (a[3] - a[1]) + (b[2] - b[0]) * (b[3] - b[1]) - intersection;
    intersection > union * 0.5
}

fn detect(image: image::GrayImage, page: u32) -> Vec<Instruction> {
    let (width, height) = image.dimensions();
    let mut prepared = rqrr::PreparedImage::prepare(image);
    let mut results = Vec::new();
    for grid in prepared.detect_grids() {
        let mut payload = Vec::new();
        let mut region = [1_f64, 1_f64, 0_f64, 0_f64];
        for point in grid.bounds {
            let x = (f64::from(point.x) / f64::from(width)).clamp(0., 1.);
            let y = (f64::from(point.y) / f64::from(height)).clamp(0., 1.);
            region = [
                region[0].min(x),
                region[1].min(y),
                region[2].max(x),
                region[3].max(y),
            ];
        }
        let decoded = grid.decode_to(&mut payload).is_ok();
        results.push(observe(
            decoded.then_some(payload.as_slice()),
            Evidence {
                page,
                quote: "QR code".into(),
                region: Some(region),
            },
        ));
    }
    results
}
