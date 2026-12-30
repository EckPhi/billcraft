//! Independent job loop: no tagging notification, acceptance transition or export calls.
use super::*;
use crate::store::Store;
use anyhow::{ensure, Context, Result};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{timeout, timeout_at, Instant};

pub(super) const LOCAL_MODEL: &str = "local-qr";
pub(super) const UNPAIRED_QR: &str = "QR not paired with a printed slip; review separately";

pub fn tools() -> crate::pdf_text::Tools {
    crate::pdf_text::Tools::from_env()
}

pub(super) async fn refine_codes(
    pdf: &[u8],
    analysis: &mut Analysis,
    codes: &mut Vec<Instruction>,
) {
    let hints = std::mem::take(&mut analysis.qr_locations);
    let _ = timeout(
        Duration::from_secs(25),
        qr::refine_locations(pdf, hints, codes),
    )
    .await;
}

/// Group a single slip and QR on the same page for an unverified comparison.
pub fn attach_codes(analysis: &mut Analysis, codes: Vec<Instruction>) {
    let mut by_page: BTreeMap<u32, Vec<Instruction>> = BTreeMap::new();
    for code in codes {
        by_page.entry(code.evidence.page).or_default().push(code);
    }
    for (page, mut codes) in by_page {
        let printed: Vec<_> = analysis
            .instructions
            .iter_mut()
            .filter(|i| i.evidence.page == page && !i.printed.is_empty())
            .collect();
        if printed.len() == 1 && codes.len() == 1 && !codes[0].qr.is_empty() {
            let code = codes.pop().unwrap();
            let instruction = printed.into_iter().next().unwrap();
            instruction.qr = code.qr;
            instruction.qr_code = code.qr_code;
            instruction.warnings.extend(code.warnings);
        } else {
            for code in &mut codes {
                if !code.qr.is_empty() {
                    code.warnings.push(UNPAIRED_QR.into());
                }
            }
            analysis.instructions.extend(codes);
        }
    }
    for instruction in &mut analysis.instructions {
        instruction.bind_identity();
    }
}

/// Retain the last printed OCR evidence for this exact document and provider.
pub(super) fn with_cached_printed(local: &Analysis, mut prior: Analysis) -> Analysis {
    prior.instructions.retain(|instruction| {
        !instruction.printed.is_empty()
            || (instruction.qr_code.is_none()
                && instruction.qr.is_empty()
                && instruction.evidence.quote != "QR code")
    });
    for instruction in &mut prior.instructions {
        instruction.qr.clear();
        if instruction
            .qr_code
            .take()
            .is_some_and(|code| code.status == qr::Status::Swiss)
        {
            instruction
                .warnings
                .retain(|warning| warning != qr::ADDITIONAL_DATA_WARNING);
        }
    }
    prior.partial = true;
    prior.warnings.clone_from(&local.warnings);
    prior
        .warnings
        .push("Showing cached printed OCR evidence with the latest local QR scan.".into());
    attach_codes(&mut prior, local.instructions.clone());
    prior
}

pub async fn analyze(
    pdf: &[u8],
    setup: &Setup,
    resume: Option<&str>,
    persist: impl Fn(&str) -> Result<()> + Sync,
    permit: ocr::Permit<'_>,
    submit: ocr::Submit<'_>,
) -> Result<Analysis> {
    ensure!(
        pdf.len() <= 20 << 20 && pdf.starts_with(b"%PDF-"),
        "Payment analysis supports PDFs up to 20 MiB"
    );
    let pages = qr::page_count(pdf).await?;
    let mut local = Analysis {
        detailed_invoice: Default::default(),
        qr_locations: Vec::new(),
        invoice: Default::default(),
        classification: "uncertain".into(),
        pages,
        partial: false,
        model: LOCAL_MODEL.into(),
        instructions: vec![],
        warnings: vec![],
    };
    scan_codes(&mut local, Duration::from_secs(60), |page| async move {
        let bytes = qr::render_page(pdf, page).await?;
        tokio::task::spawn_blocking(move || qr::decode_image(&bytes, page)).await?
    })
    .await;

    if !setup.settings.enabled || !setup.credentials_configured() {
        let reason = if setup.approval_required() {
            "The address of the OCR provider is not approved. Approve it under Settings → Plugins."
        } else {
            "Printed OCR is unavailable."
        };
        local
            .warnings
            .push(format!("{reason} Showing local QR evidence."));
        return Ok(local);
    }

    match timeout(
        Duration::from_secs(240),
        ocr::extract(ocr::OcrRequest {
            pdf,
            pages,
            setup,
            resume,
            persist: &persist,
            permit,
            submit,
        }),
    )
    .await
    {
        Ok(Ok(mut printed)) => {
            printed.partial |= local.partial;
            printed.warnings.extend(local.warnings);
            refine_codes(pdf, &mut printed, &mut local.instructions).await;
            attach_codes(&mut printed, local.instructions);
            Ok(printed)
        }
        Ok(Err(error)) => {
            local.partial = true;
            local
                .warnings
                .push(format!("Printed OCR unavailable: {error}."));
            Ok(local)
        }
        Err(_) => {
            local.partial = true;
            local.warnings.push("Printed OCR deadline reached.".into());
            Ok(local)
        }
    }
}

