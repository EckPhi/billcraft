use super::*;
use crate::pdf_text::TextStatus;

fn read(text: &str) -> Extraction {
    Extraction {
        status: TextStatus::Extracted,
        text: text.into(),
        pages: 1,
        ocr_pages: 0,
        ocr_text_pages: Vec::new(),
        e_invoice: None,
        unread_pages: 0,
        missing_tool: false,
        error: None,
    }
}

/// An invoice whose labels BillCraft does not know.
fn page(number: &str, day: &str, items: usize, total: &str) -> String {
    let items: String = (0..items)
        .map(|index| format!("Leistung {index}                              10,0{index}\n"))
        .collect();
    format!(
        "Muster Betrieb                        Kundendienst\n\
         Musterweg 1                           Telefon 01 234\n\n\
         Empfänger                             Belegkennung   Erstellt\n\
         Beispiel Verein                       {number}        {day}\n\n\
         Tätigkeit                             Preis\n{items}\n\
         Endbetrag brutto                      {total} EUR\n\n\
         Vielen Dank für Ihren Auftrag\n"
    )
}

fn typed(facts: &[(Name, &str)]) -> BTreeMap<Name, Fact> {
    let fact = |value: &str| Fact {
        value: value.into(),
        typed: true,
        ..Default::default()
    };
    let facts = facts.iter().map(|(name, value)| (*name, fact(value)));
    facts.collect()
}

fn taught(text: &str, facts: &[(Name, &str)]) -> Vec<Layout> {
    let mut layouts = Vec::new();
    assert!(learn(
        &mut layouts,
        &read(text),
        ("a", "a.pdf"),
        &typed(facts)
    ));
    layouts
}

fn found(layouts: &[Layout], text: &str) -> BTreeMap<Name, String> {
    let found = suggest(layouts, &read(text)).into_iter();
    found
        .map(|(name, (found, _))| (name, found.value))
        .collect()
}

const FIRST: [(Name, &str); 3] = [
    (Name::InvoiceId, "AB-1001"),
    (Name::Date, "2026-11-03"),
    (Name::Amount, "119.00"),
];

fn first() -> Vec<Layout> {
    taught(&page("AB-1001", "03.11.2026", 2, "119,00"), &FIRST)
}

#[test]
fn the_next_invoice_has_every_value_also_with_more_rows() {
    let layouts = first();
    assert_eq!(layouts[0].rules.len(), 3, "{:?}", layouts[0].rules);
    for items in [1, 2, 9, 30] {
        let next = page("AB-2044", "04.12.2026", items, "1.240,50");
        let values = found(&layouts, &next);
        assert_eq!(values[&Name::InvoiceId], "AB-2044");
        assert_eq!(values[&Name::Date], "2026-12-04");
        assert_eq!(values[&Name::Amount], "1240.5");
    }
}

#[test]
fn nothing_of_an_invoice_is_kept() {
    let mut layouts = first();
    // A random id and the time can have any digits.
    layouts[0].id.clear();
    layouts[0].created_at = Default::default();
    let saved = serde_json::to_string(&layouts).unwrap();
    for value in ["1001", "03.11", "2026-11-03", "119"] {
        assert!(!saved.contains(value), "{value}: {saved}");
    }
}

#[test]
fn a_second_page_and_a_shifted_text_do_not_matter() {
    let layouts = first();
    let next = page("AB-2044", "04.12.2026", 3, "50,00");
    let (top, rest) = next.split_once("Tätigkeit").unwrap();
    let pages = format!("{top}Seite 1 von 2\n\u{c}Muster Betrieb\nTätigkeit{rest}");
    assert_eq!(found(&layouts, &pages)[&Name::Amount], "50");
    assert_eq!(found(&layouts, &pages)[&Name::InvoiceId], "AB-2044");
    let shifted: String = next.lines().map(|line| format!("     {line}\n")).collect();
    assert_eq!(found(&layouts, &shifted), found(&layouts, &next));
}

