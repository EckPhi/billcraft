use super::*;

fn day(text: &str) -> NaiveDate {
    text.parse().unwrap()
}

/// Invoices as (date, amount). The ID is the position.
fn entries(list: &[(&str, f64)]) -> Vec<Entry> {
    list.iter()
        .enumerate()
        .map(|(index, (date, amount))| Entry {
            id: index.to_string(),
            date: day(date),
            amount: Some(*amount),
            ..Entry::default()
        })
        .collect()
}

/// One invoice every `months`, from `start` on.
fn every(months: u32, start: &str, count: u32, amount: f64) -> Vec<Entry> {
    (0..count)
        .map(|index| Entry {
            id: format!("{start}/{amount}/{index}"),
            date: day(start) + Months::new(months * index),
            amount: Some(amount),
            ..Entry::default()
        })
        .collect()
}

fn found(list: &[Entry], today: &str) -> Vec<(String, String)> {
    chosen(list, Rhythm::Automatic, today)
}

fn chosen(list: &[Entry], rhythm: Rhythm, today: &str) -> Vec<(String, String)> {
    let late = missing(list.to_vec(), rhythm, day(today));
    late.into_iter()
        .map(|late| (late.last, late.expected.to_string()))
        .collect()
}

fn one(last: &str, expected: &str) -> Vec<(String, String)> {
    vec![(last.into(), expected.into())]
}

#[test]
fn each_rhythm_is_recognized() {
    for (months, count, expected, late, name) in [
        (1, 6, "2026-07-05", "2026-07-13", Rhythm::Monthly),
        (2, 6, "2027-01-05", "2027-01-16", Rhythm::TwoMonths),
        (3, 5, "2027-04-05", "2027-04-20", Rhythm::Quarterly),
        (6, 4, "2028-01-05", "2028-01-20", Rhythm::HalfYearly),
        (12, 3, "2029-01-05", "2029-01-27", Rhythm::Yearly),
    ] {
        let list = every(months, "2026-01-05", count, 50.0);
        assert_eq!(found(&list, expected), [], "{name:?} is due today");
        let result = missing(list.clone(), Rhythm::Automatic, day(late));
        assert_eq!(result.len(), 1, "{name:?}");
        assert_eq!(result[0].rhythm, name);
        assert_eq!(result[0].expected, day(expected));
        assert_eq!(result[0].last, list.last().unwrap().id);
    }
}

#[test]
fn dates_and_amounts_can_vary_a_little() {
    let list = entries(&[
        ("2026-01-31", 81.2),
        ("2026-03-02", 96.0),
        ("2026-03-30", 140.7),
        ("2026-05-04", 60.1),
        ("2026-05-31", 75.9),
    ]);
    assert_eq!(found(&list, "2026-07-05"), []);
    assert_eq!(found(&list, "2026-07-15"), one("4", "2026-06-30"));
}

#[test]
fn few_or_irregular_invoices_say_nothing() {
    assert_eq!(found(&[], "2026-06-01"), []);
    assert_eq!(found(&every(1, "2026-01-05", 3, 50.0), "2026-05-05"), []);
    assert_eq!(found(&every(12, "2025-01-05", 2, 50.0), "2027-03-05"), []);
    let purchases = entries(&[
        ("2026-01-05", 12.0),
        ("2026-01-09", 230.0),
        ("2026-02-21", 45.0),
        ("2026-04-28", 18.0),
        ("2026-05-02", 77.0),
        ("2026-07-19", 33.0),
    ]);
    assert_eq!(found(&purchases, "2026-09-05"), []);
    let weekly: Vec<_> = (0..40)
        .map(|week| Entry {
            id: week.to_string(),
            date: day("2026-01-05") + Days::new(7 * week),
            amount: Some(20.0),
            ..Entry::default()
        })
        .collect();
    assert_eq!(found(&weekly, "2026-12-01"), []);
}

