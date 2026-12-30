//! Detailed schema and evidence scoring for the opt-in benchmark.
use super::super::{plugin, provider, Analysis};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

use super::super::mistral_template::{annotations, ValueWithEvidence};
#[cfg(test)]
use crate::invoice_details::printed_decimal as decimal;

/// The pilot request, or its standard baseline without the detailed fields.
pub(super) fn request(pdf: &[u8], pages: u32, detailed: bool) -> anyhow::Result<Value> {
    let mut wanted = super::super::mistral_template::wanted((!detailed).then_some(&[]));
    wanted.invoice_fields = super::super::invoice::FIELDS;
    for group in wanted.detail_groups.as_array_mut().into_iter().flatten() {
        // Keep the pilot request comparable with its baseline.
        if group["name"] == "payment_details" {
            let fields = group["fields"].as_array_mut().unwrap();
            fields.retain(|field| field["name"] != "remittance");
        }
    }
    let mut body = plugin::mistral()?.prepare(pages, &wanted)?;
    plugin::insert_pdf(&mut body, pdf)?;
    Ok(body)
}

fn detailed_annotations(
    response: &Value,
    analysis: &Analysis,
) -> BTreeMap<String, ValueWithEvidence> {
    let reading = plugin::mistral().and_then(|plugin| plugin.read(response.clone()));
    reading.map_or_else(
        |_| BTreeMap::new(),
        |reading| annotations(&reading, analysis),
    )
}

fn from_standard(analysis: Option<&Analysis>) -> BTreeMap<String, ValueWithEvidence> {
    let Some(analysis) = analysis else {
        return BTreeMap::new();
    };
    let mapping = [
        ("invoice_id", "invoice_details.invoice_number"),
        ("date", "invoice_details.issue_date"),
        ("vendor", "issuer.name"),
        ("vendor_address", "issuer.address"),
        ("vendor_email", "issuer.email"),
        ("vendor_vat_id", "issuer.vat_number"),
        ("vendor_tax_id", "issuer.tax_number"),
        ("vendor_phone", "issuer.phone"),
        ("vendor_website", "issuer.website"),
        ("amount", "totals.total"),
        ("currency", "totals.currency"),
    ];
    let mut values: BTreeMap<_, _> = mapping
        .into_iter()
        .filter_map(|(source, target)| {
            let candidate = analysis.invoice.get(source)?;
            Some((
                target.to_owned(),
                ValueWithEvidence {
                    normalized: candidate.value.clone(),
                    evidence: candidate.evidence.clone(),
                },
            ))
        })
        .collect();
    for (index, instruction) in analysis
        .instructions
        .iter()
        .filter(|row| row.invoice_text)
        .enumerate()
    {
        for field in ["payee", "iban", "bic", "reference"] {
            if let Some(candidate) = instruction.printed.get(field) {
                if let Some(normalized) = candidate.normalized(field) {
                    values.insert(
                        format!("payment_details.{index}.{field}"),
                        ValueWithEvidence {
                            normalized,
                            evidence: candidate.evidence.clone(),
                        },
                    );
                }
            }
        }
    }
    values
}

#[derive(Deserialize)]
pub(super) struct Expected {
    pub value: String,
    pub page: u32,
}

pub(super) type Truth = BTreeMap<String, Option<Expected>>;

pub(super) fn score(truth: &Truth, analysis: Option<&Analysis>, response: Option<&Value>) -> Value {
    // All providers start with the same contract. The experimental hosted arm uses its
    // own detailed predictions so gaps are recorded, not filled by the standard schema.
    let values = match response {
        Some(response) => analysis
            .map(|analysis| detailed_annotations(response, analysis))
            .unwrap_or_default(),
        None => from_standard(analysis),
    };
    let outcomes: Map<_, _> = truth.iter().map(|(name, expected)| {
        let actual = values.get(name);
        let outcome = super::field_score(expected.as_ref().map(|field| field.value.as_str()),
            actual.map(|field| field.normalized.as_str()));
        (name.clone(), json!({
            "outcome":outcome,"page_evidence":actual.map(|field| field.evidence.page),
            "correct_page":expected.as_ref().zip(actual).map(|(expected,actual)| expected.page==actual.evidence.page),
            "region":actual.is_some_and(|field| field.evidence.region.is_some())
        }))
    }).collect();
    json!({"fields":outcomes,"unscored_predictions":values.keys().filter(|name| !truth.contains_key(*name)).count()})
}