#[test]
fn another_layout_gets_no_value() {
    let layouts = first();
    let other =
        "Jahresabrechnung\nMuster Betrieb\nKundennummer 4711\nBelegkennung\nsiehe Rückseite\n\
                 Zeitraum 2026\nEndbetrag brutto   siehe Seite 2\nZählerstand   991,00\n";
    assert_eq!(found(&layouts, other), BTreeMap::new());
    // A label in place of the number, a word in place of the day, and a text in place of the total.
    let wrong = page("Kennung", "morgen", 2, "offen");
    assert_eq!(found(&layouts, &wrong), BTreeMap::new());
    // Below its label, a number has to look like the first one.
    let other = page("0664/12345", "04.12.2026", 2, "50,00");
    assert!(!found(&layouts, &other).contains_key(&Name::InvoiceId));
}

#[test]
fn a_vendor_can_have_several_layouts() {
    let mut layouts = first();
    let year = |number: &str| {
        format!(
            "Jahresabrechnung\nAbrechnung {number}\nZählpunkt Keller\nVerbrauch gesamt\n\
             Ergebnis zu Ihren Lasten   77,00 EUR\n"
        )
    };
    let facts = typed(&[(Name::InvoiceId, "J-1"), (Name::Amount, "77.00")]);
    assert!(learn(
        &mut layouts,
        &read(&year("J-1")),
        ("b", "b.pdf"),
        &facts
    ));
    assert_eq!(layouts.len(), 2);
    assert_eq!(found(&layouts, &year("J-22"))[&Name::InvoiceId], "J-22");
    let next = page("AB-2044", "04.12.2026", 1, "50,00");
    assert_eq!(found(&layouts, &next)[&Name::InvoiceId], "AB-2044");
}

#[test]
fn an_amount_that_is_printed_twice_needs_a_click() {
    let text = page("AB-1001", "03.11.2026", 1, "10,00");
    let mut layouts = Vec::new();
    let mut facts = typed(&[(Name::Amount, "10.00")]);
    assert!(!learn(&mut layouts, &read(&text), ("a", "a.pdf"), &facts));
    let click = |nth, of| Some(Pick { page: 1, nth, of });
    // The page has changed, or other values are boxes.
    facts.get_mut(&Name::Amount).unwrap().pick = click(1, 3);
    assert!(!learn(&mut layouts, &read(&text), ("a", "a.pdf"), &facts));
    facts.get_mut(&Name::Amount).unwrap().pick = click(1, 2);
    assert!(learn(&mut layouts, &read(&text), ("a", "a.pdf"), &facts));
    assert_eq!(layouts[0].rules[0].anchor, "endbetrag brutto");
}

#[test]
fn what_billcraft_reads_by_itself_is_not_learned() {
    let mut layouts = Vec::new();
    let mut facts = typed(&FIRST);
    for fact in facts.values_mut() {
        fact.read = Some(fact.value.clone());
    }
    let text = read(&page("AB-1001", "03.11.2026", 2, "119,00"));
    assert!(!learn(&mut layouts, &text, ("a", "a.pdf"), &facts));
}

#[test]
fn two_corrections_in_a_row_remove_a_place() {
    let mut layouts = first();
    let next = read(&page("AB-2044", "04.12.2026", 2, "50,00"));
    let wrong = typed(&[(Name::InvoiceId, "not printed")]);
    let right = typed(&[(Name::InvoiceId, "AB-2044")]);
    let knows = |layouts: &[Layout]| {
        let mut rules = layouts[0].rules.iter();
        rules.any(|rule| rule.field == Name::InvoiceId)
    };
    for (id, facts) in [("b", &wrong), ("b", &wrong), ("c", &right), ("d", &wrong)] {
        learn(&mut layouts, &next, (id, "b.pdf"), facts);
        assert!(knows(&layouts), "The same document counts once: {id}");
    }
    learn(&mut layouts, &next, ("e", "b.pdf"), &wrong);
    assert!(!knows(&layouts));
    assert_eq!(layouts[0].rules.len(), 2, "The others stay");
}

