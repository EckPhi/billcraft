use super::*;
use crate::rules;

const ORG: &str = "o";

fn money(amount: &str, currency: &str) -> Money {
    Money {
        amount: amount.into(),
        currency: currency.into(),
        scale: amount.split_once('.').map_or(0, |(_, part)| part.len()) as u8,
    }
}

fn shares(basis: ShareBasis, parts: &[&str]) -> Shares {
    let parts = parts.iter().enumerate().map(|(index, share)| Share {
        tag: format!("tag-{index}"),
        share: (*share).into(),
    });
    Shares {
        group: "group".into(),
        basis,
        parts: parts.collect(),
        name: None,
        saved: None,
        rule: None,
    }
}

fn divided(basis: ShareBasis, parts: &[&str], amount: &str, currency: &str) -> Vec<String> {
    let parts = shares(basis, parts).divide(&money(amount, currency));
    parts.unwrap().into_iter().map(|part| part.amount).collect()
}

#[test]
fn parts_always_add_up_and_are_less_than_a_cent_off() {
    let percent = |parts: &[&str], amount| divided(ShareBasis::Percent, parts, amount, "EUR");
    assert_eq!(percent(&["60", "40"], "100.01"), ["60.01", "40.00"]);
    assert_eq!(percent(&["50", "50"], "0.01"), ["0.01", "0.00"]);
    assert_eq!(percent(&["50", "50"], "-0.01"), ["-0.01", "0.00"]);
    let thirds = ["33.33", "33.33", "33.34"];
    assert_eq!(percent(&thirds, "100"), ["33.33", "33.33", "33.34"]);
    for cents in 0..2000_i128 {
        for weights in [&[3333, 3333, 3334][..], &[1, 9999], &[1250, 2500, 6250]] {
            let parts = divide_units(cents, weights).unwrap();
            assert_eq!(parts.iter().sum::<i128>(), cents);
            for (part, weight) in parts.iter().zip(weights) {
                assert!((part * 10_000 - cents * weight).abs() < 10_000);
            }
        }
    }
    let yen = divided(ShareBasis::Percent, &["50", "50"], "101", "JPY");
    assert_eq!(yen, ["51", "50"]);
    let dinar = divided(ShareBasis::Percent, &["50", "50"], "1.001", "KWD");
    assert_eq!(dinar, ["0.501", "0.500"]);
}

#[test]
fn amounts_of_an_invoice_have_their_taxes_and_net() {
    let line = |rate: &str, amount: &str| TaxLine {
        rate: Some(rate.into()),
        taxable: None,
        amount: Some(money(amount, "EUR")),
    };
    let taxes = [line("20", "16.67"), line("10", "0.91")];
    let total = money("110.01", "EUR");
    let parts = shares(ShareBasis::Percent, &["33.33", "66.67"]);
    let parts = parts.amounts(&total, &taxes).unwrap();
    let cents = |money: &Money| units(&money.amount, 2).unwrap();
    for part in &parts {
        let taxes: i128 = part.taxes.iter().flatten().map(cents).sum();
        assert_eq!(
            cents(part.net.as_ref().unwrap()) + taxes,
            cents(&part.total)
        );
    }
    let sum = |of: &dyn Fn(&Part) -> i128| parts.iter().map(of).sum::<i128>();
    assert_eq!(sum(&|part| cents(&part.total)), 11001);
    assert_eq!(sum(&|part| cents(part.taxes[0].as_ref().unwrap())), 1667);
    assert_eq!(sum(&|part| cents(part.taxes[1].as_ref().unwrap())), 91);

    let fixed = shares(ShareBasis::Amount, &["80", "30.01"]);
    assert_eq!(fixed.problem(Some(&total)), None);
    assert_eq!(fixed.problem(Some(&money("-110.01", "EUR"))), None);
    let changed = Some(Problem::Total);
    assert_eq!(fixed.problem(Some(&money("110.02", "EUR"))), changed);
    assert_eq!(fixed.problem(None), changed);
    let parts = fixed.amounts(&total, &[]).unwrap();
    assert_eq!(parts[0].total.amount, "80.00");
    assert_eq!(parts[1].total.amount, "30.01");
    assert_eq!(fixed.percentages().unwrap(), ["72.72", "27.28"]);
}

