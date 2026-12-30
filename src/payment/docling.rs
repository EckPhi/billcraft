//! Docling Serve standard pipeline adapter. No fallback to a hosted provider.
use super::{
    key::SavedKey,
    layout::{self, Line, Page},
    ocr::{OcrProvider, OcrRequest},
    transport, Analysis, Settings,
};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub fn endpoint(raw: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(raw).map_err(|_| anyhow::anyhow!("Invalid Docling endpoint"))?;
    let host = url.host_str().unwrap_or("");
    let local = host == "localhost"
        || host == "host.docker.internal"
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| match ip {
                std::net::IpAddr::V4(ip) => ip.is_loopback() || ip.is_private(),
                std::net::IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local(),
            });
    ensure!(
        (url.scheme() == "https"
            || url.scheme() == "http"
                && (local
                    || std::env::var("BC_DOCLING_HTTP_ORIGINS")
                        .ok()
                        .is_some_and(|s| s
                            .split(',')
                            .any(|origin| origin.trim() == url.origin().ascii_serialization()))))
            && !host.is_empty()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && ["", "/"].contains(&url.path()),
        "Use a Docling server origin: HTTPS, or HTTP on localhost/private network"
    );
    Ok(url)
}
/// Whether the server needs a key. Without one, it gets no key.
fn needs_key(settings: &Settings) -> bool {
    settings.saved_key != SavedKey::None || !settings.key_env.is_empty()
}
/// A saved key has its own address. A referenced API key is pinned to its server-controlled origin, independent of imported settings.
fn key_origin_matches(settings: &Settings) -> bool {
    if settings.saved_key != SavedKey::None {
        return true;
    }
    let Ok(url) = endpoint(&settings.docling_endpoint) else {
        return false;
    };
    std::env::var(format!("{}_ORIGIN", settings.key_env))
        .ok()
        .and_then(|origin| endpoint(&origin).ok())
        .is_some_and(|origin| origin.origin() == url.origin())
}
pub fn credentials_configured(settings: &Settings) -> bool {
    settings.validate().is_ok()
        && (!needs_key(settings) || key_origin_matches(settings) && settings.key().is_some())
}
pub(super) struct Docling;

impl OcrProvider for Docling {
    async fn extract(request: OcrRequest<'_>) -> Result<Analysis> {
        let OcrRequest {
            pdf,
            pages,
            settings,
            permit,
            submit,
            ..
        } = request;
        ensure!(!needs_key(settings) || key_origin_matches(settings), "Docling credential origin is not configured; set the credential variable's _ORIGIN companion on the server");
        let url = endpoint(&settings.docling_endpoint)?.join("/v1/convert/file")?;
        let part = reqwest::multipart::Part::bytes(pdf.to_vec())
            .file_name("document.pdf")
            .mime_str("application/pdf")?;
        let mut form = reqwest::multipart::Form::new().part("files", part);
        for (name, value) in [
            ("to_formats", "json"),
            ("image_export_mode", "placeholder"),
            ("do_ocr", "true"),
            ("pipeline", "standard"),
            ("include_images", "false"),
            ("include_page_images", "false"),
            ("do_picture_description", "false"),
            ("do_code_enrichment", "false"),
            ("do_formula_enrichment", "false"),
            ("document_timeout", "80"),
        ] {
            form = form.text(name, value);
        }
        if !settings.docling_preset.is_empty() {
            form = form.text("ocr_preset", settings.docling_preset.clone());
        }
        let client = transport::client()?;
        let mut request = client.post(url).multipart(form);
        if needs_key(settings) {
            request = request.header(
                "X-Api-Key",
                settings
                    .key()
                    .context("Docling API key is not configured")?,
            );
        }
        let request = request
            .build()
            .context("Could not prepare the Docling request")?;
        permit()?;
        submit(pages)?;
        let response = client
            .execute(request)
            .await
            .map_err(|_| anyhow::anyhow!("Docling submission outcome unknown; retry manually"))?;
        let response = transport::json(response, "Docling").await?;
        parse_response(&response, pages, settings.model())
    }
}

