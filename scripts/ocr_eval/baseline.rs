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

fn measurement_paths(
    manifest: Option<PathBuf>,
    output: Option<PathBuf>,
) -> anyhow::Result<Option<(PathBuf, PathBuf)>> {
    match (manifest, output) {
        (None, None) => Ok(None),
        (Some(manifest), Some(output)) => Ok(Some((manifest, output))),
        _ => anyhow::bail!("Set both BC_OCR_EVAL_MANIFEST and BC_OCR_EVAL_OUTPUT, or neither"),
    }
}

#[test]
fn unconfigured_benchmark_is_not_enabled_by_ignored_test_selection() {
    assert_eq!(measurement_paths(None, None).unwrap(), None);
}

#[test]
fn partially_configured_benchmark_fails_before_extraction() {
    assert!(measurement_paths(Some(PathBuf::from("manifest.json")), None).is_err());
    assert!(measurement_paths(None, Some(PathBuf::from("results.json"))).is_err());
}

#[test]
fn configured_benchmark_preserves_both_paths() {
    let paths = (
        PathBuf::from("manifest.json"),
        PathBuf::from("results.json"),
    );
    assert_eq!(
        measurement_paths(Some(paths.0.clone()), Some(paths.1.clone())).unwrap(),
        Some(paths)
    );
}

#[tokio::test]
#[ignore = "manual OCR benchmark; requires BC_OCR_EVAL_MANIFEST and BC_OCR_EVAL_OUTPUT"]
async fn measure_baseline() -> anyhow::Result<()> {
    use sha2::{Digest, Sha256};
    let Some((manifest, output)) = measurement_paths(
        std::env::var_os("BC_OCR_EVAL_MANIFEST").map(PathBuf::from),
        std::env::var_os("BC_OCR_EVAL_OUTPUT").map(PathBuf::from),
    )?
    else {
        eprintln!("Skipping manual OCR benchmark: BC_OCR_EVAL_MANIFEST and BC_OCR_EVAL_OUTPUT are not set; no measurements produced");
        return Ok(());
    };
    let manifest = std::fs::read(manifest)?;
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
    std::fs::write(output, serde_json::to_vec_pretty(&records)?)?;
    Ok(())
}
