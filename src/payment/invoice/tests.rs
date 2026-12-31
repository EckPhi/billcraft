//! Made-up invoices in the forms that real ones have, as `pdftotext -layout` prints them.
use super::*;
use crate::invoice_details::Field;

fn page(number: u32, text: &str) -> layout::Page {
    layout::Page {
        number,
        lines: text
            .lines()
            .map(|line| layout::Line {
                text: line.into(),
                region: None,
            })
            .collect(),
    }
}

/// The values of the fields, sorted by their names.
fn read(text: &str) -> Vec<(String, String)> {
    let pages: Vec<_> = (1..)
        .zip(text.split('\u{c}'))
        .map(|(n, text)| page(n, text))
        .collect();
    let mut found: Vec<_> = from_layout(&pages)
        .into_iter()
        .filter(|(field, _)| !field.starts_with("vendor_"))
        .map(|(field, found)| (field, found.value))
        .collect();
    let details = details_from_layout(&pages).details.fields;
    for (name, field) in [
        ("due", Field::DueDate),
        ("subtotal", Field::Subtotal),
        ("total", Field::Total),
        ("balance", Field::OutstandingBalance),
        ("credited", Field::CreditedInvoice),
        ("from", Field::ServiceStart),
        ("through", Field::ServiceEnd),
    ] {
        if let Some(Some(value)) = details.get(&field) {
            found.push((name.into(), value.value.clone()));
        }
    }
    found.sort();
    found
}

fn check(text: &str, expected: &[(&str, &str)]) {
    let mut expected: Vec<_> = expected
        .iter()
        .map(|(field, value)| (field.to_string(), value.to_string()))
        .collect();
    expected.sort();
    assert_eq!(read(text), expected, "{text}");
}

#[test]
fn a_letter_with_numbers_at_the_right_and_a_tax_table() {
    check(
        "\
Alpenblick Haustechnik GmbH & Co KG
Gewerbepark 7
4020 Linz

Alpenblick Haustechnik GmbH & Co KG · Gewerbepark 7 · 4020 Linz

Hausverwaltung Donau GmbH                              Kundennummer:        10442
Uferstraße 12                                          Rechnungsnummer:     2026-1187
1020 Wien                                              Rechnungsdatum:      17.12.2026
                                                       Bearbeiter:          Herr Gruber

Rechnung

Pos  Bezeichnung                          Menge   Einzelpreis   Gesamtpreis
1    Wartung Heizung                      1,00    250,00        250,00
2    Dichtung                             2,00    12,50         25,00

                                                  Summe netto   275,00
                                                  20% MwSt.      55,00
                                                  Gesamtbetrag  330,00 EUR

Zahlbar innerhalb von 14 Tagen ohne Abzug.

Bank: Sparkasse   IBAN: AT61 1904 3002 3457 3201   UID-Nr.: ATU12345678   www.alpenblick-haustechnik.at
",
        &[
            ("vendor", "Alpenblick Haustechnik GmbH & Co KG"),
            ("invoice_id", "2026-1187"),
            ("date", "2026-12-17"),
            ("amount", "330"),
            ("total", "330"),
            ("subtotal", "275"),
            ("currency", "EUR"),
        ],
    );
}

#[test]
fn a_row_of_labels_above_a_row_of_values() {
    check(
        "\
RECHNUNG

Kundennummer     Rechnungsnummer     Rechnungsdatum     Fällig am        Seite
10442            RE-20418            03.11.2026         17.11.2026       1/2

Zwischensumme           100,00 EUR
USt 20 %                 20,00 EUR
Gesamt                  120,00 EUR
",
        &[
            ("invoice_id", "RE-20418"),
            ("date", "2026-11-03"),
            ("due", "2026-11-17"),
            ("amount", "120"),
            ("total", "120"),
            ("subtotal", "100"),
            ("currency", "EUR"),
        ],
    );
    // An empty column does not move the values to the next label.
    check(
        "\
Rechnung
Nummer           Bestellnummer     Datum
4711                               03.11.2026
",
        &[("invoice_id", "4711"), ("date", "2026-11-03")],
    );
    // Without columns, nobody knows which number is which.
    check("Rechnung\nKundennummer Rechnungsnummer\n10442 20418\n", &[]);
    check(
        "\
Rechnungsnummer
Kundennummer
RE-1
4711
",
        &[],
    );
    check(
        "\
03.11.2026
Rechnungsdatum
17.11.2026
Fällig am
",
        &[],
    );
}

#[test]
fn a_list_of_other_invoices_gives_no_values() {
    check(
        "\
Kontoauszug

Rechnungsnummer     Rechnungsdatum     Rechnungsbetrag
RE-1                01.10.2026         100,00
RE-2                01.11.2026         200,00
",
        &[],
    );
    // Dates of work are not the date of the invoice.
    check(
        "\
Rechnung Nr. 77 vom 01.12.2026

Datum          Leistung            Betrag
03.11.2026     Beratung            100,00
",
        &[("invoice_id", "77"), ("date", "2026-12-01")],
    );
}

