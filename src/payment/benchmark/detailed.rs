//! Detailed schema and evidence scoring for the opt-in benchmark.
use super::super::{invoice, provider, Analysis, Evidence};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

type Fields = &'static [(&'static str, &'static str)];
const GROUPS: &[(&str, Fields)] = &[
    (
        "invoice_details",
        &[
            (
                "invoice_number",
                "Printed invoice identifier, preserving leading zeros",
            ),
            ("issue_date", "Date the invoice was issued"),
            (
                "due_date",
                "Explicit due date; do not calculate it from terms",
            ),
            (
                "payment_terms",
                "Printed payment deadlines, discount terms, or collection instructions",
            ),
            ("po_number", "Printed purchase order identifier"),
            ("project", "Printed project name or project identifier"),
        ],
    ),
    (
        "issuer",
        &[
            ("name", "Legal supplier or invoice issuer"),
            ("address", "Issuer's postal address"),
            ("email", "Issuer's email address"),
            ("vat_number", "Issuer's VAT number"),
            ("tax_number", "Issuer's other tax identifier"),
            ("phone", "Issuer's telephone number"),
            ("website", "Issuer's website"),
        ],
    ),
    (
        "recipient",
        &[
            ("name", "Billed customer or organization"),
            ("attention", "Named person or team the bill is addressed to"),
            (
                "address",
                "Billing address, excluding a shipping address unless explicitly also billed there",
            ),
        ],
    ),
    (
        "totals",
        &[
            ("subtotal", "Printed invoice subtotal before tax"),
            ("total", "Printed invoice grand total"),
            (
                "total_due",
                "Printed outstanding balance; do not infer it from the invoice total",
            ),
            (
                "currency",
                "Printed currency code or symbol for the invoice totals",
            ),
        ],
    ),
];

const LISTS: &[(&str, usize, Fields)] = &[
    (
        "items",
        100,
        &[
            ("description", "Printed description in this item row"),
            ("quantity", "Printed quantity in this row"),
            ("unit_price", "Printed price per unit in this row"),
            ("amount", "Printed extended amount in this row"),
            ("tax_rate", "Printed tax percentage in this row"),
            ("tax_amount", "Printed tax amount in this row"),
        ],
    ),
    (
        "tax_breakdown",
        20,
        &[
            ("rate", "Printed tax percentage for this row"),
            ("taxable_amount", "Printed taxable base for this row"),
            ("tax_amount", "Printed tax charged for this row"),
        ],
    ),
    (
        "payment_details",
        20,
        &[
            ("bank_name", "Printed bank name for this account"),
            ("payee", "Printed account holder or payee"),
            ("iban", "Printed beneficiary IBAN"),
            ("bic", "Printed BIC or SWIFT code"),
            ("reference", "Printed transfer reference"),
            (
                "payment_method",
                "Explicit payment method such as direct debit, card, or bank transfer",
            ),
        ],
    ),
];

fn object(fields: Fields) -> Value {
    let properties: Map<_, _> = fields.iter().map(|(name, description)| {
        (name.to_string(), json!({
            "type":["object","null"], "description":description, "additionalProperties":false,
            "required":["raw","quote","page"],"properties":{
                "raw":{"type":"string","description":"Exact value as printed"},
                "quote":{"type":"string","description":"Exact source excerpt, with the printed label or row when available"},
                "page":{"type":"integer","minimum":1}
            }
        }))
    }).collect();
    json!({"type":"object","additionalProperties":false,
        "required":fields.iter().map(|(name, _)| name).collect::<Vec<_>>(),
        "properties":properties})
}

