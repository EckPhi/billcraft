//! `reconciliation_report.pdf`. The same run always gives the same bytes.
use super::Run;
use crate::financial::contract::InvoiceKind;
use anyhow::{anyhow, Context, Result};
use chrono::{Datelike, Timelike};
use krilla::color::rgb;
use krilla::geom::{PathBuilder, Point};
use krilla::metadata::{DateTime, Metadata};
use krilla::page::PageSettings;
use krilla::paint::Stroke;
use krilla::text::{Font, TextDirection};
use krilla::Document;
use std::collections::BTreeSet;
use ttf_parser::Face;

const FONT: &[u8] = include_bytes!("../../../assets/fonts/NotoSans-Regular.ttf");
/// A4, landscape.
const PAGE: (f32, f32) = (842.0, 595.0);
const MARGIN: f32 = 36.0;
const SIZE: f32 = 8.0;
const LINE: f32 = 11.0;

struct Column {
    title: &'static str,
    width: f32,
    right: bool,
}

const fn left(title: &'static str, width: f32) -> Column {
    Column {
        title,
        width,
        right: false,
    }
}

const fn right(title: &'static str, width: f32) -> Column {
    Column {
        title,
        width,
        right: true,
    }
}

enum Block {
    Heading(String),
    Text(String),
    /// Column titles, repeated on each page.
    Table(&'static [Column], Vec<Vec<String>>),
}

const EXPORTED: &[Column] = &[
    left("Booked", 58.0),
    left("Supplier", 170.0),
    left("Invoice", 110.0),
    left("Tag", 120.0),
    right("Paid this month", 95.0),
    right("Invoice total", 95.0),
    left("Also in", 122.0),
];
const EXCLUDED: &[Column] = &[
    left("Supplier", 200.0),
    left("Invoice", 140.0),
    left("Reason", 430.0),
];
const TOTALS: &[Column] = &[
    left("Tag", 300.0),
    left("Currency", 70.0),
    right("Invoices", 70.0),
    right("Paid this month", 130.0),
];
const SOURCES: &[Column] = &[
    left("Supplier", 170.0),
    left("Source", 330.0),
    left("Reference", 130.0),
    left("Looked up", 60.0),
    left("Name", 80.0),
];
const OBSOLETE: &[Column] = &[left("Status", 80.0), left("File", 690.0)];

/// The number of a document. The heading of the column says that it is an invoice.
fn number(kind: InvoiceKind, number: &str) -> String {
    match kind {
        InvoiceKind::Invoice => number.to_owned(),
        InvoiceKind::CreditNote => format!("Credit note {number}").trim_end().to_owned(),
    }
}

fn blocks(run: &Run, org: &str) -> Vec<Block> {
    let content = &run.content;
    let money =
        |money: &crate::financial::contract::Money| format!("{} {}", money.amount, money.currency);
    let mut blocks = vec![
        Block::Heading(format!("Reconciliation report {}", content.month)),
        Block::Text(format!(
            "{org} · run {} · revision {} · {}",
            run.id,
            run.revision,
            run.created_at.format("%Y-%m-%d %H:%M UTC")
        )),
        Block::Text(
            "Invoices are selected by the bank booking date that the ERP confirmed. Totals add up \
             what was paid in this month, not the invoice totals. Refunds are negative."
                .into(),
        ),
    ];
    let reasons = content.reasons();
    if reasons.is_empty() {
        blocks.push(Block::Text(
            "The bank data of this month is complete.".into(),
        ));
    } else {
        blocks.push(Block::Text(
            match content.open {
                Some(_) => "INCOMPLETE: invoices or payments of this month could be missing.",
                // The words of earlier versions, so that a repetition gives the same file.
                None => "INCOMPLETE: payments of this month could be missing.",
            }
            .into(),
        ));
        blocks.extend(reasons.into_iter().map(Block::Text));
    }
    blocks.push(Block::Heading(format!("Totals by {}", content.group)));
    blocks.push(Block::Table(
        TOTALS,
        content
            .totals()
            .into_iter()
            .map(|total| {
                vec![
                    total.tag,
                    total.currency,
                    total.invoices.to_string(),
                    total.amount,
                ]
            })
            .collect(),
    ));
    blocks.push(Block::Heading(format!(
        "Exported invoices ({})",
        content.items.len()
    )));
    let rows = content.items.iter().map(|item| {
        let mut dates: Vec<_> = item.payments.iter().map(|p| p.booking_date).collect();
        dates.dedup();
        vec![
            dates
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(" "),
            item.vendor.clone(),
            number(item.kind, &item.invoice_number),
            if item.shares.is_empty() {
                item.tag.name.clone()
            } else {
                let parts = item.shares.iter();
                let parts = parts.map(|part| format!("{}: {}", part.tag.name, money(&part.paid)));
                parts.collect::<Vec<_>>().join("; ")
            },
            money(&item.paid),
            item.total.as_ref().map(money).unwrap_or_default(),
            item.other_months.join(" "),
        ]
    });
    blocks.push(Block::Table(EXPORTED, rows.collect()));
    let notes = content.items.iter().flat_map(|item| {
        item.notes
            .iter()
            .map(|note| (&item.vendor, number(item.kind, &item.invoice_number), note))
    });
    let excluded: Vec<_> = content
        .excluded
        .iter()
        .map(|entry| {
            let number = number(entry.kind, &entry.invoice_number);
            (&entry.vendor, number, &entry.reason)
        })
        .chain(notes)
        .map(|(vendor, number, reason)| vec![vendor.clone(), number, reason.clone()])
        .collect();
    blocks.push(Block::Heading(format!(
        "Excluded invoices and payments ({})",
        excluded.len()
    )));
    blocks.push(Block::Table(EXCLUDED, excluded));
    if !run.obsolete.is_empty() {
        blocks.push(Block::Heading(
            "Files of earlier exports that no longer count".into(),
        ));
        let rows = run.obsolete.iter().map(|file| {
            let path = if file.withheld {
                "Not named here. Ask the sender which file it is.".into()
            } else {
                file.path.clone()
            };
            vec![file.status(content).into(), path]
        });
        blocks.push(Block::Table(OBSOLETE, rows.collect()));
    }
    let items = content.items.iter().map(|i| (&i.vendor, &i.document));
    let excluded = content.excluded.iter().map(|e| (&e.vendor, &e.document));
    let current = items
        .chain(excluded)
        .filter_map(|(vendor, document)| Some((vendor, content.source(document)?)));
    // The path of an obsolete file has the name as well.
    let obsolete = run.obsolete.iter().filter(|file| !file.withheld);
    let obsolete = obsolete.filter_map(|file| Some((&file.vendor, file.source.as_ref()?)));
    let sources: BTreeSet<_> = current
        .chain(obsolete)
        .map(|(vendor, source)| {
            let changed = if source.name_changed { "Changed" } else { "" };
            vec![
                vendor.clone(),
                source.source.clone(),
                source.reference(),
                source.date(),
                changed.into(),
            ]
        })
        .collect();
    if !sources.is_empty() {
        blocks.push(Block::Heading("Sources of supplier names".into()));
        blocks.push(Block::Text(
            "These names come from a company register. \"Changed\" means that the name was edited \
             after the lookup."
                .into(),
        ));
        blocks.push(Block::Table(SOURCES, sources.into_iter().collect()));
    }
    blocks
}

struct Fonts<'a> {
    face: Face<'a>,
}

