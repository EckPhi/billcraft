//! Invoice annotation schema and source validation for Mistral OCR.
use super::{invoice, provider, Analysis, Evidence};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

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
            ("remittance", "Printed free-text remittance instructions"),
            (
                "payment_method",
                "Explicit payment method such as direct debit, card, or bank transfer",
            ),
        ],
    ),
];

fn definitions() -> impl Iterator<Item = (&'static str, Fields)> {
    GROUPS
        .iter()
        .copied()
        .chain(LISTS.iter().map(|(name, _, fields)| (*name, *fields)))
}

pub(crate) fn catalog() -> Vec<(String, &'static str)> {
    definitions()
        .flat_map(|(group, fields)| {
            fields
                .iter()
                .map(move |(name, description)| (format!("{group}.{name}"), *description))
        })
        .collect()
}

pub(crate) fn validate(fields: &[String]) -> anyhow::Result<()> {
    let catalog: BTreeSet<_> = catalog().into_iter().map(|(id, _)| id).collect();
    let mut seen = BTreeSet::new();
    for field in fields {
        anyhow::ensure!(
            catalog.contains(field) && seen.insert(field),
            "Unknown or repeated Mistral template field: {field}"
        );
    }
    Ok(())
}

pub(super) fn extraction_fields(configured: Option<&[String]>) -> BTreeSet<String> {
    configured.map_or_else(
        || catalog().into_iter().map(|(id, _)| id).collect(),
        |fields| fields.iter().cloned().collect(),
    )
}

fn object(group: &str, fields: Fields, selected: &BTreeSet<String>) -> Option<Value> {
    let properties: Map<_, _> = fields.iter().filter(|(name, _)| selected.contains(&format!("{group}.{name}"))).map(|(name, description)| {
        (name.to_string(), json!({
            "type":["object","null"], "description":description, "additionalProperties":false,
            "required":["raw","quote","page"],"properties":{
                "raw":{"type":"string","description":"Exact value as printed"},
                "quote":{"type":"string","description":"Exact source excerpt, with the printed label or row when available"},
                "page":{"type":"integer","minimum":1}
            }
        }))
    }).collect();
    (!properties.is_empty()).then(|| {
        json!({"type":"object","additionalProperties":false,
        "required":properties.keys().collect::<Vec<_>>(), "properties":properties})
    })
}

#[cfg(test)]
pub(super) fn request(pdf: &[u8], pages: u32) -> Value {
    build_request(pdf, pages, None, true)
}

pub(super) fn production_request(pdf: &[u8], pages: u32, fields: Option<&[String]>) -> Value {
    build_request(pdf, pages, fields, false)
}

pub(crate) fn response_schema(fields: Option<&[String]>) -> Value {
    let mut request = production_request(&[], 1, fields);
    std::mem::take(&mut request["document_annotation_format"]["json_schema"]["schema"])
}

