use super::*;

fn day(text: &str) -> NaiveDate {
    text.parse().unwrap()
}

fn transfer(iban: &str) -> Transfer {
    Transfer {
        payee: "Müller & Söhne <GmbH>".into(),
        iban: iban.into(),
        bic: None,
        amount: "97.00".into(),
        reference: None,
        remittance: None,
    }
}

fn payment(number: &str, transfer: Transfer) -> Payment {
    Payment {
        document: number.into(),
        vendor: "Müller".into(),
        number: number.into(),
        transfer: prepare(transfer, number).unwrap(),
        discount: false,
    }
}

fn file(version: Version) -> PaymentFile {
    let with_reference = |iban: &str, reference: &str| Transfer {
        reference: Some(reference.into()),
        bic: Some("COBADEFFXXX".into()),
        ..transfer(iban)
    };
    PaymentFile {
        id: "0123456789abcdef0123456789abcdef".into(),
        org_id: "o".into(),
        created_at: Utc::now(),
        written_at: "2027-01-04T09:30:00".parse().unwrap(),
        created_by: String::new(),
        account: Account {
            iban: "AT611904300234573201".into(),
            holder: "Kraftwerk Ö & Co".into(),
            version,
        },
        execute_on: day("2027-01-05"),
        payments: vec![
            payment("RE #1", transfer("DE89370400440532013000")),
            payment("2", with_reference("AT483200000012345864", "123456789012")),
            payment(
                "3",
                with_reference("DE89370400440532013000", "RF18539007547034"),
            ),
            payment("4", with_reference("DE89370400440532013000", "KD-77")),
        ],
        taken_back_at: None,
    }
}

