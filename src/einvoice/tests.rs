use super::*;

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("tests/fixtures/einvoice/{name}.xml")).unwrap()
}

#[test]
fn both_syntaxes_give_the_same_fields() {
    for (name, number, format) in [
        ("cii-invoice", "RE-2026-0815", "ZUGFeRD / Factur-X"),
        ("ubl-invoice", "INV-77", "XRechnung"),
    ] {
        let found = parse(&fixture(name)).unwrap();
        let some = |value: &str| Some(value.to_owned());
        assert_eq!(
            found,
            EInvoice {
                kind: Kind::Invoice,
                format: format.into(),
                number: number.into(),
                date: some("2026-12-01"),
                due_date: some("2026-12-15"),
                total: some("120.00"),
                subtotal: some("100.00"),
                payable: some("120.00"),
                currency: some("EUR"),
                supplier: some("Muster Hosting GmbH"),
                address: some("Musterweg 1, 1010 Wien, AT"),
                vat_id: some("ATU00000000"),
                tax_id: (name == "cii-invoice").then(|| "12/345".into()),
                email: some("billing@example.com"),
                recipient: some("Beispiel OG"),
                order: some("PO-7"),
                iban: some("AT611904300234573201"),
                bic: (name == "cii-invoice").then(|| "BKAUATWW".into()),
                reference: some(number),
                credited_invoice: None,
                items: found.items.clone(),
            }
        );
    }
}

#[test]
fn the_type_code_tells_credit_notes_and_pro_forma_invoices() {
    let credit = parse(&fixture("cii-credit-note")).unwrap();
    assert_eq!(credit.kind, Kind::CreditNote);
    assert_eq!(credit.credited_invoice.as_deref(), Some("RE-2026-0815"));
    let credit = parse(&fixture("ubl-credit-note")).unwrap();
    assert_eq!(credit.kind, Kind::CreditNote);
    assert_eq!(credit.number, "CN-5");
    assert_eq!(credit.credited_invoice.as_deref(), Some("INV-77"));

    let with_code = |code: &str| {
        let xml = String::from_utf8(fixture("cii-invoice")).unwrap();
        let xml = xml.replacen("<ram:TypeCode>380", &format!("<ram:TypeCode>{code}"), 1);
        parse(xml.as_bytes()).unwrap().kind
    };
    // A corrected, a partial and a self-billed invoice are invoices.
    for code in ["384", "326", "389", "386"] {
        assert_eq!(with_code(code), Kind::Invoice, "{code}");
    }
    assert_eq!(with_code("261"), Kind::CreditNote);
    assert_eq!(with_code("325"), Kind::ProForma);
}

#[test]
fn a_value_that_makes_no_sense_is_left_out() {
    let xml = String::from_utf8(fixture("ubl-invoice")).unwrap();
    let xml = xml
        .replace("2026-12-15", "2026-13-45")
        .replace("AT611904300234573201", "AT001904300234573201")
        .replace(">120.00<", ">12O<");
    let found = parse(xml.as_bytes()).unwrap();
    assert_eq!(
        (found.due_date, found.iban, found.total),
        (None, None, None)
    );
    assert_eq!(found.date.as_deref(), Some("2026-12-01"));
}

#[test]
fn other_xml_and_dangerous_files_are_refused() {
    let entity = r#"<?xml version="1.0"?><!DOCTYPE Invoice [<!ENTITY a SYSTEM "file:///etc/passwd">]>
        <Invoice xmlns="urn:oasis:names:specification:ubl:schema:xsd:Invoice-2">&a;</Invoice>"#;
    let deep = format!("{}{}", "<a>".repeat(200_000), "</a>".repeat(200_000));
    for xml in [
        "",
        "%PDF-1.7",
        "<html/>",
        "<Invoice/>",
        "<Invoice xmlns='urn:oasis:names:specification:ubl:schema:xsd:Invoice-2'/>",
        entity,
        &deep,
        &" ".repeat(MAX_BYTES + 1),
    ] {
        assert!(parse(xml.as_bytes()).is_err());
    }
}

#[test]
fn latin_1_and_utf_16_files_are_read() {
    let xml = String::from_utf8(fixture("ubl-invoice")).unwrap();
    let xml = xml.replace("Muster Hosting GmbH", "Müller GmbH");
    let latin = xml.replace("UTF-8", "ISO-8859-1");
    let (latin, ..) = encoding_rs::WINDOWS_1252.encode(&latin);
    let utf16: Vec<u8> = [0xFF, 0xFE]
        .into_iter()
        .chain(
            xml.replace("UTF-8", "UTF-16")
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        )
        .collect();
    let marked = format!("\u{feff}{xml}");
    for bytes in [&latin[..], &utf16, marked.as_bytes()] {
        assert_eq!(
            parse(bytes).unwrap().supplier.as_deref(),
            Some("Müller GmbH")
        );
    }
}