impl Fonts<'_> {
    fn width(&self, text: &str, size: f32) -> f32 {
        let units: u32 = text
            .chars()
            .map(|c| {
                let glyph = self.face.glyph_index(c).unwrap_or_default();
                u32::from(self.face.glyph_hor_advance(glyph).unwrap_or(600))
            })
            .sum();
        units as f32 * size / f32::from(self.face.units_per_em())
    }

    /// Breaks at spaces, and inside words that are longer than a line.
    fn wrap(&self, text: &str, width: f32, size: f32) -> Vec<String> {
        let mut lines = vec![String::new()];
        for word in text.split_whitespace() {
            let line = lines.last_mut().expect("there is always a line");
            let joined = if line.is_empty() {
                word.to_owned()
            } else {
                format!("{line} {word}")
            };
            if self.width(&joined, size) <= width {
                *line = joined;
                continue;
            }
            if !line.is_empty() {
                lines.push(String::new());
            }
            for c in word.chars() {
                let line = lines.last_mut().expect("there is always a line");
                line.push(c);
                if self.width(line, size) > width && line.chars().count() > 1 {
                    line.pop();
                    lines.push(c.to_string());
                }
            }
        }
        lines
    }
}

/// Text or a rule at a position. The pages are laid out first, so each can say how many there are.
enum Mark {
    Text(f32, f32, f32, String),
    Rule(f32),
}

struct Layout<'a> {
    fonts: Fonts<'a>,
    pages: Vec<Vec<Mark>>,
    y: f32,
}

