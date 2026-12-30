//! Manual paired benchmark. Routine test runs never submit documents.
use super::{layout, plugin, provider, qr, worker, Analysis, Instruction, MODEL};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

mod detailed;

#[derive(Deserialize)]
struct Corpus {
    kind: String,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    id: String,
    file: String,
    sha256: String,
    tags: Vec<String>,
    classification: String,
    transcript: Vec<String>,
    invoice: BTreeMap<String, Option<String>>,
    slips: Vec<Slip>,
    #[serde(default)]
    invoice_payments: Option<Vec<Slip>>,
    qr: Vec<(u32, String)>,
    #[serde(default)]
    detailed: detailed::Truth,
}

#[derive(Deserialize)]
struct Slip {
    page: u32,
    fields: BTreeMap<String, Option<String>>,
}

fn edit_distance<T: Eq>(expected: &[T], actual: &[T]) -> usize {
    let mut previous: Vec<_> = (0..=actual.len()).collect();
    let mut next = vec![0; previous.len()];
    for (row, left) in expected.iter().enumerate() {
        next[0] = row + 1;
        for (col, right) in actual.iter().enumerate() {
            next[col + 1] = (previous[col + 1] + 1)
                .min(next[col] + 1)
                .min(previous[col] + usize::from(left != right));
        }
        std::mem::swap(&mut previous, &mut next);
    }
    previous[actual.len()]
}

fn plain(text: &str) -> String {
    text.lines()
        .map(|line| {
            line.trim_start_matches('#')
                .replace("**", "")
                .replace('|', " ")
        })
        .collect::<Vec<_>>()
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn text_score(gold: &[String], pages: &BTreeMap<u32, String>) -> Result<Value> {
    let mut result = Vec::new();
    for (index, expected) in gold.iter().enumerate() {
        let page = index as u32 + 1;
        let actual = pages.get(&page).map(String::as_str).unwrap_or("");
        ensure!(
            expected.len() <= 16_384 && actual.len() <= 16_384,
            "Page exceeds text scoring limit"
        );
        let (expected, actual) = (plain(expected), plain(actual));
        let words: Vec<_> = expected.split_whitespace().collect();
        let actual_words: Vec<_> = actual.split_whitespace().collect();
        let chars: Vec<_> = expected.chars().collect();
        let actual_chars: Vec<_> = actual.chars().collect();
        result.push(json!({
            "page":page, "missing":actual.is_empty(),
            "characters":chars.len(), "character_errors":edit_distance(&chars, &actual_chars),
            "words":words.len(), "word_errors":edit_distance(&words, &actual_words),
        }));
    }
    Ok(json!(result))
}

fn field_score(expected: Option<&str>, actual: Option<&str>) -> &'static str {
    match (expected, actual) {
        (None, None) => "correct_absence",
        (None, Some(_)) => "unexpected",
        (Some(_), None) => "missing",
        (Some(expected), Some(actual)) if expected == actual => "correct",
        _ => "incorrect",
    }
}

fn score_invoice_payments(expected: &[Slip], analysis: Option<&Analysis>) -> Value {
    let mut actual: Vec<_> = analysis
        .iter()
        .flat_map(|analysis| &analysis.instructions)
        .filter(|instruction| {
            instruction.invoice_text
                && instruction
                    .printed
                    .iter()
                    .any(|(field, candidate)| candidate.normalized(field).is_some())
        })
        .collect();
    let mut detected = 0;
    let rows: Vec<_> = expected.iter().map(|account| {
        let expected_iban = account.fields.get("iban").and_then(Option::as_deref);
        let source = actual.iter().position(|instruction| instruction.evidence.page == account.page
            && expected_iban.is_none_or(|iban| instruction.printed.get("iban")
                .and_then(|candidate| candidate.normalized("iban")).as_deref() == Some(iban)))
            .map(|index| actual.remove(index));
        detected += usize::from(source.is_some());
        let fields: BTreeMap<_, _> = account.fields.iter().map(|(field, expected)| {
            let actual = source.and_then(|instruction| instruction.printed.get(field));
            let value = actual.and_then(|candidate| candidate.normalized(field));
            (field, json!({
                "outcome":field_score(expected.as_deref(), value.as_deref()),
                "state":actual.map(|candidate| &candidate.state),
                "page_evidence":actual.filter(|candidate| !candidate.evidence.quote.is_empty()).map(|candidate| candidate.evidence.page),
                "region":actual.is_some_and(|candidate| candidate.evidence.region.is_some())
            }))
        }).collect();
        json!({"page":account.page,"detected":source.is_some(),"fields":fields})
    }).collect();
    json!({"accounts":rows,"tp":detected,"fp":actual.len(),"fn":expected.len()-detected})
}

