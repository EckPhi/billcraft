use super::*;
use crate::invoice_details::Field;
use crate::payment::invoice::DetailedSuggestions;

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
                payee: None,
                means: vec!["58".into()],
                accounts: vec![Account {
                    iban: "AT611904300234573201".into(),
                    bic: (name == "cii-invoice").then(|| "BKAUATWW".into()),
                }],
                reference: some(number),
                credited_invoice: None,
                discount: None,
                unclear_discount: false,
                period: None,
                items: found.items.clone(),
            }
        );
    }
}

#[test]
fn a_cash_discount_counts_only_if_it_is_for_the_whole_total() {
    let read = |terms: &str| {
        let xml = String::from_utf8(fixture("cii-invoice")).unwrap();
        let end = "</ram:SpecifiedTradePaymentTerms>";
        assert!(xml.contains(end));
        parse(xml.replacen(end, &format!("{terms}{end}"), 1).as_bytes()).unwrap()
    };
    let cii = |terms: &str| {
        let read = read(terms);
        assert_eq!(
            read.unclear_discount,
            read.discount.is_none() && !terms.is_empty()
        );
        // What the page prints does not replace an unclear one.
        let mut found = DetailedSuggestions::default();
        for field in [Field::Discount, Field::DiscountDate] {
            let value = Some(read.suggestion("page"));
            found.details.fields.insert(field, value);
        }
        read.complete(&mut found);
        let printed = found.details.fields.contains_key(&Field::Discount);
        assert_eq!(printed, read.discount.is_some() || terms.is_empty());
        assert_eq!(found.unclear_discount, read.unclear_discount);
        read.discount
    };
    assert_eq!(cii(""), None);
    let terms = |more: &str| {
        format!("<ram:ApplicableTradePaymentDiscountTerms><ram:BasisPeriodMeasure unitCode=\"DAY\">10</ram:BasisPeriodMeasure>{more}<ram:CalculationPercent>3.00</ram:CalculationPercent></ram:ApplicableTradePaymentDiscountTerms>")
    };
    let expected = Some(("3%".to_owned(), "2026-12-11".to_owned()));
    assert_eq!(cii(&terms("")), expected);
    let basis = |amount: &str| terms(&format!("<ram:BasisAmount>{amount}</ram:BasisAmount>"));
    assert_eq!(cii(&basis("120.00")), expected);
    assert_eq!(cii(&basis("100.00")), None);
    // No discount at all, also next to a real one.
    let zero = terms("").replace("3.00", "0.00");
    assert!(!read(&zero).unclear_discount);
    assert_eq!(read(&format!("{}{zero}", terms(""))).discount, expected);
    // The due date is the one for the full amount.
    let period = "<ram:BasisPeriodMeasure unitCode=\"DAY\">10</ram:BasisPeriodMeasure>";
    assert_eq!(cii(&terms("").replace(period, "")), None);
    assert_eq!(cii(&format!("{}{}", terms(""), terms(""))), None);

    let ubl = |note: &str| {
        let xml = String::from_utf8(fixture("ubl-invoice")).unwrap();
        let start = xml.find("<cac:PaymentTerms>").map(|at| at + 18);
        let (at, before, after) = match start {
            Some(at) => (at, "", ""),
            None => (
                xml.find("<cac:TaxTotal>").unwrap(),
                "<cac:PaymentTerms>",
                "</cac:PaymentTerms>",
            ),
        };
        let note = format!("{before}<cbc:Note>{note}</cbc:Note>{after}");
        parse(format!("{}{note}{}", &xml[..at], &xml[at..]).as_bytes())
            .unwrap()
            .discount
    };
    let line = "#SKONTO#TAGE=14#PROZENT=2.25#";
    let expected = Some(("2.25%".to_owned(), "2026-12-15".to_owned()));
    assert_eq!(ubl(line), expected);
    assert_eq!(ubl(&format!("{line}BASISBETRAG=120.00#")), expected);
    assert_eq!(ubl(&format!("{line}BASISBETRAG=100.00#")), None);
    assert_eq!(ubl(&format!("{line}\n#SKONTO#TAGE=7#PROZENT=3.00#")), None);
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
        (found.due_date, found.accounts.first(), found.total),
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
    let mislabelled = xml.replace("UTF-8", "utf-16");
    for bytes in [
        &latin[..],
        &utf16,
        marked.as_bytes(),
        mislabelled.as_bytes(),
    ] {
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
    for (pdf, documents) in [
        ("data.pdf", 1),
        ("inv 77.pdf", 1),
        ("2026-12-05-INV-77.pdf", 1),
        ("INV-77-20261205.pdf", 1),
        ("INV-77-1.pdf", 2),
        ("other.pdf", 2),
    ] {
        let (found, problems) = intake(files(pdf), false);
        assert_eq!((found.len(), problems.len()), (documents, 0), "{pdf}");
    }
}

#[test]
fn small_files_cannot_keep_the_parser_busy() {
    let root = "<Invoice xmlns='urn:oasis:names:specification:ubl:schema:xsd:Invoice-2'";
    let names: String = (0..60_000).map(|n| format!(" xmlns:a{n}='u'")).collect();
    let attributes: String = (0..65_000).map(|n| format!(" a{n}='u'")).collect();
    let some: String = (0..150).map(|n| format!(" xmlns:a{n}='u'")).collect();
    // A ">" in a value does not end the tag.
    let hidden = format!(" x='>'{names}");
    let started = std::time::Instant::now();
    for xml in [
        format!("{root}{names}>{}</Invoice>", "<b/>".repeat(10_000)),
        format!("{root}{attributes}/>"),
        format!("{root}{hidden}>{}</Invoice>", "<b/>".repeat(10_000)),
        format!("{root}{some}>{}</Invoice>", "<b/>".repeat(400_000)),
        format!("{root}>{}", "<b x='/>'>".repeat(200_000)),
        format!("{root}><!-- <b> "),
        format!("{root}>{}", format!("<b{some}>").repeat(90)),
    ] {
        assert!(parse(xml.as_bytes()).is_err());
    }
    assert!(started.elapsed().as_secs() < 20);
    // Some programs repeat the namespaces at every element.
    let mut xml = String::from_utf8(fixture("ubl-invoice")).unwrap();
    let many = "<x xmlns='a' xmlns:b='c'>1 &lt; 2<![CDATA[ <<< ]]></x>".repeat(20_000);
    xml = xml.replace("</Invoice>", &format!("{many}</Invoice>"));
    assert!(parse(xml.as_bytes()).is_ok());
}

#[test]
fn only_the_same_number_and_total_match() {
    let data = |number: &str, total: &str| {
        let xml = String::from_utf8(fixture("ubl-invoice")).unwrap();
        let xml = xml.replace("INV-77", number).replace(">120.00<", total);
        parse(xml.as_bytes()).unwrap()
    };
    for (number, total, text, same) in [
        ("INV-77", ">120.00<", "Invoice INV-77 120,00", true),
        ("INV-77", ">120.00<", "inv 77\n120.00EUR", true),
        ("INV-77", ">1234.50<", "INV-77: EUR 1.234,50", true),
        ("INV-77", ">1234.50<", "INV-77: CHF 1'234.50.", true),
        ("INV-77", ">1234.50<", "INV-77 1 234,50 €", true),
        ("2026/12", ">120.00<", "2026-12 / 120,00", true),
        ("INV-77", ">20.00<", "INV-77 120,00", false),
        ("INV-77", ">120.00<", "INV-77 1.120,00", false),
        ("INV-77", ">120.00<", "INV-77 120,005", false),
        ("INV-77", ">120.00<", "INV-770 120,00", false),
        ("INV-77", ">234.50<", "INV-77 Gesamt 1 234,50 EUR", false),
        ("INV-77", ">234.50<", "INV-77 Menge 2   234,50 EUR", true),
        ("INV-77", ">120.00<", "INV-77A 120,00", false),
        (
            "2026-12",
            ">120.00<",
            "2026-11 vom 2026-12-05 120,00",
            false,
        ),
        ("2026-12", ">120.00<", "2026-1 2 Stück 120,00", false),
        ("RE12", ">120.00<", "Nr. RE 12. Summe 120,00", true),
        ("77", ">120.00<", "INV-77 120,00", true),
        ("INV-77", ">999,00<", "INV-77 999,00", false),
    ] {
        let found = data(number, total).matches(text);
        assert_eq!(found, Some(same), "{number} {total} {text}");
    }
    assert_eq!(data("INV-77", ">1.00<").matches(" - \n"), None);
}

#[test]
fn an_xml_never_goes_to_the_pdf_of_another_invoice() {
    let xml = String::from_utf8(fixture("ubl-invoice")).unwrap();
    let xml = xml.replace("INV-77", "2026-1").into_bytes();
    let plain = |name: &str| (name.to_owned(), b"%PDF-1.7".to_vec());
    let files = vec![
        plain("Rechnung_2026-10.pdf"),
        plain("Rechnung_2026-11_2026-1-05.pdf"),
        plain("Lieferung.pdf"),
        ("x.xml".into(), xml.clone()),
    ];
    let (found, _) = intake(files, true);
    assert_eq!(found.len(), 4);

    let other = fixture("cii-invoice");
    let pdf = preview(&parse(&other).unwrap(), &other).unwrap();
    let files = vec![("a.pdf".into(), pdf.clone()), ("a.xml".into(), xml)];
    assert_eq!(intake(files, true).0.len(), 2);
    let files = vec![
        ("a.pdf".into(), pdf),
        plain("b.pdf"),
        ("c.xml".into(), other),
    ];
    let (found, _) = intake(files, false);
    assert!(found.len() == 2 && found[0].xml.is_some());
}

#[test]
fn the_payee_and_every_account_are_suggested() {
    use crate::invoice_details::AccountField::{Iban, Payee};
    let more = "<PaymentMeans><PayeeFinancialAccount><ID>DE02120300000000202051</ID>\
        </PayeeFinancialAccount></PaymentMeans><PayeeParty><PartyName><Name>Factoring GmbH</Name>\
        </PartyName></PayeeParty>";
    let ubl = String::from_utf8(fixture("ubl-invoice")).unwrap();
    let prefix = ["cac:", ""][usize::from(!ubl.contains("<cac:PaymentMeans"))];
    let end = format!("</{prefix}PaymentMeans>");
    let data = parse(ubl.replacen(&end, &format!("{end}{more}"), 1).as_bytes()).unwrap();
    assert_eq!(data.payee.as_deref(), Some("Factoring GmbH"));

    let printed = |iban: &str| [(Iban, Some(data.suggestion(iban)))].into_iter().collect();
    let mut found = crate::payment::invoice::DetailedSuggestions::default();
    found.details.accounts = Some(vec![
        printed("AT61 1904 3002 3457 3201"),
        printed("GB82 WEST 1234 5698 7654 32"),
    ]);
    data.complete(&mut found);
    let accounts = found.details.accounts.unwrap();
    let value = |row: usize, field| Some(accounts[row].get(&field)?.as_ref()?.value.clone());
    assert_eq!(accounts.len(), 3);
    assert_eq!(value(0, Payee).as_deref(), Some("Factoring GmbH"));
    assert_eq!(value(1, Iban).as_deref(), Some("DE02120300000000202051"));
    assert_eq!(value(2, Payee), None);

    let cii = String::from_utf8(fixture("cii-invoice")).unwrap();
    let end = "</ram:ApplicableHeaderTradeSettlement>";
    let payee = "<ram:PayeeTradeParty><ram:Name>Factoring GmbH</ram:Name></ram:PayeeTradeParty>";
    let data = parse(cii.replacen(end, &format!("{payee}{end}"), 1).as_bytes()).unwrap();
    assert_eq!(data.payee.as_deref(), Some("Factoring GmbH"));
}

#[test]
fn many_files_with_long_numbers_are_paired_quickly() {
    let xml = String::from_utf8(fixture("ubl-invoice")).unwrap();
    let xml = xml.replace("INV-77", &"7".repeat(200)).into_bytes();
    let pdfs = (0..300).map(|n| (format!("{n}.pdf"), b"%PDF".to_vec()));
    let xmls = (0..150).map(|n| (format!("x{n}.xml"), xml.clone()));
    let long = (0..2).map(|n| (format!("{n}{}", "7".repeat(500_000)), b"%PDF".to_vec()));
    // Only the pairing is timed. Making the readable pages takes most of the time in a debug build.
    let read = Reading::of(&xml);
    let names: Vec<_> = (0..100).map(|n| format!("x{n}.xml")).collect();
    let named: Vec<_> = names.iter().map(|name| (name.as_str(), &read)).collect();
    for files in [long.clone().collect::<Vec<_>>(), pdfs.clone().collect()] {
        let files: Vec<_> = files
            .iter()
            .map(|(name, _)| (name.as_str(), None))
            .collect();
        let started = std::time::Instant::now();
        pair(&files, &named, true);
        assert!(started.elapsed().as_secs() < 20);
    }
    let (found, _) = intake(long.chain(xmls.clone()).collect(), true);
    assert_eq!(found.len(), 102);
    let (found, problems) = intake(pdfs.chain(xmls).collect(), true);
    assert_eq!((found.len(), problems.len()), (400, 50));
}

#[test]
fn the_period_of_the_data_replaces_the_printed_one() {
    use crate::invoice_details::Field;
    let xml = String::from_utf8(fixture("ubl-invoice")).unwrap();
    let with = |start: &str| {
        let period = format!("<cac:InvoicePeriod><cbc:StartDate>{start}</cbc:StartDate><cbc:EndDate>2026-11-30</cbc:EndDate></cac:InvoicePeriod><cac:AccountingSupplierParty>");
        let xml = xml.replacen("<cac:AccountingSupplierParty>", &period, 1);
        parse(xml.as_bytes()).unwrap()
    };
    let data = with("2026-11-01");
    let mut found = crate::payment::invoice::DetailedSuggestions::default();
    data.complete(&mut found);
    let read = |field| found.details.fields[&field].as_ref().unwrap().value.clone();
    assert_eq!(read(Field::ServiceStart), "2026-11-01");
    assert_eq!(read(Field::ServiceEnd), "2026-11-30");
    assert_eq!(with("2026-12-01").period, None);
}

#[test]
fn the_payment_means_and_the_open_amount_say_how_an_invoice_is_paid() {
    // Together with the account in the data, as the Inbox gets it.
    let method = |change: &dyn Fn(&mut EInvoice)| {
        let mut invoice = parse(&fixture("cii-invoice")).unwrap();
        change(&mut invoice);
        let mut found = crate::payment::invoice::DetailedSuggestions::default();
        invoice.complete(&mut found);
        let data = invoice.payment_method();
        crate::payment::invoice::suggest_method(&mut found, "Rechnung", |_| false, data);
        let method = found.details.fields.remove(&Field::PaymentMethod)?;
        method.map(|method| method.value)
    };
    assert_eq!(method(&|_| {}).as_deref(), Some("transfer"));
    for (codes, expected) in [
        (&["59"][..], Some("direct_debit")),
        (&["58", "59"], None),
        (&["48"], None),
        (&["ZZZ"], None),
        // Without a code, the account counts.
        (&[], Some("transfer")),
    ] {
        let found =
            method(&|invoice| invoice.means = codes.iter().map(|c| c.to_string()).collect());
        assert_eq!(found.as_deref(), expected, "{codes:?}");
    }
    let paid = method(&|invoice| invoice.payable = Some("0.00".into()));
    assert_eq!(paid.as_deref(), Some("paid"));
}