pub(super) fn request(pdf: &[u8], pages: u32) -> Value {
    let mut request = provider::request(pdf, pages);
    let mut properties: Map<_, _> = GROUPS
        .iter()
        .map(|(name, fields)| (name.to_string(), object(fields)))
        .collect();
    properties.extend(LISTS.iter().map(|(name, max, fields)| {
        (
            name.to_string(),
            json!({"type":"array","maxItems":max,"items":object(fields)}),
        )
    }));
    let schema = &mut request["document_annotation_format"]["json_schema"]["schema"];
    let required = properties.keys().collect::<Vec<_>>();
    schema["properties"]["invoice_detail"] = json!({
        "type":"object","additionalProperties":false,"required":required,"properties":properties
    });
    schema["required"]
        .as_array_mut()
        .expect("required standard fields")
        .push(json!("invoice_detail"));
    let prompt = request["document_annotation_prompt"]
        .as_str()
        .expect("standard prompt");
    request["document_annotation_prompt"] = json!(format!("{prompt} {}", concat!(
        "In invoice_detail, copy only explicit printed values. Extract the explicitly billed recipient only into recipient; keep it separate from issuer and all payment details. ",
        "Keep line items and tax rows in page and reading order. Give every value in one item or tax row the same full printed row quote. ",
        "Keep each payment account in its own row and preserve distinct references. A payment method alone ",
        "can form a row when no account is printed. Do not copy values from slips or QR codes. ",
        "Do not compute due dates, amounts, taxes, or quantities. Use null for missing or ambiguous fields ",
        "and empty arrays when there are no rows. On standalone slips return only null fields and empty arrays ",
        "in invoice_detail. Use the exact value and the source page and excerpt for every claim."
    )));
    request
}

#[derive(Clone, Debug)]
struct ValueWithEvidence {
    normalized: String,
    evidence: Evidence,
}

/// Canonical decimal strings preserve precision and avoid implicit rounding of quantities and prices.
fn decimal(raw: &str) -> Option<String> {
    let mut text = raw.trim().trim_end_matches('%').trim();
    let currency = |word: &str| word.len() == 3 && word.bytes().all(|c| c.is_ascii_uppercase());
    if let Some((prefix, rest)) = text.split_once(char::is_whitespace) {
        if currency(prefix) {
            text = rest.trim_start();
        }
    }
    if let Some((rest, suffix)) = text.rsplit_once(char::is_whitespace) {
        if currency(suffix) {
            text = rest.trim_end();
        }
    }
    let text = text
        .trim_matches(|c| matches!(c, '€' | '$' | '£' | '¥'))
        .trim();
    let (sign, number) = text
        .strip_prefix('-')
        .map_or(("", text), |number| ("-", number));
    let number = number.strip_prefix('+').unwrap_or(number).trim();
    if number.is_empty()
        || !number.chars().all(|c| {
            c.is_ascii_digit() || matches!(c, ',' | '.' | ' ' | '\u{a0}' | '\u{202f}' | '\'' | '’')
        })
    {
        return None;
    }
    let separators = number.matches([',', '.']).count();
    let last = number.rfind([',', '.']);
    let (integer, fraction, decimal_separator) = match last {
        None => (number, "", None),
        Some(pos) => {
            let (left, right) = (&number[..pos], &number[pos + 1..]);
            let sep = number.as_bytes()[pos] as char;
            if right.is_empty() || !right.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            if separators == 1 && right.len() == 3 && (1..=3).contains(&left.len()) && left != "0" {
                return None; // A single separator followed by three digits can indicate grouping.
            }
            if separators > 1 && number.matches(sep).count() == separators {
                (number, "", None)
            } else {
                (left, right, Some(sep))
            }
        }
    };
    let mut groups = integer.split(|c: char| !c.is_ascii_digit());
    let first = groups.next().unwrap_or_default();
    if first.is_empty() || decimal_separator.is_some_and(|separator| integer.contains(separator)) {
        return None;
    }
    if integer.len() != first.len() && (first.len() > 3 || !groups.all(|group| group.len() == 3)) {
        return None;
    }
    let digits: String = integer.chars().filter(char::is_ascii_digit).collect();
    let integer = digits.trim_start_matches('0');
    let fraction = fraction.trim_end_matches('0');
    let integer = if integer.is_empty() { "0" } else { integer };
    let sign = if integer == "0" && fraction.is_empty() {
        ""
    } else {
        sign
    };
    Some(if fraction.is_empty() {
        format!("{sign}{integer}")
    } else {
        format!("{sign}{integer}.{fraction}")
    })
}