#[test]
fn a_shop_with_many_random_orders_says_nothing() {
    // Reproducible pseudo-random orders, from one to five a month.
    let mut false_alarms = 0;
    for (rate, seed) in [12, 30, 60]
        .into_iter()
        .flat_map(|rate| (0..15_u64).map(move |seed| (rate, seed)))
    {
        let mut state = seed * 7919 + 1;
        let mut next = |limit: u64| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) % limit
        };
        let mut date = day("2024-01-01");
        let mut list = Vec::new();
        while date < day("2026-06-01") {
            list.push(Entry {
                id: list.len().to_string(),
                date,
                amount: Some(5.0 + next(20_000) as f64 / 100.0),
                ..Entry::default()
            });
            date = date + Days::new(next(rate));
        }
        false_alarms += usize::from(!found(&list, "2026-06-20").is_empty());
    }
    assert!(false_alarms <= 2, "{false_alarms} of 45");
}

#[test]
fn an_extra_invoice_changes_nothing() {
    let mut list = every(1, "2026-01-05", 6, 50.0);
    list.extend(entries(&[("2026-03-17", 500.0)]));
    assert_eq!(found(&list, "2026-07-08"), []);
    let last = list[5].id.clone();
    assert_eq!(found(&list, "2026-07-20"), one(&last, "2026-07-05"));
}

#[test]
fn contracts_with_other_amounts_do_not_hide_each_other() {
    for second_day in ["2026-01-05", "2026-01-15"] {
        let mut list = every(1, "2026-01-05", 7, 20.0);
        list.extend(every(1, second_day, 6, 45.0));
        let last = list[12].id.clone();
        let late = found(&list, "2026-07-28");
        assert_eq!(late.len(), 1, "{late:?}");
        assert_eq!(late[0].0, last);
    }
}

#[test]
fn a_monthly_and_a_yearly_contract_are_apart() {
    let mut list = every(1, "2024-01-05", 30, 20.0);
    list.extend(every(12, "2024-01-10", 2, 400.0));
    list.extend(entries(&[("2026-01-10", 400.0)]));
    assert_eq!(found(&list, "2026-06-20"), []);
    // The yearly invoice does not count as the monthly one.
    let mut list = every(1, "2024-01-05", 24, 20.0);
    let last = list[23].id.clone();
    list.extend(every(12, "2024-01-10", 3, 400.0));
    assert_eq!(found(&list, "2026-01-20"), one(&last, "2026-01-05"));
}

#[test]
fn equal_contracts_are_counted() {
    let mut list = every(1, "2026-01-05", 7, 20.0);
    let mut twin = every(1, "2026-01-05", 6, 20.0);
    for (index, entry) in list.iter_mut().chain(&mut twin).enumerate() {
        entry.number = format!("N-{index}");
        entry.id = index.to_string();
    }
    list.extend(twin);
    let late = found(&list, "2026-07-28");
    assert_eq!(late.len(), 1, "{late:?}");
    assert_eq!(late[0].1, "2026-07-05");
}

#[test]
fn tags_tell_varying_contracts_apart() {
    let meter = |tag: &str, start: &str, amounts: &[f64]| -> Vec<Entry> {
        let mut list = every(1, start, amounts.len() as u32, 0.0);
        for (entry, amount) in list.iter_mut().zip(amounts) {
            entry.amount = Some(*amount);
            entry.tags = vec![tag.into()];
            entry.id = format!("{tag}{}", entry.date);
        }
        list
    };
    let mut list = meter("a", "2026-01-05", &[80.0, 120.0, 60.0, 99.0, 71.0, 140.0]);
    list.extend(meter("b", "2026-01-07", &[90.0, 60.0, 130.0, 75.0, 111.0]));
    assert_eq!(found(&list, "2026-06-25"), one("b2026-05-07", "2026-06-07"));
}

#[test]
fn a_new_price_is_the_same_contract() {
    let mut list = every(1, "2026-01-05", 6, 20.0);
    list.extend(every(1, "2026-07-05", 1, 35.0));
    list.extend(every(1, "2026-01-20", 7, 90.0));
    assert_eq!(found(&list, "2026-08-04"), []);
    // Also after the new price has a history of its own.
    let mut list = every(1, "2026-01-05", 6, 20.0);
    list.extend(every(1, "2026-07-05", 6, 35.0));
    list.extend(every(1, "2026-01-20", 11, 90.0));
    assert_eq!(found(&list, "2026-12-15"), []);
}

