//! Local QR decoding is independent of model annotations.
use super::{Candidate, Instruction};
use anyhow::{bail, ensure, Result};
use std::collections::BTreeMap;
use std::time::Duration;

pub fn parse_epc(bytes: &[u8], page: u32) -> Result<BTreeMap<String, Candidate>> {
    ensure!(bytes.len() <= 331, "Oversize EPC QR");
    let header = bytes.split(|b| *b == b'\n').nth(2).unwrap_or_default();
    let encoding = match header.strip_suffix(b"\r").unwrap_or(header) {
        b"1" => encoding_rs::UTF_8,
        b"2" => encoding_rs::WINDOWS_1252,
        b"3" => encoding_rs::ISO_8859_2,
        b"4" => encoding_rs::ISO_8859_4,
        b"5" => encoding_rs::ISO_8859_5,
        b"6" => encoding_rs::ISO_8859_7,
        b"7" => encoding_rs::ISO_8859_10,
        b"8" => encoding_rs::ISO_8859_15,
        _ => bail!("Unsupported EPC encoding"),
    };
    let latin1: String;
    let (text, errors) = if header.strip_suffix(b"\r").unwrap_or(header) == b"2" {
        latin1 = bytes.iter().map(|b| char::from(*b)).collect();
        (std::borrow::Cow::Borrowed(latin1.as_str()), false)
    } else {
        let (text, _, errors) = encoding.decode(bytes);
        (text, errors)
    };
    ensure!(!errors, "Invalid EPC encoding");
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
        !lines[5].is_empty()
            && lines[5].chars().count() <= 70
            && super::normalize("iban", lines[6]).is_some(),
        "Invalid EPC payee or IBAN"
    );
    ensure!(
        lines[4].is_empty() && lines[1] == "002"
            || [8, 11].contains(&lines[4].len())
                && lines[4]
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()),
        "Invalid EPC BIC"
    );
    let mut fields = BTreeMap::new();
    for (field, raw) in [("payee", lines[5]), ("iban", lines[6]), ("currency", "EUR")] {
        fields.insert(field.into(), Candidate::decoded(field, raw, page));
    }
    let at = |n| lines.get(n).copied().unwrap_or("");
    if !at(7).is_empty() {
        let raw = at(7)
            .strip_prefix("EUR")
            .ok_or_else(|| anyhow::anyhow!("EPC amount must use EUR"))?;
        let amount =
            super::normalize("amount", raw).ok_or_else(|| anyhow::anyhow!("Invalid EPC amount"))?;
        ensure!(
            !raw.contains(',') && amount != "0.00" && amount.split('.').next().unwrap().len() <= 9,
            "Invalid EPC amount"
        );
        fields.insert("amount".into(), Candidate::decoded("amount", raw, page));
    }
    ensure!(
        at(8).len() <= 4 && (at(9).is_empty() || at(10).is_empty()),
        "Invalid EPC remittance"
    );
    for (field, raw, max) in [("reference", at(9), 35), ("remittance", at(10), 140)] {
        ensure!(raw.chars().count() <= max, "EPC reference too long");
        if !raw.is_empty() {
            fields.insert(field.into(), Candidate::decoded(field, raw, page));
        }
    }
    ensure!(at(11).chars().count() <= 70, "EPC information too long");
    Ok(fields)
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

pub fn decode_png(bytes: &[u8], page: u32) -> Result<Vec<Instruction>> {
    let image = image::load_from_memory(bytes)?.to_luma8();
    let (width, height) = image.dimensions();
    let mut prepared = rqrr::PreparedImage::prepare(image);
    let mut results = Vec::new();
    for (index, grid) in prepared.detect_grids().into_iter().enumerate() {
        let mut payload = Vec::new();
        let mut instruction = Instruction::new(page, "QR code".into());
        instruction.id = format!("qr-{page}-{index}");
        let xs: Vec<_> = grid
            .bounds
            .iter()
            .map(|p| p.x as f64 / f64::from(width))
            .collect();
        let ys: Vec<_> = grid
            .bounds
            .iter()
            .map(|p| p.y as f64 / f64::from(height))
            .collect();
        instruction.evidence.region = Some([
            xs.iter().copied().fold(1., f64::min),
            ys.iter().copied().fold(1., f64::min),
            xs.iter().copied().fold(0., f64::max),
            ys.iter().copied().fold(0., f64::max),
        ]);
        if grid.decode_to(&mut payload).is_err() {
            instruction
                .warnings
                .push("QR code could not be decoded".into());
        } else {
            match parse_epc(&payload, page) {
                Ok(mut fields) => {
                    for candidate in fields.values_mut() {
                        candidate.evidence.region = instruction.evidence.region;
                    }
                    instruction.qr = fields;
                }
                Err(_) => instruction
                    .warnings
                    .push("Unsupported or invalid QR code; no payment values adopted".into()),
            }
        }
        results.push(instruction);
    }
    Ok(results)
}