fn score(case: &Case, pages: &BTreeMap<u32, String>, analysis: Option<&Analysis>) -> Result<Value> {
    let invoice: BTreeMap<_, _> = case
        .invoice
        .iter()
        .map(|(field, expected)| {
            let actual = analysis.and_then(|result| result.invoice.get(field));
            let outcome = field_score(
                expected.as_deref(),
                actual.map(|suggestion| suggestion.value.as_str()),
            );
            (
                field,
                json!({"outcome":outcome,"page_evidence":actual.map(|s| s.evidence.page),
                       "region":actual.is_some_and(|s| s.evidence.region.is_some())}),
            )
        })
        .collect();
    let mut actual_slips: Vec<_> = analysis
        .iter()
        .flat_map(|analysis| &analysis.instructions)
        .filter(|instruction| {
            !instruction.invoice_text
                && (instruction.qr_code.is_none() || !instruction.printed.is_empty())
        })
        .collect();
    let mut slips = Vec::new();
    let mut tp = 0;
    for expected in &case.slips {
        let matched = actual_slips
            .iter()
            .position(|instruction| instruction.evidence.page == expected.page)
            .map(|index| actual_slips.remove(index));
        tp += usize::from(matched.is_some());
        let fields: BTreeMap<_, _> = expected.fields.iter().map(|(field, expected)| {
            let actual = matched.and_then(|instruction| instruction.printed.get(field));
            let value = actual.and_then(|candidate| candidate.value.as_deref());
            let outcome = if expected.is_none() {
                match actual.map(|candidate| candidate.state.as_str()) {
                    Some("blank") => "correct_blank",
                    Some("absent") | None => "expected_blank_missing",
                    Some(state) => state,
                }
            } else {
                field_score(expected.as_deref(), value)
            };
            (field, json!({"outcome":outcome,"state":actual.map(|candidate| &candidate.state),
                "page_evidence":actual.filter(|c| !c.evidence.quote.is_empty()).map(|c| c.evidence.page),
                "region":actual.is_some_and(|c| c.evidence.region.is_some())}))
        }).collect();
        slips.push(json!({"page":expected.page,"detected":matched.is_some(),"fields":fields}));
    }
    Ok(json!({
        "classification":analysis.map(|a| &a.classification), "expected_classification":case.classification,
        "partial":analysis.is_none_or(|a| a.partial), "text":text_score(&case.transcript,pages)?,
        "invoice":invoice, "slips":slips, "slip_detection":{"tp":tp,"fp":actual_slips.len(),"fn":case.slips.len()-tp},
        "invoice_payments":case.invoice_payments.as_ref().map(|expected| score_invoice_payments(expected, analysis)),
        "paired_payment_amounts":analysis.iter().flat_map(|analysis| &analysis.instructions)
            .filter(|instruction| !instruction.printed.is_empty() && !instruction.qr.is_empty())
            .map(|instruction| json!({"page":instruction.evidence.page,"comparison":instruction.comparison("amount")}))
            .collect::<Vec<_>>(),
    }))
}

async fn exact_qr(pdf: &[u8], case: &Case) -> Result<(Value, Vec<Instruction>)> {
    let started = Instant::now();
    let mut codes = Vec::new();
    for page in 1..=case.transcript.len() as u32 {
        let image = qr::render_page(pdf, page).await?;
        codes.extend(qr::decode_image(&image, page)?);
    }
    Ok((score_qr(case, &codes, started.elapsed().as_millis()), codes))
}

