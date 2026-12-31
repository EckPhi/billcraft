use super::*;
use crate::pdf_text::{extract, Limits, Tools};
use chrono::NaiveDate;

fn day() -> NaiveDate {
    "2026-12-31".parse().unwrap()
}

/// Every layout in both languages, as an invoice and as a credit note.
fn samples() -> Vec<Invoice> {
    let mut found: Vec<Invoice> = Vec::new();
    for seed in 0..400 {
        let mut random = Random::new(seed);
        for language in [Language::German, Language::English] {
            for credit in [false, true] {
                let invoice = content::single(&mut random, language, day(), credit);
                let same = |known: &Invoice| {
                    known.supplier.layout == invoice.supplier.layout
                        && known.supplier.language == language
                        && known.credit == credit
                };
                if !found.iter().any(same) {
                    found.push(invoice);
                }
            }
        }
    }
    assert_eq!(found.len(), 16);
    found
}

#[tokio::test]
async fn the_page_prints_the_known_values_and_the_mark_is_not_text() -> Result<()> {
    let tools = Tools::from_env();
    if tools.find("pdftotext").is_none() {
        return Ok(());
    }
    for invoice in samples() {
        let pdf = page::render(&invoice, "1")?;
        assert_eq!(pdf, page::render(&invoice, "1")?);
        assert_ne!(pdf, page::render(&invoice, "2")?);
        let read = extract(&pdf, &tools, &Limits::from_env()).await;
        let text = read.text.split_whitespace().collect::<Vec<_>>().join(" ");
        let (layout, supplier) = (invoice.supplier.layout, &invoice.supplier);
        if let Ok(dir) = std::env::var("BC_TEST_INVOICE_DIR") {
            let name = format!(
                "{dir}/{layout:?}-{:?}-{}",
                supplier.language, invoice.credit
            );
            std::fs::write(format!("{name}.pdf"), &pdf)?;
            std::fs::write(format!("{name}.txt"), &read.text)?;
        }
        assert!(text.contains(&supplier.name), "{layout:?}: {text}");
        assert!(text.contains(&invoice.number), "{layout:?}: {text}");
        let others = text.replace(&supplier.name, "");
        assert!(!others.contains("TEST ") || !invoice.credit, "{text}");
        assert!(!text.starts_with("TEST"), "{text}");
        assert_eq!(read.pages, 1);
    }
    Ok(())
}

#[test]
fn settings_have_defaults_and_limits() {
    let read = |value: Value| Settings::read(&serde_json::from_value(value).unwrap());
    let settings = read(json!({})).unwrap();
    assert!(!settings.allow_export && settings.count == 5);
    assert!(read(json!({"count": 0})).is_err());
    assert!(read(json!({"count": 51})).is_err());
    assert!(read(json!({"months": 2})).is_err());
    assert!(read(json!({"language": "fr"})).is_err());
}

#[test]
fn a_repeated_invoice_arrives_the_other_way() {
    let config = json!({"content": "series", "arrival": "accepted", "months": 6, "twice": true, "missing": true});
    let settings = Settings::read(&serde_json::from_value(config).unwrap()).unwrap();
    let planned = plan(&settings, &mut Random::new(1), day(), &HashSet::new());
    assert_eq!(planned.len(), 7);
    let copy = &planned[6];
    let first = planned
        .iter()
        .find(|planned| planned.invoice.number == copy.invoice.number)
        .unwrap();
    assert_eq!(
        (first.arrival, copy.arrival),
        (Arrival::Accepted, Arrival::Inbox)
    );
    assert_ne!(first.edition, copy.edition);
    assert_eq!(first.invoice.expected(), copy.invoice.expected());

    // A new series has a supplier that is not used yet.
    let known = HashSet::from([copy.invoice.supplier.name.clone()]);
    let next = plan(&settings, &mut Random::new(1), day(), &known);
    assert!(!known.contains(&next[0].invoice.supplier.name));
}

#[test]
fn compares_amounts_as_numbers() {
    let known = json!({"amount": "-12.50", "vendor": "A", "date": "2026-12-01"});
    let compared = compare(&known, |field| match field {
        "amount" => Some("-12.5".into()),
        "vendor" => Some("B".into()),
        _ => None,
    });
    let result: Vec<_> = compared
        .iter()
        .map(|row| (&*row.field, row.correct, row.read.is_some()))
        .collect();
    assert_eq!(
        result,
        [
            ("amount", true, true),
            ("date", false, false),
            ("vendor", false, true)
        ]
    );
}

/// What the review suggests for a page, without a text recognition service.
async fn suggested(invoice: &Invoice, tools: &Tools) -> Result<Vec<Compared>> {
    let read = extract(&page::render(invoice, "1")?, tools, &Limits::from_env()).await;
    let mut analysis = None;
    crate::payment::invoice::include_local_payments(&mut analysis, &read);
    let ibans: Vec<_> = crate::iban_check::found(&read)
        .into_iter()
        .map(|(iban, _)| json!({ "iban": iban }))
        .collect();
    let found = json!({
        "invoice_suggestions": crate::payment::invoice::from_pdf_text(&read),
        "invoice_detail_suggestions": analysis.map(|analysis| analysis.detailed_invoice),
        "found_ibans": ibans,
    });
    let field = |field: &str| crate::web::test_invoices::read(&found, field);
    Ok(compare(&invoice.expected(), field))
}

#[tokio::test]
async fn reading_every_layout_gives_no_wrong_value() -> Result<()> {
    let tools = Tools::from_env();
    if tools.find("pdftotext").is_none() {
        return Ok(());
    }
    let (mut correct, mut wrong, mut all) = (0, Vec::new(), 0);
    let mut missing: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for invoice in samples() {
        let supplier = &invoice.supplier;
        let name = format!(
            "{:?}-{:?}-{}",
            supplier.layout, supplier.language, invoice.credit
        );
        for value in suggested(&invoice, &tools).await? {
            all += 1;
            correct += usize::from(value.correct);
            if !value.correct {
                match value.read {
                    Some(_) => wrong.push(format!("{name}: {value:?}")),
                    None => missing.entry(value.field).or_default().push(name.clone()),
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    // Two credit notes print their currency only beside "Your credit".
    assert!(
        all - correct <= 2,
        "{correct} of {all}, without {missing:#?}"
    );
    Ok(())
}
