//! Sends the requests of OCR plugins and checks the fields they recognized against the text of
//! each page.
use super::{
    ocr::{OcrProvider, OcrRequest, Submit},
    plugin::Reading,
    *,
};
use anyhow::{ensure, Context, Result};

pub(super) struct Mistral;

impl OcrProvider for Mistral {
    async fn extract(request: OcrRequest<'_>) -> Result<Analysis> {
        let OcrRequest {
            pdf,
            pages,
            settings,
            permit,
            submit,
            ..
        } = request;
        permit()?;
        let plugin = plugin::mistral()?;
        let key = settings
            .key()
            .with_context(|| format!("{} API key is not configured", plugin.name()))?;
        let fields = settings.mistral_template.clone();
        // The plugin runs before BillCraft counts the pages, so its failure costs nothing.
        let mut body = tokio::task::spawn_blocking(move || {
            plugin.prepare(pages, &mistral_template::wanted(fields.as_deref()))
        })
        .await??;
        plugin::insert_pdf(&mut body, pdf)?;
        let endpoint = plugin.endpoint(&settings.region)?;
        let response = send(plugin.name(), body, pages, endpoint, key, submit).await?;
        let reading = tokio::task::spawn_blocking(move || plugin.read(response)).await??;
        let mut analysis = interpret(&reading, pages)?;
        mistral_template::apply_annotations(
            &reading,
            &mut analysis,
            settings.mistral_template.as_deref(),
        );
        Ok(analysis)
    }
}

/// Response bodies and transport errors are never shown to the user (may contain secrets).
pub(super) async fn send(
    name: &str,
    body: Value,
    pages: u32,
    endpoint: &str,
    key: String,
    submit: Submit<'_>,
) -> Result<Value> {
    let client = transport::client()?;
    let request = client
        .post(endpoint)
        .bearer_auth(key)
        .json(&body)
        .build()
        .with_context(|| format!("Could not prepare the {name} request"))?;
    submit(pages)?;
    let response = client.execute(request).await.map_err(|_| {
        anyhow::anyhow!("{name} request outcome unknown; retry manually to avoid duplicate charges")
    })?;
    transport::json(response, name).await
}