fn score_qr(case: &Case, codes: &[Instruction], elapsed_ms: u128) -> Value {
    let mut expected = case.qr.clone();
    let mut unexpected = 0;
    let mut unreadable = 0;
    for instruction in codes {
        if let Some(code) = &instruction.qr_code {
            if let Some(payload) = &code.payload_base64 {
                if let Some(index) = expected
                    .iter()
                    .position(|item| item.0 == instruction.evidence.page && &item.1 == payload)
                {
                    expected.remove(index);
                } else {
                    unexpected += 1;
                }
            } else {
                unreadable += 1;
            }
        }
    }
    json!({"expected":case.qr.len(),"exact":case.qr.len()-expected.len(),
           "unexpected":unexpected,"unreadable":unreadable,"ms":elapsed_ms})
}

async fn attach_assisted_qr(
    pdf: &[u8],
    case: &Case,
    analysis: &mut Analysis,
    mut codes: Vec<Instruction>,
) -> Value {
    let started = Instant::now();
    worker::refine_codes(pdf, analysis, &mut codes).await;
    let score = score_qr(case, &codes, started.elapsed().as_millis());
    worker::attach_codes(analysis, codes);
    score
}

fn page_map(text: &str) -> BTreeMap<u32, String> {
    text.split('\u{c}')
        .enumerate()
        .map(|(i, text)| (i as u32 + 1, text.into()))
        .collect()
}

fn layout_pages(pages: &BTreeMap<u32, String>) -> Vec<layout::Page> {
    pages
        .iter()
        .map(|(&number, text)| layout::Page {
            number,
            lines: text
                .lines()
                .map(|line| layout::Line {
                    text: line.into(),
                    region: None,
                })
                .collect(),
        })
        .collect()
}

fn submit_options(corpus: &Corpus, pages: u32) -> Result<Option<String>> {
    match std::env::var("BC_OCR_PILOT_LIVE").as_deref() {
        Err(_) => Ok(None),
        Ok("synthetic") if corpus.kind == "synthetic" => live_key(pages).map(Some),
        Ok("approved") if corpus.kind == "approved" => live_key(pages).map(Some),
        _ => anyhow::bail!("Live mode must explicitly match the corpus kind"),
    }
}

fn live_key(pages: u32) -> Result<String> {
    let budget: u32 = std::env::var("BC_OCR_PILOT_PAGE_BUDGET")
        .context("Set the pilot page budget")?
        .parse()?;
    ensure!(
        pages <= budget,
        "Corpus exceeds the explicit pilot page budget"
    );
    let key =
        std::env::var("BC_MISTRAL_PILOT_KEY").context("Missing dedicated pilot credential")?;
    ensure!(!key.trim().is_empty(), "Missing dedicated pilot credential");
    Ok(key)
}