#[test]
fn values_with_words_around_them() {
    let text = |number: &str, from: &str, to: &str, due: &str| {
        format!(
            "Muster Betrieb\nVorgang Nr. {number} für Sie\nAusgeführt von {from} bis {to}\n\
             Wir buchen am {due}\nNetto: € 100,00\nVielen Dank\n"
        )
    };
    let layouts = taught(
        &text("RE 2026 17", "01.11.2026", "30.11.2026", "9. Dezember 2026"),
        &[
            (Name::InvoiceId, "RE 2026 17"),
            (Name::ServiceStart, "2026-11-01"),
            (Name::ServiceEnd, "2026-11-30"),
            (Name::DueDate, "2026-12-09"),
            (Name::Subtotal, "100"),
            (Name::Currency, "EUR"),
        ],
    );
    let next = text("RE 2027 3", "01.12.2026", "31.12.2026", "11. Jänner 2027");
    let found = found(&layouts, &next.replace("€ 100,00", "€ 88,20"));
    let values: Vec<_> = found.values().map(String::as_str).collect();
    let expected = [
        "RE 2027 3",
        "EUR",
        "2027-01-11",
        "88.2",
        "2026-12-01",
        "2026-12-31",
    ];
    assert_eq!(values, expected);
}

#[test]
fn merged_vendors_keep_both_layouts() {
    let mut layouts = first();
    let others = taught("Abrechnung J-1\nGruß\nDanke\n", &[(Name::InvoiceId, "J-1")]);
    combine(&mut layouts, first());
    assert_eq!(layouts.len(), 1, "The same one is kept once");
    combine(&mut layouts, others);
    assert_eq!(layouts.len(), 2);
}

#[test]
fn spaces_in_an_amount() {
    let layouts = first();
    for (total, value) in [
        ("1 240,50", Some("1240.5")),
        ("1\u{a0}240,50", Some("1240.5")),
        ("12\u{202f}001 240,50", Some("12001240.5")),
        ("1.240,50", Some("1240.5")),
        ("1'240.50", Some("1240.5")),
        ("75,-", Some("75")),
        ("75,--", Some("75")),
        ("€ 75,10", Some("75.1")),
        ("2026 240,50", None),
        ("1 24,50", None),
        ("1  240,50", None),
        ("20 % 240,50", Some("240.5")),
        ("EUR240,50", Some("240.5")),
        ("240,50EUR", Some("240.5")),
    ] {
        let found = found(&layouts, &page("AB-2", "04.12.2026", 2, total));
        assert_eq!(
            found.get(&Name::Amount).map(String::as_str),
            value,
            "{total}"
        );
    }
}

#[test]
fn a_row_of_a_table_is_never_the_total() {
    let bare = |items: &[&str], total: &str| {
        let rows: String = items
            .iter()
            .map(|price| format!("Hosting                       {price}\n"))
            .collect();
        format!("Muster Betrieb\nTätigkeit                     Preis\n{rows}                              {total}\nVielen Dank\nGruß\n")
    };
    let mut layouts = Vec::new();
    for (items, total) in [(vec!["20,00", "40,00"], "60,00"), (vec!["50,00"], "50,-")] {
        let value = total[..2].to_owned();
        let facts = typed(&[(Name::Amount, &value)]);
        learn(
            &mut layouts,
            &read(&bare(&items, total)),
            ("a", "a.pdf"),
            &facts,
        );
    }
    assert_eq!(layouts, []);
}

#[test]
fn no_bank_code_is_kept() {
    let text = page("AB-1001", "03.11.2026", 2, "119,00");
    let text = format!("{text}BIC: GIBAATWWXXX\nRLNWATWW\nRECHNUNG\n");
    let saved = serde_json::to_string(&taught(&text, &FIRST)).unwrap();
    assert!(!saved.contains("atww") && !saved.contains("bic"), "{saved}");
    assert!(saved.contains("rechnung"));
}

#[test]
fn many_different_services_are_still_the_same_layout() {
    let text = |number: usize| {
        let word = |index: usize| ["Alpha", "Beta", "Gamma", "Delta", "Ypsilon"][index % 5];
        let rows: String = (0..15)
            .map(|row| {
                let name = format!("{} {}", word(row + number), word(row * number + row / 5));
                format!(
                    "{name}x{}                    10,0{}\n",
                    word(row * 3 + number),
                    row % 10
                )
            })
            .collect();
        let text = page(&format!("AB-{number}"), "03.11.2026", 0, "150,45");
        text.replace("Preis\n", &format!("Preis\n{rows}"))
    };
    let mut layouts = taught(&text(1), &[(Name::InvoiceId, "AB-1")]);
    for number in 2..14 {
        let value = format!("AB-{number}");
        assert_eq!(found(&layouts, &text(number))[&Name::InvoiceId], value);
        let facts = typed(&[(Name::InvoiceId, &value)]);
        learn(
            &mut layouts,
            &read(&text(number)),
            (&value, "b.pdf"),
            &facts,
        );
    }
    assert_eq!(layouts.len(), 1);
}

