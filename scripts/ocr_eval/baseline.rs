//! Opt-in measurement of the actual application paths, without importing documents or exporting.
use super::{extract, Limits, Tools};
use serde::Deserialize;
use serde_json::json;
use std::path::PathBuf;
use std::time::Instant;

#[derive(Deserialize)]
struct Manifest {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    id: String,
    pdf: PathBuf,
    sha256: String,
}

#[tokio::test]
#[ignore = "manual OCR benchmark; requires BC_OCR_EVAL_MANIFEST and BC_OCR_EVAL_OUTPUT"]
async fn measure_baseline() -> anyhow::Result<()> {
    use sha2::{Digest, Sha256};
    let manifest = std::fs::read(std::env::var("BC_OCR_EVAL_MANIFEST")?)?;
    let manifest: Manifest = serde_json::from_slice(&manifest)?;
    let tools = Tools::from_env();
    anyhow::ensure!(
        tools.complete(),
        "Install Poppler and Tesseract before benchmarking"
    );
    anyhow::ensure!(
        tools
            .ocr_languages(std::time::Duration::from_secs(5))
            .await
            .as_deref()
            == Some("deu+eng"),
        "Benchmark requires deu+eng; do not silently compare different languages"
    );
    let mut records = Vec::new();
    for case in manifest.cases {
        let pdf = std::fs::read(&case.pdf)?;
        anyhow::ensure!(
            format!("{:x}", Sha256::digest(&pdf)) == case.sha256,
            "{}: fixture checksum changed",
            case.id
        );
        for repeat in 0..3 {
            let started = Instant::now();
            let text = extract(&pdf, &tools, &Limits::default()).await;
            let text_ms = started.elapsed().as_millis();
            let started = Instant::now();
            let scan_text = crate::scan::recognize(&pdf).await;
            let mut fields = crate::scan::Metadata::default();
            if let Some(text) = &scan_text {
                fields.fill_missing(text);
            }
            records.push(json!({
                "id": case.id, "repeat": repeat, "sha256": case.sha256,
                "text_ms": text_ms, "text": text,
                "scan_ms": started.elapsed().as_millis(),
                "scan": {"text": scan_text, "fields": fields},
            }));
        }
    }
    std::fs::write(
        std::env::var("BC_OCR_EVAL_OUTPUT")?,
        serde_json::to_vec_pretty(&records)?,
    )?;
    Ok(())
}