#[tokio::test]
#[ignore = "manual benchmark, hosted calls require a separately authorized opt-in"]
async fn run_corpus() -> Result<()> {
    let manifest = std::env::var_os("BC_OCR_PILOT_MANIFEST");
    let output = std::env::var_os("BC_OCR_PILOT_OUTPUT");
    let (manifest, output) = match (manifest, output) {
        (Some(manifest), Some(output)) => (manifest, output),
        (None, None) if std::env::var_os("BC_OCR_PILOT_LIVE").is_none() => return Ok(()),
        _ => anyhow::bail!("Set both BC_OCR_PILOT_MANIFEST and BC_OCR_PILOT_OUTPUT"),
    };
    let template = std::env::var("BC_OCR_PILOT_TEMPLATE").unwrap_or_else(|_| "standard".into());
    ensure!(
        matches!(template.as_str(), "standard" | "detailed"),
        "Unknown pilot template"
    );
    let manifest = Path::new(&manifest);
    let manifest_bytes = std::fs::read(manifest)?;
    use sha2::{Digest, Sha256};
    let manifest_sha256 = crate::store::hex(&Sha256::digest(&manifest_bytes));
    let corpus: Corpus = serde_json::from_slice(&manifest_bytes)?;
    if template == "detailed" {
        ensure!(
            corpus.cases.iter().any(|case| !case.detailed.is_empty()),
            "Detailed pilot needs at least one annotated case"
        );
    }
    ensure!(!corpus.cases.is_empty(), "Empty corpus");
    let mut seen = std::collections::BTreeSet::new();
    let mut documents = Vec::new();
    let mut total_pages = 0;
    for case in &corpus.cases {
        ensure!(seen.insert(&case.id), "Duplicate case ID");
        let path = manifest.parent().unwrap_or(Path::new(".")).join(&case.file);
        let source =
            std::fs::read(path).with_context(|| format!("Cannot read case {}", case.id))?;
        ensure!(
            crate::store::hex(&Sha256::digest(&source)) == case.sha256,
            "Checksum differs for {}",
            case.id
        );
        let pdf = if source.starts_with(b"%PDF-") {
            source
        } else {
            crate::scan::image_to_pdf(&source)?
        };
        let pages = qr::page_count(&pdf).await?;
        ensure!(
            pages as usize == case.transcript.len() && pdf.len() <= 20 << 20 && pages <= 20,
            "Incorrect page count or input limits for {}",
            case.id
        );
        ensure!(
            case.detailed
                .values()
                .flatten()
                .all(|field| (1..=pages).contains(&field.page)),
            "Incorrect detailed evidence page for {}",
            case.id
        );
        total_pages += pages;
        documents.push(pdf);
    }
    let key = submit_options(&corpus, total_pages)?;
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)?;
    let tools = crate::pdf_text::Tools::from_env();
    ensure!(tools.complete(), "Poppler and Tesseract are required");
    let mut records = Vec::new();
    for (case, pdf) in corpus.cases.iter().zip(documents) {
        let started = Instant::now();
        let text = crate::pdf_text::extract(&pdf, &tools, &Default::default()).await;
        let text_ms = started.elapsed().as_millis();
        ensure!(
            !text.missing_tool,
            "Missing OCR language data or local tools"
        );
        let pages = page_map(&text.text);
        let count = case.transcript.len() as u32;
        let mut layout = layout::analyze(
            layout_pages(&pages),
            count,
            "poppler-tesseract-layout".into(),
            false,
        )?;
        let (qr, codes) = exact_qr(&pdf, case).await?;
        worker::attach_codes(&mut layout, codes.clone());
        let started = Instant::now();
        let mut metadata = crate::scan::Metadata::default();
        if let Some(text) = crate::scan::recognize(&pdf).await {
            metadata.fill_missing(&text);
        }
        let intake = [
            ("vendor", metadata.vendor),
            ("invoice_id", metadata.invoice_id),
            ("date", metadata.date),
            ("amount", metadata.amount.map(|amount| amount.to_string())),
            ("currency", metadata.currency),
        ]
        .into_iter()
        .collect::<BTreeMap<_, _>>();
        let mut record = json!({
            "id":case.id,"tags":case.tags,"pages":count,"invoice_case":matches!(case.classification.as_str(),"ordinary_invoice" | "attached_slip"),
            "local":{"text_ms":text_ms,"intake_ms":started.elapsed().as_millis(),"text_status":text.status,
                "intake_invoice":case.invoice.iter().map(|(name,expected)|
                    (name,field_score(expected.as_deref(),intake.get(name.as_str()).and_then(|v|v.as_deref()))))
                    .collect::<BTreeMap<_,_>>(),"scores":score(case,&pages,Some(&layout))?},
            "qr":qr
        });
        if !case.detailed.is_empty() {
            record["local"]["detailed"] = detailed::score(&case.detailed, Some(&layout), None);
        }
        if let Some(key) = &key {
            let request = detailed::request(&pdf, count, template == "detailed")?;
            let started = Instant::now();
            let client = super::transport::client()?;
            let response = client
                .post("https://api.eu.mistral.ai/v1/ocr")
                .bearer_auth(key)
                .json(&request)
                .send()
                .await
                .map_err(|_| anyhow::anyhow!("Mistral request outcome unknown"));
            let response = match response {
                Ok(response) => super::transport::json(response, "Mistral").await,
                Err(error) => Err(error),
            };
            let latency_ms = started.elapsed().as_millis();
            record["hosted"] = match response {
                Ok(response) => {
                    let pages = response["pages"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|page| {
                            Some((
                                u32::try_from(page["index"].as_u64()?)
                                    .ok()?
                                    .checked_add(1)?,
                                page["markdown"].as_str()?.to_owned(),
                            ))
                        })
                        .collect();
                    let reading =
                        plugin::testing::reading(plugin::testing::MISTRAL, &response).ok();
                    let mut analysis = reading
                        .as_ref()
                        .and_then(|reading| provider::interpret(reading, count).ok());
                    let assisted_qr = match &mut analysis {
                        Some(analysis) => {
                            Some(attach_assisted_qr(&pdf, case, analysis, codes).await)
                        }
                        None => None,
                    };
                    let mut hosted = json!({"ms":latency_ms,"status":if analysis.is_some() {"completed"} else {"invalid_response"},
                        "usage_pages":response["usage_info"]["pages_processed"].as_u64(),
                        "estimated_usd":count as f64 * 0.005,"scores":score(case,&pages,analysis.as_ref())?});
                    if let Some(assisted_qr) = assisted_qr {
                        hosted["qr_assisted"] = assisted_qr;
                    }
                    if !case.detailed.is_empty() {
                        let experimental = reading.as_ref().filter(|_| template == "detailed");
                        hosted["detailed"] =
                            detailed::score(&case.detailed, analysis.as_ref(), experimental);
                    }
                    hosted
                }
                Err(error) => {
                    let mut hosted = json!({"ms":latency_ms,"status":"request_failed","error":error.to_string(),
                    "usage_pages":null,"estimated_usd":count as f64 * 0.005,"scores":score(case,&BTreeMap::new(),None)?});
                    if !case.detailed.is_empty() {
                        hosted["detailed"] = detailed::score(&case.detailed, None, None);
                    }
                    hosted
                }
            };
        }
        records.push(record);
    }
    serde_json::to_writer_pretty(
        file,
        &json!({"model":MODEL,"hosted":key.is_some(),"template":template,"manifest_sha256":manifest_sha256,"cases":records}),
    )?;
    Ok(())
}

