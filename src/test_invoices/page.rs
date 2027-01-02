//! Draws a test invoice as a PDF. The layouts differ in where things are and how they are labelled,
//! and do not try to be easy to read for BillCraft.
use super::content::{decimal, Country, Invoice, Language, Layout};
use anyhow::{anyhow, Context, Result};
use chrono::{Datelike, NaiveDate};
use krilla::color::rgb;
use krilla::embed::{AssociationKind, EmbeddedFile, MimeType};
use krilla::geom::{PathBuilder, Point, Rect, Transform};
use krilla::metadata::Metadata;
use krilla::page::PageSettings;
use krilla::paint::{Fill, Stroke};
use krilla::surface::Surface;
use krilla::text::{Font, TextDirection};
use krilla::Document;
use ttf_parser::Face;

const FONT: &[u8] = include_bytes!("../../assets/fonts/NotoSans-Regular.ttf");
/// A4.
const PAGE: (f32, f32) = (595.0, 842.0);
const LEFT: f32 = 56.0;
const RIGHT: f32 = 539.0;
const BLACK: Color = (25, 25, 28);
const GREY: Color = (110, 110, 118);
const WHITE: Color = (255, 255, 255);

type Color = (u8, u8, u8);

/// `edition` tells two files with the same invoice apart, and `data` is the e-invoice in the PDF.
pub fn render(invoice: &Invoice, edition: &str, data: Option<String>) -> Result<Vec<u8>> {
    let mut document = Document::new();
    document.set_metadata(
        Metadata::new()
            .title(format!("TEST {}", invoice.number))
            .creator("BillCraft test invoices".into())
            .document_id(format!(
                "{} {} {edition}",
                invoice.supplier.name, invoice.number
            )),
    );
    if let Some(data) = data {
        document.embed_file(EmbeddedFile {
            path: "factur-x.xml".into(),
            mime_type: MimeType::new("text/xml"),
            description: Some("Factur-X invoice".into()),
            association_kind: AssociationKind::Alternative,
            data: data.into_bytes().into(),
            modification_date: None,
            compress: Some(true),
            location: None,
        });
    }
    let settings = PageSettings::from_wh(PAGE.0, PAGE.1).context("Invalid page size")?;
    let mut page = document.start_page_with(settings);
    {
        let mut sheet = Sheet {
            surface: page.surface(),
            font: Font::new(FONT.into(), 0).context("The font is invalid")?,
            face: Face::parse(FONT, 0)?,
            words: Words {
                language: invoice.supplier.language,
            },
        };
        sheet.mark();
        match invoice.supplier.layout {
            Layout::Letter => sheet.letter(invoice),
            Layout::Band => sheet.band(invoice),
            Layout::Bill => sheet.bill(invoice),
            Layout::Plain => sheet.plain(invoice),
            Layout::Unusual => sheet.unusual(invoice),
        }
        sheet.surface.finish();
    }
    page.finish();
    document
        .finish()
        .map_err(|error| anyhow!("Could not create the test invoice: {error:?}"))
}

#[derive(Clone, Copy)]
struct Words {
    language: Language,
}

impl Words {
    fn of(self, german: &'static str, english: &'static str) -> &'static str {
        match self.language {
            Language::German => german,
            Language::English => english,
        }
    }

    fn date(self, date: NaiveDate) -> String {
        match self.language {
            Language::German => date.format("%d.%m.%Y").to_string(),
            Language::English => date.format("%-d %B %Y").to_string(),
        }
    }

    fn month(self, date: NaiveDate) -> String {
        const GERMAN: [&str; 12] = [
            "Januar",
            "Februar",
            "März",
            "April",
            "Mai",
            "Juni",
            "Juli",
            "August",
            "September",
            "Oktober",
            "November",
            "Dezember",
        ];
        match self.language {
            Language::German => {
                format!("{} {}", GERMAN[date.month0() as usize], date.year())
            }
            Language::English => date.format("%B %Y").to_string(),
        }
    }

    /// "1.234,50" or "1,234.50".
    fn number(self, cents: i64) -> String {
        let plain = decimal(cents.abs());
        let (whole, fraction) = plain.split_once('.').expect("two decimals");
        let (group, point) = match self.language {
            Language::German => ('.', ','),
            Language::English => (',', '.'),
        };
        let mut text = String::new();
        for (index, digit) in whole.chars().enumerate() {
            if index > 0 && (whole.len() - index) % 3 == 0 {
                text.push(group);
            }
            text.push(digit);
        }
        let sign = if cents < 0 { "-" } else { "" };
        format!("{sign}{text}{point}{fraction}")
    }
}

