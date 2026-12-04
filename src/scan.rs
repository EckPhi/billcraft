use crate::pdf_text::Tools;
use crate::template::{parse_amount, parse_date};
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::sync::Semaphore;

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Metadata {
    pub vendor: Option<String>,
    pub invoice_id: Option<String>,
    pub date: Option<String>,
    pub amount: Option<f64>,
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
        for line in text.lines().take(500) {
            let Some((label, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim();
            if value.is_empty() || value.len() > 256 {
                continue;
            }
            match label.trim().to_lowercase().as_str() {
                "vendor" | "supplier" | "lieferant" if self.vendor.is_none() => {
                    self.vendor = Some(value.into());
                }
                "invoice number" | "invoice no." | "invoice #" | "rechnungsnummer"
                    if self.invoice_id.is_none() =>
                {
                    self.invoice_id = Some(value.into());
                }
                "invoice date" | "rechnungsdatum" if self.date.is_none() => {
                    self.date = parse_date(value)
                        .filter(|date| chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok());
                }
                "total due" | "amount due" | "grand total" | "gesamtbetrag" | "rechnungsbetrag" => {
                    if let Some((amount, currency)) =
                        parse_amount(value).filter(|(amount, _)| amount.is_finite())
                    {
                        self.amount = self.amount.or(Some(amount));
                        if self.currency.is_none() {
                            self.currency = currency;
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

static SCAN_SLOTS: Semaphore = Semaphore::const_new(2);

const TOOL_TIME: Duration = Duration::from_secs(15);

fn text(bytes: Vec<u8>) -> Option<String> {
    let text = String::from_utf8_lossy(&bytes);
    (!text.trim().is_empty()).then(|| text.into_owned())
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
    let prefix = dir.path().join("page");
    let render = [
        "-f",
        "1",
        "-l",
        "1",
        "-scale-to",
        "2400",
        "-singlefile",
        "-png",
        input,
        prefix.to_str()?,
    ];
    tools.run("pdftoppm", &render, TOOL_TIME).await.ok()?;
    let page = prefix.with_extension("png");
    let languages = tools.ocr_languages(TOOL_TIME).await?;
    tools
        .run(
            "tesseract",
            &[page.to_str()?, "stdout", "-l", &languages],
            TOOL_TIME,
        )
        .await
        .ok()
        .and_then(text)
}

#[cfg(test)]
mod tests {
    use super::*;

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