#[test]
fn several_payments_give_the_parts_of_the_whole() {
    let shares = shares(ShareBasis::Percent, &["33.33", "33.33", "33.34"]);
    let payments = ["-10.00", "-0.01", "-0.01", "-0.01", "-89.97", "-0.01"];
    let payments = payments.map(|amount| money(amount, "EUR"));
    let portions = shares.portions(&payments).unwrap();
    let cents = |money: &Money| units(&money.amount, 2).unwrap();
    for (portion, payment) in portions.iter().zip(&payments) {
        assert_eq!(portion.iter().map(cents).sum::<i128>(), cents(payment));
    }
    let whole = shares.divide(&money("-100.01", "EUR")).unwrap();
    for (index, part) in whole.iter().enumerate() {
        let sum = portions.iter().map(|portion| cents(&portion[index]));
        assert_eq!(sum.sum::<i128>(), cents(part));
    }
}

/// An organization with a group of two houses, and an accepted invoice of 100 EUR.
struct Setup {
    state: State,
    group: String,
    houses: [String; 2],
}

fn setup() -> Setup {
    let mut state = State::default();
    let group = crate::tags::create_group(&mut state, ORG, "House", Requirement::Error);
    let group = group.unwrap().id;
    let houses = ["A", "B"].map(|name| {
        let tag = crate::tags::create_tag(&mut state, ORG, name, Some(&group));
        tag.unwrap().id
    });
    let doc = json!({
        "id": "doc", "org_id": ORG, "type": "invoice", "date": "2026-12-01", "vendor": "Acme", "vendor_id": "v",
        "provider": "local", "pdf_file": "", "created_at": "2026-12-01T00:00:00Z",
        "amount": 100.0, "currency": "EUR", "status": "accepted",
    });
    state.documents.push(serde_json::from_value(doc).unwrap());
    let vendor = json!({"id": "v", "org_id": ORG, "name": "Acme",
        "acceptance": "auto_accepted", "created_at": "2026-12-01T00:00:00Z"});
    state.vendors.push(serde_json::from_value(vendor).unwrap());
    Setup {
        state,
        group,
        houses,
    }
}

impl Setup {
    fn parts(&self, parts: [&str; 2]) -> Vec<Share> {
        let parts = self.houses.iter().zip(parts);
        parts
            .map(|(tag, share)| Share {
                tag: tag.clone(),
                share: share.into(),
            })
            .collect()
    }