fn region(bbox: &Value, size: &Value) -> Option<[f64; 4]> {
    let w = size["width"].as_f64()?;
    let h = size["height"].as_f64()?;
    let l = bbox["l"].as_f64()?;
    let r = bbox["r"].as_f64()?;
    let mut t = bbox["t"].as_f64()?;
    let mut b = bbox["b"].as_f64()?;
    match bbox["coord_origin"].as_str()? {
        "TOPLEFT" => {}
        "BOTTOMLEFT" => {
            t = h - t;
            b = h - b;
        }
        _ => return None,
    }
    layout::bounds(&[(l, t), (r, b)], w, h)
}
fn referenced<'a>(doc: &'a Value, reference: &str) -> Option<&'a Value> {
    let pointer = reference.strip_prefix('#')?;
    // Only document items, never arbitrary object members or out-of-document refs.
    let mut parts = pointer.split('/');
    if !parts.next()?.is_empty()
        || ![
            "texts",
            "tables",
            "groups",
            "pictures",
            "field_regions",
            "field_items",
            "form_items",
            "key_value_items",
            "tracks",
        ]
        .contains(&parts.next()?)
    {
        return None;
    }
    parts.next()?.parse::<usize>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    doc.pointer(pointer)
}
fn visit<'a>(
    doc: &'a Value,
    item: &'a Value,
    depth: usize,
    seen: &mut BTreeSet<String>,
    ordered: &mut Vec<&'a Value>,
) -> Result<()> {
    ensure!(
        depth <= 32 && seen.len() <= 10000,
        "Docling document structure exceeds limits"
    );
    if item.get("text").is_some() || item.get("data").is_some() || item.get("graph").is_some() {
        ordered.push(item);
    }
    if let Some(children) = item["children"].as_array() {
        for child in children {
            let reference = child["$ref"]
                .as_str()
                .context("Invalid Docling document reference")?;
            ensure!(
                seen.insert(reference.into()),
                "Repeated or cyclic Docling document reference"
            );
            let item = referenced(doc, reference).context("Missing Docling document item")?;
            visit(doc, item, depth + 1, seen, ordered)?;
        }
    }
    Ok(())
}
fn push_line(page: &mut Page, line: Line, emitted: &mut usize) -> Result<()> {
    *emitted = emitted
        .checked_add(line.text.len() + 64)
        .context("Docling text limit exceeded")?;
    ensure!(
        *emitted <= 8 << 20 && line.text.len() <= 4096 && page.lines.len() < 10000,
        "Docling emitted text exceeds limits"
    );
    page.lines.push(line);
    Ok(())
}
fn break_sections(pages: &mut BTreeMap<u32, Page>, emitted: &mut usize) -> Result<()> {
    for page in pages.values_mut() {
        push_line(
            page,
            Line {
                text: layout::SECTION_BREAK.into(),
                region: None,
            },
            emitted,
        )?;
    }
    Ok(())
}
fn table_row<'a>(cells: &[&'a Value]) -> Option<Vec<&'a str>> {
    let start = cells.first()?["start_col_offset_idx"].as_u64()?;
    if !(2..=64).contains(&cells.len()) {
        return None;
    }
    cells
        .iter()
        .enumerate()
        .map(|(index, cell)| {
            let text = cell["text"].as_str()?.trim();
            (cell["start_col_offset_idx"].as_u64() == start.checked_add(index as u64)
                && cell["row_span"].as_u64().unwrap_or(1) == 1
                && cell["col_span"].as_u64().unwrap_or(1) == 1
                && !text.contains(['|', '\n', '\r'])
                && !layout::form(text)
                && !layout::invoice(text))
            .then_some(text)
        })
        .collect()
}

