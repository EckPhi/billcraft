//! Recorded answers of Docling still lead to the same payment details.
use super::plugin::testing::{analyze, DOCLING};
use super::*;
use anyhow::Result;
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
    let analysis = analyze(DOCLING, &response, 1)?;
    let rows = analysis.detailed_invoice.details.items.unwrap();
    let price = rows[0][&ItemField::UnitPrice].as_ref().unwrap();
    assert_eq!(price.value, "12.12345");
    assert_eq!(price.evidence.page, 1);
    assert!(price.evidence.quote.contains("Paper"));
    Ok(())
}

#[test]
fn docling_preserves_text_page_currency_reference_and_coordinates() -> Result<()> {
    let analysis = analyze(DOCLING, &fixture(), 1)?;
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
    let result = analyze(DOCLING, &f, 1)?;
    let fields = &result.instructions[0].printed;
    assert_eq!(fields["payee"].value.as_deref(), Some("Müller GmbH"));
    assert_eq!(fields["amount"].value.as_deref(), Some("12.30"));
    assert_eq!(fields["reference"].state, "blank");
    assert!(fields["reference"].value.is_none());
    Ok(())
}
#[test]
fn omitted_invoice_rows_end_slip_sections_and_tables_cannot_supply_previous_blank() -> Result<()> {
    let mut f = fixture();
    let doc = &mut f["document"]["json_content"];
    doc["body"]["children"] = json!([{"$ref":"#/texts/0"},{"$ref":"#/tables/0"}]);
    doc["tables"] = json!([{"prov":[{"page_no":1}],"data":{"table_cells":[
        {"text":"Rechnung Nr.","start_row_offset_idx":0,"start_col_offset_idx":0},
        {"text":"123","start_row_offset_idx":0,"start_col_offset_idx":1},
        {"text":"Betrag:","start_row_offset_idx":1,"start_col_offset_idx":0},
        {"text":"999,00","start_row_offset_idx":1,"start_col_offset_idx":1}]}}]);
    let result = analyze(DOCLING, &f, 1)?;
    assert_eq!(result.classification, "uncertain");
    assert_eq!(result.instructions[0].printed["amount"].state, "absent");
    assert!(result.instructions[0].printed["amount"].value.is_none());
    let doc = &mut f["document"]["json_content"];
    doc["body"]["children"] =
        json!([{"$ref":"#/texts/0"},{"$ref":"#/texts/1"},{"$ref":"#/tables/0"}]);
    doc["texts"][1] = json!({"text":"Betrag:","prov":[{"page_no":1,"charspan":[0,7],"bbox":{"l":10,"r":90,"t":20,"b":25,"coord_origin":"TOPLEFT"}}]});
    doc["tables"][0]["data"]["table_cells"] = json!([{"text":"999,00","start_row_offset_idx":0,"start_col_offset_idx":0,"bbox":{"l":10,"r":90,"t":26,"b":30,"coord_origin":"TOPLEFT"}}]);
    let result = analyze(DOCLING, &f, 1)?;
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
    let result = analyze(DOCLING, &f, 1)?;
    assert!(result.partial);
    assert_eq!(result.instructions[0].printed["amount"].state, "absent");
    assert!(result.instructions[0].printed["amount"].value.is_none());
    let mut f = fixture();
    let prov = f["document"]["json_content"]["texts"][0]["prov"][0].clone();
    f["document"]["json_content"]["texts"][0]["prov"] = json!([prov, prov]);
    assert!(analyze(DOCLING, &f, 1).is_err());
    Ok(())
}
#[test]
fn incomplete_spans_and_headings_in_value_cells_cannot_hide_boundaries() -> Result<()> {
    let mut f = fixture();
    f["document"]["json_content"]["texts"][1]["text"] = json!("Rechnung Nr.");
    f["document"]["json_content"]["texts"][1]["prov"][0]["charspan"] = json!([0, 0]);
    assert!(analyze(DOCLING, &f, 1).is_err());
    let mut f = fixture();
    let doc = &mut f["document"]["json_content"];
    doc["body"]["children"] = json!([{"$ref":"#/texts/0"},{"$ref":"#/tables/0"}]);
    doc["tables"] = json!([{"prov":[{"page_no":1}],"data":{"table_cells":[
        {"text":"Empfänger:","start_row_offset_idx":0,"start_col_offset_idx":0},
        {"text":"Zahlungsanweisung","start_row_offset_idx":0,"start_col_offset_idx":1},
        {"text":"Betrag:","start_row_offset_idx":1,"start_col_offset_idx":0},
        {"text":"999,00","start_row_offset_idx":1,"start_col_offset_idx":1}]}}]);
    let result = analyze(DOCLING, &f, 1)?;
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
    assert_eq!(analyze(DOCLING, &f, 1)?.classification, "standalone_slip");
    f["status"] = json!("partial_success");
    let result = analyze(DOCLING, &f, 1)?;
    assert_eq!(result.classification, "uncertain");
    assert!(result.partial);
    f["status"] = json!("success");
    f["document"]["json_content"]["texts"][0]["prov"] = json!([]);
    let result = analyze(DOCLING, &f, 1)?;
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
    let result = analyze(DOCLING, &f, 2)?;
    assert_eq!(result.classification, "attached_slip");
    assert_eq!(result.instructions[0].evidence.page, 2);
    assert!(!result.instructions[0].evidence.quote.contains("Invoice"));
    Ok(())
}
#[test]
fn docling_rejects_bad_spans_references_and_public_plaintext_endpoints() {
    let mut f = fixture();
    f["document"]["json_content"]["texts"][0]["prov"][0]["charspan"] = json!([0, 999]);
    assert!(analyze(DOCLING, &f, 1).is_err());
    let mut f = fixture();
    f["document"]["json_content"]["body"]["children"][0]["$ref"] = json!("#/body");
    assert!(analyze(DOCLING, &f, 1).is_err());
}
