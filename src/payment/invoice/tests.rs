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
    // The heading is not clear, so neither is the number.
    check(
        "Gutschrift    Seite 1\nGutschriftsnummer    GS-9    Datum    01.12.2026\nRechnungsnummer    RE-7\n",
        &[("date", "2026-12-01")],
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

#[test]
fn a_sum_before_tax_is_not_the_total() {
    for text in [
        "Gesamt 100,00\n20% USt 20,00\n",
        "Gesamt: 100,00\n20% USt: 20,00\n",
        "Gesamtbetrag  100,00 €\n20% MwSt.: 20,00 €\n",
        "Gesamt  100,00\nzzgl. gesetzl. MwSt 20%  20,00\n",
        "Gesamt  100,00\nzuzüglich der gesetzlichen MwSt  20,00\n",
        "Gesamt  100,00\nSteuer 20%  20,00\n",
        "Gesamt  100,00\nRabatt 5%  -5,00\nVersand  5,00\n20% USt  20,00\n",
    ] {
        check(text, &[]);
    }
    for text in [
        "Gesamtbetrag  120,00\n20% USt  20,00\n",
        "Gesamtbetrag  120,00\nMwSt. 20%  100,00  20,00\n",
        "Gesamtbetrag  120,00\nUSt  0,00\n",
        "Gesamtbetrag: 120\n",
        "Netto gesamt  100,00\n20% USt  20,00\nGesamtbetrag  120,00\n",
        // A summary of the tax below the total.
        "Nettobetrag  107,00\n10% USt  7,00\n20% USt  6,00\nGesamtbetrag  120,00\n\n10% USt  7,00\n20% USt  6,00\n",
        "Gesamtbetrag  120,00\n\n10% USt  70,00  7,00\n20% USt  35,83  7,17\n",
        "Gesamtbetrag  120,00\n0% USt  60,00  0,00\n20% USt  50,00  10,00\n",
        "Gesamtbetrag  120,00 €\n\nUSt 20%  100,00  20,00  120,00\n",
    ] {
        let total = ("total".to_owned(), "120".to_owned());
        assert!(read(text).contains(&total), "{text}");
    }
    check(
        "Zwischensumme  110,00\nRabatt  -10,00\nGesamt  100,00\n20% USt  20,00\nZu zahlen  120,00\n",
        &[("subtotal", "110"), ("balance", "120")],
    );
}

#[test]
fn the_bank_is_not_the_supplier() {
    let account = "IBAN: AT61 1904 3002 3457 3201    UID: ATU12345678\n";
    let bank = format!("Bank: UniCredit Bank Austria AG    {account}");
    check(
        &format!("Malermeister Huber\nDonau GmbH\nUferstraße 12\n\n{bank}"),
        &[],
    );
    check(&format!("Erste Bank AG    {account}"), &[]);
    check(
        "Huber Bau GmbH    Bank: Erste Bank AG\nUID ATU12345678    IBAN AT61 1904 3002 3457 3201\n",
        &[("vendor", "Huber Bau GmbH")],
    );
}

#[test]
fn the_website_of_the_customer_does_not_make_it_the_supplier() {
    let customer = "Hausverwaltung Donau GmbH\nUferstraße 12\n1020 Wien\n\n";
    for line in [
        "Webhosting für www.hausverwaltung-donau.at    1    120,00",
        "Domain hausverwaltung-donau.at",
        "office@hausverwaltung-donau.at",
        "Per E-Mail: buchhaltung@hausverwaltung-donau.at",
        "rechnung@hausverwaltung-donau.at",
        "rechnung@hausverwaltung-donau.at\nKunde: 10442\nObjekt: Hauptstraße 7, 1010 Wien",
        "office@webagentur-huber.at    support@hausverwaltung-donau.at",
        "www.webagentur-huber.at    www.hausverwaltung-donau.at",
    ] {
        check(&format!("Webagentur Huber\n{customer}{line}\n"), &[]);
    }
}

#[test]
fn a_date_behind_a_number_is_not_a_part_of_it() {
    for text in [
        "Rechnung Nr. 4711 / 01.12.2026\n",
        "Rechnungsnummer 4711 - 01.12.2026\n",
        "Rechnungsnummer: 4711 01.12.2026\n",
        "Rechnungsnummer: 4711 (Kopie)\n",
        "## Rechnungsnummer: 4711\n",
    ] {
        check(text, &[("invoice_id", "4711")]);
    }
    check("Rechnungsnummer: 4711 10442\n", &[]);
}

#[test]
fn other_dates_are_not_due_dates() {
    for text in [
        "Due to our new price list from 1 January 2027, prices will change.\n",
        "Due to maintenance on 24 December 2026 our office is closed.\n",
        "Invoices due after 24 December 2026 are charged\n",
        "Payable in advance for services on 24 December 2026\n",
        "Fällig sind die Leistungen vom Service am 01.12.2026\n",
        "Skonto 3 %    zahlbar bis 10.12.2026\n",
        "Zahlbar bis 10.12.2026    97,00 € (3 % Skonto)\n",
    ] {
        check(text, &[]);
    }
    for text in [
        "Zahlbar bis 10.12.2026    97,00 € (3 % Skonto)\nZahlbar bis 24.12.2026    ohne Abzug\n",
        "Zahlbar bis: 24. Dezember 2026 ohne Abzug\n",
        "Fällig am: 24.12.2026 (netto)\n",
        "Due date: 24-Dec-2026\n",
        "Payment is due on 24 December 2026.\n",
        "Der Betrag ist zahlbar netto bis 24.12.2026.\n",
    ] {
        check(text, &[("due", "2026-12-24")]);
    }
}

#[test]
fn printed_dates_with_other_words() {
    for text in [
        "Datum: Wien, 01.12.2026\n",
        "Rechnungsdatum: 01.12.2026 Seite 1\n",
        "Rechnungs-Datum: 01.Dezember 2026\n",
        "Invoice date: Tuesday, December 1, 2026\n",
    ] {
        check(text, &[("date", "2026-12-01")]);
    }
}

#[test]
fn lists_and_stacked_labels_are_not_paired() {
    for text in [
        "Bisherige Zahlungen\nDatum         Betrag\n03.11.2026    100,00 €\n",
        "Datum         Zahlungsart    Betrag\n03.11.2026    Überweisung    100,00 €\n",
        "Rechnungsdatum\n\nFällig am\n\n01.12.2026\n\n15.12.2026\n",
        "Rechnungsdatum\nLeistung\nFällig am\n\n01.12.2026\nBeratung\n15.12.2026\n",
        "Rechnungsnummer     Rechnungsdatum     Rechnungsbetrag\n\nRE-1                01.10.2026         100,00\n\nRE-2                01.11.2026         200,00\n",
    ] {
        check(text, &[]);
    }
    // An earlier invoice in the items.
    check(
        "Rechnung Nr. RE-9 vom 01.12.2026\nRechnung Nr. RE-1 vom 01.10.2026    -500,00\nGutschrift Nr. GS-1 vom 01.11.2026    -50,00\n",
        &[("invoice_id", "RE-9"), ("date", "2026-12-01")],
    );
}

#[test]
fn the_header_of_a_table_is_not_a_value() {
    let table =
        "Artikel    Bestellnummer    Menge    Einzelpreis\nSchraube    77    2,00    1,50\n";
    let found = details_from_layout(&[page(1, table)]).details;
    assert_eq!(found.items.unwrap().len(), 1);
    assert!(found.fields.is_empty());
    for text in [
        "Projekt    Beschreibung    Menge\n",
        "Rechnungsadresse    Rechnung\n",
        "Bill to    Invoice INV-7\n",
    ] {
        let found = details_from_layout(&[page(1, text)]).details;
        assert!(found.fields.is_empty(), "{text}");
    }
}

#[test]
fn totals_that_do_not_add_up_are_left_out() {
    for text in [
        // A stamp hides "1." or another part.
        "Nettobetrag  877,69 €\n20% USt  175,54 €\nGesamtbetrag  53,23 €\n",
        "Nettobetrag  77,69 €\n20% USt  175,54 €\nGesamtbetrag  1.053,23 €\n",
        "Nettobetrag  877,69 €\nzzgl. 20% USt\nGesamtbetrag  53,23 €\n",
        "Rechnungsbetrag  53,23 €\nNettobetrag  877,69 €\n20% USt  175,54 €\n",
        "Subtotal  £500.00\nDiscount  -£50.00\nVAT 20%  £90.00\nTotal  £40.00\n",
    ] {
        let found = read(text);
        let sums = ["amount", "subtotal", "total"];
        assert!(
            !found.iter().any(|(field, _)| sums.contains(&&**field)),
            "{text}: {found:?}"
        );
    }
    for text in [
        "Nettobetrag  € 5\u{a0}405,00\n20 % USt  € 1\u{a0}081,00\nGesamtbetrag  € 6\u{a0}486,00\n",
        "Nettobetrag  5’405.00\nMwSt 20 %  1’081.00\nGesamtbetrag  6’486.00\n",
    ] {
        assert!(
            read(text).contains(&("total".into(), "6486".into())),
            "{text}"
        );
    }
    let refund =
        "Nettobetrag  1.000,00\nUSt  200,00\nAnzahlung  -1.500,00\nRechnungsbetrag  -300,00\n";
    assert!(read(refund).contains(&("total".into(), "-300".into())));
    // Only one of the sums can be read.
    for text in [
        "Rechnungsbetrag  807,29 €\ninkl. 20 % USt  634,55 €\n",
        "Nettobetrag  565,23 €\nUSt 20 %  313,05 €\nGesamtbetrag  BEZAHLT\n",
    ] {
        let found = read(text);
        assert!(
            !found.iter().any(|(field, _)| field.contains("total")),
            "{text}: {found:?}"
        );
    }

    let cut = read("Nettobetrag  877,69 €\nGesamtbetrag  053,23 €\n");
    assert!(cut.contains(&("subtotal".into(), "877.69".into())));
    assert!(!cut
        .iter()
        .any(|(field, _)| field == "amount" || field == "total"));

    for text in [
        "Nettobetrag  100,00\n20% USt  20,00\nGesamtbetrag  120,00\n",
        "Zwischensumme  110,00\nRabatt  10,00\n20% USt  20,00\nGesamtbetrag  120,00\n",
        "Zwischensumme  110,00\nabzgl. 10% Rabatt\n20% USt  19,80\nGesamtbetrag  120,00\n",
        "Nettobetrag  105,00\n10% USt  5,00\n20% USt  9,98\nRundung  0,02\nGesamtbetrag  120,00\n",
        "Nettobetrag  200,00\n20% USt  40,00\nabzgl. Anzahlung  -120,00\nGesamtbetrag  120,00\n",
        "Nettobetrag  95,00\nVersand  5,00\nzzgl. 20% MwSt  100,00  20,00  120,00\nGesamtbetrag  120,00\n",
        "Zwischensumme  60,00\nSchrauben  40,00\nZwischensumme  40,00\n20% USt  20,00\nGesamtbetrag  120,00\n",
        "Zwischensumme  120,00\ninkl. 20% USt  20,00\nGesamtbetrag  120,00\n",
        "Gesamtbetrag  120,00\nNettobetrag  100,00\n20% USt  20,00\n",
        "Nettobetrag  95,00\nVersand  5,00\nzzgl. 20 % USt\nGesamtbetrag  120,00\n",
        "Nettosumme  105,00\nzzgl. 7 % MwSt.\nzzgl. 19 % MwSt.\nGesamtbetrag  120,00\n",
        "Subtotal  $95\nShipping  $5\nVAT 20%  $20\nTotal  $120.00\n",
        "Nettobetrag  95,00\nVersand  5,-\nUSt 20 %  20,00\nGesamtbetrag  120,00\n",
        "Nettobetrag  100,00\nUSt 10 %: 5,00 €   USt 20 %: 15,00 €\nGesamtbetrag  120,00\n",
        "Nettobetrag  95,00\nUSt 20 % von 100,00: 20,00      Versand 5,00 €\nGesamtbetrag  120,00\n",
        "Rechnungsbetrag  120,00\nInkl. 20 % USt  20,00\n",
        "Beratung inkl. 20 % USt  120,00 €\nGesamtbetrag  120,00 €\n",
        "Rechnungsbetrag  120,00 €\nNetto ohne 20 % MwSt  100,00 €\n",
        "Gesamtbetrag  120,00 €\ninkl. MwSt 10 %  5,00 €\n20 %  10,83 €\n",
        "Rechnungsbetrag  120,00 €\ninkl. 20 % USt  18,00 €\n",
    ] {
        let total = ("total".to_owned(), "120".to_owned());
        assert!(read(text).contains(&total), "{text}");
    }
}

#[test]
fn a_date_of_the_box_beside_is_not_taken() {
    let found = read(
        "\
                              Fälligkeitsdatum
Rechnungsdatum                21.9.2026
20.10.2026
",
    );
    let wrong = ("date".to_owned(), "2026-09-21".to_owned());
    assert!(!found.contains(&wrong), "{found:?}");
    let services = "Datum:    01.12.2026\n\n28.11.2026    Beratung vor Ort    120,00\n";
    assert!(read(services).contains(&("date".into(), "2026-12-01".into())));
    let list = "Rechnungsdatum    20.10.2026\nFällig am         03.11.2026\n";
    check(list, &[("date", "2026-10-20"), ("due", "2026-11-03")]);
}

#[test]
fn a_shop_invoice_with_a_total_price_below_its_items() {
    let text = "\
                                                                                                 Rechnung

                                                                       Rechnungsdatum
          Testgasse 1                                                  Lieferdatum             12 November 2026
          1010 Wien                                                    Rechnungsnummer         ZZ60001TEST1I
                                                                       Zahlbetrag              42,00 €

Rechnungsdetails
Beschreibung                                          Menge     Stückpreis        USt. %         Zwischensumme
                                                                (ohne USt.)                       (inkl. USt.)

Testlampe aus Holz                                      2        17,50 €           20%                 42,00 €
ASIN: X000TEST01
Versandkosten                                                     0,00 €                                0,00 €

                                                              Gesamtpreis                              42,00 €

                                                                   USt. %       Zwischensumme           USt.
                                                                                  (ohne USt.)

                                                                     20%              35,00 €         7,00 €

                                                              USt. Gesamt             35,00 €         7,00 €
";
    let expected = [
        ("invoice_id", "ZZ60001TEST1I"),
        ("amount", "42"),
        ("total", "42"),
        ("balance", "42"),
        ("currency", "EUR"),
    ];
    check(text, &expected);
    // Without tax.
    let free = text.replace("20%", " 0%").replace("17,50", "21,00");
    let free = free.replace("35,00", "42,00").replace("7,00", "0,00");
    check(&free, &expected);
}

#[test]
fn a_shop_refund_with_only_the_amount_to_pay() {
    let text = "\
                                                                                      Rechnungskorrektur

                                                     Gutschriftsnummer                ZZ60002TEST2C
                                                     Originalrechnungsnummer          ZZ60001TEST1I
                                                     Zahlbetrag                       -42,00 €
\u{c}
Rechnungsdetails
Beschreibung                                          Menge     Stückpreis        USt. %         Zwischensumme
                                                                (ohne USt.)                       (inkl. USt.)

Testlampe aus Holz                                      1       -35,00 €           20.0%              -42,00 €
";
    let amount = |text: &str| {
        let read = read(text);
        let value = |name| read.iter().find(|(field, _)| field == name);
        let value = |name| value(name).map(|(_, value)| value.clone());
        assert_eq!(value("amount"), value("total"), "{text}");
        value("amount")
    };
    assert_eq!(amount(text).as_deref(), Some("-42"));
    // Two items.
    let two =
        format!("{text}Testschirm    2       -5,00 €           20.0%              -12,00 €\n");
    assert_eq!(amount(&two), None);
    let two = two.replace(
        "Zahlbetrag                       -42,00 €",
        "Zahlbetrag  -54,00 €",
    );
    assert_eq!(amount(&two).as_deref(), Some("-54"));
    // A part was paid before, or nothing tells what the amount is.
    assert_eq!(
        amount("Rechnung\nTestlampe  1  35,00 €  20%  42,00 €\nZahlbetrag  22,00 €"),
        None
    );
    assert_eq!(
        amount("Rechnung\nAbschlag Mai  22,00 €\nZahlbetrag  22,00 €"),
        None
    );
}

#[test]
fn the_rest_after_a_part_payment_is_not_the_total() {
    check(
        "\
Schlussrechnung
Summe                      1.200,00 €
abzgl. Anzahlung             600,00 €
Zahlbetrag                   600,00 €
USt. %   Netto      USt.
20%      500,00 €   100,00 €
",
        &[("balance", "600"), ("currency", "EUR")],
    );
}

#[test]
fn a_shop_invoice_with_a_net_and_a_gross_total_price() {
    check(
        "\
Rechnung

Pos Artikel                                      Gesamt MwSt        E-Preis       Gesamt
                                                 (Netto) (USt)                   (Brutto)
1   Testregal                                     50,00 20%          50,00        60,00

                                 Gesamtpreis Netto                       € 50,00
                              MwSt. (USt) 20,00%                         € 10,00
                                Gesamtpreis Brutto                       € 60,00
                               Bereits bezahlter Betrag                  € 60,00
                                     Offener Betrag                       € 0,00
",
        &[
            ("amount", "60"),
            ("total", "60"),
            ("subtotal", "50"),
            ("balance", "0"),
            ("currency", "EUR"),
        ],
    );
}

#[test]
fn the_total_price_of_an_item_is_not_the_total_of_the_invoice() {
    let items = "Rechnung\nTestlampe\nGesamtpreis: 12,00 €\nTestregal\nGesamtpreis: 30,00 €\n";
    check(items, &[("currency", "EUR")]);
    let paid = format!("{items}Zahlbetrag: 42,00 €\n");
    check(&paid, &[("balance", "42"), ("currency", "EUR")]);
    let total = [("amount", "42"), ("total", "42"), ("currency", "EUR")];
    check(&format!("{items}Rechnungsbetrag: 42,00 €\n"), &total);
    check(&format!("{items}\u{c}Rechnungsbetrag: 42,00 €\n"), &total);
    for label in [
        "Gesamtpreis brutto",
        "Gesamtpreis inkl. MwSt.",
        "Gesamtpreis netto",
    ] {
        let item = format!("Rechnung\n{label}: 12,00 €\nVersand 30,00 €\n");
        check(&format!("{item}Rechnungsbetrag: 42,00 €\n"), &total);
        check(&item, &[("currency", "EUR")]);
    }
    // Shipping costs come on top.
    let shipped = "Rechnung\nGesamtpreis  50,00 €\nVersandkosten  5,90 €\nZahlbetrag  55,90 €\n";
    check(shipped, &[("balance", "55.9"), ("currency", "EUR")]);
    let item = "Rechnung\nTestlampe   1   41,67 €  20%   50,00 €\nGesamtpreis:  50,00 €\n";
    let whole = [("amount", "50"), ("total", "50"), ("currency", "EUR")];
    check(
        &format!("{item}Geliefert am 12.11.2026, Stammkapital 37.500 €\n"),
        &whole,
    );
    check(
        &format!("{item}Versand  6,00 €\nSumme:  56,00 €\n"),
        &[("currency", "EUR")],
    );
    check(
        &format!("{item}Versand   1   5,00 €   20%   6,00 €\nZahlbetrag:   56,00 €\n"),
        &[
            ("amount", "56"),
            ("total", "56"),
            ("balance", "56"),
            ("currency", "EUR"),
        ],
    );
}

#[test]
fn the_amount_to_pay_is_the_total_if_the_tax_leads_to_it() {
    let text = "Invoice\nSubtotal  $100.00\nVAT 20%  $20.00\nTotal payable  $120.00\n";
    let mut expected = vec![("balance", "120"), ("currency", "USD"), ("subtotal", "100")];
    check(
        &text.replace("$120.00", "$70.00"),
        &[("balance", "70"), expected[1], expected[2]],
    );
    expected.extend([("amount", "120"), ("total", "120")]);
    check(text, &expected);
}

#[test]
fn an_english_shop_invoice() {
    check(
        "\
                                                  Invoice

                         Invoice date              12 November 2026
Test Customer            Invoice #                 TEST-INV-1
                         Total payable             €11.90

Order information
Description                        Qty Unit price      VAT rate Unit price  Item subtotal
                                       (excl. VAT)              (incl. VAT) (incl. VAT)
Test cable                         1   €10.00          19%      €11.90       €11.90

                         Invoice total                                       €11.90
                                    VAT rate     Item subtotal         VAT subtotal
                                         19%            €10.00                €1.90
                         Total                          €10.00                €1.90
",
        &[
            ("invoice_id", "TEST-INV-1"),
            ("date", "2026-11-12"),
            ("amount", "11.9"),
            ("total", "11.9"),
            ("balance", "11.9"),
            ("currency", "EUR"),
        ],
    );
}