#[tokio::test]
async fn assisted_qr_retry_scores_recovered_bytes_and_attaches_them() -> Result<()> {
    let corpus: Corpus = serde_json::from_slice(include_bytes!(
        "../../tests/fixtures/payment-slips/pilot-manifest.json"
    ))?;
    let case = corpus
        .cases
        .iter()
        .find(|case| case.file == "matched.pdf")
        .unwrap();
    let pdf = include_bytes!("../../tests/fixtures/payment-slips/matched.pdf");
    let (_, decoded) = exact_qr(pdf, case).await?;
    let evidence = &decoded[0].evidence;
    let mut analysis = layout::analyze(
        Vec::new(),
        case.transcript.len() as u32,
        "fixture".into(),
        false,
    )?;
    analysis.qr_locations.push(qr::Location {
        page: evidence.page,
        region: evidence.region.unwrap(),
    });
    let baseline = score_qr(case, &[], 0);
    let assisted = attach_assisted_qr(pdf, case, &mut analysis, Vec::new()).await;
    assert_eq!(baseline["exact"], 0);
    assert_eq!(assisted["exact"], 1);
    assert_eq!(assisted["unexpected"], 0);
    assert_eq!(analysis.instructions.len(), 1);
    assert!(!analysis.instructions[0].qr.is_empty());
    Ok(())
}

#[test]
fn ordinary_account_scoring_matches_accounts_by_iban_and_penalizes_misses() {
    let fields = |iban: &str, reference: &str| {
        [
            ("iban".into(), Some(iban.into())),
            ("reference".into(), Some(reference.into())),
        ]
        .into()
    };
    let expected = [
        Slip {
            page: 1,
            fields: fields("AT611904300234573201", "A-REF"),
        },
        Slip {
            page: 1,
            fields: fields("DE89370400440532013000", "B-REF"),
        },
    ];
    let mut analysis = layout::analyze(Vec::new(), 1, "fixture".into(), false).unwrap();
    let mut row = Instruction::new(1, "Bank B".into());
    row.invoice_text = true;
    row.printed.insert(
        "iban".into(),
        layout::candidate("iban", "DE89370400440532013000", "IBAN B", 1, None),
    );
    row.printed.insert(
        "reference".into(),
        layout::candidate("reference", "A-REF", "Reference A", 1, None),
    );
    analysis.instructions.push(row);
    let result = score_invoice_payments(&expected, Some(&analysis));
    assert_eq!(result["tp"], 1);
    assert_eq!(result["fp"], 0);
    assert_eq!(result["fn"], 1);
    assert_eq!(
        result["accounts"][0]["fields"]["iban"]["outcome"],
        "missing"
    );
    assert_eq!(
        result["accounts"][1]["fields"]["reference"]["outcome"],
        "incorrect"
    );
}