#[test]
fn the_same_invoice_from_two_sources_counts_once() {
    let mut list = every(1, "2026-01-05", 6, 50.0);
    for (index, entry) in list.iter_mut().enumerate() {
        entry.number = format!("R 10{index}");
    }
    let mut copies = list.clone();
    for (index, copy) in copies.iter_mut().enumerate() {
        copy.id = format!("copy {index}");
        copy.source = "mail".into();
        // Mailed files start without a number.
        copy.number = if index % 2 == 0 {
            String::new()
        } else {
            format!("r10{index}")
        };
    }
    list.extend(copies);
    assert_eq!(found(&list, "2026-07-08"), []);
    let late = found(&list, "2026-07-20");
    assert_eq!(late.len(), 1, "{late:?}");
    assert_eq!(late[0].1, "2026-07-05");
}

#[test]
fn a_gap_stays_until_its_invoice_arrives() {
    let all = every(1, "2026-01-05", 8, 50.0);
    let mut list = all.clone();
    let june = list.remove(5);
    let may = list[4].id.clone();
    assert_eq!(found(&list[..5], "2026-06-20"), one(&may, "2026-06-05"));
    assert_eq!(found(&list, "2026-08-10"), one(&may, "2026-06-05"));
    list.push(june);
    assert_eq!(found(&list, "2026-08-10"), []);
    // Two in a row.
    let mut list = all.clone();
    list.drain(5..7);
    assert_eq!(found(&list, "2026-08-10"), one(&may, "2026-06-05"));
}

#[test]
fn a_contract_that_ended_long_ago_is_forgotten() {
    let list = every(1, "2024-01-05", 12, 50.0);
    assert_eq!(found(&list, "2025-02-01").len(), 1);
    assert_eq!(found(&list, "2025-08-01"), []);
}

#[test]
fn the_choice_of_a_person_wins() {
    let monthly = every(1, "2026-01-05", 6, 50.0);
    assert_eq!(chosen(&monthly, Rhythm::Off, "2026-09-01"), []);
    assert_eq!(chosen(&monthly, Rhythm::Quarterly, "2026-08-20"), []);
    let last = monthly[5].id.clone();
    let late = chosen(&monthly, Rhythm::Quarterly, "2026-09-25");
    assert_eq!(late, one(&last, "2026-09-05"));
    // One invoice is enough, and the warning does not end by itself.
    let single = entries(&[("2024-01-05", 50.0)]);
    assert_eq!(chosen(&single, Rhythm::Yearly, "2024-12-01"), []);
    let late = chosen(&single, Rhythm::Yearly, "2026-12-01");
    assert_eq!(late, one("0", "2025-01-05"));
    assert_eq!(chosen(&[], Rhythm::Monthly, "2026-12-01"), []);
}

#[test]
fn a_chosen_rhythm_still_tells_contracts_apart() {
    let mut list = every(1, "2026-01-05", 7, 20.0);
    list.extend(every(1, "2026-01-05", 6, 45.0));
    let last = list[12].id.clone();
    let late = chosen(&list, Rhythm::Monthly, "2026-07-28");
    assert_eq!(late, one(&last, "2026-07-05"));
}

#[test]
fn dates_far_in_the_future_are_mistakes() {
    let mut list = every(1, "2026-01-05", 6, 50.0);
    let last = list[5].id.clone();
    list.extend(entries(&[("2062-07-05", 50.0)]));
    assert_eq!(found(&list, "2026-07-20"), one(&last, "2026-07-05"));
    assert_eq!(chosen(&list, Rhythm::Monthly, "2026-07-20").len(), 1);
}

fn replaced(list: &[Entry], index: usize, date: &str) -> Vec<Entry> {
    let mut list = list.to_vec();
    list[index].date = day(date);
    list
}

