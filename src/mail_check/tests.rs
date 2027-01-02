use super::*;

pub(crate) fn read(text: &str) -> Extraction {
    Extraction {
        status: TextStatus::Extracted,
        text: text.replace("=== page ===\n", "\u{c}"),
        pages: 1,
        ocr_pages: 0,
        ocr_text_pages: Vec::new(),
        e_invoice: None,
        unread_pages: 0,
        missing_tool: false,
        error: None,
    }
}

/// Invented documents in the wording of real ones. A missed invoice is worse than an extra
/// document in the Inbox, so both kinds of mistakes are counted separately.
#[test]
fn sample_documents_are_judged() {
    let (mut missed, mut accepted, mut other, mut samples) = (vec![], vec![], vec![], 0);
    for entry in std::fs::read_dir("tests/fixtures/mail-check").unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
        let (expected, _) = name.split_once("__").unwrap();
        let (verdict, reason) = judge(&read(&std::fs::read_to_string(&path).unwrap()), "", "");
        samples += 1;
        assert!(!reason.is_empty(), "{name} has no reason");
        let found = serde_json::to_value(verdict).unwrap();
        let line = format!("{name}: {verdict:?}, {reason}");
        match (expected, verdict) {
            (expected, _) if found == expected => {}
            ("invoice", Verdict::NotInvoice) => missed.push(line),
            (_, Verdict::Invoice) => accepted.push(line),
            _ => other.push(line),
        }
    }
    assert!(samples > 30);
    assert!(
        missed.is_empty() && accepted.is_empty() && other.is_empty(),
        "Missed invoices: {missed:#?}\nWrongly taken as invoices: {accepted:#?}\nOther: {other:#?}"
    );
}