/// The schemas in tests/fixtures/sepa are those of ISO 20022.
#[test]
fn the_file_follows_the_official_schema() {
    let xmllint = |args: &[&str]| std::process::Command::new("xmllint").args(args).output();
    if xmllint(&["--version"]).is_err() {
        // The CI job for Linux installs it.
        let required = cfg!(target_os = "linux") && std::env::var_os("CI").is_some();
        assert!(!required, "xmllint is missing");
        eprintln!("Skipped, because xmllint is missing");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    for version in [Version::V09, Version::V03] {
        let path = dir.path().join("file.xml");
        let check = |xml: String| {
            std::fs::write(&path, xml).unwrap();
            let schema = format!(
                "{}/tests/fixtures/sepa/{}.xsd",
                env!("CARGO_MANIFEST_DIR"),
                version.name()
            );
            let path = path.to_str().unwrap();
            xmllint(&["--noout", "--nonet", "--schema", &schema, path]).unwrap()
        };
        let result = check(file(version).xml());
        let message = String::from_utf8_lossy(&result.stderr);
        assert!(result.status.success(), "{message}");
        // The check itself works.
        let wrong = file(version).xml().replace("SLEV", "NONE");
        assert!(!check(wrong).status.success());
    }
}

#[test]
fn the_file_has_what_the_bank_needs() {
    let xml = file(Version::V09).xml();
    for part in [
        "<MsgId>0123456789abcdef0123456789abcdef</MsgId>",
        "<NbOfTxs>4</NbOfTxs>",
        "<CtrlSum>388.00</CtrlSum>",
        "<Nm>Kraftwerk Oe + Co</Nm>",
        "<ReqdExctnDt><Dt>2027-01-05</Dt></ReqdExctnDt>",
        "<Nm>Mueller + Soehne GmbH</Nm>",
        "<Ustrd>RE 1</Ustrd>",
        "<Cd>SCOR</Cd></CdOrPrtry></Tp><Ref>123456789012</Ref>",
        "<Ref>RF18539007547034</Ref>",
        // Only Austrian banks know a reference without a check digit.
        "<Ustrd>KD-77</Ustrd>",
        "<EndToEndId>0123456789abcdef01234567-4</EndToEndId>",
        "<BICFI>COBADEFFXXX</BICFI>",
    ] {
        assert!(xml.contains(part), "{part}\n{xml}");
    }
    assert!(file(Version::V03)
        .xml()
        .contains("<ReqdExctnDt>2027-01-05</ReqdExctnDt>"));
}

#[test]
fn texts_only_change_if_they_keep_their_meaning() {
    assert_eq!(plain("Café “Zoë” – Łódź").unwrap(), "Cafe 'Zoe' - Lodz");
    assert_eq!(plain("Пример"), None);
    assert_eq!(plain("Mu\u{308}ller Cafe\u{301}").unwrap(), "Mueller Cafe");
    assert_eq!(plain(" \n "), None);
    let with = |change: fn(&mut Transfer)| {
        let mut transfer = transfer("DE89370400440532013000");
        change(&mut transfer);
        prepare(transfer, "")
    };
    assert_eq!(with(|_| {}).unwrap().remittance, None);
    assert!(with(|t| t.payee = "Пример".into()).is_err());
    assert!(with(|t| t.payee = "Ü".repeat(36)).is_err());
    assert!(with(|t| t.reference = Some("12#3".into())).is_err());
    assert!(with(|t| t.reference = Some("12//3".into())).is_err());
    assert!(with(|t| t.remittance = Some("Ü".repeat(71))).is_err());
    let text = with(|t| t.remittance = Some("Rechnung #7, Kunde Ü".into()));
    assert_eq!(text.unwrap().remittance.unwrap(), "Rechnung 7, Kunde Ue");
}

#[test]
fn banks_do_not_work_on_every_day() {
    let today = day("2027-01-02");
    assert_eq!(next_banking_day(today), day("2027-01-04"));
    for closed in ["2027-01-01", "2027-03-26", "2027-03-29", "2028-05-01"] {
        assert!(!banking_day(day(closed)), "{closed}");
    }
    assert!(banking_day(day("2027-01-06")));
    assert_eq!(easter(2025), day("2025-04-20"));
    assert!(check_day(day("2027-01-04"), today).is_ok());
    for wrong in ["2027-01-01", "2027-01-09", "2027-06-01"] {
        assert!(check_day(day(wrong), today).is_err(), "{wrong}");
    }
}

#[test]
fn a_second_copy_of_an_invoice_is_the_same_payment() {
    let first = payment("RE-2027/1", transfer("DE89370400440532013000"));
    let mut copy = payment("re 2027 1", transfer("DE89370400440532013000"));
    assert!(same(&first, &copy));
    copy.transfer.iban = "AT611904300234573201".into();
    assert!(!same(&first, &copy));
    copy.document = first.document.clone();
    assert!(same(&first, &copy));
}

#[test]
fn only_valid_accounts_are_saved() {
    let account = |iban: &str, holder: &str| Account {
        iban: iban.into(),
        holder: holder.into(),
        version: Version::V09,
    };
    let good = account("at61 1904 3002 3457 3201", " Kraftwerk  GmbH ");
    let saved = accounts(vec![good.clone()]).unwrap();
    assert_eq!(saved[0].iban, "AT611904300234573201");
    assert_eq!(saved[0].holder, "Kraftwerk GmbH");
    assert!(accounts(vec![good.clone(), good]).is_err());
    assert!(accounts(vec![account("AT61", "X")]).is_err());
    assert!(accounts(vec![account("AT611904300234573201", " ")]).is_err());
}

#[test]
fn amounts_are_exact() {
    assert_eq!(cents("1234.5"), Some(123_450));
    assert_eq!(cents("0.005"), None);
    assert_eq!(amount(7), "0.07");
}

#[test]
fn a_bic_that_the_format_refuses_is_named() {
    let with = |bic: &str| {
        let bic = Some(bic.into());
        prepare(
            Transfer {
                bic,
                ..transfer("DE89370400440532013000")
            },
            "1",
        )
    };
    assert!(with("COBADEFFXXX").is_ok() && with("COBADEFF").is_ok());
    for wrong in ["COBADE0FXXX", "COBADE1F", "COBADEFO"] {
        assert!(with(wrong).unwrap_err().contains("BIC"), "{wrong}");
    }
}
