use crate::invoice_details::{bare_total_label, printed_decimal, total_label, weak_label};
use crate::model::{new_id, DocStatus, Document};
use crate::pdf_text::Tools;
use crate::template::{parse_amount, parse_date};
use anyhow::{bail, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::sync::Semaphore;

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Metadata {
    pub vendor: Option<String>,
    pub invoice_id: Option<String>,
    pub date: Option<String>,
    pub amount: Option<f64>,
    #[serde(skip)]
    pub(crate) exact_amount: Option<String>,
    pub currency: Option<String>,
}

impl Metadata {
    pub fn validate(&mut self) -> Result<()> {
        for value in [
            &mut self.vendor,
            &mut self.invoice_id,
            &mut self.date,
            &mut self.currency,
        ] {
            *value = value
                .take()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
        }
        if self.date.as_deref().is_some_and(|date| {
            date.len() != 10 || chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_err()
        }) {
            bail!("date must use YYYY-MM-DD");
        }
        if self
            .currency
            .as_deref()
            .is_some_and(|code| code.len() != 3 || !code.bytes().all(|c| c.is_ascii_uppercase()))
        {
            bail!("currency must be a three-letter uppercase currency code");
        }
        Ok(())
    }

    pub fn complete(&self) -> bool {
        self.vendor.is_some()
            && self.invoice_id.is_some()
            && self.date.is_some()
            && self.amount.is_some()
            && self.currency.is_some()
    }

    pub fn fill_missing(&mut self, text: &str) {
        let lines: Vec<_> = text.lines().take(500).collect();
        let unsure = crate::payment::invoice::unsure_totals(&lines);
        for (index, line) in lines.iter().enumerate() {
            // Several labels can stand beside each other, and a value behind a wide gap.
            let line = COLON.replace_all(line, ":");
            let cells: Vec<_> = GAP.split(line.trim()).collect();
            for (at, cell) in cells.iter().enumerate() {
                let Some((label, value)) = cell.split_once(':') else {
                    continue;
                };
                let rest = cells[at + 1..]
                    .iter()
                    .take_while(|cell| !cell.contains(':'));
                let all = [value.trim()].into_iter().chain(rest.copied());
                let all: Vec<_> = all.filter(|text| !text.is_empty()).collect();
                let Some(value) = all.first() else {
                    continue;
                };
                // Several numbers can be a count and an amount, and nobody can say which.
                let digit = |c: char| c.is_ascii_digit();
                let numbers = all.iter().filter(|text| text.contains(digit)).count();
                let clear = numbers == 1 && !unsure.contains(&index);
                let amount = if clear && !all.iter().any(|text| crate::payment::invoice::cut(text))
                {
                    all.join(" ")
                } else {
                    String::new()
                };
                self.fill(label, value, &amount, &lines[index + 1..]);
            }
        }
    }

    fn fill(&mut self, label: &str, value: &str, amount: &str, below: &[&str]) {
        if value.len().max(amount.len()) > 256 {
            return;
        }
        match label.trim().to_lowercase().as_str() {
            "vendor" | "supplier" | "lieferant" if self.vendor.is_none() => {
                self.vendor = Some(value.into());
            }
            "invoice number" | "invoice no." | "invoice #" | "rechnungsnummer"
                if self.invoice_id.is_none() =>
            {
                self.invoice_id = crate::payment::invoice::printed_number(value);
            }
            "invoice date" | "rechnungsdatum" if self.date.is_none() => {
                self.date = parse_date(value)
                    .filter(|date| chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok());
            }
            label
                if total_label(label)
                    && !weak_label(label)
                    && self.exact_amount.is_none()
                    && !amount.contains('%') =>
            {
                let Some(exact) = printed_decimal(amount) else {
                    return;
                };
                let below = below.iter().copied();
                if bare_total_label(label)
                    && crate::payment::invoice::before_tax(&exact, None, below)
                {
                    return;
                }
                let Some(number) = exact.parse::<f64>().ok().filter(|n| n.is_finite()) else {
                    return;
                };
                if self.currency.is_none() {
                    self.currency = parse_amount(amount).and_then(|(_, currency)| currency);
                }
                if self.amount.is_none() {
                    self.amount = Some(number);
                    self.exact_amount = Some(exact);
                }
            }
            _ => {}
        }
    }
}

static COLON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+:").expect("colon"));
static GAP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s{2,}|\t").expect("gap"));

static SCAN_SLOTS: Semaphore = Semaphore::const_new(2);

const TOOL_TIME: Duration = Duration::from_secs(15);

fn text(bytes: Vec<u8>) -> Option<String> {
    let text = String::from_utf8_lossy(&bytes);
    (!text.trim().is_empty()).then(|| crate::pdf_text::printable(text.into_owned()))
}

/// Best-effort text recognition for the first page. The original PDF is always retained.
pub async fn recognize(pdf: &[u8]) -> Option<String> {
    let _slot = SCAN_SLOTS.acquire().await.ok()?;
    let tools = Tools::from_env();
    let dir = tempfile::tempdir().ok()?;
    let input = dir.path().join("input.pdf");
    tokio::fs::write(&input, pdf).await.ok()?;
    let input = input.to_str()?;
    let first_page = ["-f", "1", "-l", "1", "-layout", input, "-"];
    if let Some(text) = tools
        .run("pdftotext", &first_page, TOOL_TIME)
        .await
        .ok()
        .and_then(text)
    {
        return Some(text);
    }
    let languages = tools.ocr_languages(TOOL_TIME).await?;
    crate::pdf_text::scanned_page(&tools, input, dir.path(), 1, &languages, 2 * TOOL_TIME)
        .await
        .ok()
        .filter(|text| !text.trim().is_empty())
}

/// An unreviewed invoice for the Inbox, with what the scan or its sender says about it.
pub(crate) fn document(store: &crate::store::Store, org: &str, metadata: Metadata) -> Document {
    let vendor = metadata
        .vendor
        .as_deref()
        .and_then(|name| store.vendor_for(org, name, None));
    let ambiguous_vendor = metadata.vendor.is_some() && vendor.is_none();
    Document {
        id: new_id(),
        org_id: org.to_owned(),
        doc_type: "invoice".into(),
        date: metadata.date.unwrap_or_default(),
        vendor: vendor
            .as_ref()
            .map(|v| v.name.clone())
            .or(metadata.vendor)
            .unwrap_or_default(),
        vendor_id: vendor.map(|v| v.id),
        invoice_id: metadata.invoice_id.unwrap_or_default(),
        amount: metadata.amount,
        currency: metadata.currency,
        note: String::new(),
        provider: "scan".into(),
        integration_id: None,
        status: DocStatus::Pending,
        created_at: chrono::Utc::now(),
        deleted_at: None,
        exported_at: None,
        pdf_file: String::new(),
        pdf_sha256: String::new(),
        invoice_details: crate::invoice_details::Details {
            fields: metadata
                .exact_amount
                .map(|amount| (crate::invoice_details::Field::Total, Some(amount)))
                .into_iter()
                .collect(),
            ..Default::default()
        },
        payment_review: None,
        email: None,
        metadata: if ambiguous_vendor {
            BTreeMap::from([("vendor_match_ambiguous".into(), true.into())])
        } else {
            Default::default()
        },
        exports: Default::default(),
        run_id: None,
        tags: Default::default(),
        type_check: None,
        same_invoice: None,
        accepted_by_person: false,
        auto_accepted: false,
    }
}

pub(crate) fn decode_image(bytes: &[u8]) -> Result<image::DynamicImage> {
    use image::ImageDecoder;
    anyhow::ensure!(bytes.len() <= 20 << 20, "Scan exceeds 20 MiB");
    let format = image::guess_format(bytes)?;
    anyhow::ensure!(
        matches!(format, image::ImageFormat::Png | image::ImageFormat::Jpeg),
        "Send a PNG or JPEG scan"
    );
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(6000);
    limits.max_image_height = Some(6000);
    limits.max_alloc = Some(128 << 20);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    anyhow::ensure!(
        u64::from(width) * u64::from(height) <= 24_000_000,
        "Scan exceeds 24 megapixels"
    );
    let orientation = decoder.orientation()?;
    let mut image = image::DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image)
}