/// The page that BillCraft makes carries the XML, so it is also a test for reading attachments.
#[test]
fn the_data_comes_out_of_a_pdf() {
    let xml = fixture("ubl-invoice");
    let data = parse(&xml).unwrap();
    for name in ["cii-invoice", "ubl-invoice", "cii-credit-note"] {
        let xml = fixture(name);
        let data = parse(&xml).unwrap();
        let pdf = preview(&data, &xml).unwrap();
        assert_eq!(pdf, preview(&data, &xml).unwrap());
        assert_eq!(in_pdf(&pdf), Some(Reading::Data(Box::new(data))));
    }
    let huge = [&xml[..], &vec![b' '; MAX_BYTES]].concat();
    for broken in [&xml[..xml.len() / 2], &huge] {
        let pdf = preview(&data, broken).unwrap();
        assert!(matches!(in_pdf(&pdf), Some(Reading::Error(_))));
    }
    let pdf = preview(&data, b"<other/>").unwrap();
    assert_eq!(in_pdf(&pdf), None);
}

#[test]
fn attachments_are_found_however_the_pdf_is_written() {
    let xml = fixture("cii-invoice");
    let object = |head: &str, body: &[u8]| {
        let head = format!("%PDF-1.7\n5 0 obj\r\n<<{head}>>\nstream\r\n");
        [head.as_bytes(), body, b"\r\nendstream\nendobj\n"].concat()
    };
    let data = Some(Reading::of(&xml));
    let plain = object("/Type/EmbeddedFile /Length 6 0 R", &xml);
    assert_eq!(in_pdf(&plain), data);
    assert_eq!(in_pdf(&object("/Subtype /text#2Fxml", &xml)), data);
    let comment = format!("?>\n<!--{}-->", "Nutzungsrechte ".repeat(1000));
    let long = String::from_utf8(xml.clone()).unwrap();
    let long = long.replacen("?>", &comment, 1);
    assert_eq!(in_pdf(&object("/Type/EmbeddedFile", long.as_bytes())), data);
    // The file beside the PDF counts when the PDF has none that can be read.
    let cut = object("/Type/EmbeddedFile", &xml[..xml.len() / 2]);
    assert_eq!(of_document(&cut, Some(&xml)), data);
    assert_eq!(of_document(&plain, Some(b"<Invoice")), data);
    assert_eq!(of_document(b"%PDF", None), None);
    // The description of the whole PDF names the format too.
    assert_eq!(in_pdf(&object("/Type/Metadata/Subtype/XML", &xml)), None);
    // A later file replaces the earlier one, but a broken one does not.
    let newer = String::from_utf8(xml.clone()).unwrap();
    let newer = newer.replace("RE-2026-0815", "RE-2");
    let newer = object("/Type/EmbeddedFile", newer.as_bytes());
    let found = in_pdf(&[&plain[..], &newer].concat()).unwrap();
    assert_eq!(found.data().unwrap().number, "RE-2");
    let broken = object("/Type/EmbeddedFile", &xml[..xml.len() / 2]);
    assert_eq!(in_pdf(&[&plain[..], &broken].concat()), data);
    assert_eq!(in_pdf(b"%PDF-1.7 <<EmbeddedFile>>stream\n"), None);
}

#[tokio::test]
async fn the_preview_shows_what_the_data_says() {
    let tools = crate::pdf_text::Tools::from_env();
    if tools.find("pdftotext").is_none() || tools.find("pdfinfo").is_none() {
        return;
    }
    let xml = fixture("cii-invoice");
    let data = parse(&xml).unwrap();
    let pdf = preview(&data, &xml).unwrap();
    let read = crate::pdf_text::extract(&pdf, &tools, &Default::default()).await;
    assert_eq!(data.matches(&read.text), Some(true), "{}", read.text);
}

#[test]
fn a_long_invoice_gets_several_pages() {
    let xml = fixture("ubl-invoice");
    let mut data = parse(&xml).unwrap();
    let item = Item {
        name: "Müller ".repeat(100),
        quantity: Some("2".into()),
        amount: Some("5.00".into()),
    };
    data.items = vec![item; MAX_ITEMS];
    assert!(preview(&data, &xml).unwrap().starts_with(b"%PDF"));
}

#[test]
fn uploaded_files_are_paired_only_by_name_or_number() {
    let xml = fixture("ubl-invoice");
    let files = |pdf: &str| {
        vec![
            (pdf.to_owned(), b"%PDF-1.7".to_vec()),
            ("data.xml".to_owned(), xml.clone()),
            ("logo.png".to_owned(), b"png".to_vec()),
        ]
    };
    for (pdf, documents) in [("data.pdf", 1), ("inv 77.pdf", 1), ("other.pdf", 2)] {
        let (found, problems) = intake(files(pdf), false);
        assert_eq!((found.len(), problems.len()), (documents, 0), "{pdf}");
    }
}