async fn scan_codes<F>(analysis: &mut Analysis, budget: Duration, mut scan: impl FnMut(u32) -> F)
where
    F: Future<Output = Result<Vec<Instruction>>>,
{
    let deadline = Instant::now() + budget;
    let mut codes = Vec::new();
    for page in 1..=analysis.pages {
        match timeout_at(deadline, scan(page)).await {
            Ok(Ok(decoded)) => codes.extend(decoded),
            Ok(Err(_)) => {
                analysis.partial = true;
                analysis.warnings.push(format!(
                    "QR evidence unavailable for page {page}. Check the original document."
                ));
            }
            Err(_) => {
                analysis.partial = true;
                analysis.warnings.push(format!(
                    "QR scan timed out on page {page}. Check pages {page}–{} for QR codes.",
                    analysis.pages
                ));
                break;
            }
        }
    }
    analysis.instructions.extend(codes);
    for instruction in &mut analysis.instructions {
        instruction.bind_identity();
    }
}

pub async fn worker(store: Arc<Store>) {
    if let Err(error) = store.recover_payments() {
        eprintln!("Could not recover payment jobs: {error}");
    }
    loop {
        let jobs = match store.pending_payments() {
            Ok(jobs) => jobs,
            Err(error) => {
                eprintln!("Could not load payment jobs: {error}");
                tokio::time::sleep(Duration::from_secs(30)).await;
                continue;
            }
        };
        if jobs.is_empty() {
            store.payment_wanted.notified().await;
            continue;
        }
        for job in jobs {
            if !matches!(store.claim_payment(&job), Ok(true)) {
                continue;
            }
            let config = store.ocr_setup(&job.org).unwrap_or_else(|error| {
                eprintln!("Could not load the OCR settings: {error:#}");
                None
            });
            let enabled = config.as_ref().is_some_and(|c| c.settings.enabled);
            // For example, the plugin was deleted a moment ago. The job waits like the others.
            if config.as_ref().is_some_and(Setup::waits) {
                if let Err(error) = store.unclaim_payment(&job) {
                    eprintln!("Could not keep a payment job: {error}");
                }
                continue;
            }
            // The settings, the key or the plugin can change while the pages are searched for codes.
            let used = config.clone();
            let submitted = AtomicBool::new(false);
            let result = async {
                let config = config
                    .filter(|c| c.settings.fingerprint() == job.fingerprint)
                    .context("Payment configuration changed")?;
                crate::store::validate_pdf_name(&job.file)?;
                let path = store.pdf_path(&job.file);
                ensure!(
                    tokio::fs::metadata(&path).await?.len() <= 20 << 20,
                    "PDF exceeds payment analysis limit"
                );
                let pdf = tokio::fs::read(path)
                    .await
                    .context("Original PDF is unavailable")?;
                analyze(
                    &pdf,
                    &config,
                    job.operation.as_deref(),
                    |url| store.set_payment_operation(&job, url),
                    &|| {
                        store.ocr_setup_unchanged(&job.org, &config)?;
                        store.payment_permitted(&job)
                    },
                    &|pages| {
                        store.reserve_payment_pages(&job, pages, &config)?;
                        submitted.store(true, Ordering::Relaxed);
                        Ok(())
                    },
                )
                .await
            }
            .await;
            let local = !result.as_ref().is_ok_and(|a| a.model != LOCAL_MODEL);
            if local && !submitted.into_inner() && store.payment_setup_changed(&job, &used) {
                if let Err(error) = store.postpone_payment(&job) {
                    eprintln!("Could not keep a payment job: {error}");
                }
                continue;
            }
            match result {
                Ok(analysis) => {
                    // A disabled/deleted organization or changed configuration discards in-flight output.
                    let valid = store.read(|s| {
                        s.organizations.iter().any(|o| {
                            o.id == job.org
                                && o.payment_ocr.enabled == enabled
                                && o.payment_ocr.fingerprint() == job.fingerprint
                        }) && s.documents.iter().any(|d| {
                            d.org_id == job.org
                                && d.pdf_sha256 == job.hash
                                && d.deleted_at.is_none()
                        })
                    });
                    if valid {
                        if let Err(error) = store.save_payment_analysis(
                            &job.org,
                            &job.hash,
                            &job.fingerprint,
                            &analysis,
                        ) {
                            eprintln!("Could not save payment analysis: {error}");
                        }
                    } else {
                        let _ = store.fail_payment(
                            &job,
                            "Payment OCR configuration changed while processing",
                        );
                    }
                }
                Err(error) => {
                    let _ = store.fail_payment(&job, &error.to_string());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn qr_deadline_preserves_printed_and_completed_qr_evidence() {
        let mut slip = Instruction::new(1, "Zahlungsanweisung".into());
        slip.printed.insert(
            "amount".into(),
            Candidate::printed("blank", "", "Betrag:", 1),
        );
        let mut analysis = Analysis {
            detailed_invoice: Default::default(),
            qr_locations: Vec::new(),
            invoice: Default::default(),
            classification: "attached_slip".into(),
            pages: 3,
            partial: false,
            model: MODEL.into(),
            instructions: vec![slip],
            warnings: vec![],
        };
        scan_codes(
            &mut analysis,
            Duration::from_millis(10),
            |page| async move {
                match page {
                    1 => {
                        let mut code = Instruction::new(1, "QR".into());
                        code.qr
                            .insert("amount".into(), Candidate::decoded("amount", "15.00", 1));
                        Ok(vec![code])
                    }
                    2 => std::future::pending().await,
                    _ => panic!("scan continued after the deadline"),
                }
            },
        )
        .await;
        let codes = analysis.instructions.split_off(1);
        attach_codes(&mut analysis, codes);
        assert!(analysis.partial);
        assert!(analysis.warnings[0].contains("pages 2–3"));
        assert_eq!(analysis.instructions[0].printed["amount"].state, "blank");
        assert_eq!(
            analysis.instructions[0].qr["amount"].value.as_deref(),
            Some("15.00")
        );
    }

    #[test]
    fn multiple_forms_or_codes_are_never_combined() {
        let mut a = Analysis {
            detailed_invoice: Default::default(),
            qr_locations: Vec::new(),
            invoice: Default::default(),
            classification: "attached_slip".into(),
            pages: 2,
            partial: false,
            model: MODEL.into(),
            instructions: vec![
                Instruction::new(1, "one".into()),
                Instruction::new(1, "two".into()),
            ],
            warnings: vec![],
        };
        for i in &mut a.instructions {
            i.printed
                .insert("payee".into(), Candidate::printed("value", "A", "A", 1));
        }
        let mut qr = Instruction::new(1, "qr".into());
        qr.qr
            .insert("payee".into(), Candidate::decoded("payee", "B", 1));
        attach_codes(&mut a, vec![qr]);
        assert_eq!(a.instructions.len(), 3);
        assert!(a.instructions[0].qr.is_empty());
        assert!(!a.instructions[2].warnings.is_empty());
    }
    #[test]
    fn intake_deduplicates_and_restart_marks_unknown_outcomes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let org = store.org("").id;
        store.update(|s| {
            s.organizations[0].payment_ocr = crate::payment::plugin::testing::setup(
                serde_json::json!({"enabled": true, "region": "eu"}),
            )
            .settings
        });
        plugin::testing::install(&store);
        let doc = serde_json::from_value(
            serde_json::json!({"id":"a","org_id":org,"type":"invoice","date":"","provider":"scan","pdf_file":"","created_at":"2026-12-01T00:00:00Z"}),
        )?;
        let doc = store.add_document(doc, b"%PDF-1.7 job").unwrap();
        store.schedule_payment_intake(&doc)?;
        let jobs = store.pending_payments()?;
        assert_eq!(jobs.len(), 1);
        assert!(store.claim_payment(&jobs[0])?);
        assert!(!store.claim_payment(&jobs[0])?);
        store.recover_payments()?;
        let job = store
            .payment_job(&org, &doc.pdf_sha256, &jobs[0].fingerprint)?
            .unwrap();
        assert_eq!(job.status, "failed");
        assert!(job.error.unwrap().contains("outcome unknown"));
        assert!(store.pending_payments()?.is_empty());
        Ok(())
    }
}