#[test]
fn an_invoice_with_a_late_date_has_arrived() {
    let list = every(1, "2026-01-05", 8, 50.0);
    for date in ["2026-05-20", "2026-06-03"] {
        let list = replaced(&list, 4, date);
        for rhythm in [Rhythm::Automatic, Rhythm::Monthly] {
            assert_eq!(chosen(&list, rhythm, "2026-08-10"), [], "{date}");
        }
    }
    for rhythm in [Rhythm::Automatic, Rhythm::Monthly] {
        for today in ["2026-05-20", "2026-06-03", "2026-06-15"] {
            let list = replaced(&list, 4, "2026-05-20");
            assert_eq!(chosen(&list[..5], rhythm, today), [], "{today}");
        }
    }
    let quarterly = replaced(&every(3, "2025-01-05", 6, 50.0), 3, "2025-10-23");
    assert_eq!(found(&quarterly, "2026-05-01"), []);
    let yearly = replaced(&every(12, "2022-01-05", 5, 50.0), 4, "2026-02-12");
    assert_eq!(found(&yearly, "2026-03-01"), []);
    // The supplier moves the date for good.
    let mut moved = every(1, "2026-01-05", 5, 50.0);
    moved.extend(every(1, "2026-06-20", 5, 50.0));
    for today in ["2026-06-25", "2026-07-25", "2026-08-25", "2026-10-25"] {
        let known = moved.iter().filter(|entry| entry.date <= day(today));
        let known: Vec<_> = known.cloned().collect();
        assert_eq!(found(&known, today), [], "{today}");
    }
}

#[test]
fn a_much_higher_price_is_no_missing_invoice() {
    for (months, amount) in [(1, 65.0), (3, 60.0), (12, 200.0)] {
        let mut list = every(1, "2026-01-05", 6, 20.0);
        list.extend(every(months, "2026-07-05", 6, amount));
        for today in ["2026-07-20", "2026-08-20", "2026-10-20", "2026-12-20"] {
            let known = list.iter().filter(|entry| entry.date <= day(today));
            let known: Vec<_> = known.cloned().collect();
            assert_eq!(found(&known, today), [], "every {months} on {today}");
        }
    }
}

#[test]
fn copies_can_differ_a_little() {
    let list: Vec<_> = (0..6)
        .map(|index| Entry {
            number: format!("A-10{index}"),
            source: "shop".into(),
            ..every(1, "2026-01-05", 6, 50.0)[index].clone()
        })
        .collect();
    let changes: [fn(&mut Entry); 4] = [
        |copy| copy.number = format!("RE{}", copy.number),
        |copy| copy.number = "Customer 7".into(),
        |copy| (copy.number, copy.amount) = (String::new(), None),
        |copy| (copy.number, copy.date) = (String::new(), copy.date + Days::new(1)),
    ];
    for (index, change) in changes.iter().enumerate() {
        let mut copies = list.clone();
        for copy in &mut copies {
            (copy.id, copy.source) = (format!("copy {}", copy.id), "mail".into());
            change(copy);
        }
        let mut both = [list.clone(), copies].concat();
        assert_eq!(found(&both, "2026-07-20").len(), 1, "change {index}");
        // One of the sources is enough.
        both.push(Entry {
            id: "new".into(),
            date: day("2026-07-05"),
            amount: Some(50.0),
            source: "mail".into(),
            ..Entry::default()
        });
        assert_eq!(found(&both, "2026-07-20"), [], "change {index}");
    }
}

#[test]
fn a_later_copy_with_an_earlier_date_changes_nothing() {
    let mut list = every(1, "2026-01-05", 6, 50.0);
    list[5].number = "R-6".into();
    let before = found(&list, "2026-07-20");
    let mut copy = list[5].clone();
    (copy.id, copy.source) = ("copy".into(), "mail".into());
    copy.date = day("2026-06-04");
    list.push(copy);
    assert_eq!(found(&list, "2026-07-20"), before);
}

#[test]
fn a_purchase_does_not_replace_a_missing_invoice() {
    let mut list = every(1, "2026-01-05", 8, 20.0);
    list.remove(6);
    list.extend(every(1, "2026-07-22", 1, 300.0));
    let june = list[5].id.clone();
    for rhythm in [Rhythm::Automatic, Rhythm::Monthly] {
        let late = chosen(&list, rhythm, "2026-08-10");
        assert_eq!(late, one(&june, "2026-07-05"));
    }
}

#[test]
fn a_purchase_does_not_hide_that_a_contract_goes_on() {
    let mut list = every(1, "2026-01-15", 7, 50.0);
    list.extend(every(1, "2026-07-18", 1, 79.0));
    list.extend(every(1, "2026-08-15", 4, 68.0));
    for today in ["2026-09-01", "2026-10-16", "2026-11-10", "2026-11-16"] {
        let known = list.iter().filter(|entry| entry.date <= day(today));
        let known: Vec<_> = known.cloned().collect();
        assert_eq!(found(&known, today), [], "{today}");
    }
}