#[test]
fn detailed_request_preserves_standard_fields_and_requires_nullable_evidence() {
    let detailed = request(b"%PDF-1.7", 1, true).unwrap();
    let standard = request(b"%PDF-1.7", 1, false).unwrap();
    let schema = &detailed["document_annotation_format"]["json_schema"]["schema"]["properties"];
    assert_eq!(
        schema["invoice"],
        standard["document_annotation_format"]["json_schema"]["schema"]["properties"]["invoice"]
    );
    let detailed = &schema["invoice_detail"]["properties"];
    assert_eq!(
        detailed["invoice_details"]["properties"]["due_date"]["type"],
        json!(["object", "null"])
    );
    assert_eq!(
        detailed["items"]["items"]["properties"]["unit_price"]["properties"]["raw"]["type"],
        "string"
    );
    assert_eq!(detailed["tax_breakdown"]["type"], "array");
    assert_eq!(detailed["payment_details"]["type"], "array");
}

#[test]
fn decimals_preserve_precision_and_reject_ambiguous_grouping() {
    assert_eq!(decimal("EUR 1.234,50").as_deref(), Some("1234.5"));
    assert_eq!(decimal("1,234.50 USD").as_deref(), Some("1234.5"));
    assert_eq!(decimal("-0.0007").as_deref(), Some("-0.0007"));
    assert_eq!(decimal("20%").as_deref(), Some("20"));
    assert_eq!(decimal("1.234"), None);
    assert_eq!(decimal("1,23,456"), None);
    assert_eq!(decimal("12.34 EUR extra"), None);
}

#[test]
fn detailed_scores_reject_cross_row_quotes_and_claimed_pages_without_evidence() {
    let paper = "Paper | 2 | EUR 12.50";
    let pen = "Pen | 9 | EUR 4.00";
    let value = |raw: &str, quote: &str, page: u32| json!({"raw":raw,"quote":quote,"page":page});
    let annotation = json!({
        "classification":"ordinary_invoice", "instructions":[],
        "invoice_detail":{
            "invoice_details":{"due_date":value("2026-12-15","Due date: 2026-12-15",2)},
            "issuer":{"name":value("Example GmbH","Issuer: Example GmbH",1)},
            "items":[
                {"description":value("Paper",paper,1),"unit_price":value("EUR 12.50",paper,1)},
                {"description":value("Pen",pen,1),"unit_price":value("EUR 12.50",paper,1)}
            ],
            "totals":{"currency":null}
        }
    });
    let response = json!({
        "model":"fixture","pages":[
            {"index":0,"markdown":format!("Issuer: Example GmbH\nDue date: 2026-12-15\n{paper}\n{pen}")},
            {"index":1,"markdown":"Terms and conditions"}
        ],
        "document_annotation":annotation.to_string()
    });
    let analysis = provider::parse_response(&response, 2).unwrap();
    let truth: Truth = serde_json::from_value(json!({
        "invoice_details.due_date":{"value":"2026-12-15","page":1},
        "issuer.name":{"value":"Example GmbH","page":1},
        "items.0.unit_price":{"value":"12.5","page":1},
        "items.1.unit_price":{"value":"4","page":1},
        "totals.currency":null
    }))
    .unwrap();
    let scores = score(&truth, Some(&analysis), Some(&response));
    assert_eq!(
        scores["fields"]["invoice_details.due_date"]["outcome"],
        "missing"
    );
    assert_eq!(scores["fields"]["issuer.name"]["correct_page"], true);
    assert_eq!(scores["fields"]["items.0.unit_price"]["outcome"], "correct");
    assert_eq!(scores["fields"]["items.1.unit_price"]["outcome"], "missing");
    assert_eq!(
        scores["fields"]["totals.currency"]["outcome"],
        "correct_absence"
    );
}

#[test]
fn detailed_payment_rows_reject_individually_grounded_cross_account_quotes() {
    let first = "IBAN: AT61 1904 3002 3457 3201";
    let second = "IBAN: DE89 3704 0044 0532 0130 00";
    let annotation = json!({
        "classification":"ordinary_invoice","instructions":[],
        "invoice_detail":{"payment_details":[{
            "iban":{"raw":"AT61 1904 3002 3457 3201","quote":first,"page":1},
            "reference":{"raw":"B-REF","quote":"Payment reference: B-REF","page":1}
        }]}
    });
    let response = json!({"model":"fixture","pages":[{"index":0,"markdown":format!(
        "Invoice A\nBank name: A\n{first}\nPayment reference: A-REF\nAlternative bank name: B\n{second}\nPayment reference: B-REF"
    )}],"document_annotation":annotation.to_string()});
    let analysis = provider::parse_response(&response, 1).unwrap();
    assert!(detailed_annotations(&response, &analysis).is_empty());
}