pub(crate) fn image_to_pdf(bytes: &[u8]) -> Result<Vec<u8>> {
    use std::io::Write;
    let image = decode_image(bytes)?.into_rgba8();
    let (width, height) = image.dimensions();
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    // Flatten transparency against the white page before embedding losslessly.
    for row in image.rows() {
        let rgb: Vec<_> = row
            .flat_map(|pixel| {
                let [r, g, b, a] = pixel.0;
                let alpha = u16::from(a);
                [r, g, b].map(|v| ((u16::from(v) * alpha + 255 * (255 - alpha) + 127) / 255) as u8)
            })
            .collect();
        encoder.write_all(&rgb)?;
    }
    let pixels = encoder.finish()?;
    picture_page(width, height, "/DeviceRGB", "/FlateDecode", &pixels)
}

/// A PDF with one page that shows a picture. `color` and `filter` say how `pixels` are stored.
pub(crate) fn picture_page(
    width: u32,
    height: u32,
    color: &str,
    filter: &str,
    pixels: &[u8],
) -> Result<Vec<u8>> {
    use std::io::Write;
    let scale = 842.0 / f64::from(width.max(height));
    let (w, h) = (f64::from(width) * scale, f64::from(height) * scale);
    // A one-page PDF with a single image XObject and no user-controlled PDF syntax.
    let content = format!("q {w:.4} 0 0 {h:.4} 0 0 cm /Scan Do Q\n");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w:.4} {h:.4}] /Resources << /XObject << /Scan 4 0 R >> >> /Contents 5 0 R >>"),
        format!("<< /Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace {color} /BitsPerComponent 8 /Filter {filter} /Length {} >>", pixels.len()),
        format!("<< /Length {} >>", content.len()),
    ];
    let mut pdf = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        let number = index + 1;
        offsets.push(pdf.len());
        writeln!(pdf, "{number} 0 obj\n{object}")?;
        if number >= 4 {
            pdf.extend_from_slice(b"stream\n");
            pdf.extend_from_slice(if number == 4 {
                pixels
            } else {
                content.as_bytes()
            });
            pdf.extend_from_slice(b"\nendstream\n");
        }
        pdf.extend_from_slice(b"endobj\n");
    }
    let xref = pdf.len();
    let size = offsets.len() + 1;
    writeln!(pdf, "xref\n0 {size}\n0000000000 65535 f ")?;
    for offset in offsets {
        writeln!(pdf, "{offset:010} 00000 n ")?;
    }
    writeln!(
        pdf,
        "trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF"
    )?;
    anyhow::ensure!(pdf.len() <= 20 << 20, "Converted scan exceeds 20 MiB");
    Ok(pdf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognition_uses_explicit_total_even_when_the_balance_is_printed_first() {
        let mut metadata = Metadata::default();
        metadata.fill_missing("Amount due: EUR 80.00");
        assert_eq!(metadata.amount, None);
        metadata.fill_missing(
            "Total due: EUR 80.00
Invoice total: EUR 100.1234567890123456789",
        );
        assert_eq!(
            metadata.exact_amount.as_deref(),
            Some("100.1234567890123456789")
        );
    }

    #[test]
    fn recognition_skips_a_sum_before_tax_and_a_label_as_number() {
        let mut metadata = Metadata::default();
        metadata.fill_missing(
            "Rechnungsnummer: siehe unten\nGesamt: 100,00\n20% USt: 20,00\nZu zahlen: 120,00",
        );
        assert_eq!(metadata.amount, None);
        assert_eq!(metadata.invoice_id, None);
    }

    #[test]
    fn recognition_does_not_take_the_price_of_an_item() {
        for label in ["Gesamtpreis", "Gesamtpreis brutto"] {
            let mut metadata = Metadata::default();
            metadata.fill_missing(&format!("{label}: 12,00 €\nRechnungsbetrag: 36,00 €"));
            assert_eq!(metadata.amount, Some(36.0));
        }
    }

    #[test]
    fn recognition_reads_labels_beside_each_other() {
        let mut metadata = Metadata::default();
        metadata.fill_missing(
            "Lieferant: Muster Handels GmbH      Rechnungsnummer:   RE-2026-0815
Test Kunde AG                       Rechnungsdatum : 01.12.2026
                                    Gesamtbetrag:    240,00   EUR",
        );
        assert_eq!(metadata.vendor.as_deref(), Some("Muster Handels GmbH"));
        assert_eq!(metadata.invoice_id.as_deref(), Some("RE-2026-0815"));
        assert_eq!(metadata.date.as_deref(), Some("2026-12-01"));
        assert_eq!(metadata.amount, Some(240.));
        assert_eq!(metadata.currency.as_deref(), Some("EUR"));

        for line in [
            "Gesamt:      3      450,00 €",
            "Total:   12      100      200",
        ] {
            let mut metadata = Metadata::default();
            metadata.fill_missing(line);
            assert_eq!(metadata.amount, None, "{line}");
        }
    }

    #[test]
    fn recognition_keeps_invoice_total_with_its_currency() {
        let text = "Amount due: USD 80.00\nInvoice total: EUR 100.00";
        let mut inferred = Metadata::default();
        inferred.fill_missing(text);
        assert_eq!(inferred.amount, Some(100.0));
        assert_eq!(inferred.currency.as_deref(), Some("EUR"));

        let mut supplied = Metadata {
            currency: Some("GBP".into()),
            ..Default::default()
        };
        supplied.fill_missing(text);
        assert_eq!(supplied.currency.as_deref(), Some("GBP"));

        let mut no_total_currency = Metadata::default();
        no_total_currency.fill_missing("Amount due: USD 80.00\nInvoice total: 100.00");
        assert_eq!(no_total_currency.amount, Some(100.0));
        assert_eq!(no_total_currency.currency, None);
    }

    #[test]
    fn recognition_fills_missing_fields_and_preserves_supplied_values() {
        let mut metadata = Metadata {
            vendor: Some("Client vendor".into()),
            ..Default::default()
        };
        metadata.fill_missing("Lieferant: OCR vendor\nRechnungsnummer: A-123\nRechnungsdatum: 15.11.2026\nGesamtbetrag: EUR 1.234,56");
        assert!(metadata.complete());
        assert_eq!(metadata.vendor.as_deref(), Some("Client vendor"));
        assert_eq!(metadata.invoice_id.as_deref(), Some("A-123"));
        assert_eq!(metadata.date.as_deref(), Some("2026-11-15"));
        assert_eq!(metadata.amount, Some(1234.56));
        assert_eq!(metadata.currency.as_deref(), Some("EUR"));
    }
}