pub fn parse_response(response: &Value, expected: u32, model: String) -> Result<Analysis> {
    ensure!(
        ["success", "partial_success"].contains(&response["status"].as_str().unwrap_or("")),
        "Docling conversion did not succeed; check server configuration"
    );
    let doc = &response["document"]["json_content"];
    let meta = doc["pages"]
        .as_object()
        .context("Missing Docling page metadata")?;
    ensure!(meta.len() <= 20, "Too many Docling pages");
    let mut pages = BTreeMap::new();
    let mut sizes = BTreeMap::new();
    for (key, value) in meta {
        let number = value["page_no"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .context("Invalid Docling page number")?;
        ensure!(
            number > 0
                && number <= expected
                && key == &number.to_string()
                && !pages.contains_key(&number),
            "Invalid Docling page coverage"
        );
        pages.insert(
            number,
            Page {
                number,
                lines: vec![],
            },
        );
        sizes.insert(number, &value["size"]);
    }
    let mut ordered = vec![];
    ensure!(doc["body"].is_object(), "Missing Docling reading order");
    visit(doc, &doc["body"], 0, &mut BTreeSet::new(), &mut ordered)?;
    ensure!(ordered.len() <= 10000, "Too many Docling items");
    let mut ambiguous = false;
    let mut emitted = 0;
    for item in ordered {
        let Some(provs) = item["prov"].as_array() else {
            ambiguous = true;
            break_sections(&mut pages, &mut emitted)?;
            continue;
        };
        if provs.is_empty() {
            ambiguous = true;
            break_sections(&mut pages, &mut emitted)?;
            continue;
        }
        if let Some(text) = item["text"].as_str() {
            ensure!(text.len() <= 1 << 20, "Docling text item exceeds limit");
            ensure!(provs.len() <= 200, "Too many Docling provenance spans");
            let offsets: Vec<_> = text
                .char_indices()
                .map(|(i, _)| i)
                .chain(std::iter::once(text.len()))
                .collect();
            let mut last_end = 0;
            for prov in provs {
                let number = prov["page_no"]
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .context("Invalid Docling provenance page")?;
                let Some(page) = pages.get_mut(&number) else {
                    anyhow::bail!("Docling provenance points outside PDF")
                };
                // Docling charspan uses Python character offsets, not UTF-8 bytes.
                let span = prov["charspan"]
                    .as_array()
                    .context("Missing Docling provenance span")?;
                ensure!(span.len() == 2, "Invalid Docling provenance span");
                let start = span[0].as_u64().context("Invalid Docling span")? as usize;
                let end = span[1].as_u64().context("Invalid Docling span")? as usize;
                ensure!(
                    start >= last_end && start <= end && end < offsets.len(),
                    "Docling provenance span outside text"
                );
                ensure!(
                    text[offsets[last_end]..offsets[start]].trim().is_empty(),
                    "Docling provenance omits source text"
                );
                last_end = end;
                let evidence = &text[offsets[start]..offsets[end]];
                let rect = region(&prov["bbox"], sizes[&number]);
                for line in evidence.lines() {
                    push_line(
                        page,
                        Line {
                            text: line.into(),
                            region: rect,
                        },
                        &mut emitted,
                    )?;
                }
            }
            ensure!(
                text[offsets[last_end]..].trim().is_empty(),
                "Docling provenance omits source text"
            );
        } else if let Some(cells) = item["data"]["table_cells"].as_array() {
            // A multi-page table has no reliable cell-to-page association: abstain.
            if provs.len() != 1 {
                ambiguous = true;
                break_sections(&mut pages, &mut emitted)?;
                continue;
            }
            let number = provs[0]["page_no"]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .context("Invalid Docling table page")?;
            let page = pages
                .get_mut(&number)
                .context("Docling table outside PDF")?;
            push_line(
                page,
                Line {
                    text: String::new(),
                    region: None,
                },
                &mut emitted,
            )?;
            ensure!(cells.len() <= 10000, "Too many Docling table cells");
            let mut rows: BTreeMap<u64, Vec<&Value>> = BTreeMap::new();
            for cell in cells {
                rows.entry(
                    cell["start_row_offset_idx"]
                        .as_u64()
                        .context("Missing Docling table row")?,
                )
                .or_default()
                .push(cell);
            }
            let mut invoice_table_columns = None;
            for cells in rows.values_mut() {
                cells.sort_by_key(|c| c["start_col_offset_idx"].as_u64().unwrap_or(u64::MAX));
                if let Some(row) = table_row(cells) {
                    let columns = (cells[0]["start_col_offset_idx"].as_u64(), row.len());
                    if super::invoice::is_table_header(&row) {
                        invoice_table_columns = Some(columns);
                    }
                    if invoice_table_columns == Some(columns) {
                        push_line(
                            page,
                            Line {
                                text: row.join(" | "),
                                region: region(&provs[0]["bbox"], sizes[&number]),
                            },
                            &mut emitted,
                        )?;
                        continue;
                    }
                }
                invoice_table_columns = None;
                let label = cells[0]["text"]
                    .as_str()
                    .unwrap_or("")
                    .trim()
                    .trim_end_matches(':')
                    .trim();
                if cells.len() == 2
                    && (layout::field(label).is_some() || super::invoice::is_detail_label(label))
                    && cells[0]["start_col_offset_idx"]
                        .as_u64()
                        .zip(cells[1]["start_col_offset_idx"].as_u64())
                        .is_some_and(|(a, b)| a.checked_add(1) == Some(b))
                    && cells.iter().all(|c| {
                        c["row_span"].as_u64().unwrap_or(1) == 1
                            && c["col_span"].as_u64().unwrap_or(1) == 1
                    })
                    && cells[1]["text"].as_str().is_some_and(|t| {
                        layout::field(t).is_none() && !layout::form(t) && !layout::invoice(t)
                    })
                {
                    let a = region(&cells[0]["bbox"], sizes[&number]);
                    let b = region(&cells[1]["bbox"], sizes[&number]);
                    let rect = match (a, b) {
                        (Some(a), Some(b)) => Some([
                            a[0].min(b[0]),
                            a[1].min(b[1]),
                            a[2].max(b[2]),
                            a[3].max(b[3]),
                        ]),
                        _ => None,
                    };
                    push_line(
                        page,
                        Line {
                            text: format!(
                                "{}: {}",
                                cells[0]["text"]
                                    .as_str()
                                    .unwrap()
                                    .trim_end_matches(':')
                                    .trim(),
                                cells[1]["text"].as_str().unwrap()
                            ),
                            region: rect,
                        },
                        &mut emitted,
                    )?;
                    push_line(
                        page,
                        Line {
                            text: String::new(),
                            region: None,
                        },
                        &mut emitted,
                    )?;
                    continue;
                }
                if cells.len() != 1 {
                    ambiguous = true;
                    // Preserve visible boundaries before ending the lossy section.
                    for cell in cells.iter() {
                        if let Some(text) = cell["text"]
                            .as_str()
                            .filter(|t| layout::invoice(t) || layout::form(t))
                        {
                            push_line(
                                page,
                                Line {
                                    text: text.into(),
                                    region: region(&cell["bbox"], sizes[&number]),
                                },
                                &mut emitted,
                            )?;
                        }
                    }
                    push_line(
                        page,
                        Line {
                            text: layout::SECTION_BREAK.into(),
                            region: None,
                        },
                        &mut emitted,
                    )?;
                    continue;
                }
                for cell in cells.iter() {
                    if let Some(text) = cell["text"].as_str() {
                        push_line(
                            page,
                            Line {
                                text: text.into(),
                                region: region(&cell["bbox"], sizes[&number]),
                            },
                            &mut emitted,
                        )?;
                        push_line(
                            page,
                            Line {
                                text: String::new(),
                                region: None,
                            },
                            &mut emitted,
                        )?;
                    }
                }
            }
            if invoice_table_columns.is_some() {
                push_line(
                    page,
                    Line {
                        text: layout::SECTION_BREAK.into(),
                        region: None,
                    },
                    &mut emitted,
                )?;
            }
        } else {
            ambiguous = true;
            break_sections(&mut pages, &mut emitted)?;
        }
    }
    let mut analysis = layout::analyze(pages.into_values().collect(), expected, model)?;
    if ambiguous
        || response["status"] != "success"
        || response["errors"].as_array().is_some_and(|e| !e.is_empty())
    {
        analysis.partial = true;
        analysis.classification = "uncertain".into();
        analysis.warnings.push("Docling returned partial or ambiguous provenance; check original pages and omitted tables".into());
    }
    Ok(analysis)
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn fixture() -> Value {
        let texts = [
            "Zahlungsanweisung",
            "Empfänger: Müller GmbH",
            "Betrag: 12,30 EUR",
            "Zahlungsreferenz: 00123",
        ];
        json!({"status":"success","errors":[],"document":{"json_content":{"pages":{"1":{"page_no":1,"size":{"width":100,"height":200}}},"body":{"children":(0..texts.len()).map(|i|json!({"$ref":format!("#/texts/{i}")})).collect::<Vec<_>>()},"texts":texts.iter().enumerate().map(|(i,t)|json!({"text":t,"prov":[{"page_no":1,"charspan":[0,t.chars().count()],"bbox":{"l":10,"r":90,"t":190-i*20,"b":180-i*20,"coord_origin":"BOTTOMLEFT"}}]})).collect::<Vec<_>>()}}})
    }
    #[test]
    fn docling_exposes_a_grounded_single_page_invoice_table() -> Result<()> {
        use crate::invoice_details::ItemField;
        let mut response = fixture();
        let doc = &mut response["document"]["json_content"];
        doc["texts"][0]["text"] = json!("Invoice");
        doc["texts"][0]["prov"][0]["charspan"] = json!([0, 7]);
        doc["body"]["children"] = json!([{"$ref":"#/texts/0"}, {"$ref":"#/tables/0"}]);
        let values = [
            ["Description", "Quantity", "Unit price"],
            ["Paper", "2", "12.12345"],
        ];
        let cells: Vec<_> = values
            .into_iter()
            .enumerate()
            .flat_map(|(row, values)| {
                values.into_iter().enumerate().map(move |(col, text)| {
                json!({"start_row_offset_idx":row,"start_col_offset_idx":col,"text":text})
            })
            })
            .collect();
        doc["tables"] = json!([{"prov":[{"page_no":1}],"data":{"table_cells":cells}}]);
        let analysis = parse_response(&response, 1, "docling-test".into())?;
        let rows = analysis.detailed_invoice.details.items.unwrap();
        let price = rows[0][&ItemField::UnitPrice].as_ref().unwrap();
        assert_eq!(price.value, "12.12345");
        assert_eq!(price.evidence.page, 1);
        assert!(price.evidence.quote.contains("Paper"));
        Ok(())
    }

    #[test]
    fn docling_preserves_text_page_currency_reference_and_coordinates() -> Result<()> {
        let analysis = parse_response(&fixture(), 1, "docling:test".into())?;
        assert_eq!(analysis.classification, "standalone_slip");
        let printed = &analysis.instructions[0].printed;
        assert_eq!(printed["payee"].value.as_deref(), Some("Müller GmbH"));
        assert_eq!(printed["amount"].value.as_deref(), Some("12.30"));
        assert_eq!(printed["reference"].value.as_deref(), Some("00123"));
        assert_eq!(printed["amount"].evidence.page, 1);
        assert_eq!(
            printed["amount"].evidence.region,
            Some([0.1, 0.25, 0.9, 0.3])
        );
        Ok(())
    }
    #[test]
    fn table_rows_preserve_colons_and_blanks_without_borrowing_later_values() -> Result<()> {
        let mut f = fixture();
        let doc = &mut f["document"]["json_content"];
        doc["body"]["children"] = json!([{"$ref":"#/texts/0"},{"$ref":"#/tables/0"}]);
        let rows = [
            ("Empfänger:", "Müller GmbH"),
            ("Betrag:", "12,30"),
            ("Zahlungsreferenz:", ""),
            ("", "Not a reference"),
        ];
        doc["tables"] = json!([{"prov":[{"page_no":1}],"data":{"table_cells":rows.iter().enumerate().flat_map(|(r,(a,b))|[(a,0),(b,1)].into_iter().map(move|(t,c)|json!({"text":t,"start_row_offset_idx":r,"start_col_offset_idx":c,"row_span":1,"col_span":1,"bbox":{"l":10+c*40,"r":40+c*40,"t":20+r*10,"b":30+r*10,"coord_origin":"TOPLEFT"}}))).collect::<Vec<_>>()}}]);
        let result = parse_response(&f, 1, "test".into())?;
        let fields = &result.instructions[0].printed;
        assert_eq!(fields["payee"].value.as_deref(), Some("Müller GmbH"));
        assert_eq!(fields["amount"].value.as_deref(), Some("12.30"));
        assert_eq!(fields["reference"].state, "blank");
        assert!(fields["reference"].value.is_none());
        Ok(())
    }
    #[test]
    fn omitted_invoice_rows_end_slip_sections_and_tables_cannot_supply_previous_blank() -> Result<()>
    {
        let mut f = fixture();
        let doc = &mut f["document"]["json_content"];
        doc["body"]["children"] = json!([{"$ref":"#/texts/0"},{"$ref":"#/tables/0"}]);
        doc["tables"] = json!([{"prov":[{"page_no":1}],"data":{"table_cells":[
            {"text":"Rechnung Nr.","start_row_offset_idx":0,"start_col_offset_idx":0},
            {"text":"123","start_row_offset_idx":0,"start_col_offset_idx":1},
            {"text":"Betrag:","start_row_offset_idx":1,"start_col_offset_idx":0},
            {"text":"999,00","start_row_offset_idx":1,"start_col_offset_idx":1}]}}]);
        let result = parse_response(&f, 1, "test".into())?;
        assert_eq!(result.classification, "uncertain");
        assert_eq!(result.instructions[0].printed["amount"].state, "absent");
        assert!(result.instructions[0].printed["amount"].value.is_none());
        let doc = &mut f["document"]["json_content"];
        doc["body"]["children"] =
            json!([{"$ref":"#/texts/0"},{"$ref":"#/texts/1"},{"$ref":"#/tables/0"}]);
        doc["texts"][1] = json!({"text":"Betrag:","prov":[{"page_no":1,"charspan":[0,7],"bbox":{"l":10,"r":90,"t":20,"b":25,"coord_origin":"TOPLEFT"}}]});
        doc["tables"][0]["data"]["table_cells"] = json!([{"text":"999,00","start_row_offset_idx":0,"start_col_offset_idx":0,"bbox":{"l":10,"r":90,"t":26,"b":30,"coord_origin":"TOPLEFT"}}]);
        let result = parse_response(&f, 1, "test".into())?;
        assert!(result.instructions[0].printed["amount"].value.is_none());
        Ok(())
    }
    #[test]
    fn unsupported_graphs_and_repeated_spans_cannot_leak_or_amplify_text() -> Result<()> {
        let mut f = fixture();
        let doc = &mut f["document"]["json_content"];
        doc["form_items"] = json!([{"prov":[{"page_no":1}],"graph":{"cells":[]}}]);
        doc["body"]["children"] =
            json!([{"$ref":"#/texts/0"},{"$ref":"#/form_items/0"},{"$ref":"#/texts/2"}]);
        let result = parse_response(&f, 1, "test".into())?;
        assert!(result.partial);
        assert_eq!(result.instructions[0].printed["amount"].state, "absent");
        assert!(result.instructions[0].printed["amount"].value.is_none());
        let mut f = fixture();
        let prov = f["document"]["json_content"]["texts"][0]["prov"][0].clone();
        f["document"]["json_content"]["texts"][0]["prov"] = json!([prov, prov]);
        assert!(parse_response(&f, 1, "test".into()).is_err());
        Ok(())
    }
    #[test]
    fn incomplete_spans_and_headings_in_value_cells_cannot_hide_boundaries() -> Result<()> {
        let mut f = fixture();
        f["document"]["json_content"]["texts"][1]["text"] = json!("Rechnung Nr.");
        f["document"]["json_content"]["texts"][1]["prov"][0]["charspan"] = json!([0, 0]);
        assert!(parse_response(&f, 1, "test".into()).is_err());
        let mut f = fixture();
        let doc = &mut f["document"]["json_content"];
        doc["body"]["children"] = json!([{"$ref":"#/texts/0"},{"$ref":"#/tables/0"}]);
        doc["tables"] = json!([{"prov":[{"page_no":1}],"data":{"table_cells":[
            {"text":"Empfänger:","start_row_offset_idx":0,"start_col_offset_idx":0},
            {"text":"Zahlungsanweisung","start_row_offset_idx":0,"start_col_offset_idx":1},
            {"text":"Betrag:","start_row_offset_idx":1,"start_col_offset_idx":0},
            {"text":"999,00","start_row_offset_idx":1,"start_col_offset_idx":1}]}}]);
        let result = parse_response(&f, 1, "test".into())?;
        assert!(result.partial);
        assert!(result
            .instructions
            .iter()
            .all(|i| i.printed.values().all(|c| c.value.is_none())));
        Ok(())
    }
    #[test]
    fn form_containers_traverse_reading_order_and_partial_outputs_are_uncertain() -> Result<()> {
        let mut f = fixture();
        let doc = &mut f["document"]["json_content"];
        doc["field_regions"] = json!([{"children":[{"$ref":"#/field_items/0"}]}]);
        doc["field_items"] = json!([{"children":doc["body"]["children"].clone()}]);
        doc["body"]["children"] = json!([{"$ref":"#/field_regions/0"}]);
        assert_eq!(
            parse_response(&f, 1, "test".into())?.classification,
            "standalone_slip"
        );
        f["status"] = json!("partial_success");
        let result = parse_response(&f, 1, "test".into())?;
        assert_eq!(result.classification, "uncertain");
        assert!(result.partial);
        f["status"] = json!("success");
        f["document"]["json_content"]["texts"][0]["prov"] = json!([]);
        let result = parse_response(&f, 1, "test".into())?;
        assert!(result.partial);
        assert_eq!(result.classification, "uncertain");
        Ok(())
    }
    #[test]
    fn multi_page_text_uses_only_each_pages_provenance_span() -> Result<()> {
        let mut f = fixture();
        let doc = &mut f["document"]["json_content"];
        doc["pages"]["2"] = json!({"page_no":2,"size":{"width":100,"height":200}});
        let text = "InvoiceZahlungsanweisung";
        doc["texts"] = json!([{"text":text,"prov":[{"page_no":1,"charspan":[0,7]},{"page_no":2,"charspan":[7,text.chars().count()]}]}]);
        doc["body"]["children"] = json!([{"$ref":"#/texts/0"}]);
        let result = parse_response(&f, 2, "test".into())?;
        assert_eq!(result.classification, "attached_slip");
        assert_eq!(result.instructions[0].evidence.page, 2);
        assert!(!result.instructions[0].evidence.quote.contains("Invoice"));
        Ok(())
    }
    #[tokio::test]
    async fn multipart_request_is_gated_before_upload_and_uses_standard_pipeline() -> Result<()> {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = format!("http://{}", listener.local_addr()?);
        let calls = Arc::new(AtomicUsize::new(0));
        let posts = calls.clone();
        let router = axum::Router::new().route(
            "/v1/convert/file",
            axum::routing::post(
                move |headers: axum::http::HeaderMap, bytes: axum::body::Bytes| {
                    let posts = posts.clone();
                    async move {
                        posts.fetch_add(1, Ordering::SeqCst);
                        assert!(headers["content-type"]
                            .to_str()
                            .unwrap()
                            .starts_with("multipart/form-data; boundary="));
                        let data = String::from_utf8(bytes.to_vec()).unwrap();
                        for field in [
                            "name=\"files\"; filename=\"document.pdf\"",
                            "%PDF-1.7",
                            "name=\"to_formats\"",
                            "json",
                            "name=\"pipeline\"",
                            "standard",
                            "name=\"do_ocr\"",
                            "name=\"image_export_mode\"",
                            "placeholder",
                        ] {
                            assert!(data.contains(field), "missing {field}");
                        }
                        assert!(!headers.contains_key("authorization"));
                        axum::Json(fixture())
                    }
                },
            ),
        );
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let config = Settings {
            enabled: true,
            provider: super::super::Provider::Docling,
            docling_endpoint: endpoint,
            docling_version: "test".into(),
            ..Default::default()
        };
        let request = OcrRequest {
            pdf: b"%PDF-1.7",
            pages: 1,
            settings: &config,
            resume: None,
            persist: &|_| panic!("Docling should not persist an operation"),
            permit: &|| Ok(()),
            submit: &|_| anyhow::bail!("monthly limit reached"),
        };
        let error = super::super::ocr::extract(OcrRequest { ..request })
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "monthly limit reached");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let reserved = AtomicUsize::new(0);
        let result = super::super::ocr::extract(OcrRequest {
            submit: &|n| {
                reserved.fetch_add(n as usize, Ordering::SeqCst);
                Ok(())
            },
            ..request
        })
        .await?;
        assert_eq!(result.classification, "standalone_slip");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(reserved.load(Ordering::SeqCst), 1);
        task.abort();
        Ok(())
    }
    #[test]
    fn docling_rejects_bad_spans_references_and_public_plaintext_endpoints() {
        let mut f = fixture();
        f["document"]["json_content"]["texts"][0]["prov"][0]["charspan"] = json!([0, 999]);
        assert!(parse_response(&f, 1, "test".into()).is_err());
        let mut f = fixture();
        f["document"]["json_content"]["body"]["children"][0]["$ref"] = json!("#/body");
        assert!(parse_response(&f, 1, "test".into()).is_err());
        for url in [
            "http://public.example.com",
            "https://key:secret@example.com",
            "https://example.com?token=secret",
        ] {
            assert!(endpoint(url).is_err());
        }
        for url in [
            "http://localhost:5001",
            "http://192.168.1.5:5001",
            "https://docling.example.com",
        ] {
            assert!(endpoint(url).is_ok());
        }
    }
}
