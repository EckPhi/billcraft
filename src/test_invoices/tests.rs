use super::content::Layout;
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
    assert_eq!(found.len(), 20);
    found
}

#[tokio::test]
async fn the_page_prints_the_known_values_and_the_mark_is_not_text() -> Result<()> {
    let tools = Tools::from_env();
    if tools.find("pdftotext").is_none() {
        return Ok(());
    }
    for invoice in samples() {
        let pdf = page::render(&invoice, "1", None)?;
        assert_eq!(pdf, page::render(&invoice, "1", None)?);
        assert_ne!(pdf, page::render(&invoice, "2", None)?);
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
    let planned = plan(&settings, &mut Random::new(1), day(), &HashSet::new(), true);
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
    let next = plan(&settings, &mut Random::new(1), day(), &known, true);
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
    let pdf = page::render(invoice, "1", None)?;
    Ok(of_text(
        invoice,
        &extract(&pdf, tools, &Limits::from_env()).await,
    ))
}

fn of_text(invoice: &Invoice, read: &crate::pdf_text::Extraction) -> Vec<Compared> {
    let mut analysis = None;
    crate::payment::invoice::include_local_payments(&mut analysis, read);
    let ibans: Vec<_> = crate::iban_check::found(read)
        .into_iter()
        .map(|(iban, _)| json!({ "iban": iban }))
        .collect();
    let found = json!({
        "invoice_suggestions": crate::payment::invoice::from_pdf_text(read),
        "invoice_detail_suggestions": analysis.map(|analysis| analysis.detailed_invoice),
        "found_ibans": ibans,
    });
    let field = |field: &str| crate::web::test_invoices::read(&found, field);
    compare(&invoice.expected(), field)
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
        // A person has to show BillCraft its values, see below.
        let unusual = supplier.layout == Layout::Unusual;
        let name = format!(
            "{:?}-{:?}-{}",
            supplier.layout, supplier.language, invoice.credit
        );
        for value in suggested(&invoice, &tools).await? {
            if unusual && value.read.is_none() {
                continue;
            }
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
    // Two credit notes print their currency only beside "Your credit", and plain invoices print
    // their period without a label.
    assert!(
        all - correct <= 6,
        "{correct} of {all}, without {missing:#?}"
    );
    Ok(())
}

#[test]
fn the_e_invoice_data_says_the_same_as_the_known_values() {
    for mut invoice in samples() {
        invoice.negative = false;
        let known = invoice.expected();
        for xml in [xml::cii(&invoice), xml::ubl(&invoice, "1")] {
            let data = crate::einvoice::parse(xml.as_bytes()).unwrap();
            let credit = data.kind == crate::einvoice::Kind::CreditNote;
            assert_eq!(credit, invoice.credit);
            assert_eq!(data.items.len(), invoice.items.len());
            let iban = data.accounts.first().map(|account| account.iban.clone());
            let (start, end) = data.period.unzip();
            let read = [
                ("service_start", start),
                ("service_end", end),
                ("vendor", data.supplier),
                ("invoice_id", Some(data.number)),
                ("date", data.date),
                ("due_date", data.due_date),
                ("amount", data.total),
                ("subtotal", data.subtotal),
                ("currency", data.currency),
                ("iban", iban),
                ("credited_invoice", data.credited_invoice),
            ];
            for field in known.as_object().unwrap().keys() {
                let checked = read.iter().any(|(name, _)| name == field);
                assert!(checked || field == "type", "{field}");
            }
            for (field, value) in read {
                assert_eq!(known.get(field), value.map(Value::from).as_ref(), "{field}");
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_kind_of_file_is_a_pdf_and_only_scans_have_no_text() -> Result<()> {
    let tools = Tools::from_env();
    if tools.find("pdftotext").is_none() || !file::can_scan() {
        return Ok(());
    }
    let mut invoice = samples().swap_remove(0);
    invoice.negative = false;
    for format in Format::ALL {
        let draw = |edition: &'static str| {
            let invoice = invoice.clone();
            tokio::task::spawn_blocking(move || file::render(&invoice, edition, format))
        };
        let pdf = draw("1").await??;
        assert_ne!(pdf, draw("2").await??, "{format:?}");
        if let Ok(dir) = std::env::var("BC_TEST_INVOICE_DIR") {
            std::fs::write(format!("{dir}/{}.pdf", format.name()), &pdf)?;
        }
        assert!(pdf.len() < 2 << 20, "{format:?}: {}", pdf.len());
        let data = crate::einvoice::in_pdf(&pdf);
        assert_eq!(data.is_some(), format.has_data(), "{format:?}");
        let path = tempfile::NamedTempFile::new()?;
        std::fs::write(path.path(), &pdf)?;
        let arguments = [path.path().to_str().unwrap(), "-"];
        let time = std::time::Duration::from_secs(10);
        let text = tools.run("pdftotext", &arguments, time).await;
        let text = String::from_utf8(text.map_err(|error| anyhow::anyhow!("{error:?}"))?)?;
        assert_eq!(text.contains(&invoice.number), format != Format::Scan);
    }
    Ok(())
}

#[test]
fn a_mix_has_every_kind_that_can_be_made() {
    let config = json!({"files": "mixed", "count": 8});
    let settings = Settings::read(&serde_json::from_value(config).unwrap()).unwrap();
    for seed in 0..20 {
        for can_scan in [true, false] {
            let known = HashSet::new();
            let list = plan(&settings, &mut Random::new(seed), day(), &known, can_scan);
            for format in Format::ALL {
                let made = list.iter().any(|planned| planned.format == format);
                assert_eq!(made, can_scan || format != Format::Scan);
            }
            let mut data = list.iter().filter(|planned| planned.format.has_data());
            assert!(data.all(|planned| planned.invoice.sign() == 1));
        }
    }
}

/// Reading several scans at once takes longer than BillCraft waits for one.
static SCANS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Tesseract can misread a value, so a few may be missing.
#[tokio::test(flavor = "multi_thread")]
async fn reading_scans_gives_no_wrong_value() -> Result<()> {
    let tools = Tools::from_env();
    let programs = ["pdftotext", "pdftoppm", "tesseract"];
    if programs.iter().any(|name| tools.find(name).is_none()) {
        return Ok(());
    }
    let _alone = SCANS.lock().await;
    let (mut wrong, mut missing, mut all) = (Vec::new(), Vec::new(), 0);
    // One invoice of each layout.
    let mut layouts = HashSet::new();
    for invoice in samples() {
        let layout = format!("{:?}", invoice.supplier.layout);
        if invoice.supplier.layout == Layout::Unusual || !layouts.insert(layout.clone()) {
            continue;
        }
        let drawn = invoice.clone();
        let draw = move || file::render(&drawn, "1", Format::Scan);
        let pdf = tokio::task::spawn_blocking(draw).await??;
        let read = extract(&pdf, &tools, &Limits::from_env()).await;
        if read.missing_tool {
            return Ok(());
        }
        for value in of_text(&invoice, &read) {
            all += 1;
            match value.read {
                _ if value.correct => {}
                Some(_) => wrong.push(format!("{layout}: {value:?}")),
                None => missing.push(format!("{layout}: {}", value.field)),
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(
        missing.len() * 5 <= all,
        "{all} values, without {missing:#?}"
    );
    Ok(())
}

/// Learns an unusual layout from the first invoice of a series and reads the others with it.
async fn learned(language: Language, format: Format, tools: &Tools) -> Result<Vec<String>> {
    use crate::payment::invoice::remembered::{learn, suggest, Fact, Name};
    let mut random = Random::new(7);
    let supplier = loop {
        let supplier = content::Supplier::random(&mut random, language, true);
        if supplier.layout == Layout::Unusual {
            break supplier;
        }
    };
    let series = content::series(&mut random, supplier, day(), 3, Default::default());
    let known = |invoice: &Invoice, name: Name| {
        let field = match name {
            Name::Amount => "amount",
            _ => name.key(),
        };
        let value = invoice.expected()[field].as_str().map(str::to_owned);
        value.filter(|value| !value.is_empty())
    };
    let (mut layouts, mut wrong) = (Vec::new(), Vec::new());
    for (index, invoice) in series.iter().enumerate() {
        let drawn = invoice.clone();
        let draw = move || file::render(&drawn, "1", format);
        let pdf = tokio::task::spawn_blocking(draw).await??;
        let read = extract(&pdf, tools, &Limits::from_env()).await;
        if index == 0 {
            let fact = |name: Name| {
                let fact = Fact {
                    value: known(invoice, name)?,
                    typed: true,
                    ..Default::default()
                };
                Some((name, fact))
            };
            let facts = Name::ALL.into_iter().filter_map(fact).collect();
            assert!(
                learn(&mut layouts, &read, ("first", "first.pdf"), &facts),
                "{:?} {}",
                read.error,
                read.text
            );
            continue;
        }
        let found = suggest(&layouts, &read);
        for name in Name::ALL {
            let (value, known) = (found.get(&name).map(|found| &found.0), known(invoice, name));
            match (value, &known) {
                (Some(value), Some(known)) if name.same(&value.value, known) => {}
                (None, None) => {}
                _ => wrong.push(format!(
                    "{name:?}: {known:?}, read {value:?}\n{}",
                    read.text
                )),
            }
        }
    }
    Ok(wrong)
}

#[tokio::test]
async fn an_unusual_layout_is_read_after_one_correction() -> Result<()> {
    let tools = Tools::from_env();
    if tools.find("pdftotext").is_none() {
        return Ok(());
    }
    for language in [Language::German, Language::English] {
        let wrong = learned(language, Format::Text, &tools).await?;
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
    Ok(())
}

/// Each scan is turned and moved a little differently.
#[tokio::test(flavor = "multi_thread")]
async fn an_unusual_layout_is_learned_from_a_scan() -> Result<()> {
    let tools = Tools::from_env();
    let programs = ["pdftotext", "pdftoppm", "tesseract"];
    if programs.iter().any(|name| tools.find(name).is_none()) {
        return Ok(());
    }
    let _alone = SCANS.lock().await;
    let wrong = learned(Language::German, Format::Scan, &tools).await?;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
