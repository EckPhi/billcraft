//! Divided invoices: one PDF, and the amount of each tag in the manifest.
use super::month::{cents, manifest};
use super::*;

#[tokio::test]
async fn a_divided_invoice_is_exported_once_with_its_parts() {
    let office = Office::new().await;
    let world = &office.world;
    let both = office.invoice("both").await;
    let whole = office.invoice("whole").await;
    let other = world.tag("House 2", Some(&office.group));
    let path = "/api/documents/both/shares";
    let body = json!({"parts": [{"tag": office.house, "share": "33.33"},
        {"tag": other, "share": "66.67"}]});
    let (code, reply) = world.fixture.call("POST", path, body).await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    office.pay("p1", day(2, 25), &both, "-33.35");
    office.pay("p2", day(1, 3), &both, "-33.34");
    office.pay("p3", day(1, 5), &both, "-33.31");
    office.pay("p4", day(1, 6), &whole, "-100.00");
    world.refresh().await;
    world.paid("both", "paid").await;
    world.paid("whole", "paid").await;
    let dest = office.adviser().await;

    let preview = office.preview(&dest, day(1, 1)).await;
    assert_eq!(preview["blocked"], json!([]), "{preview}");
    let totals = preview["totals"].as_array().unwrap();
    assert_eq!(totals.len(), 2, "{preview}");
    assert_eq!(totals[0]["invoices"], 2);
    for months in [2, 1] {
        office.saved(&dest, day(months, 1)).await;
    }
    let out = files(&office.folder);
    let (before, after) = (name(day(2, 1)), name(day(1, 1)));
    let pdf = format!("{after}/Shared/{}_Acme_66.65.pdf", day(1, 3));
    assert_eq!(out[&pdf], b"%PDF-1.7 both");
    let pdfs = out
        .keys()
        .filter(|path| path.starts_with(&after) && path.ends_with(".pdf"));
    assert_eq!(pdfs.count(), 3, "two invoices and the report");

    let rows = |month: &str| manifest(&out[&format!("{month}/export_manifest.csv")]);
    let all: Vec<_> = rows(&before).into_iter().chain(rows(&after)).collect();
    let lines: Vec<_> = all
        .iter()
        .filter(|line| line["document_id"] == "both")
        .collect();
    assert_eq!(lines.len(), 6);
    let sum = |tag: &str, column: &str| -> i64 {
        let lines = lines.iter().filter(|line| line["group_tag"] == tag);
        lines.map(|line| cents(&line[column])).sum()
    };
    assert_eq!(sum("House 1", "allocated_amount"), 3333);
    assert_eq!(sum("House 2", "allocated_amount"), 6667);
    assert_eq!(sum("House 1", "bank_amount"), -3333);
    assert_eq!(lines[0]["payment_amount"], "33.35");
    assert!(lines.iter().all(|line| line["path"].contains("/Shared/")));
    let single = all
        .iter()
        .find(|line| line["document_id"] == "whole")
        .unwrap();
    assert_eq!(single["allocated_amount"], single["payment_amount"]);

    // Other shares are a correction.
    assert_eq!(office.preview(&dest, day(1, 1)).await["change"], "none");
    let body = json!({"basis": "amount", "parts": [{"tag": office.house, "share": "50"},
        {"tag": other, "share": "50"}]});
    world.edit("both", |doc| doc.amount = Some(100.0));
    let (code, reply) = world.fixture.call("POST", path, body).await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    assert_eq!(
        office.preview(&dest, day(1, 1)).await["change"],
        "correction"
    );
    world.edit("both", |doc| doc.amount = Some(99.0));
    let preview = office.preview(&dest, day(1, 1)).await;
    assert_eq!(preview["blocked"][0]["code"], "shares", "{preview}");
}