pub(super) fn text_key(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn heading_text(line: &str) -> &str {
    line.trim_matches(|c: char| c.is_whitespace() || "#*_".contains(c))
}

fn slip_section(markdown: &str, label: &str, other_labels: &[&str]) -> Option<String> {
    let label = text_key(heading_text(label));
    let mut lines = markdown.lines();
    lines.find(|line| text_key(heading_text(line)) == label)?;
    let mut body = Vec::new();
    let mut section_ended = false;
    for line in lines {
        let heading = heading_text(line);
        if text_key(heading) == label {
            return None;
        }
        section_ended |= line.trim_start().starts_with('#')
            || layout::form(heading)
            || layout::invoice(heading)
            || other_labels
                .iter()
                .any(|label| heading == heading_text(label));
        if !section_ended {
            body.push(line);
        }
    }
    Some(text_key(&body.join("\n")))
}

pub fn interpret(reading: &Reading, expected_pages: u32) -> Result<Analysis> {
    let annotation = &reading.fields;
    let pages = &reading.pages;
    ensure!(pages.len() <= 20, "Too many OCR pages");
    let mut page_map = BTreeMap::new();
    for page in pages {
        ensure!(
            (1..=expected_pages).contains(&page.number)
                && page_map.insert(page.number, page).is_none(),
            "Invalid or repeated OCR page"
        );
    }
    let partial = page_map.len() != expected_pages as usize
        || pages.iter().any(|page| page.text.trim().is_empty());
    let classification = annotation["classification"]
        .as_str()
        .context("Missing document classification")?;
    ensure!(
        [
            "ordinary_invoice",
            "attached_slip",
            "standalone_slip",
            "uncertain"
        ]
        .contains(&classification),
        "Invalid document classification"
    );
    let mut analysis = Analysis {
        detailed_invoice: Default::default(),
        qr_locations: Vec::new(),
        invoice: Default::default(),
        classification: if partial { "uncertain" } else { classification }.into(),
        pages: expected_pages,
        partial,
        model: reading.model.clone(),
        instructions: vec![],
        warnings: vec![],
    };
    analysis.qr_locations = annotation["qr_locations"]
        .as_array()
        .into_iter()
        .flatten()
        .take(qr::LOCATION_LIMIT)
        .filter_map(|value| serde_json::from_value::<qr::Location>(value.clone()).ok())
        .filter(|hint| hint.valid(expected_pages) && page_map.contains_key(&hint.page))
        .collect();
    let instructions = annotation["instructions"]
        .as_array()
        .context("Missing payment instructions")?;
    ensure!(instructions.len() <= 20, "Too many payment instructions");
    for (index, instruction) in instructions.iter().enumerate() {
        let page_number = instruction["page"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .context("Invalid payment page")?;
        let Some(page) = page_map.get(&page_number) else {
            analysis
                .warnings
                .push("Payment instruction has no source page".into());
            analysis.classification = "uncertain".into();
            continue;
        };
        let markdown = page.text.as_str();
        let text = text_key(markdown);
        let label = instruction["label"].as_str().unwrap_or("");
        let form_label = label.to_lowercase();
        let is_form = [
            "zahlungsanweisung",
            "zahlschein",
            "erlagschein",
            "payment slip",
            "transfer form",
        ]
        .iter()
        .any(|label| form_label.contains(label));
        if !is_form || !text.contains(&text_key(label)) {
            analysis
                .warnings
                .push("Printed slip has no supported form label".into());
            analysis.classification = "uncertain".into();
            continue;
        }
        let mut result = Instruction::new(page_number, label.into());
        result.id = format!("printed-{page_number}-{index}");
        result.evidence.region = region_for(page, label);
        let other_labels: Vec<_> = instructions
            .iter()
            .enumerate()
            .filter(|(other, form)| *other != index && form["page"] == instruction["page"])
            .filter_map(|(_, form)| form["label"].as_str())
            .collect();
        let section = slip_section(markdown, label, &other_labels);
        if section.is_none() {
            result.warnings.push(
                "Printed form heading could not be located uniquely; check original page".into(),
            );
        }
        for field in FIELDS {
            let input = &instruction["fields"][field];
            let state = input["state"].as_str().unwrap_or("absent");
            ensure!(
                ["value", "blank", "absent", "unreadable"].contains(&state),
                "Invalid field state"
            );
            let raw = input["raw"].as_str().unwrap_or("");
            let quote = input["quote"].as_str().unwrap_or("");
            ensure!(
                raw.len() <= 512 && quote.len() <= 4096,
                "Payment evidence too long"
            );
            let mut candidate = Candidate::printed(state, raw, quote, page_number);
            let quote_lower = quote.to_lowercase();
            let is_payment_amount = *field != "amount"
                || [
                    "betrag",
                    "amount due",
                    "amount to pay",
                    "payment amount",
                    "zu zahlen",
                    "zahlbetrag",
                ]
                .iter()
                .any(|label| quote_lower.contains(label))
                    && ![
                        "rechnungsbetrag",
                        "invoice total",
                        "grand total",
                        "gesamtbetrag",
                        "netto",
                        "net amount",
                        "tax",
                        "steuer",
                    ]
                    .iter()
                    .any(|label| quote_lower.contains(label));
            let supported = is_payment_amount
                && !quote.trim().is_empty()
                && section.as_ref().is_some_and(|text| {
                    text.contains(&text_key(quote))
                        && (state != "value"
                            || !raw.trim().is_empty()
                                && exact_value_in_quote(quote, raw, *field == "amount")
                                && exact_value_in_quote(text, raw, *field == "amount"))
                });
            if ["value", "blank"].contains(&state) && !supported {
                candidate.state = "unsupported".into();
            }
            if candidate.state == "value" {
                candidate.value = normalize(field, raw);
                if candidate.value.is_none() {
                    candidate.state = "invalid".into();
                }
            }
            candidate.evidence.region = region_for(page, quote);
            result.printed.insert(field.to_string(), candidate);
        }
        result.bind_identity();
        analysis.instructions.push(result);
    }
    if analysis.instructions.is_empty() && classification != "ordinary_invoice" {
        analysis.classification = "uncertain".into();
    }
    if !partial
        && matches!(
            analysis.classification.as_str(),
            "ordinary_invoice" | "attached_slip"
        )
    {
        for &field in invoice::FIELDS {
            let item = &annotation["invoice"][field];
            let Some(number) = item["page"].as_u64().and_then(|n| u32::try_from(n).ok()) else {
                continue;
            };
            let Some(page) = page_map.get(&number) else {
                continue;
            };
            let markdown = page.text.as_str();
            let (Some(raw), Some(quote)) = (item["raw"].as_str(), item["quote"].as_str()) else {
                continue;
            };
            let Some(value) = invoice::normalize(field, raw) else {
                continue;
            };
            let supported_page = invoice_section(markdown, number, &analysis.instructions);
            if quote.trim().is_empty()
                || quote.len() > 1024
                || field == "amount"
                    && invoice::invoice_total_from_quote(quote).as_ref() != Some(&value)
                || !text_key(&supported_page).contains(&text_key(quote))
                || !(exact_value_in_quote(quote, raw, field == "amount")
                    || field == "currency"
                        && matches!(raw.trim(), "€" | "£")
                        && quote.contains(raw.trim()))
            {
                continue;
            }
            analysis.invoice.insert(
                field.into(),
                invoice::Suggestion {
                    ocr: false,
                    value,
                    evidence: Evidence {
                        page: number,
                        quote: quote.into(),
                        region: region_for(page, quote),
                    },
                },
            );
        }
    }
    if !partial
        && matches!(
            analysis.classification.as_str(),
            "ordinary_invoice" | "attached_slip"
        )
    {
        if let Some(groups) = annotation["invoice_payments"].as_array() {
            for group in groups.iter().take(20) {
                let mut selected = None;
                let mut mismatched_pages = false;
                for &field in FIELDS {
                    let item = &group[field];
                    let Some(number) = item["page"].as_u64().and_then(|n| u32::try_from(n).ok())
                    else {
                        continue;
                    };
                    let Some(page) = page_map.get(&number) else {
                        continue;
                    };
                    let markdown = page.text.as_str();
                    let (Some(raw), Some(quote)) = (item["raw"].as_str(), item["quote"].as_str())
                    else {
                        continue;
                    };
                    let invoice_text = invoice_section(markdown, number, &analysis.instructions);
                    if !supported_invoice_payment(field, raw, quote, &invoice_text) {
                        continue;
                    }
                    let (value, currency) = if field == "amount" {
                        layout::amount_currency(raw)
                    } else {
                        (raw, None)
                    };
                    let candidate =
                        layout::candidate(field, value, quote, number, region_for(page, quote));
                    let instruction =
                        selected.get_or_insert_with(|| Instruction::new(number, quote.into()));
                    if instruction.evidence.page != number {
                        mismatched_pages = true;
                        break;
                    }
                    instruction.printed.insert(field.into(), candidate);
                    if let Some(currency) = currency {
                        instruction
                            .printed
                            .entry("currency".into())
                            .or_insert_with(|| {
                                layout::candidate(
                                    "currency",
                                    currency,
                                    quote,
                                    number,
                                    region_for(page, quote),
                                )
                            });
                    }
                }
                if let Some(mut instruction) = selected.filter(|_| !mismatched_pages) {
                    instruction.invoice_text = true;
                    if let Some(anchor) = instruction.printed.get("iban") {
                        instruction.evidence = anchor.evidence.clone();
                    }
                    let number = instruction.evidence.page;
                    let markdown = page_map[&number].text.as_str();
                    let section = invoice_section(markdown, number, &analysis.instructions);
                    if !invoice::payment_block_supports(
                        &section,
                        instruction
                            .printed
                            .values()
                            .map(|candidate| candidate.evidence.quote.as_str()),
                    ) {
                        analysis.warnings.push("Printed payment fields could not be tied to one account block; verify the original page.".into());
                        continue;
                    }
                    invoice::flag_collection_method(&mut instruction, markdown);
                    instruction.bind_identity();
                    if !analysis
                        .instructions
                        .iter()
                        .any(|prior| prior.id == instruction.id)
                    {
                        analysis.instructions.push(instruction);
                    }
                }
            }
        }
        let pages: Vec<_> = page_map
            .iter()
            .map(|(&number, page)| layout::Page {
                number,
                lines: invoice_section(&page.text, number, &analysis.instructions)
                    .lines()
                    .map(|line| layout::Line {
                        text: heading_text(line).into(),
                        region: region_for(page, line),
                    })
                    .collect(),
            })
            .collect();
        analysis.detailed_invoice = invoice::details_from_layout(&pages);
        invoice::merge_printed_instructions(
            &mut analysis.instructions,
            invoice::payment_from_layout(&pages),
        );
        invoice::enforce_invoice_transfer_amounts(&mut analysis);
    }
    Ok(analysis)
}

pub(super) fn invoice_section(markdown: &str, page: u32, instructions: &[Instruction]) -> String {
    markdown
        .lines()
        .take_while(|line| {
            let heading = heading_text(line);
            !layout::form(heading)
                && !instructions.iter().any(|instruction| {
                    !instruction.invoice_text
                        && instruction.evidence.page == page
                        && text_key(heading) == text_key(&instruction.evidence.quote)
                })
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn supported_invoice_payment(field: &str, raw: &str, quote: &str, text: &str) -> bool {
    if raw.trim().is_empty()
        || raw.len() > 512
        || quote.trim().is_empty()
        || quote.len() > 1024
        || !text_key(text).contains(&text_key(quote))
    {
        return false;
    }
    if field == "amount" && !invoice::explicit_transfer_amount(quote) {
        return false;
    }
    exact_value_in_quote(quote, raw, field == "amount")
        || field == "currency" && raw.trim() == "€" && quote.contains('€')
}

pub(super) fn region_for(page: &plugin::Page, quote: &str) -> Option<[f64; 4]> {
    if quote.is_empty() {
        return None;
    }
    let mut matching = page
        .blocks
        .iter()
        .filter(|block| text_key(&block.text).contains(&text_key(quote)));
    let region = matching.next()?.region?;
    if matching.next().is_some() {
        return None;
    }
    (region
        .iter()
        .all(|x| x.is_finite() && (0. ..=1.).contains(x))
        && region[0] < region[2]
        && region[1] < region[3])
        .then_some(region)
}

/// Read a recorded answer of Mistral like a new one.
#[cfg(test)]
pub fn parse_response(response: &Value, expected_pages: u32) -> Result<Analysis> {
    interpret(&plugin::mistral()?.read(response.clone())?, expected_pages)
}

pub(super) fn exact_value_in_quote(quote: &str, raw: &str, monetary: bool) -> bool {
    let text = text_key(quote);
    let raw = text_key(raw);
    text.match_indices(&raw).any(|(start, _)| {
        let before = text[..start].chars().next_back();
        let after = text[start + raw.len()..].chars().next();
        let boundary = |c: char| {
            !c.is_alphanumeric()
                && (!monetary || !['.', ',', '\'', '’', '-', '−', '+', '(', ')'].contains(&c))
        };
        before.is_none_or(boundary) && after.is_none_or(boundary)
    })
}

#[cfg(test)]
mod transport_tests {
    use super::*;
    use axum::{routing::post, Json, Router};
    use serde_json::json;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    #[test]
    fn invoice_annotations_require_their_value_on_the_claimed_page() -> Result<()> {
        let annotation = json!({
            "classification": "ordinary_invoice",
            "instructions": [],
            "invoice": {
                "invoice_id": {"raw": "00042", "page": 1, "quote": "Invoice number: 00042"},
                "vendor": {"raw": "Fictional Vendor", "page": 2, "quote": "Fictional Vendor"},
                "amount": {"raw": "10", "page": 1, "quote": "Total due: 10.00 EUR"}
            }
        });
        let result = parse_response(
            &json!({
                "model": MODEL,
                "pages": [{"index":0, "markdown":"Fictional Vendor\nInvoice number: 00042\nTotal due: 10.00 EUR"},
                          {"index":1, "markdown":"Terms and conditions"}],
                "document_annotation": annotation.to_string()
            }),
            2,
        )?;
        assert_eq!(result.invoice["invoice_id"].value, "00042");
        assert!(!result.invoice.contains_key("vendor"));
        assert!(!result.invoice.contains_key("amount"));
        Ok(())
    }

    #[test]
    fn ordinary_invoice_uses_vendor_and_bank_evidence_without_creating_a_slip() -> Result<()> {
        let annotation = json!({
            "classification": "ordinary_invoice",
            "instructions": [],
            "invoice": {
                "vendor": {"raw": "Example GmbH", "page": 1, "quote": "Example GmbH"},
                "vendor_vat_id": {"raw": "ATU12345678", "page": 1, "quote": "UID ATU12345678"}
            },
            "invoice_payments": [{
                "iban": {"raw": "AT611904300234573201", "page": 1, "quote": "IBAN AT611904300234573201"},
                "amount": {"raw": "12.30", "page": 1, "quote": "Invoice total: 12.30"}
            }]
        });
        let result = parse_response(
            &json!({
                "model": MODEL,
                "pages": [{"index":0, "markdown":"Example GmbH\nUID ATU12345678\nInvoice total: 12.30\nIBAN AT611904300234573201"}],
                "document_annotation": annotation.to_string()
            }),
            1,
        )?;
        assert_eq!(result.classification, "ordinary_invoice");
        assert_eq!(result.invoice["vendor"].value, "Example GmbH");
        assert_eq!(result.invoice["vendor_vat_id"].value, "ATU12345678");
        assert_eq!(result.instructions.len(), 1);
        assert!(result.instructions[0].invoice_text);
        assert_eq!(result.instructions[0].printed["iban"].state, "value");
        assert!(!result.instructions[0].printed.contains_key("amount"));
        Ok(())
    }

    #[test]
    fn same_page_account_quotes_must_belong_to_one_block() -> Result<()> {
        let first = "IBAN: AT61 1904 3002 3457 3201";
        let second = "IBAN: DE89 3704 0044 0532 0130 00";
        let markdown = format!("Invoice number: A\nBank name: A\n{first}\nPayment reference: A-REF\nAlternative bank name: B\n{second}\nPayment reference: B-REF");
        let account = |reference: &str| {
            json!({
                "iban":{"raw":"AT61 1904 3002 3457 3201","quote":first,"page":1},
                "reference":{"raw":reference,"quote":format!("Payment reference: {reference}"),"page":1}
            })
        };
        let parse = |group| {
            parse_response(
                &json!({
                    "model": MODEL, "pages":[{"index":0,"markdown":markdown}],
                    "document_annotation":json!({"classification":"ordinary_invoice","instructions":[],"invoice_payments":[group]}).to_string()
                }),
                1,
            )
        };
        let invalid = parse(account("B-REF"))?;
        assert!(invalid
            .warnings
            .iter()
            .any(|warning| warning.contains("one account block")));
        // The rejected annotation must not attach B's reference to A's account.
        // Grounded Markdown fallback may still recover both account blocks.
        assert_eq!(invalid.instructions.len(), 2);
        for (instruction, (iban, reference)) in invalid.instructions.iter().zip([
            ("AT611904300234573201", "A-REF"),
            ("DE89370400440532013000", "B-REF"),
        ]) {
            assert_eq!(
                instruction.printed["iban"].normalized("iban").as_deref(),
                Some(iban)
            );
            assert_eq!(
                instruction.printed["reference"]
                    .normalized("reference")
                    .as_deref(),
                Some(reference)
            );
        }
        let valid = parse(account("A-REF"))?;
        assert_eq!(
            valid.instructions[0].printed["reference"].value.as_deref(),
            Some("A-REF")
        );
        Ok(())
    }

    #[test]
    fn annotation_locations_do_not_create_qr_evidence() -> Result<()> {
        let response = json!({
            "model": MODEL, "pages":[{"index":0,"markdown":"Invoice"}],
            "document_annotation":json!({"classification":"ordinary_invoice","instructions":[],
                "qr_locations":[{"page":1,"region":[0.50,0.70,0.60,0.80]},
                    {"page":2,"region":[0.50,0.70,0.60,0.80]},
                    {"page":1,"region":[0.60,0.70,0.50,0.80]},
                    {"page":1,"region":[0.50,0.70,1.10,0.80]}]}).to_string()
        });
        let result = parse_response(&response, 1)?;
        assert_eq!(result.qr_locations.len(), 1);
        assert!(result.instructions.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn sends_pinned_schema_and_redacts_errors_without_replaying() -> Result<()> {
        let count = Arc::new(AtomicUsize::new(0));
        let requests = count.clone();
        let router = Router::new().route(
            "/ocr",
            post(
                move |headers: axum::http::HeaderMap, Json(body): Json<Value>| {
                    let requests = requests.clone();
                    async move {
                        requests.fetch_add(1, Ordering::SeqCst);
                        assert_eq!(headers["authorization"], "Bearer fixture-secret");
                        assert_eq!(body["model"], MODEL);
                        assert_eq!(body["pages"], json!([0]));
                        assert!(body["document"]["document_url"]
                            .as_str()
                            .unwrap()
                            .starts_with("data:application/pdf;base64,"));
                        assert_eq!(
                            body["document_annotation_format"]["json_schema"]["schema"]
                                ["additionalProperties"],
                            false
                        );
                        let detailed = &body["document_annotation_format"]["json_schema"]["schema"]
                            ["properties"]["invoice_detail"]["properties"];
                        assert_eq!(detailed["items"]["items"]["required"], json!(["quantity"]));
                        assert!(detailed.get("totals").is_none());
                        (
                            axum::http::StatusCode::TOO_MANY_REQUESTS,
                            "fixture-secret reflected remote error",
                        )
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let fields = ["items.quantity".into()];
        let mut body = plugin::mistral()?.prepare(1, &mistral_template::wanted(Some(&fields)))?;
        plugin::insert_pdf(&mut body, b"%PDF-1.7")?;
        let error = send(
            "Mistral",
            body,
            1,
            &format!("http://{addr}/ocr"),
            "fixture-secret".into(),
            &|_| Ok(()),
        )
        .await
        .unwrap_err();
        task.abort();
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert!(error.to_string().contains("429"));
        assert!(!error.to_string().contains("fixture-secret"));
        Ok(())
    }
}