/// Headings and the lines around them in every order. A single sample cannot show that a line
/// which is harmless in one place misleads the check in another.
#[test]
fn combinations_of_headings_and_other_lines() {
    let total = "Gesamtbetrag   119,00 EUR";
    let invoices = [
        "Rechnung",
        "INVOICE",
        "Rechnung Nr. 4711",
        "Rechnung: 4711",
        "Rechnung 4711 vom 01.10.2026",
        "Rechnung Oktober 2026",
        "Musterfirma GmbH      Rechnung",
        "Rechnung 4711 Seite 1 von 2",
        "Rechnungsnummer: 4711",
        "Stromrechnung",
        "Tax Invoice",
        "Gutschrift",
    ];
    let references = [
        "Bestellung 4711",
        "Bestellung: 4711",
        "Purchase Order   4500012345",
        "Angebot Nr. 12",
        "Lieferschein 881 vom 30.11.2026",
        "Auftragsbestätigung: 881",
        "Zahlungsart   Lastschrift",
        "Zahlungsart: Rechnung",
        "SEPA-Lastschrift",
        "Payment received",
        "Zahlungsbedingungen: 14 Tage",
        "www.example.com   AGB   Impressum",
        "Kundennummer   12",
    ];
    let notices = [
        "Mahnung",
        "2. Mahnung",
        "Letzte Mahnung",
        "Zahlungserinnerung",
        "Zahlungserinnerung Nr. 5",
        "Payment reminder",
        "Zahlungsavis",
        "Remittance Advice",
        "Zahlungsbestätigung",
        "Payment confirmation",
        "Ankündigung SEPA-Lastschrift",
        "Kontoauszug",
        "Statement of Account",
    ];
    let listed = [
        "Rechnung 4711   01.10.2026   119,00",
        "Rechnung   Datum   Betrag",
        "Rechnung Nr. 4711",
        "Rechnung: 4711",
        "Rechnungsnummer: 4711",
        "Invoice number: 4711",
        "zu Rechnung 4711",
    ];
    let verdict = |lines: [&str; 3]| judge(&read(&lines.join("\n")), "", "").0;
    let mut wrong = Vec::new();
    for invoice in invoices {
        for reference in references {
            for lines in [[invoice, reference, total], [reference, invoice, total]] {
                if verdict(lines) == Verdict::NotInvoice {
                    wrong.push(format!("missed: {lines:?}"));
                }
            }
        }
    }
    for notice in notices {
        for line in listed {
            for lines in [
                [notice, line, total],
                [line, notice, total],
                [line, total, notice],
            ] {
                if verdict(lines) == Verdict::Invoice {
                    wrong.push(format!("accepted: {lines:?}"));
                }
            }
        }
    }
    // Lines above a notice must not hide it.
    for notice in notices {
        for above in [
            "Betreff:",
            "Zahlungsart: Überweisung",
            "Bestellung 881",
            "Zahlungsbedingungen",
        ] {
            for line in listed {
                let one = format!("{above}   {notice}");
                for text in [
                    format!("{above}\n{notice}\n{line}\n{total}"),
                    format!("{one}\n{line}\n{total}"),
                ] {
                    if judge(&read(&text), "", "").0 == Verdict::Invoice {
                        wrong.push(format!("accepted: {text:?}"));
                    }
                }
            }
        }
    }
    // Ordinary invoices are recognised, so that Auto Accept stays useful.
    for invoice in [
        "Rechnung",
        "TAX INVOICE",
        "Invoice",
        "Rechnung Nr. 4711",
        "Rechnung vom 01.10.2026",
    ] {
        for reference in references {
            for total in [
                total,
                "Total due   120.00 GBP",
                "Total Amount Due   $1,119.00 USD",
                "Total payable   119.00",
                "Gesamtbetrag (brutto) in EUR   119,00",
            ] {
                let text = format!("{invoice}\nRechnungsnummer: 4711\n{reference}\n{total}");
                if judge(&read(&text), "", "").0 != Verdict::Invoice {
                    wrong.push(format!("not recognised: {text:?}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn unreadable_text_is_never_called_not_an_invoice() {
    for status in [
        TextStatus::Empty,
        TextStatus::Failed,
        TextStatus::Unavailable,
        TextStatus::Partial,
    ] {
        let text = Extraction {
            status,
            unread_pages: 1,
            ..read("")
        };
        let (verdict, reason) = judge(&text, "AGB.pdf", "Allgemeine Geschäftsbedingungen");
        assert_eq!(verdict, Verdict::Uncertain, "{status:?}");
        assert!(!reason.is_empty());
    }
    // A page that could not be read may be the invoice.
    let text = Extraction {
        status: TextStatus::Partial,
        unread_pages: 1,
        ..read("Allgemeine Geschäftsbedingungen\n1. Geltungsbereich")
    };
    assert_eq!(judge(&text, "", "").0, Verdict::Uncertain);
    // The missing first page may say what the numbers on the second one are about.
    for page in [
        "\u{c}Rechnungsnummer: 12\nGesamtbetrag 5,00 EUR",
        "\u{c}Rechnung\nRechnungsnummer: 12\nGesamtbetrag 5,00 EUR",
    ] {
        let text = Extraction {
            text: page.into(),
            ..text.clone()
        };
        assert_eq!(judge(&text, "", "").0, Verdict::Uncertain, "{page}");
    }
}

#[test]
fn a_file_name_that_says_invoice_keeps_the_document_in_review() {
    let order = read("Order confirmation\nTotal 5.00 EUR");
    assert_eq!(judge(&order, "order.pdf", "").0, Verdict::NotInvoice);
    assert_eq!(judge(&order, "Invoice.pdf", "").0, Verdict::Uncertain);
}

#[test]
fn odd_lines_do_not_stop_the_check() {
    for line in [600, 499, 500, 501].map(|width| " ".repeat(width) + "Seite 1") {
        let text = format!("Rechnung\n{line}\nRechnungsnummer: 4711\nGesamtbetrag 5,00 EUR");
        assert_eq!(judge(&read(&text), "", "").0, Verdict::Invoice);
    }
    for text in [
        "\t\t",
        "\u{a0}\u{a0}",
        "\u{c}\u{c}",
        "ä".repeat(600).as_str(),
        "\u{200b}",
        "\r\n:\r\n#",
    ] {
        assert_ne!(judge(&read(text), "ä", "ß").0, Verdict::Invoice);
    }
}

#[test]
fn a_huge_line_does_not_hold_up_the_other_documents() {
    for line in [
        "Rechnungsnummer ".repeat(60_000),
        "a ".repeat(400_000),
        "1,0 ".repeat(200_000),
    ] {
        let start = std::time::Instant::now();
        judge(&read(&line), "", "");
        assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
    }
}

#[test]
fn the_file_name_and_the_subject_only_add_to_the_text() {
    let verdict = |text: &str, file: &str, subject: &str| judge(&read(text), file, subject).0;
    let plain = "Musterfirma\nLeistung im November\n";
    // Neither can make an invoice of a document that prints nothing of one.
    assert_eq!(
        verdict(plain, "Rechnung.pdf", "Ihre Rechnung"),
        Verdict::Uncertain
    );
    let numbered = "Musterfirma\nRechnungsnummer: 12\n";
    assert_eq!(verdict(numbered, "scan.pdf", ""), Verdict::Uncertain);
    assert_eq!(verdict(numbered, "Rechnung_12.pdf", ""), Verdict::Invoice);
    assert_eq!(
        verdict(numbered, "scan.pdf", "Ihre Rechnung 12"),
        Verdict::Invoice
    );
    assert_eq!(
        verdict(numbered, "scan.pdf", "Mahnung zu Rechnung 12"),
        Verdict::Uncertain
    );
    // The subject belongs to all attachments, the file name to one.
    let terms = "Bedingungen der Muster GmbH\n1. Geltungsbereich\n";
    assert_eq!(verdict(terms, "AGB_2026.pdf", ""), Verdict::NotInvoice);
    assert_eq!(verdict(terms, "scan.pdf", "Unsere AGB"), Verdict::Uncertain);
    // The text wins over the names.
    let invoice = "Rechnung\nRechnungsnummer: 12\nGesamtbetrag 5,00 EUR\n";
    assert_eq!(
        verdict(invoice, "AGB.pdf", "Unser Angebot"),
        Verdict::Invoice
    );
    // An invoice that comes with a reminder is usually a copy.
    assert_eq!(verdict(invoice, "scan.pdf", "Mahnung"), Verdict::Uncertain);
    assert_eq!(verdict(invoice, "Mahnung_12.pdf", ""), Verdict::Uncertain);
    let unnumbered = "Rechnung\nGesamtbetrag 5,00 EUR\n";
    assert_eq!(
        verdict(unnumbered, "Auftragsbestaetigung.pdf", ""),
        Verdict::Uncertain
    );
}

/// Accountants send these with names that say more than the text.
#[test]
fn a_payroll_document_or_an_accounting_report_is_known_by_its_file_name() {
    let verdict = |text: &str, file: &str| judge(&read(text), file, "").0;
    let table = "Muster GmbH\nMax Muster   1.980,55\nSumme   1.980,55\n";
    for file in [
        "Auszahlungsjournal_2026_12_1234.pdf",
        "Lohnset_2026_12_1234.pdf",
        "112026_Auswertungen .pdf",
        "Lohnabrechnung_12.pdf",
        "Gehaltszettel-2026-12.pdf",
        "Lohn- und Gehaltsabrechnung.pdf",
        "payslip_2026-12.pdf",
        "BWA_11_2026.pdf",
        "Saldenliste 2026-11.pdf",
        "Gewinn- und Verlustrechnung 2026.pdf",
        "Kurzfristige Erfolgsrechnung.pdf",
    ] {
        assert_eq!(verdict(table, file), Verdict::NotInvoice, "{file}");
        // A printed invoice number leaves the decision to a person.
        let numbered = format!("Rechnungsnummer: 12\n{table}");
        assert_eq!(verdict(&numbered, file), Verdict::Uncertain, "{file}");
        // The text wins over the name.
        let invoice = format!("Honorarnote\n{numbered}");
        assert_eq!(verdict(&invoice, file), Verdict::Invoice, "{file}");
        let unread = Extraction {
            unread_pages: 1,
            ..read(table)
        };
        assert_eq!(judge(&unread, file, "").0, Verdict::Uncertain, "{file}");
    }
    for file in [
        "Rechnung_Lohnabrechnung_12.pdf",
        "Honorarnote Saldenliste 2026-11.pdf",
        "Steuerberaterrechnung BWA.pdf",
        "Salden.pdf",
        "Lohner GmbH 12.pdf",
        "Auswertungsgerät 12.pdf",
    ] {
        assert_eq!(verdict(table, file), Verdict::Uncertain, "{file}");
    }
}

/// An accountant's invoice names the same things as the documents it is for.
#[test]
fn an_invoice_for_payroll_or_accounting_is_not_hidden() {
    let verdict = |text: &str, file: &str, subject: &str| judge(&read(text), file, subject).0;
    let invoice = "Rechnung\nRechnungsnummer: 12\nGesamtbetrag   240,00 EUR\n";
    // A reminder comes first, whatever else the name says.
    for (file, subject) in [
        ("scan.pdf", "Mahnung Lohnabrechnung November 2026"),
        ("scan.pdf", "Zahlungserinnerung - Lohnabrechnung 11/2026"),
        ("Mahnung_BWA_11.pdf", ""),
    ] {
        assert_eq!(
            verdict(invoice, file, subject),
            Verdict::Uncertain,
            "{file} {subject}"
        );
    }
    // Neither a number with another label nor the lack of a heading hides it.
    let other = "Kanzlei Muster\nATU12345678\nBelegnummer 2026-118\nGesamtbetrag   240,00 EUR\nIBAN AT61 1904 3002 3457 3201\n";
    for file in [
        "RE-2026-118_Lohnabrechnung.pdf",
        "Honorar_Lohnabrechnung_11_2026.pdf",
        "Kostennote_BWA_11_2026.pdf",
    ] {
        assert_eq!(verdict(other, file, ""), Verdict::Uncertain, "{file}");
    }
    // Services in a letterhead are no heading.
    for services in ["Buchhaltung   Lohnabrechnung   Beratung", "Lohnabrechnung"] {
        for invoice in [
            invoice,
            "ATU12345678\nHonorarnote Nr. 2026-118\nGesamtbetrag   240,00 EUR\n",
        ] {
            let text = format!("Kanzlei Muster\n{services}\n{invoice}");
            assert_eq!(verdict(&text, "", ""), Verdict::Invoice, "{text}");
        }
        let text = format!("{services}\n{other}");
        assert_eq!(verdict(&text, "", ""), Verdict::Uncertain, "{text}");
    }
}

/// "Verrechnung" and some reports only end like an invoice. An accountant can also bill for payroll.
#[test]
fn words_that_end_like_an_invoice_are_none() {
    let verdict = |text: &str, file: &str| judge(&read(text), file, "").0;
    for (title, expected) in [
        ("Lohnverrechnung November 2026", Verdict::Uncertain),
        ("Gehaltsverrechnung 11/2026", Verdict::Uncertain),
        ("Personalverrechnung 11/2026", Verdict::Uncertain),
        ("Einnahmenüberschussrechnung 2026", Verdict::NotInvoice),
        ("Einnahmen-Überschuss-Rechnung 2026", Verdict::NotInvoice),
    ] {
        let text = format!("Muster GmbH\n{title}\nSumme   1.980,55\n");
        assert_eq!(verdict(&text, ""), expected, "{title}");
    }
    let numbered = "Muster GmbH\nRechnungsnummer: 12\n";
    assert_eq!(
        verdict(numbered, "Lohnverrechnung_11.pdf"),
        Verdict::Uncertain
    );
}

/// The title of a report or a payslip is more than the service in a letterhead.
#[test]
fn a_dated_title_above_an_invoice_is_no_letterhead() {
    let verdict = |text: &str, file: &str| judge(&read(text), file, "").0;
    let table = "Rechnungsnummer   Betrag\n4711   119,00\nRechnung   119,00 S\nSumme   119,00\n";
    for text in [
        format!("Muster GmbH\nKontoblatt 4400 November 2026\n{table}"),
        format!("Muster GmbH\nATU12345678\nBuchungsjournal 11/2026\n{table}"),
        format!("Muster GmbH   Buchungsjournal   November 2026\n{table}"),
        "Lohnabrechnung\nMax Muster\n=== page ===\nRechnung\nRechnungsnummer: 12\nGesamtbetrag   240,00 EUR\n".into(),
    ] {
        assert_eq!(verdict(&text, "scan.pdf"), Verdict::Uncertain, "{text}");
    }
    // An invoice can say that it is for payroll.
    for text in [
        "Honorarnote Nr. 2026-118 für Lohnverrechnung November 2026\nGesamtbetrag   240,00 EUR\n",
        "Lohnabrechnung\nATU12345678\nRechnung 2026-118 für Personalverrechnung November 2026\nGesamtbetrag   240,00 EUR\n",
    ] {
        assert_eq!(verdict(text, "Lohnabrechnung_11_2026.pdf"), Verdict::Invoice, "{text}");
    }
}

pub(crate) mod intake {
    use super::*;
    use crate::model::{Integration, Vendor};
    use crate::runner::{App, ExportJob};
    use axum::http::{Request, StatusCode};
    use serde_json::{json, Value};
    use std::sync::Arc;
    use tower::ServiceExt;

    pub(crate) const INVOICE: &str =
        "Rechnung\nRechnungsnummer: 12\nRechnungsdatum: 01.12.2026\nGesamtbetrag 5,00 EUR\n";
    const TERMS: &str = "Allgemeine Geschäftsbedingungen\n1. Geltungsbereich\n";
    const CONFIRMATION: &str = "Auftragsbestätigung\nGesamtbetrag 5,00 EUR\n";

    pub(crate) struct Mail {
        pub app: Arc<App>,
        jobs: tokio::sync::mpsc::UnboundedReceiver<ExportJob>,
        pub integration: Integration,
        _directory: tempfile::TempDir,
    }

    impl Mail {
        /// A mailbox with a vendor whose emails are treated as `acceptance` says.
        pub(crate) fn new(acceptance: Acceptance) -> Self {
            let directory = tempfile::tempdir().unwrap();
            let store = Arc::new(crate::store::Store::open(directory.path()).unwrap());
            let (app, jobs) = App::new(store.clone(), true);
            let org = store.org("").id;
            store.update(|state| {
                state.vendors.push(Vendor {
                    id: "acme".into(),
                    domains: vec!["example.com".into()],
                    sender_addresses: vec!["billing@example.com".into()],
                    usual_payment: Some(crate::invoice_details::PaymentMethod::Transfer),
                    acceptance,
                    ..Vendor::new(&org, "Acme")
                });
            });
            let integration = serde_json::from_value(json!({
                "id": "mail", "org_id": org, "kind": "email", "name": "Mail",
                "created_at": "2026-12-01T00:00:00Z"
            }))
            .unwrap();
            Self {
                app,
                jobs,
                integration,
                _directory: directory,
            }
        }

        /// One email with these attachments. The PDFs hold the name, so each one is different.
        pub(crate) fn receive(&self, names: &[&str]) {
            let parts: String = names
                .iter()
                .map(|name| {
                    format!(
                        "--B\r\nContent-Type: application/pdf\r\n\
                         Content-Disposition: attachment; filename=\"{name}\"\r\n\r\n%PDF-1.7 {name}\r\n"
                    )
                })
                .collect();
            let raw = format!(
                "From: billing@example.com\r\nSubject: Hello\r\n\
                 Date: Tue, 01 Dec 2026 10:00:00 +0000\r\nMIME-Version: 1.0\r\n\
                 Content-Type: multipart/mixed; boundary=B\r\n\r\n{parts}--B--\r\n"
            );
            crate::email::save_message(&self.app, &self.integration, raw.as_bytes(), "run");
        }

        /// One email with these files, as their type and bytes say.
        fn receive_files(&self, files: &[(&str, &str, &[u8])]) {
            use base64::Engine;
            let parts: String = files
                .iter()
                .map(|(name, kind, bytes)| {
                    let bytes = base64::engine::general_purpose::STANDARD.encode(bytes);
                    format!(
                        "--B\r\nContent-Type: {kind}\r\nContent-Transfer-Encoding: base64\r\n\
                         Content-Disposition: attachment; filename=\"{name}\"\r\n\r\n{bytes}\r\n"
                    )
                })
                .collect();
            let raw = format!(
                "From: billing@example.com\r\nSubject: Hello\r\nMessage-ID: <m@example.com>\r\n\
                 Date: Tue, 01 Dec 2026 10:00:00 +0000\r\nMIME-Version: 1.0\r\n\
                 Content-Type: multipart/mixed; boundary=B\r\n\r\n{parts}--B--\r\n"
            );
            crate::email::save_message(&self.app, &self.integration, raw.as_bytes(), "run");
        }

        fn names(&self) -> Vec<String> {
            self.app.store.read(|state| {
                let docs = state.documents.iter();
                docs.map(|doc| doc.file_name().to_owned()).collect()
            })
        }

        fn sidecar(&self, name: &str) -> bool {
            self.app.store.xml_path(&self.doc(name).pdf_file).is_file()
        }

        pub(crate) fn doc(&self, name: &str) -> Document {
            self.app.store.read(|state| {
                let mut docs = state.documents.iter();
                docs.find(|doc| doc.file_name() == name).unwrap().clone()
            })
        }

        pub(crate) fn check(&self, name: &str) -> MailCheck {
            self.doc(name).email.unwrap().check.unwrap()
        }

        pub(crate) fn save(&self, name: &str, text: Extraction) {
            let doc = self.doc(name);
            let store = &self.app.store;
            store
                .save_text(&doc.org_id, &doc.pdf_sha256, &text)
                .unwrap();
            settle_now(&self.app);
        }

        pub(crate) fn exports(&mut self) -> usize {
            std::iter::from_fn(|| self.jobs.try_recv().ok()).count()
        }

        pub(crate) async fn ask(
            &self,
            method: &str,
            uri: &str,
            body: Value,
        ) -> (StatusCode, Value) {
            let request = Request::builder()
                .method(method)
                .uri(uri)
                .header("x-org", &self.integration.org_id)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap();
            let router = crate::web::router(self.app.clone());
            let response = router.oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
                .await
                .unwrap();
            let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            (status, body)
        }
    }

    #[test]
    fn auto_accept_takes_the_invoice_and_leaves_the_terms() {
        let mut mail = Mail::new(Acceptance::AutoAccepted);
        mail.receive(&["a.pdf", "b.pdf"]);
        for name in ["a.pdf", "b.pdf"] {
            assert_eq!(mail.doc(name).status, DocStatus::Pending);
            assert_eq!(mail.check(name).verdict, Verdict::Waiting);
        }
        assert_eq!(mail.exports(), 0, "Nothing is sent before the check");
        mail.save("a.pdf", read(INVOICE));
        mail.save("b.pdf", read(TERMS));
        assert_eq!(mail.doc("a.pdf").status, DocStatus::Accepted);
        assert_eq!(mail.doc("b.pdf").status, DocStatus::Pending);
        assert_eq!(mail.check("b.pdf").verdict, Verdict::NotInvoice);
        assert!(mail.check("b.pdf").reason.contains("Geschäftsbedingungen"));
        assert_eq!(mail.exports(), 1);
        settle_now(&mail.app);
        assert_eq!(mail.exports(), 0, "An invoice is sent once");
    }

    #[tokio::test]
    async fn auto_accept_does_not_send_a_credit_note_before_the_answer() {
        let mut mail = Mail::new(Acceptance::AutoAccepted);
        mail.receive(&["a.pdf"]);
        let text = INVOICE.replace("Rechnung\n", "Gutschrift\n");
        mail.save("a.pdf", read(&text));
        crate::type_check::settle_now(&mail.app);
        let doc = mail.doc("a.pdf");
        assert_eq!(
            crate::type_check::open(&doc),
            Some(crate::type_check::Open::Question)
        );
        assert_eq!(doc.status, DocStatus::Pending);
        assert!(!mail.check("a.pdf").hold.is_empty());
        let path = format!("/api/documents/{}/type", doc.id);
        let (status, _) = mail.ask("POST", &path, json!({"type": "refund"})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(mail.doc("a.pdf").status, DocStatus::Pending);
        assert_eq!(mail.exports(), 0, "A person accepts it");
    }

    #[tokio::test]
    async fn an_invoice_with_another_iban_waits_for_a_person() {
        const SAVED: &str = "AT61 1904 3002 3457 3201";
        const OTHER: &str = "DE89 3704 0044 0532 0130 00";
        let numbered = |number: &str| INVOICE.replace("nummer: 12", &format!("nummer: {number}"));
        let with =
            |number: &str, ibans: &str| read(&format!("{}\nIBAN: {ibans}\n", numbered(number)));
        let mut mail = Mail::new(Acceptance::AutoAccepted);
        mail.receive(&["first.pdf", "same.pdf", "other.pdf", "both.pdf", "none.pdf"]);
        // Without a saved IBAN, nobody knows whether this one is right.
        mail.save("first.pdf", with("21", OTHER));
        mail.ask("PATCH", "/api/vendors/acme", json!({"iban": SAVED}))
            .await;
        mail.save("same.pdf", with("22", SAVED));
        mail.save("other.pdf", with("23", OTHER));
        mail.save("both.pdf", with("24", &format!("{OTHER}\nIBAN: {SAVED}")));
        mail.save("none.pdf", read(&numbered("25")));
        for name in ["same.pdf", "none.pdf"] {
            assert_eq!(mail.doc(name).status, DocStatus::Accepted, "{name}");
        }
        for name in ["first.pdf", "other.pdf", "both.pdf"] {
            assert_eq!(mail.doc(name).status, DocStatus::Pending, "{name}");
            assert_eq!(mail.check(name).verdict, Verdict::Invoice);
        }
        assert_eq!(mail.exports(), 2);

        // Turning Auto Accept on again does not take it either, also after an older check.
        let auto = json!({"acceptance": "auto_accepted"});
        for known in [true, false] {
            if !known {
                mail.app.store.update(|state| {
                    for email in state.documents.iter_mut().filter_map(|d| d.email.as_mut()) {
                        email.check.as_mut().unwrap().ibans = None;
                    }
                });
            }
            let (_, body) = mail.ask("PATCH", "/api/vendors/acme", auto.clone()).await;
            assert_eq!(
                (&body["accepted"], &body["other_iban"]),
                (&json!(0), &json!(3))
            );
        }
        assert_eq!(mail.exports(), 0);

        // A person updates the vendor, but only if nobody else changed it meanwhile.
        let update = |expected: &str| json!({"other_accounts": [{"iban": OTHER, "bic": ""}], "expected": {"iban": expected}});
        let (status, _) = mail.ask("PATCH", "/api/vendors/acme", update("")).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let saved = SAVED.replace(' ', "");
        let (status, _) = mail.ask("PATCH", "/api/vendors/acme", update(&saved)).await;
        assert_eq!(status, StatusCode::OK);
        let (_, body) = mail.ask("PATCH", "/api/vendors/acme", auto).await;
        assert_eq!(body["accepted"], 3);
        assert_eq!(mail.exports(), 3);
    }

    #[tokio::test]
    async fn auto_accept_waits_for_the_text_to_compare_the_iban() {
        let mut mail = Mail::new(Acceptance::ManualReview);
        let vendor = "/api/vendors/acme";
        let iban = json!({"iban": "AT611904300234573201"});
        mail.ask("PATCH", vendor, iban).await;
        mail.receive(&["later.pdf", "scan.pdf", "terms.pdf", "same.pdf"]);
        let other = format!("{INVOICE}\nIBAN: DE89 3704 0044 0532 0130 00\n");
        // The first reading of the scan finds nothing.
        let unread = Extraction {
            status: TextStatus::Unavailable,
            ..read("")
        };
        mail.save("scan.pdf", unread);
        mail.save(
            "terms.pdf",
            read(&format!("{TERMS}\nDE89370400440532013000")),
        );
        for name in ["later.pdf", "scan.pdf", "same.pdf"] {
            let uri = format!("/api/documents/{}/is-invoice", mail.doc(name).id);
            mail.ask("POST", &uri, json!({})).await;
        }
        mail.save("scan.pdf", read(&other));
        let auto = json!({"acceptance": "auto_accepted"});
        let (_, body) = mail.ask("PATCH", vendor, auto).await;
        assert_eq!(body["accepted"], 0);
        assert_eq!(body["other_iban"], 1, "only the scan, not the terms");
        assert_eq!(body["waiting"], 3);
        mail.save(
            "later.pdf",
            read(&other.replace("nummer: 12", "nummer: 13")),
        );
        mail.save(
            "same.pdf",
            read(&INVOICE.replace("nummer: 12", "nummer: 14")),
        );
        assert_eq!(mail.doc("later.pdf").status, DocStatus::Pending);
        assert!(mail.check("later.pdf").by_person);
        assert_eq!(mail.doc("same.pdf").status, DocStatus::Accepted);
        assert_eq!(mail.exports(), 1);
    }

    #[test]
    fn auto_accept_takes_both_invoices_of_one_email() {
        let mut mail = Mail::new(Acceptance::AutoAccepted);
        mail.receive(&["a.pdf", "b.pdf"]);
        mail.save("a.pdf", read(INVOICE));
        mail.save("b.pdf", read(&INVOICE.replace("nummer: 12", "nummer: 13")));
        assert_eq!(mail.exports(), 2);
    }

    #[test]
    fn auto_accept_leaves_order_confirmations_and_unread_scans() {
        let mut mail = Mail::new(Acceptance::AutoAccepted);
        mail.receive(&["order.pdf", "scan.pdf"]);
        mail.save("order.pdf", read(CONFIRMATION));
        let unread = Extraction {
            status: TextStatus::Unavailable,
            unread_pages: 1,
            missing_tool: true,
            ..read("")
        };
        mail.save("scan.pdf", unread);
        assert_eq!(mail.check("order.pdf").verdict, Verdict::NotInvoice);
        assert_eq!(mail.check("scan.pdf").verdict, Verdict::Uncertain);
        assert_eq!(mail.exports(), 0);
        // Once the text recognition is installed, the scan is checked again.
        mail.save("scan.pdf", read(INVOICE));
        assert_eq!(mail.doc("scan.pdf").status, DocStatus::Accepted);
        assert_eq!(mail.exports(), 1);
    }

    #[test]
    fn manual_review_keeps_invoices_in_the_inbox() {
        let mut mail = Mail::new(Acceptance::ManualReview);
        mail.receive(&["a.pdf"]);
        mail.save("a.pdf", read(INVOICE));
        assert_eq!(mail.doc("a.pdf").status, DocStatus::Pending);
        assert_eq!(mail.check("a.pdf").verdict, Verdict::Invoice);
        assert_eq!(mail.exports(), 0);
    }

    #[tokio::test]
    async fn auto_accept_that_is_turned_off_while_waiting_does_not_accept() {
        let mut mail = Mail::new(Acceptance::AutoAccepted);
        mail.receive(&["a.pdf"]);
        let manual = json!({"acceptance": "manual_review"});
        mail.ask("PATCH", "/api/vendors/acme", manual).await;
        mail.save("a.pdf", read(INVOICE));
        assert_eq!(mail.doc("a.pdf").status, DocStatus::Pending);
        assert_eq!(mail.exports(), 0);
    }

    #[tokio::test]
    async fn enabling_auto_accept_takes_only_what_is_an_invoice() {
        let mut mail = Mail::new(Acceptance::ManualReview);
        mail.receive(&["invoice.pdf", "terms.pdf", "letter.pdf", "later.pdf"]);
        mail.save("invoice.pdf", read(INVOICE));
        mail.save("terms.pdf", read(TERMS));
        mail.save("letter.pdf", read("Guten Tag"));
        let auto = json!({"acceptance": "auto_accepted"});
        let (status, body) = mail.ask("PATCH", "/api/vendors/acme", auto).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["accepted"], 1);
        assert_eq!(mail.exports(), 1);
        assert_eq!(mail.doc("invoice.pdf").status, DocStatus::Accepted);
        for name in ["terms.pdf", "letter.pdf", "later.pdf"] {
            assert_eq!(mail.doc(name).status, DocStatus::Pending, "{name}");
        }
        mail.save(
            "later.pdf",
            read(&INVOICE.replace("nummer: 12", "nummer: 13")),
        );
        assert_eq!(mail.doc("later.pdf").status, DocStatus::Accepted);
        assert_eq!(mail.exports(), 1);
    }

    #[tokio::test]
    async fn auto_accept_waits_for_much_higher_invoices() {
        let mut mail = Mail::new(Acceptance::AutoAccepted);
        let read = |month: u32, total: &str| {
            read(&format!(
                "Rechnung\nRechnungsnummer: {month}7\nRechnungsdatum: 05.{month:02}.2026\n\
                 Gesamtbetrag {total} EUR\n"
            ))
        };
        for month in 1..=5 {
            let name = format!("{month}.pdf");
            mail.receive(&[&name]);
            mail.save(&name, read(month, "50,00"));
            assert_eq!(mail.doc(&name).status, DocStatus::Accepted);
        }
        mail.receive(&["6.pdf"]);
        mail.save("6.pdf", read(6, "90,00"));
        assert_eq!(mail.doc("6.pdf").status, DocStatus::Pending);
        assert_eq!(mail.exports(), 5);
        let (_, docs) = mail.ask("GET", "/api/documents", Value::Null).await;
        let mut docs = docs.as_array().unwrap().iter();
        let doc = docs.find(|doc| doc["status"] == "pending").unwrap();
        assert_eq!(doc["price_notice"]["percent"], 80, "{doc}");

        // Turning Auto Accept on again does not take it either.
        let auto = json!({"acceptance": "auto_accepted"});
        let (_, body) = mail.ask("PATCH", "/api/vendors/acme", auto).await;
        assert_eq!(
            (&body["accepted"], &body["higher_price"]),
            (&json!(0), &json!(1))
        );
        settle_now(&mail.app);
        assert_eq!(mail.doc("6.pdf").status, DocStatus::Pending);
        // While a person corrects it, it is not accepted.
        mail.receive(&["8.pdf"]);
        mail.save("8.pdf", read(8, "500,00"));
        let path = format!("/api/documents/{}", mail.doc("8.pdf").id);
        let (status, _) = mail.ask("PATCH", &path, json!({"amount": 50.0})).await;
        assert_eq!(status, StatusCode::OK);
        settle_now(&mail.app);
        assert_eq!(mail.doc("8.pdf").status, DocStatus::Pending);
        // The reason can end, for example when the service period is read later.
        let off = json!({"price_notice": "off"});
        mail.ask("PATCH", "/api/vendors/acme", off).await;
        settle_now(&mail.app);
        assert_eq!(mail.doc("6.pdf").status, DocStatus::Accepted);
        assert!(!mail.doc("6.pdf").accepted_by_person);
    }

    #[tokio::test]
    async fn a_person_can_say_that_it_is_an_invoice() {
        let mut mail = Mail::new(Acceptance::AutoAccepted);
        mail.receive(&["b.pdf"]);
        let partial = Extraction {
            status: TextStatus::Partial,
            ..read(TERMS)
        };
        mail.save("b.pdf", partial);
        let uri = format!("/api/documents/{}/is-invoice", mail.doc("b.pdf").id);
        let (status, _) = mail.ask("POST", &uri, json!({})).await;
        assert_eq!(status, StatusCode::OK);
        // It moves to the invoices of the Inbox. Accepting it stays a separate step.
        assert_eq!(mail.doc("b.pdf").status, DocStatus::Pending);
        assert_eq!(mail.check("b.pdf").verdict, Verdict::Invoice);
        // A new reading does not overrule the person.
        mail.save("b.pdf", read(TERMS));
        assert_eq!(mail.check("b.pdf").verdict, Verdict::Invoice);
        assert_eq!(mail.exports(), 0);
        let (status, _) = mail
            .ask("POST", "/api/documents/other/is-invoice", json!({}))
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    const CONFIRMED: &str =
        "Muster GmbH\n\nAuftragsbestätigung\n\nRechnungsnummer: 4711\nRechnungsdatum: 01.12.2026\nGesamtbetrag   119,00 EUR\n";
    const REMINDER: &str =
        "Muster GmbH\n\nMahnung\n\nRechnungsnummer: 4711\nGesamtbetrag   119,00 EUR\n";

    impl Mail {
        /// "It is an invoice". Returns whether it is remembered.
        async fn confirm(&self, name: &str) -> bool {
            let uri = format!("/api/documents/{}/is-invoice", self.doc(name).id);
            let (status, body) = self.ask("POST", &uri, json!({})).await;
            assert_eq!(status, StatusCode::OK);
            body["remembered"] == true
        }

        fn arrives(&self, name: &str, text: &str) -> MailCheck {
            self.receive(&[name]);
            self.save(name, read(text));
            self.check(name)
        }
    }

    #[tokio::test]
    async fn a_decision_counts_for_the_next_document_of_the_same_kind() {
        let mut mail = Mail::new(Acceptance::AutoAccepted);
        let first = mail.arrives("AB_1001.pdf", CONFIRMED);
        assert_eq!(
            (first.verdict, first.remembered),
            (Verdict::Uncertain, None)
        );
        assert!(mail.confirm("AB_1001.pdf").await);
        let next = mail.arrives("other name.pdf", &CONFIRMED.replace("4711", "4712"));
        assert_eq!(next.verdict, Verdict::Invoice);
        let words = next.remembered.unwrap();
        assert!(
            words.contains("AB_1001.pdf") && words.contains("same heading"),
            "{words}"
        );
        assert_eq!(mail.doc("other name.pdf").status, DocStatus::Accepted);
        assert_eq!(mail.exports(), 1);
        // Something else on it needs a person again.
        let other = CONFIRMED.replace("Rechnungsnummer: 4711\n", "");
        assert_ne!(mail.arrives("c.pdf", &other).verdict, Verdict::Invoice);
        // So does a page that could not be read.
        mail.receive(&["d.pdf"]);
        let unread = Extraction {
            pages: 2,
            unread_pages: 1,
            ..read(CONFIRMED)
        };
        mail.save("d.pdf", unread);
        assert_eq!(mail.check("d.pdf").verdict, Verdict::Uncertain);
        assert_eq!(mail.exports(), 0);
    }

    #[tokio::test]
    async fn a_reminder_is_never_accepted_because_of_a_decision() {
        let mut mail = Mail::new(Acceptance::AutoAccepted);
        assert_eq!(
            mail.arrives("M-1.pdf", REMINDER).verdict,
            Verdict::NotInvoice
        );
        assert!(mail.confirm("M-1.pdf").await);
        for name in ["Schreiben.pdf", "M-2.pdf"] {
            let next = mail.arrives(name, REMINDER);
            assert_eq!(
                next.verdict,
                Verdict::Uncertain,
                "It moves to the invoices to review"
            );
            assert!(next.reason.contains("Mahnung") && next.remembered.is_some());
            assert_eq!(mail.doc(name).status, DocStatus::Pending);
        }
        // A reminder that is not clear stays a question, however often a person confirms it.
        let unclear = format!("Rechnung 4711\n{REMINDER}");
        assert_eq!(mail.arrives("x.pdf", &unclear).verdict, Verdict::Uncertain);
        mail.confirm("x.pdf").await;
        assert_eq!(mail.arrives("y.pdf", &unclear).verdict, Verdict::Uncertain);
        assert_eq!(mail.exports(), 0);
    }

    #[tokio::test]
    async fn a_letter_about_an_unpaid_invoice_is_not_accepted() {
        let mut mail = Mail::new(Acceptance::AutoAccepted);
        let no_total = "Muster GmbH\n\nRechnung 4711\n\nBitte zahlen Sie 119 Euro.\n";
        assert_eq!(mail.arrives("a.pdf", no_total).verdict, Verdict::Uncertain);
        assert!(mail.confirm("a.pdf").await);
        for (name, line) in [
            ("p1.pdf", "Vielen Dank, Ihre Zahlung ist eingegangen."),
            ("p2.pdf", "Erinnerung: Der Betrag ist noch offen."),
        ] {
            let letter = no_total.replace("Bitte zahlen Sie 119 Euro.", line);
            assert_eq!(mail.arrives(name, &letter).verdict, Verdict::Uncertain);
        }
        let unpaid = "Muster GmbH\n\nRechnung 4711\n\nTrotz unserer Zahlungserinnerung ist \
                      der Betrag offen. Dies ist die 2. Mahnung.\n";
        assert_eq!(mail.arrives("b.pdf", unpaid).verdict, Verdict::Uncertain);
        // The file name alone is not enough for Auto Accept.
        mail.arrives(
            "Kundeninfo_1.pdf",
            "Muster GmbH\n\nGuten Tag, hier ist der Beleg.\n",
        );
        assert!(mail.confirm("Kundeninfo_1.pdf").await);
        let letter = "Muster GmbH\n\nGuten Tag, unsere Preise steigen.\n";
        assert_eq!(
            mail.arrives("Kundeninfo_2.pdf", letter).verdict,
            Verdict::Uncertain
        );
        assert_eq!(mail.exports(), 0);
    }

    #[tokio::test]
    async fn a_decision_does_not_follow_a_document_to_another_vendor() {
        let mail = Mail::new(Acceptance::ManualReview);
        mail.arrives("a.pdf", CONFIRMED);
        mail.confirm("a.pdf").await;
        for name in ["b.pdf", "c.pdf", "d.pdf"] {
            assert_eq!(mail.arrives(name, CONFIRMED).verdict, Verdict::Invoice);
        }
        let (b, c) = (mail.doc("b.pdf").id, mail.doc("c.pdf").id);
        let clear = json!({"action": "clear", "previous_vendor_id": "acme"});
        let uri = format!("/api/documents/{b}/vendor");
        assert_eq!(mail.ask("PATCH", &uri, clear).await.0, StatusCode::OK);
        settle_now(&mail.app);
        assert_eq!(mail.check("b.pdf").verdict, Verdict::Uncertain);
        // Ignored and accepted documents forget it too.
        let d = mail.doc("d.pdf").id;
        for (id, status) in [(&c, "ignored"), (&d, "accepted")] {
            let body = json!({"ids": [id], "status": status});
            mail.ask("POST", "/api/documents/status", body).await;
        }
        let (_, vendors) = mail.ask("GET", "/api/vendors", Value::Null).await;
        let id = vendors[0]["mail_decisions"][0]["id"].as_str().unwrap();
        let uri = format!("/api/vendors/acme/mail-decisions/{id}");
        assert_eq!(
            mail.ask("DELETE", &uri, Value::Null).await.0,
            StatusCode::OK
        );
        let restore = json!({"ids": [c, d], "status": "pending"});
        mail.ask("POST", "/api/documents/status", restore).await;
        settle_now(&mail.app);
        for name in ["c.pdf", "d.pdf"] {
            assert_eq!(mail.check(name).verdict, Verdict::Uncertain, "{name}");
        }
    }

    #[tokio::test]
    async fn a_heading_with_the_month_is_the_same_every_month() {
        let mail = Mail::new(Acceptance::ManualReview);
        let october = "Muster GmbH\n\nBestellbestätigung Oktober 2026\n\nRechnungsnummer: 4711\nGesamtbetrag   119,00 EUR\n";
        mail.arrives("a.pdf", october);
        assert!(mail.confirm("a.pdf").await);
        let november = october.replace("Oktober", "November");
        let next = mail.arrives("b.pdf", &november);
        assert!(next.remembered.is_some(), "{next:?}");
    }

    #[tokio::test]
    async fn the_file_name_without_its_numbers_can_match() {
        let mail = Mail::new(Acceptance::ManualReview);
        mail.arrives("Vertragsinfo_2026-11.pdf", TERMS);
        mail.arrives("Scan 1.pdf", "");
        assert!(mail.confirm("Vertragsinfo_2026-11.pdf").await);
        assert!(
            !mail.confirm("Scan 1.pdf").await,
            "Every scan has this name"
        );
        let privacy = "Datenschutzerklärung\n\nWir speichern Daten.\n";
        let next = mail.arrives("Vertragsinfo_2026-12.pdf", privacy);
        assert_eq!(next.verdict, Verdict::Uncertain);
        assert!(next.remembered.unwrap().contains("same file name"));
        assert_eq!(
            mail.arrives("Info.pdf", privacy).verdict,
            Verdict::NotInvoice
        );
    }

    #[tokio::test]
    async fn a_decision_can_be_seen_and_removed_at_the_vendor() {
        let mail = Mail::new(Acceptance::ManualReview);
        mail.arrives("AB_1.pdf", CONFIRMED);
        mail.confirm("AB_1.pdf").await;
        mail.arrives("AB_2.pdf", CONFIRMED);
        mail.confirm("AB_2.pdf").await;
        let (_, vendors) = mail.ask("GET", "/api/vendors", Value::Null).await;
        let decisions = vendors[0]["mail_decisions"].as_array().unwrap();
        assert_eq!(
            decisions.len(),
            1,
            "The same decision is kept once: {decisions:?}"
        );
        assert_eq!(decisions[0]["document"], "AB_2.pdf");
        assert_eq!(decisions[0]["heading"], "auftragsbestätigung");
        let uri = format!(
            "/api/vendors/acme/mail-decisions/{}",
            decisions[0]["id"].as_str().unwrap()
        );
        assert_eq!(
            mail.arrives("AB_0.pdf", CONFIRMED).verdict,
            Verdict::Invoice
        );
        for expected in [StatusCode::OK, StatusCode::NOT_FOUND] {
            assert_eq!(mail.ask("DELETE", &uri, Value::Null).await.0, expected);
        }
        // What it changed in the Inbox is checked again. What the person said stays.
        settle_now(&mail.app);
        let check = mail.check("AB_0.pdf");
        assert_eq!(
            (check.verdict, check.remembered),
            (Verdict::Uncertain, None)
        );
        assert_eq!(mail.check("AB_1.pdf").verdict, Verdict::Invoice);
        assert_eq!(
            mail.arrives("AB_3.pdf", CONFIRMED).verdict,
            Verdict::Uncertain
        );
    }

    #[tokio::test]
    async fn a_decision_by_a_person_ends_auto_accept() {
        let mut mail = Mail::new(Acceptance::AutoAccepted);
        mail.receive(&["a.pdf", "b.pdf"]);
        let (a, b) = (mail.doc("a.pdf").id, mail.doc("b.pdf").id);
        for status in ["ignored", "pending"] {
            let body = json!({"ids": [a], "status": status});
            mail.ask("POST", "/api/documents/status", body).await;
        }
        let vendor = json!({"action": "select", "previous_vendor_id": "acme", "vendor_id": "acme"});
        let uri = format!("/api/documents/{b}/vendor");
        assert_eq!(mail.ask("PATCH", &uri, vendor).await.0, StatusCode::OK);
        for name in ["a.pdf", "b.pdf"] {
            mail.save(name, read(INVOICE));
            assert_eq!(mail.doc(name).status, DocStatus::Pending, "{name}");
            assert_eq!(mail.check(name).verdict, Verdict::Invoice);
        }
        assert_eq!(mail.exports(), 0);
    }

    #[test]
    fn documents_from_before_the_check_get_a_verdict_but_are_not_accepted() {
        let mut mail = Mail::new(Acceptance::AutoAccepted);
        mail.receive(&["a.pdf"]);
        let forget = |state: &mut State| state.documents[0].email.as_mut().unwrap().check = None;
        mail.app.store.update_documents(forget).unwrap();
        mail.save("a.pdf", read(INVOICE));
        assert_eq!(mail.check("a.pdf").verdict, Verdict::Invoice);
        assert_eq!(mail.doc("a.pdf").status, DocStatus::Pending);
        assert_eq!(mail.exports(), 0);
    }

    const XML: &str = "tests/fixtures/einvoice/ubl-invoice.xml";

    fn with_data(text: &str) -> Extraction {
        Extraction {
            e_invoice: Some(crate::einvoice::Reading::of(&std::fs::read(XML).unwrap())),
            ..read(text)
        }
    }

    #[test]
    fn an_xml_and_its_pdf_become_one_document() {
        let xml = std::fs::read(XML).unwrap();
        for (pdf, name) in [
            ("Rechnung.pdf", "xrechnung.xml"),
            ("a.pdf", "A.XML"),
            ("Rechnung_INV-77.pdf", "data.xml"),
        ] {
            let mail = Mail::new(Acceptance::ManualReview);
            mail.receive_files(&[
                (name, "text/xml", &xml[..]),
                (pdf, "application/pdf", &b"%PDF-1.7"[..]),
            ]);
            assert_eq!(mail.names(), [pdf]);
            assert!(mail.sidecar(pdf));
        }
    }

    #[test]
    fn an_xml_that_does_not_belong_to_a_pdf_is_its_own_document() {
        let xml = std::fs::read(XML).unwrap();
        let mail = Mail::new(Acceptance::ManualReview);
        mail.receive_files(&[
            ("AGB.pdf", "application/pdf", &b"%PDF-1.7"[..]),
            ("xrechnung.xml", "application/xml", &xml[..]),
            ("settings.xml", "text/xml", &b"<settings/>"[..]),
        ]);
        assert_eq!(mail.names(), ["AGB.pdf", "xrechnung.xml"]);
        assert!(!mail.sidecar("AGB.pdf"));
        let preview = mail.app.store.read_pdf(&mail.doc("xrechnung.xml")).unwrap();
        assert!(preview.starts_with(b"%PDF"));
        // The same email again adds nothing.
        mail.receive_files(&[("xrechnung.xml", "application/xml", &xml[..])]);
        assert_eq!(mail.names().len(), 2);
    }

    #[test]
    fn an_old_encoding_survives_the_email() {
        let xml = std::fs::read_to_string(XML).unwrap();
        let xml = xml.replace("UTF-8", "ISO-8859-1");
        let xml = xml.replace("Muster Hosting GmbH", "Müller GmbH");
        let (xml, ..) = encoding_rs::WINDOWS_1252.encode(&xml);
        let mail = Mail::new(Acceptance::ManualReview);
        mail.receive_files(&[
            ("a.pdf", "application/pdf", &b"%PDF-1.7"[..]),
            ("a.xml", "text/xml", &xml[..]),
        ]);
        let kept = std::fs::read(mail.app.store.xml_path(&mail.doc("a.pdf").pdf_file)).unwrap();
        assert_eq!(kept, *xml);
    }

    #[test]
    fn a_broken_xml_is_no_document() {
        let xml = std::fs::read(XML).unwrap();
        let mail = Mail::new(Acceptance::ManualReview);
        mail.receive_files(&[("a.xml", "text/xml", &xml[..xml.len() / 2])]);
        assert!(mail.names().is_empty());
    }

    #[test]
    fn auto_accept_waits_when_a_pdf_shows_the_same_invoice_as_an_xml() {
        let xml = std::fs::read(XML).unwrap();
        let files: [(&str, &str, &[u8]); 3] = [
            ("one.pdf", "application/pdf", b"%PDF-1.7 one"),
            ("two.pdf", "application/pdf", b"%PDF-1.7 two"),
            ("three.xml", "text/xml", &xml[..]),
        ];
        for (text, exported) in [("Rechnung\nRechnungsnummer: INV-77\nRechnungsdatum: 01.12.2026\nGesamtbetrag 120,00 EUR", false), ("Hinweise", true)] {
            let mut mail = Mail::new(Acceptance::AutoAccepted);
            mail.app.store.update(|state| {
                state.vendors[0].profile.iban = "AT611904300234573201".into();
            });
            mail.receive_files(&files);
            mail.save("three.xml", with_data("INV-77 120.00"));
            // The PDFs are not read yet.
            assert_eq!(mail.check("three.xml").verdict, Verdict::Waiting);
            mail.save("one.pdf", read("Something else"));
            mail.save("two.pdf", read(text));
            let check = mail.check("three.xml");
            assert_eq!(check.verdict == Verdict::Invoice, exported, "{check:?}");
            // Either the PDF or the XML, and never both.
            let other = mail.check("two.pdf");
            assert_eq!(mail.exports(), 1, "{check:?} {other:?}");
        }
    }

    #[test]
    fn invoice_data_decides_unless_the_pdf_shows_something_else() {
        let judged = |text: &Extraction| judge(text, "", "").0;
        assert_eq!(judged(&with_data("")), Verdict::Uncertain);
        assert_eq!(
            judged(&with_data("inv 77 ... 120,00 EUR")),
            Verdict::Invoice
        );
        assert_eq!(judged(&with_data("INV-78 120,00")), Verdict::Uncertain);
        assert_eq!(judged(&with_data("INV-77 99,00")), Verdict::Uncertain);
        for name in ["cii-credit-note", "ubl-credit-note"] {
            let xml = std::fs::read(format!("tests/fixtures/einvoice/{name}.xml")).unwrap();
            let mut text = with_data("");
            text.e_invoice = Some(crate::einvoice::Reading::of(&xml));
            let (verdict, reason) = judge(&text, "", "");
            assert_eq!(verdict, Verdict::Uncertain);
            assert!(reason.contains("credit note"));
        }
        // A correction can be sent as an invoice with a negative total.
        let xml = std::fs::read_to_string(XML).unwrap();
        let xml = xml.replace(">120.00<", ">-120.00<");
        let mut text = with_data("INV-77 -120,00");
        text.e_invoice = Some(crate::einvoice::Reading::of(xml.as_bytes()));
        assert_eq!(judged(&text), Verdict::Uncertain);
        // Broken data never leads to an automatic export.
        let mut broken = read("Rechnung Nr. 12\nRechnungsnummer: 12\nGesamtbetrag 120,00 EUR");
        assert_eq!(judged(&broken), Verdict::Invoice);
        broken.e_invoice = Some(crate::einvoice::Reading::Error("cut off".into()));
        assert_eq!(judged(&broken), Verdict::Uncertain);
    }
}