#[test]
fn an_online_service_with_two_address_blocks() {
    check(
        "\
Invoice
Invoice number      ABCD1234-0007
Date of issue       December 3, 2026
Date due            December 17, 2026

Northwind Hosting, Inc.             Bill to
548 Main Street                     Hausverwaltung Donau GmbH
San Francisco, CA 94104             Uferstraße 12
United States                       1020 Wien
support@northwind.example           office@hv-donau.example

$24.00 USD due December 17, 2026

Description              Qty    Unit price    Amount
Pro plan                 1      $20.00        $20.00
Dec 3, 2026 – Jan 2, 2027

                         Subtotal             $20.00
                         VAT (20%)            $4.00
                         Total                $24.00
                         Amount due           $24.00 USD
",
        &[
            ("vendor", "Northwind Hosting, Inc."),
            ("invoice_id", "ABCD1234-0007"),
            ("date", "2026-12-03"),
            ("due", "2026-12-17"),
            ("amount", "24"),
            ("total", "24"),
            ("balance", "24"),
            ("subtotal", "20"),
            ("currency", "USD"),
        ],
    );
}

#[test]
fn the_recipient_is_never_the_supplier() {
    let nothing: &[(&str, &str)] = &[];
    for text in [
        // The supplier has no legal form in its name.
        "Malermeister Huber\nHausverwaltung Donau GmbH\nUferstraße 12\n1020 Wien\n",
        "Hausverwaltung Donau GmbH\nUferstraße 12\n1020 Wien\n\nMalermeister Huber, www.maler-huber.example\n",
        "Rechnung an\nHausverwaltung Donau GmbH\nUferstraße 12\nwww.hausverwaltung-donau.example\n",
        "Kunde: Hausverwaltung Donau GmbH, www.hausverwaltung-donau.example\n",
        "Kunde      Hausverwaltung Donau GmbH\n\nwww.hausverwaltung-donau.example\n",
        "Hausverwaltung Donau GmbH\nLogin: office@hausverwaltung-donau.example\n",
        "Hausverwaltung Donau GmbH\noffice@hausverwaltung-donau.example\nwww.maler-huber.example\n",
        "Hausverwaltung Donau GmbH\nUferstraße 12\n\nObjekt\nHausverwaltung Donau GmbH, Uferstraße 12, 1020 Wien\n",
        // Two companies with the same right to be the sender.
        "Alpha GmbH\nBeta GmbH\nwww.alpha.example\nwww.beta.example\n",
    ] {
        check(text, nothing);
    }
    check(
        "\
From                         Bill to
Lakeside Joinery Ltd         Hausverwaltung Donau GmbH
1 Mill Lane                  Uferstraße 12
",
        &[("vendor", "Lakeside Joinery Ltd")],
    );
}

#[test]
fn numbers_and_dates_without_columns() {
    check(
        "\
Rechnung Nr. RE 2026/118 vom 1. Dezember 2026
Zahlbar bis spätestens 15.12.2026
Rechnungsbetrag: 1.234,56 €
",
        &[
            ("invoice_id", "RE 2026/118"),
            ("date", "2026-12-01"),
            ("due", "2026-12-15"),
            ("amount", "1234.56"),
            ("total", "1234.56"),
            ("currency", "EUR"),
        ],
    );
    // One line with several labels.
    check(
        "Rechnungsnummer: 4711    Datum: 01.12.2026    Kundennummer: 99\n",
        &[("invoice_id", "4711"), ("date", "2026-12-01")],
    );
}

#[test]
fn unclear_values_are_left_out() {
    for text in [
        "Rechnungsnummer: siehe oben\n",
        "Rechnungsnummer: 01.12.2026\n",
        "Rechnungsnummer: Kundennummer: 5\n",
        "Rechnungsnummer:      Seite 1\n",
        "Invoice number     Page 1 of 2\n",
        // March or April.
        "Invoice date: 03/04/2026\n",
        "Rechnungsdatum: 01.12.2026 - 31.12.2026\n",
        "Rechnungsdatum: 2026004711\n",
        "Zahlbar bis 10.12.2026 mit 2 % Skonto\n",
        "Fällig am 10.12.2026\nFällig am 20.12.2026\n",
        // Net, tax and gross in one row.
        "Gesamt      100,00     20,00     120,00\n",
        "Gesamt      3\n",
        "Total before     100.00\n",
    ] {
        check(text, &[]);
    }
    // A total without tax, because the tax comes after it.
    check(
        "Gesamt   100,00\n20 % USt   20,00\nZu zahlen   120,00\n",
        &[("balance", "120")],
    );
    // The tax that a total contains does not change it.
    check(
        "Gesamt   120,00 €\ninkl. 20 % USt   20,00 €\n",
        &[("amount", "120"), ("total", "120"), ("currency", "EUR")],
    );
}

#[test]
fn a_credit_note_keeps_its_own_number() {
    check(
        "\
Gutschrift

Gutschriftsnummer: GS-9       Datum: 01.12.2026
Rechnungsnummer: RE-7
Gesamtbetrag brutto   -12,00 €
",
        &[
            ("invoice_id", "GS-9"),
            ("date", "2026-12-01"),
            ("amount", "-12"),
            ("total", "-12"),
            ("currency", "EUR"),
        ],
    );
    check(
        "Gutschrift\nRechnungsnummer: RE-7\nZu Rechnung: RE-7\n",
        &[("credited", "RE-7")],
    );
}

#[test]
fn the_own_organization_is_not_the_supplier() {
    let mut found = from_layout(&[page(1, "Lieferant: Huber Bau GmbH\n")]);
    drop_recipient(&mut found, "Donau GmbH");
    assert_eq!(found["vendor"].value, "Huber Bau GmbH");
    drop_recipient(&mut found, "HUBER BAU GMBH");
    assert!(!found.contains_key("vendor"));
}