    fn change<T>(
        &mut self,
        change: impl FnOnce(Catalog<'_>, &[SavedShares], &mut Document) -> T,
    ) -> T {
        let state = &mut self.state;
        let catalog = Catalog {
            tags: &state.tags,
            groups: &state.tag_groups,
        };
        change(catalog, &state.saved_shares, &mut state.documents[0])
    }

    fn divide(&mut self, basis: ShareBasis, parts: [&str; 2]) -> Result<Value, String> {
        let input = Input {
            saved: None,
            basis,
            parts: self.parts(parts),
            dry_run: false,
        };
        self.change(|catalog, saved, doc| apply(catalog, saved, doc, input))
    }

    fn names(&self) -> Vec<String> {
        let doc = &self.state.documents[0];
        let tags = Catalog::of(&self.state).effective(ORG, &doc.tags);
        tags.into_iter().map(|tag| tag.name.clone()).collect()
    }

    fn save(&mut self, id: Option<&str>, parts: [&str; 2]) -> Result<SavedShares, String> {
        let input = SavedInput {
            name: "Insurance".into(),
            parts: self.parts(parts),
        };
        save(&mut self.state, ORG, id, input)
    }

    fn totals(&self) -> Vec<String> {
        let shown = describe(Catalog::of(&self.state), &self.state.documents[0]).unwrap();
        let parts = shown["parts"].as_array().unwrap().iter();
        parts
            .map(|part| part["total"].as_str().unwrap().to_owned())
            .collect()
    }
}

#[test]
fn a_person_divides_an_invoice_and_takes_it_back() {
    let mut setup = setup();
    let [first, second] = setup.houses.clone();
    let group = setup.group.clone();
    setup.change(|c, _, d| c.assign(d, &first)).unwrap();
    for (basis, parts, error) in [
        (ShareBasis::Percent, ["60", "39.99"], "add up to 100 %"),
        (
            ShareBasis::Percent,
            ["33.333", "66.667"],
            "two decimal places",
        ),
        (ShareBasis::Percent, ["100", "0"], "above 0"),
        (ShareBasis::Amount, ["60", "41"], "total of the invoice"),
        (ShareBasis::Amount, ["120", "-20"], "above 0"),
    ] {
        let found = setup.divide(basis, parts).unwrap_err();
        assert!(found.contains(error), "{found}");
    }
    assert_eq!(setup.names(), ["A"]);
    setup
        .divide(ShareBasis::Percent, ["62.50", "37.5"])
        .unwrap();
    assert_eq!(setup.names(), ["A", "B"]);
    assert_eq!(setup.totals(), ["62.50", "37.50"]);
    let doc = &setup.state.documents[0];
    assert_eq!(doc.tags.manual, Vec::<String>::new());
    assert!(Catalog::of(&setup.state).missing(ORG, &doc.tags).is_empty());

    // One part alone cannot go, and the tag and its group are needed.
    let error = setup.change(|c, _, d| c.unassign(d, &first)).unwrap_err();
    assert!(error.contains("Change its shares"), "{error}");
    assert!(crate::tags::delete_tag(&mut setup.state, &second).is_err());
    assert!(crate::tags::delete_group(&mut setup.state, &group).is_err());

    // Amounts only fit the total that they were entered for.
    setup.divide(ShareBasis::Amount, ["70", "30"]).unwrap();
    setup.state.documents[0].amount = Some(90.0);
    let shown = describe(Catalog::of(&setup.state), &setup.state.documents[0]).unwrap();
    assert_eq!(shown["problem"], "total");
    assert_eq!(shown["parts"][0]["total"], Value::Null);

    // Choosing one tag ends it.
    setup.change(|c, _, d| c.assign(d, &second)).unwrap();
    assert_eq!(setup.names(), ["B"]);
    assert!(crate::tags::delete_tag(&mut setup.state, &first).is_ok());
}

#[test]
fn only_tags_of_one_group_share_an_invoice_once() {
    let mut setup = setup();
    let loose = crate::tags::create_tag(&mut setup.state, ORG, "Loose", None);
    let kind = crate::tags::create_group(&mut setup.state, ORG, "Kind", Requirement::Optional);
    let kind = kind.unwrap().id;
    let other = crate::tags::create_tag(&mut setup.state, ORG, "Water", Some(&kind));
    let more = crate::tags::create_tag(&mut setup.state, ORG, "Heat", Some(&kind));
    let foreign = crate::tags::create_tag(&mut setup.state, "x", "Foreign", None);
    let [house, _] = setup.houses.clone();
    let (other, more) = (other.unwrap().id, more.unwrap().id);
    let mut divide = |tags: [&str; 2]| {
        let parts = tags.map(|tag| Share {
            tag: tag.into(),
            share: "50".into(),
        });
        let input = Input {
            saved: None,
            basis: ShareBasis::Percent,
            parts: parts.into(),
            dry_run: false,
        };
        setup.change(|catalog, saved, doc| apply(catalog, saved, doc, input))
    };
    for (tag, error) in [
        (loose.unwrap().id, "Only tags of a group"),
        (foreign.unwrap().id, "Choose a tag"),
        (house.clone(), "listed twice"),
        (other.clone(), "same group"),
    ] {
        let found = divide([&house, &tag]).unwrap_err();
        assert!(found.contains(error), "{found}");
    }
    divide([&other, &more]).unwrap();
    setup.divide(ShareBasis::Percent, ["50", "50"]).unwrap_err();
}

#[test]
fn a_rule_divides_and_later_changes_leave_accepted_invoices() {
    let mut setup = setup();
    let saved = setup.save(None, ["60", "40"]).unwrap();
    assert!(setup
        .save(None, ["10", "90"])
        .unwrap_err()
        .contains("already exist"));
    let rule = json!({"name": "Insurer", "conditions": [{"field": "vendor", "vendor_id": "v"}],
        "tags": [], "shares": saved.id});
    let rule = serde_json::from_value(rule).unwrap();
    rules::create_rule(&mut setup.state, ORG, rule).unwrap();
    let refresh = |setup: &mut Setup| {
        rules::refresh(&mut setup.state, 0, &|| crate::pdf_text::PdfText::Pending);
    };
    refresh(&mut setup);
    assert_eq!(setup.totals(), ["60.00", "40.00"]);
    assert!(delete(&mut setup.state, ORG, &saved.id)
        .unwrap_err()
        .contains("Insurer"));

    setup.save(Some(&saved.id), ["10", "90"]).unwrap();
    refresh(&mut setup);
    assert_eq!(setup.totals(), ["60.00", "40.00"]);
    setup.state.documents[0].status = DocStatus::Pending;
    refresh(&mut setup);
    assert_eq!(setup.totals(), ["10.00", "90.00"]);

    // A person's choice wins, and resetting the group brings the rule back.
    let [_, second] = setup.houses.clone();
    let group = setup.group.clone();
    setup.change(|c, _, d| c.assign(d, &second)).unwrap();
    refresh(&mut setup);
    assert_eq!(setup.names(), ["B"]);
    setup.change(|c, _, d| c.reset_group(d, &group)).unwrap();
    assert_eq!(setup.totals(), ["10.00", "90.00"]);
    setup.change(|c, _, d| c.clear_group(d, &group)).unwrap();
    assert!(setup.names().is_empty());
}

#[test]
fn the_net_amount_is_only_shown_if_it_is_known() {
    let mut setup = setup();
    setup.divide(ShareBasis::Percent, ["50", "50"]).unwrap();
    let nets = |setup: &Setup| {
        let shown = describe(Catalog::of(&setup.state), &setup.state.documents[0]).unwrap();
        [0, 1].map(|index| shown["parts"][index]["net"].clone())
    };
    // Without a tax breakdown, the total can contain taxes.
    assert_eq!(nets(&setup), [Value::Null, Value::Null]);
    let details = json!({"fields": {"subtotal": "80"}});
    setup.state.documents[0].invoice_details = serde_json::from_value(details).unwrap();
    assert_eq!(nets(&setup), [json!("40.00"), json!("40.00")]);
}

#[test]
fn a_bulk_change_tells_which_divisions_end() {
    let mut setup = setup();
    setup.divide(ShareBasis::Percent, ["50", "50"]).unwrap();
    let [first, _] = setup.houses.clone();
    let plan = |setup: &Setup, change: Value| {
        let change = serde_json::from_value(change).unwrap();
        crate::tags::plan_bulk(&setup.state, ORG, &["doc".into()], &change).unwrap()
    };
    let add = json!({"add": [first]});
    let report = plan(&setup, add.clone()).report;
    assert_eq!(
        (&report["undivided"], &report["changed"]),
        (&json!(1), &json!(1))
    );
    assert_eq!(report["added"][0]["already"], 0);
    let report = plan(&setup, json!({"remove": [first]})).report;
    assert_eq!(
        (&report["still_divided"], &report["changed"]),
        (&json!(1), &json!(0))
    );
    plan(&setup, add).apply(&mut setup.state);
    assert_eq!(setup.names(), ["A"]);
}

#[test]
fn an_ignored_invoice_does_not_keep_a_tag() {
    for group in [false, true] {
        let mut setup = setup();
        setup.divide(ShareBasis::Percent, ["50", "50"]).unwrap();
        setup.state.documents[0].status = DocStatus::Ignored;
        if group {
            let id = setup.group.clone();
            crate::tags::delete_group(&mut setup.state, &id).unwrap();
        } else {
            let id = setup.houses[0].clone();
            crate::tags::delete_tag(&mut setup.state, &id).unwrap();
        }
        assert!(setup.state.documents[0].tags.shares.is_none());
    }
}

#[test]
fn an_unread_page_can_take_the_whole_invoice_to_one_part() {
    let mut setup = setup();
    let saved = setup.save(None, ["60", "40"]).unwrap();
    let [first, _] = setup.houses.clone();
    for rule in [
        json!({"name": "Text", "conditions": [{"field": "pdf_contains", "text": "House A"}], "tags": [first]}),
        json!({"name": "Insurer", "conditions": [{"field": "vendor", "vendor_id": "v"}], "tags": [], "shares": saved.id}),
    ] {
        rules::create_rule(&mut setup.state, ORG, serde_json::from_value(rule).unwrap()).unwrap();
    }
    setup.state.documents[0].status = DocStatus::Pending;
    let text = || partly_read();
    rules::refresh(&mut setup.state, 0, &text);
    assert_eq!(setup.totals(), ["60.00", "40.00"]);
    let possible = rules::possible_tags(&setup.state, &setup.state.documents[0], &text);
    assert_eq!(possible, [first]);
}

fn partly_read() -> crate::pdf_text::PdfText {
    crate::pdf_text::PdfText::Read(crate::pdf_text::Extraction {
        status: crate::pdf_text::TextStatus::Partial,
        text: "Insurance".into(),
        pages: 2,
        ocr_pages: 0,
        ocr_text_pages: Vec::new(),
        e_invoice: None,
        unread_pages: 1,
        missing_tool: false,
        error: None,
    })
}