/// Four digits at a time.
fn grouped(iban: &str) -> String {
    let mut text = String::new();
    for (index, letter) in iban.chars().enumerate() {
        if index > 0 && index % 4 == 0 {
            text.push(' ');
        }
        text.push(letter);
    }
    text
}

struct Sheet<'a> {
    surface: Surface<'a>,
    font: Font,
    face: Face<'static>,
    words: Words,
}

impl Sheet<'_> {
    fn width(&self, text: &str, size: f32) -> f32 {
        let units: u32 = text
            .chars()
            .map(|letter| {
                let glyph = self.face.glyph_index(letter).unwrap_or_default();
                u32::from(self.face.glyph_hor_advance(glyph).unwrap_or(600))
            })
            .sum();
        units as f32 * size / f32::from(self.face.units_per_em())
    }

    fn color(&mut self, color: Color) {
        self.surface.set_fill(Some(Fill {
            paint: rgb::Color::new(color.0, color.1, color.2).into(),
            ..Default::default()
        }));
    }

    fn draw(&mut self, x: f32, y: f32, size: f32, color: Color, text: &str) {
        self.color(color);
        self.surface.draw_text(
            Point::from_xy(x, y),
            self.font.clone(),
            size,
            text,
            false,
            TextDirection::Auto,
        );
    }

    fn text(&mut self, x: f32, y: f32, text: &str) {
        self.draw(x, y, 9.5, BLACK, text);
    }

    fn small(&mut self, x: f32, y: f32, text: &str) {
        self.draw(x, y, 8.0, GREY, text);
    }

    /// Ends at `x`.
    fn right(&mut self, x: f32, y: f32, size: f32, text: &str) {
        let start = x - self.width(text, size);
        self.draw(start, y, size, BLACK, text);
    }

    fn rule(&mut self, y: f32, left: f32, right: f32) {
        let mut line = PathBuilder::new();
        line.move_to(left, y);
        line.line_to(right, y);
        let Some(line) = line.finish() else { return };
        self.surface.set_fill(None);
        self.surface.set_stroke(Some(Stroke {
            paint: rgb::Color::new(170, 170, 176).into(),
            width: 0.6,
            ..Default::default()
        }));
        self.surface.draw_path(&line);
        self.surface.set_stroke(None);
    }

    fn block(&mut self, x: f32, y: f32, width: f32, height: f32, color: Color) {
        let Some(area) = Rect::from_xywh(x, y, width, height) else {
            return;
        };
        let mut path = PathBuilder::new();
        path.push_rect(area);
        let Some(path) = path.finish() else { return };
        self.color(color);
        self.surface.draw_path(&path);
    }

    /// TEST across the page, below everything else. It consists of shapes, so that it is not part of the text.
    fn mark(&mut self) {
        let angle = Transform::from_rotate_at(-52.0, PAGE.0 / 2.0, PAGE.1 / 2.0);
        self.surface.push_transform(&angle);
        let size = 210.0;
        let x = (PAGE.0 - self.width("TEST", size)) / 2.0;
        self.surface.set_fill(None);
        self.surface.set_stroke(Some(Stroke {
            paint: rgb::Color::new(244, 190, 186).into(),
            width: 1.4,
            ..Default::default()
        }));
        self.outline(x, PAGE.1 / 2.0 + size * 0.35, size);
        self.surface.set_stroke(None);
        self.surface.pop();
        self.color((214, 60, 50));
        self.outline(PAGE.0 / 2.0 - 22.0, 24.0, 18.0);
    }

    fn outline(&mut self, x: f32, y: f32, size: f32) {
        self.surface.draw_text(
            Point::from_xy(x, y),
            self.font.clone(),
            size,
            "TEST",
            true,
            TextDirection::Auto,
        );
    }

    fn recipient(&mut self, x: f32, y: f32) {
        let lines = match self.words.language {
            Language::German => ["Musterkunde GmbH", "Beispielweg 1", "0000 Musterstadt"],
            Language::English => ["Sample Customer Ltd", "1 Example Road", "Sampletown"],
        };
        for (index, line) in lines.iter().enumerate() {
            self.text(x, y + 13.0 * index as f32, line);
        }
    }

    fn vat_label(&self, invoice: &Invoice) -> &'static str {
        match invoice.supplier.country {
            Country::Austria => "UID",
            Country::Germany => "USt-IdNr.",
            Country::Ireland | Country::Britain => "VAT number",
        }
    }

    fn period(&self, invoice: &Invoice) -> Option<String> {
        let (from, through) = invoice.period?;
        let (from, through) = (self.words.date(from), self.words.date(through));
        Some(match self.words.language {
            Language::German => format!("{from} bis {through}"),
            Language::English => format!("{from} to {through}"),
        })
    }

    fn tax_name(&self, rate: i64) -> String {
        format!("{rate} % {}", self.words.of("USt", "VAT"))
    }

    fn collected(&self) -> &'static str {
        self.words.of(
            "Der Betrag wird von Ihrem Konto abgebucht.",
            "We will collect the amount from your account by direct debit.",
        )
    }

    fn letter(&mut self, invoice: &Invoice) {
        let (words, supplier) = (self.words, &invoice.supplier);
        let sign = invoice.sign();
        self.draw(LEFT, 66.0, 17.0, supplier.color(), &supplier.name);
        self.rule(76.0, LEFT, RIGHT);
        let sender = format!("{}, {}, {}", supplier.name, supplier.street, supplier.town);
        self.draw(LEFT, 126.0, 6.5, GREY, &sender);
        self.recipient(LEFT, 144.0);
        let (title, number) = match invoice.credit {
            true => (
                words.of("Gutschrift", "Credit note"),
                words.of("Gutschriftsnummer:", "Credit note number:"),
            ),
            false => (
                words.of("Rechnung", "Invoice"),
                words.of("Rechnungsnummer:", "Invoice number:"),
            ),
        };
        let date = match invoice.credit {
            true => words.of("Datum:", "Date:"),
            false => words.of("Rechnungsdatum:", "Invoice date:"),
        };
        let mut rows = vec![
            (number, invoice.number.clone()),
            (date, words.date(invoice.date)),
        ];
        if let Some(period) = self.period(invoice) {
            rows.push((words.of("Leistungszeitraum:", "Service period:"), period));
        }
        if let Some((number, date)) = &invoice.credited {
            let of = words.of("vom", "of");
            let text = format!("{number} {of} {}", words.date(*date));
            rows.push((words.of("Zu Rechnung Nr.:", "Original invoice no.:"), text));
        }
        for (index, (label, value)) in rows.iter().enumerate() {
            let y = 214.0 + 14.0 * index as f32;
            self.text(290.0, y, label);
            self.text(400.0, y, value);
        }
        self.draw(LEFT, 300.0, 15.0, BLACK, title);

        let y = 330.0;
        self.text(LEFT, y, words.of("Bezeichnung", "Description"));
        self.right(330.0, y, 9.5, words.of("Menge", "Qty"));
        self.right(410.0, y, 9.5, words.of("Einzelpreis", "Unit price"));
        self.right(460.0, y, 9.5, words.of("USt-Satz", "VAT rate"));
        self.right(RIGHT, y, 9.5, words.of("Betrag", "Amount"));
        self.rule(y + 5.0, LEFT, RIGHT);
        let mut y = y + 20.0;
        for item in &invoice.items {
            self.text(LEFT, y, &item.name);
            self.right(330.0, y, 9.5, &item.quantity.to_string());
            self.right(410.0, y, 9.5, &words.number(item.price));
            self.right(460.0, y, 9.5, &format!("{} %", item.rate));
            self.right(RIGHT, y, 9.5, &words.number(sign * item.net()));
            y += 16.0;
        }
        self.rule(y - 8.0, LEFT, RIGHT);
        y += 8.0;
        let currency = supplier.country.currency();
        let mut sums = vec![(
            words.of("Nettobetrag", "Subtotal").to_owned(),
            invoice.net(),
        )];
        for tax in invoice.taxes() {
            sums.push((self.tax_name(tax.rate), tax.tax));
        }
        sums.push((words.of("Gesamtbetrag", "Total").into(), invoice.total()));
        for (label, cents) in sums {
            self.text(330.0, y, &label);
            let amount = format!("{} {currency}", words.number(sign * cents));
            self.right(RIGHT, y, 9.5, &amount);
            y += 16.0;
        }
        y += 20.0;
        let note = match invoice.due {
            _ if invoice.credit => words
                .of(
                    "Wir überweisen den Betrag auf Ihr Konto.",
                    "We will transfer the amount to your account.",
                )
                .into(),
            Some(due) => format!(
                "{} {}.",
                words.of("Zahlbar ohne Abzug bis", "Please pay by"),
                words.date(due)
            ),
            None => self.collected().into(),
        };
        self.text(LEFT, y, &note);
        self.footer(invoice);
    }

    /// The company, its contact and its bank in three columns.
    fn footer(&mut self, invoice: &Invoice) {
        let supplier = &invoice.supplier;
        self.rule(764.0, LEFT, RIGHT);
        let mut columns = vec![
            vec![
                supplier.name.clone(),
                supplier.street.clone(),
                supplier.town.clone(),
            ],
            vec![
                format!("Tel {}", supplier.phone),
                format!("www.{}", supplier.domain),
                format!("{} {}", self.vat_label(invoice), supplier.vat_id),
            ],
        ];
        if !invoice.credit {
            columns.push(vec![
                format!("IBAN {}", grouped(&supplier.iban)),
                format!("BIC {}", supplier.bic),
            ]);
        }
        for (column, lines) in columns.iter().enumerate() {
            for (index, line) in lines.iter().enumerate() {
                let x = LEFT + 180.0 * column as f32;
                self.draw(x, 778.0 + 11.0 * index as f32, 7.0, GREY, line);
            }
        }
    }

    fn band(&mut self, invoice: &Invoice) {
        let (words, supplier) = (self.words, &invoice.supplier);
        let sign = invoice.sign();
        let color = supplier.color();
        self.block(0.0, 34.0, PAGE.0, 74.0, color);
        self.draw(LEFT, 78.0, 18.0, WHITE, &supplier.name);
        let title = match invoice.credit {
            true => words.of("GUTSCHRIFT", "CREDIT NOTE"),
            false => words.of("RECHNUNG", "INVOICE"),
        };
        let x = RIGHT - self.width(title, 13.0);
        self.draw(x, 78.0, 13.0, WHITE, title);

        // Values are below their labels here.
        let mut facts = vec![
            (words.of("Nummer", "Number"), invoice.number.clone()),
            (
                words.of("Ausgestellt am", "Issued"),
                words.date(invoice.date),
            ),
        ];
        if let Some(due) = invoice.due {
            facts.push((words.of("Fällig am", "Due date"), words.date(due)));
        }
        if let Some((from, _)) = invoice.period {
            facts.push((words.of("Zeitraum", "Period"), words.month(from)));
        }
        if let Some((number, _)) = &invoice.credited {
            facts.push((words.of("Zu Rechnung", "Original invoice"), number.clone()));
        }
        for (index, (label, value)) in facts.iter().enumerate() {
            let x = LEFT + 121.0 * index as f32;
            self.small(x, 136.0, label);
            self.text(x, 150.0, value);
        }
        self.small(LEFT, 190.0, words.of("Rechnung an", "Bill to"));
        self.recipient(LEFT, 204.0);
        self.small(330.0, 190.0, words.of("Von", "From"));
        self.text(330.0, 204.0, &supplier.street);
        self.text(330.0, 217.0, &supplier.town);
        let vat = format!("{} {}", self.vat_label(invoice), supplier.vat_id);
        self.text(330.0, 230.0, &vat);

        let mut y = 280.0;
        self.block(LEFT, y - 13.0, RIGHT - LEFT, 19.0, color);
        self.draw(LEFT + 6.0, y, 9.5, WHITE, words.of("Leistung", "Item"));
        for (x, text) in [
            (390.0, words.of("Anzahl", "Quantity")),
            (455.0, words.of("Steuer", "Tax")),
            (RIGHT - 6.0, words.of("Netto", "Net")),
        ] {
            let start = x - self.width(text, 9.5);
            self.draw(start, y, 9.5, WHITE, text);
        }
        for item in &invoice.items {
            y += 22.0;
            self.text(LEFT + 6.0, y, &item.name);
            self.right(390.0, y, 9.5, &item.quantity.to_string());
            self.right(455.0, y, 9.5, &format!("{} %", item.rate));
            self.right(RIGHT - 6.0, y, 9.5, &words.number(sign * item.net()));
            self.rule(y + 7.0, LEFT, RIGHT);
        }
        y += 34.0;
        let symbol = match supplier.country.currency() {
            "GBP" => "£",
            _ => "€",
        };
        let money = |cents: i64| match words.language {
            Language::German => format!("{symbol} {}", words.number(sign * cents)),
            Language::English => {
                let minus = if sign * cents < 0 { "-" } else { "" };
                format!("{minus}{symbol}{}", words.number(cents.abs()))
            }
        };
        self.text(350.0, y, words.of("Summe netto", "Net total"));
        self.right(RIGHT - 6.0, y, 9.5, &money(invoice.net()));
        for tax in invoice.taxes() {
            y += 16.0;
            let label = self.tax_name(tax.rate);
            self.text(350.0, y, &label);
            self.right(RIGHT - 6.0, y, 9.5, &money(tax.tax));
        }
        y += 24.0;
        self.block(340.0, y - 15.0, RIGHT - 340.0, 24.0, (236, 238, 242));
        self.draw(
            350.0,
            y,
            11.0,
            BLACK,
            words.of("Rechnungsbetrag", "Grand total"),
        );
        self.right(RIGHT - 6.0, y, 11.0, &money(invoice.total()));
        if !invoice.credit {
            y += 60.0;
            self.small(LEFT, y, words.of("Bankverbindung", "Bank details"));
            self.text(
                LEFT,
                y + 14.0,
                &format!("IBAN: {}", grouped(&supplier.iban)),
            );
            self.text(LEFT, y + 28.0, &format!("BIC: {}", supplier.bic));
            if invoice.due.is_none() {
                self.text(LEFT, y + 48.0, self.collected());
            }
        }
        let contact = format!("{}  |  {}", supplier.phone, supplier.domain);
        self.small(LEFT, 790.0, &contact);
    }

    fn bill(&mut self, invoice: &Invoice) {
        let (words, supplier) = (self.words, &invoice.supplier);
        let (sign, currency) = (invoice.sign(), supplier.country.currency());
        let color = supplier.color();
        self.recipient(LEFT, 92.0);
        for (index, line) in [
            &supplier.name,
            &supplier.street,
            &supplier.town,
            &supplier.phone,
        ]
        .into_iter()
        .enumerate()
        {
            self.right(RIGHT, 92.0 + 13.0 * index as f32, 9.5, line);
        }
        let title = match (invoice.credit, invoice.period) {
            (true, _) => words.of("Rechnungskorrektur", "Credit note").to_owned(),
            (false, Some((from, _))) => format!(
                "{} {}",
                words.of("Ihre Rechnung für", "Your bill for"),
                words.month(from)
            ),
            (false, None) => words.of("Ihre Rechnung", "Your bill").into(),
        };
        self.draw(LEFT, 196.0, 18.0, color, &title);
        let mut rows = vec![
            (
                words.of("Rechnungs-Nr.", "Bill number"),
                invoice.number.clone(),
            ),
            (words.of("Datum", "Bill date"), words.date(invoice.date)),
        ];
        if let Some(period) = self.period(invoice) {
            rows.push((words.of("Abrechnungszeitraum", "Billing period"), period));
        }
        if let Some((number, _)) = &invoice.credited {
            rows.push((
                words.of("Ursprüngliche Rechnung", "Original invoice"),
                number.clone(),
            ));
        }
        let mut y = 226.0;
        for (label, value) in rows {
            self.text(LEFT, y, label);
            self.text(210.0, y, &value);
            y += 15.0;
        }
        y += 14.0;
        self.block(LEFT, y, RIGHT - LEFT, 54.0, (240, 242, 245));
        let label = match invoice.credit {
            true => words.of("Ihr Guthaben", "Your credit"),
            false => words.of("Zu zahlen", "Amount due"),
        };
        self.draw(LEFT + 14.0, y + 33.0, 12.0, BLACK, label);
        let total = format!("{} {currency}", words.number(sign * invoice.total()));
        self.right(RIGHT - 14.0, y + 35.0, 19.0, &total);
        y += 88.0;
        self.draw(
            LEFT,
            y,
            11.0,
            color,
            words.of("So setzt sich der Betrag zusammen", "How we worked it out"),
        );
        let mut lines: Vec<_> = invoice
            .items
            .iter()
            .map(|item| match item.quantity {
                1 => (item.name.clone(), item.net()),
                count => (format!("{count} x {}", item.name), item.net()),
            })
            .collect();
        lines.push((
            words.of("Zwischensumme", "Total before VAT").into(),
            invoice.net(),
        ));
        for tax in invoice.taxes() {
            let of = words.of("von", "on");
            let label = format!(
                "{} {of} {}",
                self.tax_name(tax.rate),
                words.number(sign * tax.net)
            );
            lines.push((label, tax.tax));
        }
        lines.push((
            words
                .of("Gesamtbetrag inkl. USt", "Total including VAT")
                .into(),
            invoice.total(),
        ));
        for (label, cents) in lines {
            y += 18.0;
            self.text(LEFT, y, &label);
            self.right(RIGHT, y, 9.5, &words.number(sign * cents));
        }
        y += 40.0;
        if !invoice.credit {
            let note = match invoice.due {
                Some(due) => format!(
                    "{} {}",
                    words.of("Bitte überweisen Sie bis zum", "Please pay by"),
                    words.date(due)
                ),
                None => self.collected().into(),
            };
            self.text(LEFT, y, &note);
            let account = format!("IBAN {}   BIC {}", grouped(&supplier.iban), supplier.bic);
            self.text(LEFT, y + 16.0, &account);
        }
        let legal = format!(
            "{} · {} {} · {}",
            supplier.name,
            self.vat_label(invoice),
            supplier.vat_id,
            supplier.domain
        );
        self.draw(LEFT, 800.0, 7.0, GREY, &legal);
    }

    fn unusual(&mut self, invoice: &Invoice) {
        let (words, supplier) = (self.words, &invoice.supplier);
        let (sign, currency) = (invoice.sign(), supplier.country.currency());
        self.text(LEFT, 60.0, &supplier.name);
        self.text(LEFT, 73.0, &supplier.street);
        self.text(LEFT, 86.0, &supplier.town);
        self.small(310.0, 60.0, words.of("Kundendienst", "Help desk"));
        self.text(310.0, 73.0, &supplier.phone);
        self.recipient(LEFT, 130.0);
        let title = match invoice.credit {
            true => words.of("Gutschrift", "Credit note"),
            false => words.of("Vielen Dank für Ihren Auftrag", "Thank you for your order"),
        };
        self.draw(LEFT, 215.0, 15.0, supplier.color(), title);
        let mut heads = vec![
            (
                words.of("Belegkennung", "Paper code"),
                invoice.number.clone(),
            ),
            (words.of("Erstellt", "Made on"), words.date(invoice.date)),
        ];
        if let Some(due) = invoice.due {
            heads.push((
                words.of("Bitte begleichen", "Please settle"),
                words.date(due),
            ));
        }
        for (index, (label, value)) in heads.iter().enumerate() {
            let x = LEFT + 160.0 * index as f32;
            self.small(x, 240.0, label);
            self.text(x, 254.0, value);
        }
        if let Some((number, _)) = &invoice.credited {
            let to = words.of("Zu Rechnung", "For invoice");
            self.text(LEFT, 274.0, &format!("{to} {number}"));
        }
        let mut y = 300.0;
        self.small(
            LEFT,
            y,
            words.of("Was wir geliefert haben", "What we delivered"),
        );
        for item in &invoice.items {
            y += 18.0;
            self.text(LEFT, y, &format!("{} x {}", item.quantity, item.name));
            self.right(RIGHT, y, 9.5, &words.number(sign * item.net()));
        }
        if let Some(period) = self.period(invoice) {
            y += 14.0;
            let done = words.of("Ausgeführt", "Carried out");
            self.small(LEFT, y, &format!("{done} {period}"));
        }
        y += 24.0;
        self.rule(y - 12.0, LEFT, RIGHT);
        let mut sums = vec![(words.of("Warenwert", "Goods").to_owned(), invoice.net())];
        let taxes = invoice.taxes();
        sums.extend(taxes.iter().map(|tax| (self.tax_name(tax.rate), tax.tax)));
        for (label, cents) in sums {
            self.text(LEFT, y, &label);
            self.right(RIGHT, y, 9.5, &words.number(sign * cents));
            y += 15.0;
        }
        let total = format!("{} {currency}", words.number(sign * invoice.total()));
        self.text(LEFT, y, words.of("Alles zusammen", "All together"));
        self.right(RIGHT, y, 9.5, &total);
        if !invoice.credit {
            self.small(LEFT, 786.0, &grouped(&supplier.iban));
        }
        self.small(LEFT, 800.0, &supplier.vat_id);
    }

    fn plain(&mut self, invoice: &Invoice) {
        let (words, supplier) = (self.words, &invoice.supplier);
        let sign = invoice.sign();
        let symbol = match supplier.country.currency() {
            "GBP" => "£",
            _ => "€",
        };
        let money = |cents: i64| match words.language {
            Language::German => format!("{} {symbol}", words.number(sign * cents)),
            Language::English => {
                let minus = if sign * cents < 0 { "-" } else { "" };
                format!("{minus}{symbol}{}", words.number(cents.abs()))
            }
        };
        let title = match invoice.credit {
            true => words.of("Gutschrift", "Credit note"),
            false => words.of("Rechnung", "Invoice"),
        };
        self.draw(LEFT, 74.0, 21.0, BLACK, title);
        let number = match invoice.credit {
            true => words.of("Gutschrift Nr.", "Credit note number"),
            false => words.of("Rechnung Nr.", "Invoice no."),
        };
        let mut rows = vec![
            (number, invoice.number.clone()),
            (words.of("Datum", "Date of issue"), words.date(invoice.date)),
        ];
        if let Some(due) = invoice.due {
            rows.push((words.of("Zahlbar bis", "Date due"), words.date(due)));
        }
        if let Some((number, _)) = &invoice.credited {
            rows.push((
                words.of("Rechnungsbezug", "Original invoice"),
                number.clone(),
            ));
        }
        for (index, (label, value)) in rows.iter().enumerate() {
            let y = 104.0 + 14.0 * index as f32;
            self.text(LEFT, y, label);
            self.text(170.0, y, value);
        }
        self.text(LEFT, 190.0, &supplier.name);
        self.text(LEFT, 203.0, &supplier.street);
        self.text(LEFT, 216.0, &supplier.town);
        self.text(LEFT, 229.0, &format!("billing@{}", supplier.domain));
        self.small(310.0, 176.0, words.of("Rechnungsempfänger", "Bill to"));
        self.recipient(310.0, 190.0);
        if !invoice.credit {
            let headline = match invoice.due {
                Some(due) => format!(
                    "{} {} {}",
                    money(invoice.total()),
                    words.of("fällig am", "due"),
                    words.date(due)
                ),
                None => money(invoice.total()),
            };
            self.draw(LEFT, 282.0, 15.0, BLACK, &headline);
        }
        let mut y = 330.0;
        self.small(LEFT, y, words.of("Beschreibung", "Description"));
        for (x, text) in [
            (390.0, words.of("Menge", "Qty")),
            (460.0, words.of("Preis", "Unit price")),
            (RIGHT, words.of("Betrag", "Amount")),
        ] {
            let start = x - self.width(text, 8.0);
            self.small(start, y, text);
        }
        self.rule(y + 6.0, LEFT, RIGHT);
        for item in &invoice.items {
            y += 22.0;
            self.text(LEFT, y, &item.name);
            self.right(390.0, y, 9.5, &item.quantity.to_string());
            self.right(460.0, y, 9.5, &money(sign * item.price));
            self.right(RIGHT, y, 9.5, &money(item.net()));
            if let Some((from, through)) = invoice.period {
                y += 12.0;
                let dash = format!("{} – {}", words.date(from), words.date(through));
                self.small(LEFT, y, &dash);
            }
        }
        y += 12.0;
        let mut sums = vec![(
            words.of("Zwischensumme", "Subtotal").to_owned(),
            invoice.net(),
        )];
        for tax in invoice.taxes() {
            sums.push((self.tax_name(tax.rate), tax.tax));
        }
        sums.push((words.of("Gesamt", "Total").into(), invoice.total()));
        for (label, cents) in sums {
            self.rule(y, 310.0, RIGHT);
            y += 14.0;
            self.text(310.0, y, &label);
            self.right(RIGHT, y, 9.5, &money(cents));
            y += 6.0;
        }
        if !invoice.credit {
            y += 40.0;
            let text = match invoice.due {
                Some(_) => words.of("Zahlung per Überweisung", "Pay by bank transfer"),
                None => self.collected(),
            };
            self.text(LEFT, y, text);
            self.text(LEFT, y + 14.0, &grouped(&supplier.iban));
            self.text(LEFT, y + 28.0, &supplier.bic);
        }
        let vat = format!("{} {}", self.vat_label(invoice), supplier.vat_id);
        self.small(LEFT, 800.0, &vat);
    }
}