fn normalize(field: &str, raw: &str) -> Option<String> {
    match field {
        "issue_date" | "due_date" => invoice::normalize("date", raw),
        "currency" => invoice::normalize("currency", raw),
        "iban" | "bic" => super::super::normalize(field, raw),
        "rate" | "tax_rate" => decimal(raw),
        "subtotal" | "total" | "total_due" | "quantity" | "unit_price" | "amount"
        | "taxable_amount" | "tax_amount"
            if !raw.contains('%') =>
        {
            decimal(raw)
        }
        "subtotal" | "total" | "total_due" | "quantity" | "unit_price" | "amount"
        | "taxable_amount" | "tax_amount" => None,
        _ => Some(provider::text_key(raw)).filter(|value| !value.is_empty()),
    }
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

fn annotations(response: &Value, analysis: &Analysis) -> BTreeMap<String, ValueWithEvidence> {
    if analysis.partial
        || !matches!(
            analysis.classification.as_str(),
            "ordinary_invoice" | "attached_slip"
        )
    {
        return BTreeMap::new();
    }
    let annotation: Value = response["document_annotation"]
        .as_str()
        .and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_default();
    let pages: BTreeMap<_, _> = response["pages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|page| {
            let number = u32::try_from(page["index"].as_u64()?)
                .ok()?
                .checked_add(1)?;
            let text = provider::invoice_section(
                page["markdown"].as_str()?,
                number,
                &analysis.instructions,
            );
            Some((number, (page, text)))
        })
        .collect();
    let read = |group: &str, row: &Value, fields: Fields| -> BTreeMap<String, ValueWithEvidence> {
        fields
            .iter()
            .filter_map(|(field, _)| {
                let field = *field;
                let value = &row[field];
                let number = u32::try_from(value["page"].as_u64()?).ok()?;
                let (page, text) = pages.get(&number)?;
                let raw = value["raw"].as_str()?;
                let quote = value["quote"].as_str()?;
                if raw.trim().is_empty()
                    || raw.len() > 512
                    || quote.trim().is_empty()
                    || quote.len() > 1024
                    || !provider::text_key(text).contains(&provider::text_key(quote))
                {
                    return None;
                }
                let numeric = matches!(
                    field,
                    "subtotal"
                        | "total"
                        | "total_due"
                        | "quantity"
                        | "unit_price"
                        | "amount"
                        | "rate"
                        | "taxable_amount"
                        | "tax_rate"
                        | "tax_amount"
                );
                if !(provider::exact_value_in_quote(quote, raw, numeric)
                    || field == "currency" && matches!(raw, "€" | "£") && quote.contains(raw))
                {
                    return None;
                }
                Some((
                    format!("{group}.{field}"),
                    ValueWithEvidence {
                        normalized: normalize(field, raw)?,
                        evidence: Evidence {
                            page: number,
                            quote: quote.into(),
                            region: provider::region_for(page, quote),
                        },
                    },
                ))
            })
            .collect()
    };
    let detail = &annotation["invoice_detail"];
    let mut values = BTreeMap::new();
    for (group, fields) in GROUPS {
        values.extend(read(group, &detail[group], fields));
    }
    for (group, max, fields) in LISTS {
        let Some(rows) = detail[group].as_array() else {
            continue;
        };
        for (index, row) in rows.iter().take(*max).enumerate() {
            let row = read(&format!("{group}.{index}"), row, fields);
            // An item, tax, or account row must not combine values across pages.
            let anchor = row.values().next().map(|value| &value.evidence);
            if let Some(anchor) = anchor {
                let same_page = row.values().all(|value| anchor.page == value.evidence.page);
                let coherent = if *group == "payment_details" {
                    pages.get(&anchor.page).is_some_and(|(_, text)| {
                        invoice::payment_block_supports(
                            text,
                            row.values().map(|value| value.evidence.quote.as_str()),
                        )
                    })
                } else {
                    row.values().all(|value| {
                        provider::text_key(&anchor.quote)
                            == provider::text_key(&value.evidence.quote)
                    })
                };
                if same_page && coherent {
                    values.extend(row);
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
            .map(|analysis| annotations(response, analysis))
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
    let request = request(b"%PDF-1.7", 1);
    let schema = &request["document_annotation_format"]["json_schema"]["schema"]["properties"];
    assert_eq!(
        schema["invoice"],
        provider::request(b"%PDF-1.7", 1)["document_annotation_format"]["json_schema"]["schema"]
            ["properties"]["invoice"]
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
    assert!(annotations(&response, &analysis).is_empty());
}
