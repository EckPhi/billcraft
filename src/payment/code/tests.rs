use super::*;
use crate::payment::qr;

const IBAN: &str = "AT611904300234573201";

fn fields(changes: &[(&str, Option<&str>)]) -> Fields {
    let mut fields: Fields = [
        ("payee", "Example"),
        ("iban", "AT61 1904 3002 3457 3201"),
        ("amount", "1.234,50"),
        ("reference", "000123456789"),
    ]
    .map(|(name, value)| (name.to_owned(), Some(value.to_owned())))
    .into();
    for (name, value) in changes {
        fields.insert((*name).into(), value.map(str::to_owned));
    }
    fields
}

fn made(changes: &[(&str, Option<&str>)]) -> Transfer {
    transfer(&fields(changes), Some("EUR"), None).unwrap()
}

fn refused(changes: &[(&str, Option<&str>)]) -> String {
    let problems = transfer(&fields(changes), Some("EUR"), None).unwrap_err();
    assert!(!problems.is_empty());
    problems.join(" ")
}

/// Reads the code from its pixels, like a payment code on an invoice.
fn scanned(transfer: &Transfer) -> BTreeMap<String, String> {
    let options = zxingcpp::write().scale(4).add_quiet_zones(true);
    let image = transfer.symbol().unwrap().to_image_with(&options).unwrap();
    let pixels =
        image::GrayImage::from_raw(image.width() as u32, image.height() as u32, image.data());
    let mut png = std::io::Cursor::new(vec![]);
    pixels
        .unwrap()
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let found = qr::decode_image(png.get_ref(), 1).unwrap();
    assert_eq!(found.len(), 1);
    let status = found[0].qr_code.as_ref().unwrap().status;
    assert_eq!(status, qr::Status::Epc);
    let values = found[0].qr.iter();
    values
        .map(|(name, found)| (name.clone(), found.normalized(name).unwrap()))
        .collect()
}

#[test]
fn the_decoder_reads_the_same_values_back() {
    let longest = "ä".repeat(70);
    let cases = [
        made(&[]),
        made(&[("bic", Some("GIBAATWWXXX")), ("reference", None)]),
        made(&[
            ("payee", Some("Bäckerei Größe & Söhne")),
            ("reference", None),
            ("remittance", Some("Rechnung (1) für Žofie, 12 €")),
        ]),
        made(&[("reference", Some("RF18539007547034"))]),
        made(&[
            ("payee", Some(&longest)),
            ("reference", None),
            ("remittance", Some(&"R".repeat(140))),
        ]),
    ];
    for transfer in cases {
        let read = scanned(&transfer);
        let get = |name: &str| read.get(name).cloned();
        assert_eq!(get("payee").as_deref(), Some(&*transfer.payee));
        assert_eq!(get("iban").as_deref(), Some(IBAN));
        assert_eq!(get("amount").as_deref(), Some("1234.50"));
        assert_eq!(get("currency").as_deref(), Some("EUR"));
        assert_eq!(get("bic"), transfer.bic);
        assert_eq!(get("reference"), transfer.reference);
        assert_eq!(get("remittance"), transfer.remittance);
        assert!(transfer.svg().unwrap().contains("<svg"));
    }
}

#[test]
fn only_one_of_reference_and_text_fits() {
    let transfer = made(&[("remittance", Some("Invoice 7"))]);
    assert_eq!(transfer.reference.as_deref(), Some("000123456789"));
    assert_eq!(transfer.remittance, None);
}

#[test]
fn the_code_never_asks_for_more_than_is_saved_or_open() {
    let open = |saved, amount, part| {
        let fields = fields(&[("amount", saved)]);
        let open = Some(Open { amount, part });
        transfer(&fields, Some("EUR"), open).map(|transfer| transfer.amount)
    };
    assert_eq!(open(Some("100"), "40.5", true).unwrap(), "40.50");
    assert_eq!(open(Some("100"), "90.000", false).unwrap(), "90.00");
    assert_eq!(open(Some("1.000,00"), "999.99", false).unwrap(), "999.99");
    assert_eq!(open(Some("50"), "70", true).unwrap(), "50.00");
    assert_eq!(open(Some("98"), "100", false).unwrap(), "98.00");
    // Only a part payment says that the rest is meant.
    assert_eq!(open(None, "40.500", true).unwrap(), "40.50");
    assert!(open(None, "100", false).unwrap_err()[0].contains("missing"));
    assert!(open(Some("100"), "40.505", true).is_err());
}

#[test]
fn a_printed_creditor_reference_loses_its_spaces() {
    let transfer = made(&[("reference", Some("RF18 5390 0754 7034"))]);
    assert_eq!(transfer.reference.as_deref(), Some("RF18539007547034"));
    let other = made(&[("reference", Some("12 34"))]);
    assert_eq!(other.reference.as_deref(), Some("12 34"));
}

#[test]
fn everything_that_is_missing_is_named() {
    let mut without = fields(&[("amount", None), ("payee", None)]);
    let problems = transfer(&without, Some("EUR"), None).unwrap_err().join(" ");
    assert!(
        problems.contains("payee") && problems.contains("amount"),
        "{problems}"
    );
    assert!(refused(&[("iban", None)]).contains("IBAN"));
    // Before a person confirmed the account, nothing else matters.
    without.remove("iban");
    let problems = transfer(&without, Some("EUR"), None).unwrap_err();
    assert_eq!(problems, ["The IBAN is not confirmed yet."]);
}

#[test]
fn only_euro_transfers_get_a_code() {
    let with = |own, invoice| {
        let fields = fields(&[("currency", own)]);
        transfer(&fields, invoice, None).map_err(|problems| problems.join(" "))
    };
    assert!(with(None, Some("EUR")).is_ok());
    assert!(with(Some("€"), Some("USD")).is_ok());
    assert!(with(Some("CHF"), Some("EUR")).unwrap_err().contains("CHF"));
    assert!(with(None, Some("USD")).unwrap_err().contains("USD"));
    assert!(with(None, None).unwrap_err().contains("currency"));
}

#[test]
fn values_that_do_not_fit_are_refused() {
    assert!(refused(&[("amount", Some("0.00"))]).contains("amount"));
    assert!(refused(&[("amount", Some("1000000000.00"))]).contains("amount"));
    assert!(refused(&[("payee", Some(&"a".repeat(71)))]).contains("70"));
    assert!(refused(&[("payee", Some("A\u{7}B"))]).contains("payee"));
    assert!(refused(&[("reference", Some("RF19539007547034"))]).contains("reference"));
    assert!(refused(&[("reference", Some(&"1".repeat(36)))]).contains("reference"));
    let text = "a".repeat(141);
    let long = [("reference", None), ("remittance", Some(&*text))];
    assert!(refused(&long).contains("140"));
    let wide = "€".repeat(140);
    let wide = [("reference", None), ("remittance", Some(&*wide))];
    assert!(refused(&wide).contains("too long"));
    // Saved by an earlier version with fewer checks.
    assert!(refused(&[("iban", Some("AT611904300234573202"))]).contains("IBAN"));
}

#[test]
fn an_account_outside_the_eea_needs_a_bic() {
    let swiss = ("iban", Some("CH9300762011623852957"));
    assert!(refused(&[swiss]).contains("BIC"));
    assert!(made(&[swiss, ("bic", Some("POFICHBEXXX"))]).bic.is_some());
    let turkish = ("iban", Some("TR330006100519786457841326"));
    assert!(refused(&[turkish]).contains("SEPA"));
}