#[test]
fn a_place_is_proven_after_two_more_invoices() {
    let mut layouts = first();
    let next = read(&page("AB-2044", "04.12.2026", 2, "50,00"));
    let right = typed(&[(Name::InvoiceId, "AB-2044")]);
    let proven = |layouts: &[Layout]| suggest(layouts, &next)[&Name::InvoiceId].1;
    for id in ["b", "b", "c"] {
        assert!(!proven(&layouts));
        learn(&mut layouts, &next, (id, "b.pdf"), &right);
    }
    assert!(proven(&layouts));
    learn(
        &mut layouts,
        &next,
        ("d", "d.pdf"),
        &typed(&[(Name::InvoiceId, "x")]),
    );
    assert!(!proven(&layouts));
}

#[test]
fn the_price_of_a_single_service_is_not_the_subtotal() {
    let text = |rows: &str, tax: &str, total: &str| {
        format!("Muster Betrieb\nTätigkeit                     Preis\n{rows}20% USt                       {tax}\nGesamtbetrag                  {total} EUR\nVielen Dank\nGruß\n")
    };
    let one = text("Hosting                       50,00\n", "10,00", "60,00");
    let mut layouts = Vec::new();
    let facts = typed(&[(Name::Subtotal, "50")]);
    assert!(!learn(&mut layouts, &read(&one), ("a", "a.pdf"), &facts));
}

#[test]
fn an_amount_above_all_others_is_never_proven() {
    let text = |rows: &str, total: &str| {
        format!("Muster Betrieb\nTätigkeit                     Preis\n{rows}Alles zusammen                {total} EUR\nVielen Dank\nGruß\n")
    };
    // The total is written in a way that BillCraft does not read.
    let one = read(&text("Hosting                       50,00\n", "50"));
    let facts = typed(&[(Name::Amount, "50")]);
    let mut layouts = Vec::new();
    for id in ["a", "b", "c", "d"] {
        learn(&mut layouts, &one, (id, "a.pdf"), &facts);
    }
    let two = "Hosting                       50,00\nDomain                        10,00\n";
    let found = suggest(&layouts, &read(&text(two, "60")));
    assert!(found.values().all(|(_, proven)| !proven));
    assert_eq!(suggest(&layouts, &read(&text(two, "60,00"))).len(), 0);
}

#[test]
fn a_subtotal_is_only_sure_with_its_tax() {
    let text = |above: &str, rows: &str, tax: &str, total: &str| {
        read(&format!("Muster Betrieb\n{above}\nTätigkeit                     Preis\n{rows}20% USt                       {tax}\nGesamtbetrag                  {total} EUR\nVielen Dank\nGruß\n"))
    };
    let (one, two) = (
        "Hosting                       50,00\n",
        "Domain                        10,00\n",
    );
    for above in [
        "Zeitraum 01.12. - 31.12.",
        "Mo-Fr 08.00 - 17.00 Uhr",
        "Guthaben 0,00",
        "Zu zahlen 60,00",
    ] {
        let mut layouts = Vec::new();
        let facts = typed(&[(Name::Subtotal, "50")]);
        for id in ["a", "b", "c"] {
            learn(
                &mut layouts,
                &text(above, one, "10,00", "60,00"),
                (id, "a.pdf"),
                &facts,
            );
        }
        let sure = |found: BTreeMap<Name, (Suggestion, bool)>| {
            found.get(&Name::Subtotal).map(|found| found.1)
        };
        assert_eq!(
            sure(suggest(&layouts, &text(above, one, "10,00", "60,00"))),
            Some(true)
        );
        let rows = format!("{one}{two}");
        assert_ne!(
            sure(suggest(&layouts, &text(above, &rows, "12,00", "72,00"))),
            Some(true),
            "{above}"
        );
        // The price of the second service is no tax.
        let free = text(above, &rows, "0,00", "60,00");
        assert_ne!(sure(suggest(&layouts, &free)), Some(true), "{above}");
    }
}