impl Layout<'_> {
    /// Moves down by `height` and starts a page if that does not fit.
    fn advance(&mut self, height: f32) -> bool {
        let full = self.y + height > PAGE.1 - MARGIN - LINE;
        if full {
            self.pages.push(Vec::new());
            self.y = MARGIN;
        }
        self.y += height;
        full
    }

    fn mark(&mut self, mark: Mark) {
        self.pages.last_mut().expect("there is a page").push(mark);
    }

    fn row(&mut self, columns: &[Column], cells: &[String]) {
        let wrapped: Vec<_> = columns
            .iter()
            .zip(cells)
            .map(|(column, cell)| self.fonts.wrap(cell, column.width - 12.0, SIZE))
            .collect();
        let count = wrapped.iter().map(Vec::len).max().unwrap_or(1);
        for index in 0..count {
            // A row that is longer than a page goes on without titles.
            if index > 0 {
                self.advance(LINE);
            }
            let mut x = MARGIN;
            for (column, lines) in columns.iter().zip(&wrapped) {
                if let Some(line) = lines.get(index).filter(|line| !line.is_empty()) {
                    let shift = if column.right {
                        column.width - 12.0 - self.fonts.width(line, SIZE)
                    } else {
                        0.0
                    };
                    self.mark(Mark::Text(x + shift, self.y, SIZE, line.clone()));
                }
                x += column.width;
            }
        }
    }

    fn titles(&mut self, columns: &[Column]) {
        let titles: Vec<_> = columns.iter().map(|c| c.title.to_owned()).collect();
        self.row(columns, &titles);
        self.mark(Mark::Rule(self.y + 3.0));
        self.y += 4.0;
    }

    fn block(&mut self, block: Block) {
        match block {
            Block::Heading(text) => {
                // Keeps a heading together with the titles and first row of its table.
                if self.y > MARGIN && self.y + 4.0 * LINE + 22.0 > PAGE.1 - MARGIN {
                    self.pages.push(Vec::new());
                    self.y = MARGIN;
                }
                self.advance(22.0);
                self.mark(Mark::Text(MARGIN, self.y, 13.0, text));
                self.y += 4.0;
            }
            Block::Text(text) => {
                for line in self.fonts.wrap(&text, PAGE.0 - 2.0 * MARGIN, SIZE) {
                    self.advance(LINE);
                    self.mark(Mark::Text(MARGIN, self.y, SIZE, line));
                }
            }
            Block::Table(_, rows) if rows.is_empty() => {
                self.advance(LINE);
                self.mark(Mark::Text(MARGIN, self.y, SIZE, "None".into()));
            }
            Block::Table(columns, rows) => {
                self.advance(LINE);
                self.titles(columns);
                for row in rows {
                    if self.advance(LINE) {
                        self.titles(columns);
                        self.advance(LINE);
                    }
                    self.row(columns, &row);
                }
            }
        }
    }
}

pub(super) fn render(run: &Run, org: &str) -> Result<Vec<u8>> {
    let mut layout = Layout {
        fonts: Fonts {
            face: Face::parse(FONT, 0)?,
        },
        pages: vec![Vec::new()],
        y: MARGIN,
    };
    for block in blocks(run, org) {
        layout.block(block);
    }
    let font = Font::new(FONT.into(), 0).context("The report font is invalid")?;
    let mut document = Document::new();
    let at = run.created_at;
    document.set_metadata(
        Metadata::new()
            .title(format!("Reconciliation report {}", run.content.month))
            .creator("BillCraft".into())
            .document_id(run.id.clone())
            .creation_date(
                DateTime::new(at.year() as u16)
                    .month(at.month() as u8)
                    .day(at.day() as u8)
                    .hour(at.hour() as u8)
                    .minute(at.minute() as u8)
                    .second(at.second() as u8),
            ),
    );
    let count = layout.pages.len();
    for (index, marks) in layout.pages.into_iter().enumerate() {
        let settings = PageSettings::from_wh(PAGE.0, PAGE.1).context("Invalid page size")?;
        let mut page = document.start_page_with(settings);
        let mut surface = page.surface();
        let number = format!("Page {} of {count}", index + 1);
        let footer = Mark::Text(MARGIN, PAGE.1 - MARGIN + 6.0, SIZE, number);
        for mark in marks.into_iter().chain([footer]) {
            match mark {
                Mark::Text(x, y, size, text) => surface.draw_text(
                    Point::from_xy(x, y),
                    font.clone(),
                    size,
                    &text,
                    false,
                    TextDirection::Auto,
                ),
                Mark::Rule(y) => {
                    let mut line = PathBuilder::new();
                    line.move_to(MARGIN, y);
                    line.line_to(PAGE.0 - MARGIN, y);
                    let line = line.finish().context("Invalid line")?;
                    surface.set_fill(None);
                    surface.set_stroke(Some(Stroke {
                        paint: rgb::Color::new(150, 150, 150).into(),
                        width: 0.5,
                        ..Default::default()
                    }));
                    surface.draw_path(&line);
                    surface.set_stroke(None);
                    surface.set_fill(Some(Default::default()));
                }
            }
        }
        surface.finish();
        page.finish();
    }
    document
        .finish()
        .map_err(|error| anyhow!("Could not create the report: {error:?}"))
}