fn build_request(pdf: &[u8], pages: u32, fields: Option<&[String]>, keep_standard: bool) -> Value {
    let mut request = provider::request(pdf, pages);
    request["document_annotation_prompt"] = json!(provider::annotation_prompt(keep_standard));
    let mut selected = extraction_fields(fields);
    if keep_standard {
        // Keep the earlier pilot request comparable with its baseline.
        selected.remove("payment_details.remittance");
    }
    let mut properties: Map<_, _> = GROUPS
        .iter()
        .filter_map(|(name, fields)| Some((name.to_string(), object(name, fields, &selected)?)))
        .collect();
    properties.extend(LISTS.iter().filter_map(|(name, max, fields)| {
        let row = object(name, fields, &selected)?;
        Some((
            name.to_string(),
            json!({"type":"array","maxItems":max,"items":row}),
        ))
    }));
    let schema = &mut request["document_annotation_format"]["json_schema"]["schema"];
    if !keep_standard {
        schema["properties"]
            .as_object_mut()
            .expect("standard properties")
            .remove("invoice");
        schema["required"]
            .as_array_mut()
            .expect("standard requirements")
            .retain(|field| field != "invoice");
    }
    if properties.is_empty() {
        return request;
    }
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
pub(super) struct ValueWithEvidence {
    pub normalized: String,
    pub evidence: Evidence,
}

use crate::invoice_details::printed_decimal as decimal;

fn normalize(field: &str, raw: &str) -> Option<String> {
    match field {
        "issue_date" | "due_date" => invoice::normalize("date", raw),
        "currency" => invoice::normalize("currency", raw),
        "iban" | "bic" => super::normalize(field, raw),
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

pub(super) fn annotations(
    response: &Value,
    analysis: &Analysis,
) -> BTreeMap<String, ValueWithEvidence> {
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

fn prefer_parsed_cells<K: Copy + Ord>(
    annotated: &mut BTreeMap<usize, crate::invoice_details::Fields<K, invoice::Suggestion>>,
    parsed: Option<&[crate::invoice_details::Fields<K, invoice::Suggestion>]>,
) {
    for row in annotated.values_mut() {
        let Some(anchor) = row.values().flatten().next().map(|value| &value.evidence) else {
            continue;
        };
        let quote = provider::text_key(&anchor.quote);
        let mut matches = parsed.unwrap_or_default().iter().filter(|parsed_row| {
            parsed_row.values().flatten().next().is_some_and(|value| {
                value.evidence.page == anchor.page
                    && provider::text_key(&value.evidence.quote) == quote
            })
        });
        if let (Some(parsed_row), None) = (matches.next(), matches.next()) {
            // A recognized header ties each parsed cell to its column. A shared
            // quote alone cannot tell which number the annotation selected.
            row.extend(parsed_row.iter().map(|(key, value)| (*key, value.clone())));
        }
    }
}

pub(super) fn apply_annotations(
    response: &Value,
    analysis: &mut Analysis,
    fields: Option<&[String]>,
) {
    use crate::invoice_details::{AccountField, Field, ItemField, TaxField};

    let selected = extraction_fields(fields);
    let total_currency = analysis
        .detailed_invoice
        .details
        .fields
        .get(&Field::Total)
        .and_then(Option::as_ref)
        .and_then(|source| {
            let value = invoice::invoice_currency_from_quote(&source.evidence.quote)?;
            Some(invoice::Suggestion {
                ocr: false,
                value,
                evidence: source.evidence.clone(),
            })
        });
    if selected.contains("totals.currency") {
        if let Some(currency) = &total_currency {
            analysis.invoice.insert("currency".into(), currency.clone());
        }
    }
    let mut detail = invoice::DetailedSuggestions::default();
    let mut items = BTreeMap::new();
    let mut taxes = BTreeMap::new();
    let mut accounts = BTreeMap::new();
    for (path, value) in annotations(response, analysis) {
        let Some((group, key)) = path.split_once('.') else {
            continue;
        };
        let row_field = key
            .split_once('.')
            .and_then(|(index, key)| Some((index.parse::<usize>().ok()?, key)));
        let name = row_field.map_or(key, |(_, key)| key);
        if !selected.contains(&format!("{group}.{name}")) {
            continue;
        }
        let source = invoice::Suggestion {
            ocr: false,
            value: value.normalized,
            evidence: value.evidence,
        };
        if let Some((index, key)) = row_field {
            // Typed field deserialization uses the same keys as the saved form.
            let key = json!(key);
            match group {
                "items" => {
                    if let Ok(field) = serde_json::from_value::<ItemField>(key) {
                        items
                            .entry(index)
                            .or_insert_with(BTreeMap::new)
                            .insert(field, Some(source));
                    }
                }
                "tax_breakdown" => {
                    if let Ok(field) = serde_json::from_value::<TaxField>(key) {
                        taxes
                            .entry(index)
                            .or_insert_with(BTreeMap::new)
                            .insert(field, Some(source));
                    }
                }
                "payment_details" => {
                    if let Ok(field) = serde_json::from_value::<AccountField>(key) {
                        accounts
                            .entry(index)
                            .or_insert_with(BTreeMap::new)
                            .insert(field, Some(source));
                    }
                }
                _ => {}
            }
            continue;
        }
        let field = match path.as_str() {
            "invoice_details.due_date" => Field::DueDate,
            "invoice_details.payment_terms" => Field::PaymentTerms,
            "invoice_details.po_number" => Field::PoNumber,
            "invoice_details.project" => Field::Project,
            "recipient.name" => Field::RecipientName,
            "recipient.attention" => Field::Attention,
            "recipient.address" => Field::BillingAddress,
            "totals.subtotal" => Field::Subtotal,
            "totals.total_due" => Field::OutstandingBalance,
            "totals.total" => Field::Total,
            path => {
                let key = match path {
                    "invoice_details.invoice_number" => "invoice_id",
                    "invoice_details.issue_date" => "date",
                    "issuer.name" => "vendor",
                    "issuer.address" => "vendor_address",
                    "issuer.email" => "vendor_email",
                    "issuer.vat_number" => "vendor_vat_id",
                    "issuer.tax_number" => "vendor_tax_id",
                    "issuer.phone" => "vendor_phone",
                    "issuer.website" => "vendor_website",
                    "totals.currency" => "currency",
                    _ => continue,
                };
                if key == "currency"
                    && (total_currency
                        .as_ref()
                        .is_some_and(|total| total.value != source.value)
                        || invoice::invoice_currency_from_quote(&source.evidence.quote).as_ref()
                            != Some(&source.value))
                {
                    continue;
                }
                if invoice::normalize(key, &source.value).is_some() {
                    analysis.invoice.insert(key.into(), source);
                }
                continue;
            }
        };
        if matches!(
            field,
            Field::DueDate | Field::Subtotal | Field::OutstandingBalance | Field::Total
        ) && invoice::scalar_from_quote(field, &source.evidence.quote).as_ref()
            != Some(&source.value)
        {
            continue;
        }
        detail.details.fields.insert(field, Some(source));
    }
    prefer_parsed_cells(
        &mut items,
        analysis.detailed_invoice.details.items.as_deref(),
    );
    prefer_parsed_cells(
        &mut taxes,
        analysis.detailed_invoice.details.tax_breakdown.as_deref(),
    );
    detail.details.items = (!items.is_empty()).then(|| items.into_values().collect());
    detail.details.tax_breakdown = (!taxes.is_empty()).then(|| taxes.into_values().collect());
    detail.details.accounts = (!accounts.is_empty()).then(|| accounts.into_values().collect());
    analysis.detailed_invoice = detail.with_local(std::mem::take(&mut analysis.detailed_invoice));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::invoice_details::{Field, ItemField};
    use crate::payment::Settings;

    fn schema(request: &Value) -> &Value {
        &request["document_annotation_format"]["json_schema"]["schema"]
    }

    #[test]
    fn production_defaults_to_advanced_schema_and_requests_only_selected_fields() {
        let factory = production_request(b"%PDF-1.7", 1, None);
        let factory = &schema(&factory)["properties"];
        assert!(factory.get("invoice").is_none());
        assert!(
            factory["invoice_detail"]["properties"]["items"]["items"]["properties"]["unit_price"]
                .is_object()
        );
        assert!(factory["invoice_detail"]["properties"]["tax_breakdown"].is_object());

        let fields = ["items.quantity".into(), "invoice_details.due_date".into()];
        let custom = production_request(b"%PDF-1.7", 1, Some(&fields));
        let properties = &schema(&custom)["properties"];
        assert_eq!(
            properties["invoice_detail"]["properties"]["items"]["items"]["required"],
            json!(["quantity"])
        );
        assert_eq!(
            properties["invoice_detail"]["properties"]["invoice_details"]["required"],
            json!(["due_date"])
        );
        assert!(properties["invoice_detail"]["properties"]
            .get("issuer")
            .is_none());
        assert!(properties["instructions"].is_object());
        assert!(properties["invoice_payments"].is_object());
        let empty = production_request(b"%PDF-1.7", 1, Some(&[]));
        assert!(schema(&empty)["properties"].get("invoice_detail").is_none());
    }

    fn analysis(markdown: &str, detail: Value, selected: Option<&[String]>) -> Analysis {
        let response = json!({
            "model":"fixture","pages":[{"index":0,"markdown":markdown}],
            "document_annotation": json!({"classification":"ordinary_invoice", "instructions":[], "invoice_detail":detail}).to_string()
        });
        let mut analysis = provider::parse_response(&response, 1).unwrap();
        apply_annotations(&response, &mut analysis, selected);
        analysis
    }

    #[test]
    fn scalar_annotations_must_match_the_printed_field() {
        let markdown = "Invoice number: A\nInvoice date: 2026-12-01\nInvoice total: EUR 100.00\nOutstanding balance: USD 80.00";
        let result = analysis(
            markdown,
            json!({"invoice_details":{
                "due_date":{"raw":"2026-12-01","quote":"Invoice date: 2026-12-01","page":1}
            },"totals":{
                "total_due":{"raw":"100.00","quote":"Invoice total: EUR 100.00","page":1},
                "currency":{"raw":"USD","quote":"Outstanding balance: USD 80.00","page":1}
            }}),
            None,
        );
        let fields = result.detailed_invoice.details.fields;
        let due_date = fields
            .get(&Field::DueDate)
            .and_then(Option::as_ref)
            .map(|field| field.value.as_str());
        let balance = fields[&Field::OutstandingBalance]
            .as_ref()
            .unwrap()
            .value
            .as_str();
        let currency = &result.invoice["currency"].value;
        assert_eq!((due_date, balance, currency.as_str()), (None, "80", "EUR"));
    }

    #[test]
    fn parsed_table_cells_take_precedence_over_same_row_annotation() {
        let row = "Paper | 2 | 12.00 | 24.00";
        let markdown =
            format!("Invoice number: A\nDescription | Qty | Unit price | Net amount\n{row}");
        let layout = analysis(&markdown, json!({}), None);
        let price = &layout.detailed_invoice.details.items.unwrap()[0][&ItemField::UnitPrice];
        assert_eq!(price.as_ref().unwrap().value, "12");
        let result = analysis(
            &markdown,
            json!({"items":[{
                "unit_price":{"raw":"24.00","quote":row,"page":1}
            }]}),
            None,
        );
        let price = &result.detailed_invoice.details.items.unwrap()[0][&ItemField::UnitPrice];
        assert_eq!(price.as_ref().unwrap().value, "12");
    }

    #[test]
    fn partial_annotation_does_not_duplicate_a_printed_account() {
        let markdown =
            "Invoice number: A\nBank name: Example Bank\nIBAN: DE89 3704 0044 0532 0130 00";
        let result = analysis(
            markdown,
            json!({"payment_details":[{
                "bank_name":{"raw":"Example Bank","quote":"Bank name: Example Bank","page":1}
            }]}),
            Some(&["payment_details.bank_name".into()]),
        );
        assert_eq!(result.detailed_invoice.details.accounts.unwrap().len(), 1);
    }

    #[test]
    fn grounded_selected_annotations_become_form_suggestions() -> anyhow::Result<()> {
        let response = json!({
            "model":"fixture","pages":[{"index":0,"markdown":"Invoice number: A\nPlease pay by January 12, 2027\nNotebook row 2"}],
            "document_annotation": json!({
                "classification":"ordinary_invoice", "instructions":[],
                "invoice_detail":{
                    "invoice_details":{"due_date":{"raw":"January 12, 2027","quote":"Please pay by January 12, 2027","page":1}},
                    "items":[{"description":{"raw":"Notebook","quote":"Notebook row 2","page":1},
                              "quantity":{"raw":"2","quote":"Notebook row 2","page":1},
                              "unit_price":{"raw":"2","quote":"Notebook row 2","page":2}}]
                }
            }).to_string()
        });
        let mut analysis = provider::parse_response(&response, 1)?;
        let selected = [
            "invoice_details.due_date".into(),
            "items.quantity".into(),
            "items.unit_price".into(),
        ];
        apply_annotations(&response, &mut analysis, Some(&selected));
        let details = analysis.detailed_invoice.details;
        assert_eq!(
            details.fields[&Field::DueDate].as_ref().unwrap().value,
            "2027-01-12"
        );
        let items = details.items.unwrap();
        assert_eq!(
            items[0][&ItemField::Quantity]
                .as_ref()
                .unwrap()
                .evidence
                .page,
            1
        );
        assert!(!items[0].contains_key(&ItemField::Description));
        assert!(!items[0].contains_key(&ItemField::UnitPrice));
        Ok(())
    }

    #[test]
    fn extraction_cache_changes_only_when_selected_fields_change() {
        let mut settings = Settings::default();
        let factory = settings.fingerprint();
        settings.mistral_template = Some(catalog().into_iter().map(|(id, _)| id).rev().collect());
        assert_eq!(settings.fingerprint(), factory);
        settings.mistral_template.as_mut().unwrap().pop();
        assert_ne!(settings.fingerprint(), factory);
        let selection = settings.fingerprint();
        settings.mistral_template.as_mut().unwrap().reverse();
        assert_eq!(settings.fingerprint(), selection);
    }
}
