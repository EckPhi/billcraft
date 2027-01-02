//! Draws the screen from what the app knows.
use super::app::{App, Dialog, Step, Tab, Tone, Transfer};
use super::form::Form;
use super::theme::{Shapes, Theme};
use super::{amount_text, text_of};
use chrono::NaiveDate;
use ratatui::layout::{Constraint, Layout, Position, Rect, Size};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};
use ratatui::Frame;
use serde_json::Value;
use unicode_width::UnicodeWidthStr;

pub struct Look {
    pub theme: Theme,
    pub shapes: Shapes,
}

/// From this width on, the list, the values and the PDF stand side by side.
const WIDE: u16 = 104;
/// Below this width, the values stand under the list.
const NARROW: u16 = 66;
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const ROW: u16 = 3;

/// Draws everything and returns the place for the picture of the PDF, if there is one.
pub fn draw(frame: &mut Frame, app: &App, look: &Look) -> Option<Size> {
    let area = frame.area();
    let [top, _, body, bottom] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .areas(area);
    let mut painter = Painter {
        frame,
        app,
        look,
        t: look.theme,
    };
    painter.title(top);
    painter.keys(bottom);
    // Dialogs cover the list and the values, because text over a picture flickers.
    let mut free = body;
    let mut room = None;
    // A dialog needs the values next to it.
    let large = app.large && app.dialog.is_none();
    if large {
        room = painter.pdf(body);
    } else if body.width >= WIDE {
        let [list, values, pdf] = Layout::horizontal([
            Constraint::Percentage(32),
            Constraint::Percentage(34),
            Constraint::Percentage(34),
        ])
        .areas(body);
        painter.list(list);
        painter.values(values);
        room = painter.pdf(pdf);
        free = list.union(values);
    } else {
        let layout = if body.width >= NARROW {
            Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)])
        } else {
            Layout::vertical([Constraint::Percentage(45), Constraint::Percentage(55)])
        };
        let [list, values] = layout.areas(body);
        painter.list(list);
        painter.values(values);
    }
    painter.dialog(free);
    if large {
        painter.notice_line(bottom);
    } else {
        painter.notice(free);
    }
    room
}

/// Shortens a text to this width.
pub fn cut(text: &str, width: usize) -> String {
    // The terminal never gets control characters, so they must not count.
    let text: String = text.chars().filter(|letter| !letter.is_control()).collect();
    if text.width() <= width {
        return text;
    }
    let mut short = String::new();
    for letter in text.chars() {
        short.push(letter);
        // Some letters change the width of the one before, so only the whole text counts.
        if short.width() + 1 > width {
            short.pop();
            break;
        }
    }
    if width > 0 {
        short.push('…');
    }
    short
}

fn date(value: &str) -> String {
    let parsed = NaiveDate::parse_from_str(value, "%Y-%m-%d");
    parsed.map_or(value.to_owned(), |date| date.format("%d %b %Y").to_string())
}

/// A date in the list, where there is no space for the day and the year.
fn short_date(value: &str) -> String {
    let Ok(date) = NaiveDate::parse_from_str(value, "%Y-%m-%d") else {
        return value.to_owned();
    };
    let days = (chrono::Local::now().date_naive() - date).num_days();
    let clear = (-60..300).contains(&days);
    let form = if clear { "%d %b" } else { "%b %Y" };
    date.format(form).to_string()
}

fn money(amount: &str, currency: &str) -> String {
    let sign = match currency {
        "EUR" => "€",
        "USD" => "$",
        "GBP" => "£",
        other => other,
    };
    // BillCraft reads 312.00 as 312, and 39.90 as 39.9.
    let places = amount.split_once('.').map_or(0, |(_, places)| places.len());
    let amount = match amount.parse::<f64>() {
        Ok(number) if places < 2 => amount_text(number),
        _ => amount.to_owned(),
    };
    format!("{} {sign}", amount.replacen('-', "−", 1))
        .trim_end()
        .to_owned()
}

fn amount_of(doc: &Value) -> Option<String> {
    let amount = doc["amount"].as_f64()?;
    Some(money(&amount_text(amount), &text_of(&doc["currency"])))
}

struct Painter<'a, 'b> {
    frame: &'a mut Frame<'b>,
    app: &'a App,
    look: &'a Look,
    t: Theme,
}

impl Painter<'_, '_> {
    fn write(&mut self, x: u16, y: u16, width: u16, line: impl Into<Line<'static>>) {
        let area = Rect::new(x, y, width, 1).intersection(self.frame.area());
        self.frame.render_widget(line.into(), area);
    }

    fn spinner(&self) -> &'static str {
        if self.app.animations {
            SPINNER[self.app.frame % SPINNER.len()]
        } else {
            "…"
        }
    }

    fn panel(&mut self, area: Rect, title: String, active: bool) -> Rect {
        let color = if active { self.t.green } else { self.t.line };
        let title_color = if active { self.t.green } else { self.t.dim };
        let style = Style::new().fg(title_color).add_modifier(Modifier::BOLD);
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(color))
            .title(Span::styled(format!(" {title} "), style));
        let inner = block.inner(area);
        self.frame.render_widget(block, area);
        // Some space at the sides.
        Rect {
            x: inner.x + 1,
            width: inner.width.saturating_sub(2),
            ..inner
        }
    }

    /// A gray bar where a text will be, with a light that moves over it.
    fn placeholder(&mut self, x: u16, y: u16, width: u16) {
        let light = (self.app.frame as u16).wrapping_mul(3) % 70;
        let spans: Vec<_> = (x..x + width)
            .map(|at| {
                let far = light.abs_diff(at % 70);
                let step = match far {
                    _ if !self.app.animations => 0,
                    0..3 => 2,
                    3..7 => 1,
                    _ => 0,
                };
                Span::styled("▆", Style::new().fg(self.t.shimmer[step]))
            })
            .collect();
        self.write(x, y, width, spans);
    }

    // ---------- bars ----------

    fn title(&mut self, area: Rect) {
        let t = self.t;
        let shapes = self.look.shapes;
        let on = |fg: Color, bg: Color| Style::new().fg(fg).bg(bg);
        let edge = |fg: Color| Style::new().fg(fg);
        let app = self.app;
        let tab = |tab: Tab, name: &str, count: usize| {
            let style = if app.tab == tab {
                edge(t.green).add_modifier(Modifier::BOLD)
            } else {
                t.dim()
            };
            Span::styled(format!(" {name} {count} "), style)
        };
        let line = vec![
            Span::styled(
                " BillCraft ",
                on(t.on_color, t.green).add_modifier(Modifier::BOLD),
            ),
            Span::styled(shapes.right, on(t.green, t.bar)),
            Span::styled(format!(" {} ", cut(&app.org, 24)), on(t.text, t.bar)),
            Span::styled(shapes.right, edge(t.bar)),
            Span::raw(" "),
            tab(Tab::Inbox, "Inbox", app.pending().count()),
            Span::styled(shapes.thin, edge(t.line)),
            tab(Tab::Questions, "Questions", app.issues.len()),
        ];
        let used: usize = line.iter().map(Span::width).sum();
        self.write(area.x, area.y, area.width, line);

        let (text, color) = if app.loading || app.busy + app.opening > 0 {
            (format!(" {} loading ", self.spinner()), t.amber)
        } else if app.offline.is_some() {
            (" ○ offline ".to_owned(), t.red)
        } else {
            (" ● connected ".to_owned(), t.green)
        };
        let width = (text.width() + shapes.left.width()) as u16;
        if used as u16 + width < area.width {
            let line = vec![
                Span::styled(shapes.left, edge(t.bar)),
                Span::styled(text, on(color, t.bar)),
            ];
            self.write(area.right() - width, area.y, width, line);
        }
    }

    fn keys(&mut self, area: Rect) {
        let t = self.t;
        let app = self.app;
        if app.filtering {
            let line = vec![
                Span::styled(" / ", Style::new().fg(t.on_color).bg(t.green)),
                Span::styled(self.look.shapes.right, Style::new().fg(t.green)),
                Span::styled(format!(" {}", app.filter.text), t.text()),
            ];
            let before: String = app.filter.text.chars().take(app.filter.cursor).collect();
            let start = 4 + self.look.shapes.right.width() + before.width();
            self.write(area.x, area.y, area.width, line);
            let x = (area.x + start as u16).min(area.right().saturating_sub(1));
            self.frame.set_cursor_position(Position::new(x, area.y));
            return;
        }
        let keys: &[(&str, &str)] = match (&app.dialog, app.tab) {
            (Some(Dialog::Edit(_)), _) => &[
                ("↑↓", "field"),
                ("←→", "choose"),
                ("⏎", "save"),
                ("esc", "cancel"),
            ],
            (Some(Dialog::Accept { .. }), _) => {
                &[("y", "accept"), ("e", "edit"), ("esc", "cancel")]
            }
            (Some(Dialog::Help | Dialog::Transfer(_)), _) => &[("any key", "go on")],
            (Some(_), _) => &[("esc", "later")],
            (None, Tab::Inbox) => &[
                ("↑↓", "select"),
                ("e", "edit"),
                ("a", "accept"),
                ("i", "ignore"),
                ("?", "question"),
                ("p", "large PDF"),
                ("/", "search"),
                ("h", "help"),
                ("q", "quit"),
            ],
            (None, Tab::Questions) => &[
                ("↑↓", "select"),
                ("⏎", "answer"),
                ("e", "edit"),
                ("p", "large PDF"),
                ("/", "search"),
                ("h", "help"),
                ("q", "quit"),
            ],
        };
        let shape = self.look.shapes.right;
        let mut line = Vec::new();
        let mut used = 0;
        for (key, what) in keys {
            let width = key.width() + what.width() + 4 + 2 * shape.width();
            if used + width > usize::from(area.width) {
                break;
            }
            used += width;
            let key_style = Style::new().fg(t.on_color).bg(t.green);
            line.push(Span::styled(
                format!(" {key} "),
                key_style.add_modifier(Modifier::BOLD),
            ));
            line.push(Span::styled(shape, Style::new().fg(t.green).bg(t.bar)));
            line.push(Span::styled(
                format!(" {what} "),
                Style::new().fg(t.text).bg(t.bar),
            ));
            line.push(Span::styled(shape, Style::new().fg(t.bar)));
        }
        self.write(area.x, area.y, area.width, line);
        let place = app.position().map(|at| (at + 1, app.rows().len()));
        if let Some((at, of)) = place {
            let text = format!("{at} of {of}");
            let width = text.width();
            if used + width < usize::from(area.width) {
                let x = area.right() - width as u16;
                self.write(x, area.y, width as u16, Span::styled(text, t.dim()));
            }
        }
    }

    // ---------- list ----------

    fn list(&mut self, area: Rect) {
        let app = self.app;
        let name = match app.tab {
            Tab::Inbox => "Inbox",
            Tab::Questions => "Questions",
        };
        let filter = app.filter.text.trim();
        let title = if filter.is_empty() {
            name.to_owned()
        } else {
            format!("{name}: {}", cut(filter, 20))
        };
        let inner = self.panel(area, title, app.dialog.is_none());
        let top = inner.y + 1;
        if !app.loaded {
            if let Some(error) = &app.offline {
                let text = vec![
                    Line::styled("BillCraft does not answer", self.t.text()),
                    Line::styled(error.clone(), self.t.dim()),
                    Line::styled("Press r to try again", self.t.dim()),
                ];
                let text = Paragraph::new(text).wrap(Wrap { trim: true });
                self.frame
                    .render_widget(text, Rect { y: top, ..inner }.intersection(inner));
                return;
            }
            for row in 0..inner.height.saturating_sub(1) / ROW {
                let y = top + row * ROW;
                let width = inner.width;
                self.placeholder(inner.x + 2, y, (width / 2).saturating_sub(row * 5 % 7));
                self.placeholder(inner.right().saturating_sub(8), y, 7.min(width));
                self.placeholder(inner.x + 2, y + 1, (width / 3 + row * 3 % 6).min(width));
            }
            return;
        }
        let rows = app.rows();
        if rows.is_empty() {
            let text = match (filter.is_empty(), app.tab) {
                (false, _) => "Nothing found",
                (true, Tab::Inbox) => "✓ The Inbox is empty",
                (true, Tab::Questions) => "✓ No open questions",
            };
            let style = Style::new().fg(self.t.green);
            self.write(inner.x + 1, top, inner.width, Span::styled(text, style));
            return;
        }
        let fit = usize::from((inner.height.saturating_sub(1) / ROW).max(1));
        let at = app.position().unwrap_or(0);
        // The selected row stays away from the edges.
        let first = at
            .saturating_sub(fit / 2)
            .min(rows.len().saturating_sub(fit));
        for (index, row) in rows.iter().enumerate().skip(first).take(fit) {
            let y = top + (index - first) as u16 * ROW;
            self.row(inner, y, row, index == at);
        }
    }

    fn row(&mut self, inner: Rect, y: u16, row: &Value, selected: bool) {
        let t = self.t;
        let width = usize::from(inner.width);
        let (sign, color, reason) = self.reason(row);
        let back = |style: Style| {
            if selected {
                style.bg(t.selected)
            } else {
                style
            }
        };
        if selected {
            for line in y..y + 2 {
                let text = format!("▌{}", " ".repeat(width));
                let style = back(Style::new().fg(t.green));
                let wide = inner.width + 1;
                self.write(
                    inner.x.saturating_sub(1),
                    line,
                    wide,
                    Span::styled(text, style),
                );
            }
        }
        let (right, below) = match self.app.tab {
            Tab::Inbox => (
                amount_of(row).unwrap_or("–".into()),
                short_date(&text_of(&row["date"])),
            ),
            Tab::Questions => {
                let value = text_of(&row["amount"]["value"]);
                let currency = text_of(&row["amount"]["currency"]);
                let amount = if value.is_empty() {
                    String::new()
                } else {
                    money(&value, &currency)
                };
                (amount, short_date(&text_of(&row["invoice_date"])))
            }
        };
        let mut name = text_of(&row["vendor"]);
        if name.is_empty() {
            name = match self.app.tab {
                Tab::Inbox => self.found(row, "vendor").unwrap_or("Unknown vendor".into()),
                Tab::Questions => kind_name(&text_of(&row["kind"])),
            };
        }
        let bold = if selected {
            Modifier::BOLD
        } else {
            Modifier::empty()
        };
        for (line, left, right, left_style) in [
            (y, name, right, t.text().add_modifier(bold)),
            (y + 1, reason, below, Style::new().fg(color)),
        ] {
            let right_width = right.width();
            let left = cut(&left, width.saturating_sub(right_width + 3));
            self.write(
                inner.x + 2,
                line,
                inner.width.saturating_sub(2),
                Span::styled(left, back(left_style)),
            );
            let right_style = if line == y {
                t.text().add_modifier(bold)
            } else {
                t.dim()
            };
            let x = inner.right().saturating_sub(right_width as u16);
            self.write(
                x,
                line,
                right_width as u16,
                Span::styled(right, back(right_style)),
            );
        }
        let style = back(Style::new().fg(color).add_modifier(Modifier::BOLD));
        self.write(inner.x, y, 1, Span::styled(sign, style));
    }

    /// A value that BillCraft read in the PDF, if the document was opened already.
    fn found(&self, row: &Value, name: &str) -> Option<String> {
        let shown = self.app.shown.get(row["id"].as_str()?)?;
        let found = shown["suggestions"][name]["value"].as_str()?;
        Some(found.to_owned())
    }

    /// The sign, the color and the words for what a row waits for.
    fn reason(&self, row: &Value) -> (&'static str, Color, String) {
        let t = self.t;
        if self.app.tab == Tab::Questions {
            let kind = text_of(&row["kind"]);
            let (sign, color) = match kind.as_str() {
                "type_question" => ("?", t.blue),
                "same_invoice" => ("≈", t.violet),
                "higher_price" => ("▲", t.amber),
                "overdue" | "export_failed" | "erp_sync" | "backup" | "plugin_missing" => {
                    ("●", t.red)
                }
                _ => ("●", t.amber),
            };
            return (sign, color, kind_name(&kind));
        }
        let asks = |name: &str| row[name].as_array().is_some_and(|list| !list.is_empty());
        if row["not_invoice"] == true {
            return ("∅", t.dim, "probably not an invoice".into());
        }
        if row["type_question"] == true {
            return ("?", t.blue, "invoice or credit note?".into());
        }
        if asks("same_invoice") {
            return ("≈", t.violet, "same invoice twice?".into());
        }
        let missing = row["waits_for"].as_array().into_iter().flatten();
        let missing = missing
            .map(text_of)
            .find(|reason| reason.starts_with("missing "));
        if let Some(missing) = missing {
            let names = missing.trim_start_matches("missing ");
            return ("○", t.red, format!("no {names}"));
        }
        if let Some(group) = row["missing_groups"]
            .as_array()
            .and_then(|list| list.first())
        {
            return ("○", t.red, format!("no tag of {}", text_of(&group["name"])));
        }
        if let Some(percent) = row["price_notice"]["percent"].as_u64() {
            return ("▲", t.amber, format!("{percent} % higher than usual"));
        }
        if row["type"] == "refund" {
            return ("↩", t.cyan, "credit note".into());
        }
        ("●", t.green, "ready to check".into())
    }

    // ---------- values ----------

    fn values(&mut self, area: Rect) {
        let app = self.app;
        let inner = self.panel(area, "Invoice".into(), false);
        let Some(row) = app.row() else {
            return;
        };
        let mut y = inner.y + 1;
        if app.tab == Tab::Questions {
            let text = vec![
                Line::styled(
                    kind_name(&text_of(&row["kind"])),
                    self.t.text().add_modifier(Modifier::BOLD),
                ),
                Line::styled(text_of(&row["detail"]), self.t.text()),
            ];
            let text = Paragraph::new(text).wrap(Wrap { trim: true });
            let height = (text.line_count(inner.width) as u16).min(inner.height.saturating_sub(1));
            let place = Rect { y, height, ..inner };
            self.frame.render_widget(text, place);
            y += height + 1;
        }
        let Some(id) = app.document() else {
            return;
        };
        let Some(shown) = app.shown.get(&id) else {
            for line in 0..9 {
                let y = y + line * 2;
                if y < inner.bottom() {
                    self.placeholder(inner.x, y, 9.min(inner.width));
                    self.placeholder(
                        inner.x + 12,
                        y,
                        (14 + line * 5 % 9).min(inner.width.saturating_sub(12)),
                    );
                }
            }
            return;
        };
        if let Some(error) = shown["error"].as_str() {
            let text = Paragraph::new(error.to_owned()).wrap(Wrap { trim: true });
            let text = text.style(Style::new().fg(self.t.red));
            self.frame
                .render_widget(text, Rect { y, ..inner }.intersection(inner));
            return;
        }
        let lines = self.value_lines(shown, inner.width);
        // With enough space, the lines stand apart.
        let airy = usize::from(inner.bottom().saturating_sub(y)) >= lines.len() * 2;
        for (at, line) in lines.into_iter().enumerate() {
            let y = y + at as u16 * if airy { 2 } else { 1 };
            if y < inner.bottom() {
                self.write(inner.x, y, inner.width, line);
            }
        }
    }

    fn value_lines(&self, shown: &Value, width: u16) -> Vec<Line<'static>> {
        let t = self.t;
        let doc = &shown["invoice"];
        let form = Form::new("", shown);
        let currency = form.fields.iter().find(|field| field.name == "currency");
        let currency = currency
            .map(|field| field.input.text.clone())
            .unwrap_or_default();
        let needed = ["vendor", "number", "date", "total"];
        let mut types = form.fields.iter().filter(|field| field.name == "type");
        let pays = types.any(|field| field.input.text == "invoice");
        let room = usize::from(width).saturating_sub(15);
        let mut lines = Vec::new();
        for field in &form.fields {
            let value = field.input.text.as_str();
            let shown = match field.name {
                "currency" | "tags" | "taxes" => continue,
                "type" if value == "invoice" => continue,
                "payment" | "type" => field.choice().unwrap_or(value).to_owned(),
                "date" | "due" => date(value),
                "total" | "net" if !value.is_empty() => money(value, &currency),
                _ => value.to_owned(),
            };
            let label = Span::styled(format!("{:<12}", field.label), t.dim());
            if value.is_empty() {
                let unclear = field.name == "payment" && pays;
                if needed.contains(&field.name) || unclear {
                    let missing = Span::styled("○ missing", Style::new().fg(t.red));
                    lines.push(Line::from(vec![label, missing]));
                }
                continue;
            }
            let (style, mark) = if field.found {
                // Nobody confirmed what BillCraft read.
                (
                    Style::new().fg(t.blue),
                    Span::styled("◇", Style::new().fg(t.blue)),
                )
            } else if field.name == "total" {
                (
                    Style::new().fg(t.green).add_modifier(Modifier::BOLD),
                    Span::styled("✓", Style::new().fg(t.green)),
                )
            } else {
                (t.text(), Span::styled("✓", Style::new().fg(t.green)))
            };
            let text = cut(&shown, room);
            let space = " ".repeat(room.saturating_sub(text.width()) + 1);
            lines.push(Line::from(vec![
                label,
                Span::styled(text, style),
                Span::raw(space),
                mark,
            ]));
        }
        for row in shown["details"]["tax_breakdown"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let label = cut(&format!("VAT {} %", text_of(&row["rate"])), 11);
            lines.push(Line::from(vec![
                Span::styled(format!("{label:<12}"), t.dim()),
                Span::styled(money(&text_of(&row["tax_amount"]), &currency), t.text()),
            ]));
        }
        let tags = shown["tags"].as_array().into_iter().flatten().map(text_of);
        let tags: Vec<_> = tags.collect();
        if !tags.is_empty() {
            let mut line = vec![Span::styled(format!("{:<12}", "Tags"), t.dim())];
            line.extend(self.tags(&tags, usize::from(width).saturating_sub(12)));
            lines.push(Line::from(line));
        }
        let warn = |text: String, color: Color| {
            let style = Style::new().fg(color).add_modifier(Modifier::BOLD);
            Line::styled(cut(&text, usize::from(width)), style)
        };
        let mut note = |text| {
            let text = cut(text, width.into());
            lines.push(Line::styled(text, Style::new().fg(t.blue)));
        };
        if form.fields.iter().any(|field| field.found && !field.usual) {
            note("◇ read in the PDF, e to check and save");
        }
        if form.fields.iter().any(|field| field.usual) {
            note("◇ payment usual for the vendor");
        }
        if doc["other_iban"] == true {
            lines.push(warn("▲ Other IBAN than saved for the vendor".into(), t.red));
        }
        if doc["not_invoice"] == true {
            lines.push(warn("▲ Probably not an invoice".into(), t.amber));
        }
        let usual = &shown["usual_payment"];
        if doc["type"] != "refund" && ["differs", "unread"].iter().any(|s| usual["state"] == *s) {
            let name = |value: &Value| text_of(value).replace('_', " ");
            let method = name(&usual["method"]);
            lines.push(warn(
                match usual["document"].as_str() {
                    None => format!("▲ Usually {method}, PDF not read"),
                    Some("open") => format!("▲ Usually {method}, here still open"),
                    Some(_) => format!("▲ Usually {method}, here {}", name(&usual["document"])),
                },
                t.amber,
            ));
        }
        if doc["type_question"] == true {
            lines.push(warn("? Invoice or credit note? Press ?".into(), t.blue));
        }
        if doc["same_invoice"]
            .as_array()
            .is_some_and(|list| !list.is_empty())
        {
            lines.push(warn("≈ Same invoice twice? Press ?".into(), t.violet));
        }
        let notice = &doc["price_notice"];
        if let Some(percent) = notice["percent"].as_u64() {
            lines.push(warn(format!("▲ {percent} % higher than usual"), t.amber));
            let mut line = self.chart(doc);
            if let Some(usual) = notice["usual"].as_f64() {
                let text = money(&amount_text(usual), &text_of(&notice["currency"]));
                line.push(Span::styled(format!("  usually {text}"), t.dim()));
            }
            lines.push(Line::from(line));
        }
        let erps = shown["erp"]["erps"].as_array().into_iter().flatten();
        for erp in erps.filter(|erp| erp["state"] != "not_sent") {
            let label = cut(&text_of(&erp["erp"]), 11);
            let state = text_of(&erp["state"]).replace('_', " ");
            lines.push(Line::from(vec![
                Span::styled(format!("{label:<12}"), t.dim()),
                Span::styled(state, t.text()),
            ]));
        }
        lines
    }

    fn tags(&self, tags: &[String], room: usize) -> Vec<Span<'static>> {
        let [open, close] = self.look.shapes.round;
        let mut spans = Vec::new();
        let mut used = 0;
        for (at, tag) in tags.iter().enumerate() {
            // The group matters less than the name.
            let name = tag.rsplit('/').next().unwrap_or(tag);
            let text = if open.is_empty() {
                format!(" {name} ")
            } else {
                name.to_owned()
            };
            let width = text.width() + open.width() + close.width() + 1;
            if used + width > room {
                spans.push(Span::styled(format!("+{}", tags.len() - at), self.t.dim()));
                break;
            }
            used += width;
            let color = self.t.tags[at % self.t.tags.len()];
            spans.push(Span::styled(open, Style::new().fg(color)));
            spans.push(Span::styled(text, Style::new().fg(self.t.text).bg(color)));
            spans.push(Span::styled(close, Style::new().fg(color)));
            spans.push(Span::raw(" "));
        }
        spans
    }

    /// Earlier totals of the vendor as small bars, and this one at the end.
    fn chart(&self, doc: &Value) -> Vec<Span<'static>> {
        const BARS: [&str; 8] = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
        let total = doc["amount"].as_f64().unwrap_or(0.0);
        let history = self.app.history(doc);
        let highest = history.iter().copied().fold(total, f64::max);
        let bar = |amount: f64| {
            let share = if highest > 0.0 { amount / highest } else { 0.0 };
            BARS[((share * 8.0).ceil() as usize).clamp(1, 8) - 1]
        };
        let earlier: String = history.iter().map(|amount| bar(*amount)).collect();
        vec![
            Span::styled(earlier, self.t.dim()),
            Span::styled(bar(total), Style::new().fg(self.t.amber)),
        ]
    }

    // ---------- PDF ----------

    fn pdf(&mut self, area: Rect) -> Option<Size> {
        let app = self.app;
        let id = app.document();
        let title = if app.text_view() {
            "PDF as text".to_owned()
        } else {
            format!("PDF {}/{}", app.page, app.page_count())
        };
        let inner = self.panel(area, title, app.large);
        let id = id?;
        if app.text_view() {
            self.pdf_text(inner, &id);
            return None;
        }
        let size = Size::new(inner.width, inner.height);
        if size.width == 0 || size.height == 0 {
            return None;
        }
        match app.picture_for(&id) {
            Some(Ok(picture)) => {
                let fits = picture.size();
                let place = Rect {
                    x: inner.x + inner.width.saturating_sub(fits.width) / 2,
                    width: fits.width.min(inner.width),
                    height: fits.height.min(inner.height),
                    ..inner
                };
                self.frame
                    .render_widget(ratatui_image::Image::new(picture), place);
            }
            Some(Err(error)) => {
                let text = Paragraph::new(error.clone()).wrap(Wrap { trim: true });
                self.frame
                    .render_widget(text.style(Style::new().fg(self.t.red)), inner);
            }
            None => self.waiting(inner, format!("Loading page {}", app.page)),
        }
        Some(size)
    }

    fn pdf_text(&mut self, inner: Rect, id: &str) {
        let app = self.app;
        let (text, style) = match app.texts.get(id) {
            None => return self.waiting(inner, "Loading the text".into()),
            Some(Err(error)) => (error.clone(), Style::new().fg(self.t.red)),
            Some(Ok(value)) => match value["text"].as_str() {
                Some(text) if !text.trim().is_empty() => (text.to_owned(), self.t.text()),
                _ => (
                    "BillCraft found no text in this PDF. Press o to open it".into(),
                    self.t.dim(),
                ),
            },
        };
        // Columns of the PDF are far apart, and there is little space here.
        let lines: Vec<_> = text
            .lines()
            .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
            .map(Line::from)
            .collect();
        let text = Paragraph::new(lines).wrap(Wrap { trim: true }).style(style);
        let hidden = (text.line_count(inner.width) as u16).saturating_sub(inner.height);
        let text = text.scroll((app.scroll.min(hidden), 0));
        self.frame.render_widget(text, inner);
    }

    /// A moving bar in the middle.
    fn waiting(&mut self, inner: Rect, text: String) {
        let text = format!("{} {text}", self.spinner());
        let width = (text.width() as u16).min(inner.width);
        let y = inner.y + inner.height / 2;
        let x = inner.x + (inner.width - width) / 2;
        let style = Style::new().fg(self.t.green);
        self.write(x, y.saturating_sub(1), width, Span::styled(text, style));
        let length = 24.min(inner.width);
        if !self.app.animations || inner.height < 4 {
            return;
        }
        let head = (self.app.frame as u16) % (length + 7);
        let spans: Vec<_> = (0..length)
            .map(|at| {
                let lit = at <= head && at + 7 > head;
                let color = if lit { self.t.green } else { self.t.line };
                Span::styled("━", Style::new().fg(color))
            })
            .collect();
        let x = inner.x + (inner.width - length) / 2;
        self.write(x, y + 1, length, spans);
    }

    // ---------- dialogs ----------

    fn dialog(&mut self, free: Rect) {
        let app = self.app;
        let t = self.t;
        let Some(dialog) = &app.dialog else {
            return;
        };
        let (title, color, lines) = match dialog {
            Dialog::Help => ("Keys", t.green, self.help()),
            Dialog::Edit(form) => return self.edit(free, form),
            Dialog::Accept {
                missing,
                warnings,
                unsaved,
                ..
            } => {
                let mut lines = Vec::new();
                for warning in warnings {
                    lines.push(Line::styled(
                        format!("▲ {warning}"),
                        Style::new().fg(t.amber),
                    ));
                }
                if missing.is_empty() {
                    lines.push("Accept this invoice?".into());
                    let text = "Exports and ERP transfers that are set to run automatically start right away.";
                    lines.push(Line::styled(text, t.dim()));
                    lines.push(Line::default());
                    lines.push(self.choice("y", "accept"));
                } else {
                    let text = format!("○ Missing: {}", missing.join(", "));
                    lines.push(Line::styled(text, Style::new().fg(t.red)));
                    if *unsaved {
                        let text = "BillCraft read values in the PDF that nobody saved yet.";
                        lines.push(Line::styled(text, t.dim()));
                    }
                    lines.push(Line::default());
                    lines.push(self.choice("e", "enter the values"));
                    lines.push(self.choice("y", "accept it anyway"));
                }
                lines.push(self.choice("esc", "cancel"));
                ("Accept", t.green, lines)
            }
            Dialog::Transfer(id) => match app.transfer(id) {
                Some(transfer) => ("Accept", t.green, self.transfer(transfer)),
                None => return,
            },
            Dialog::Type(_) => (
                "Invoice or credit note?",
                t.blue,
                vec![
                    "What is this document?".into(),
                    Line::default(),
                    self.choice("1", "an invoice"),
                    self.choice("2", "a credit note"),
                    self.choice("3", "something else"),
                ],
            ),
            Dialog::Same { found, at, .. } => {
                let lines = match found {
                    None => vec![Line::styled(
                        format!("{} Comparing", self.spinner()),
                        Style::new().fg(t.violet),
                    )],
                    Some(found) => self.compare(found, *at),
                };
                ("Same invoice twice?", t.violet, lines)
            }
            Dialog::Issue { issue, reason } => {
                let mut lines = vec![Line::from(text_of(&issue["detail"])), Line::default()];
                match reason {
                    None => {
                        lines.push(self.choice("1", "I know about it"));
                        lines.push(self.choice("2", "ignore it"));
                        if issue["document"].is_string() {
                            lines.push(self.choice("e", "edit the invoice"));
                        }
                    }
                    Some(reason) => {
                        lines.push("Why can this be ignored?".into());
                        lines.push(Line::from(vec![
                            Span::styled("› ", Style::new().fg(t.green)),
                            Span::raw(reason.text.clone()),
                            Span::styled("▏", Style::new().fg(t.green)),
                        ]));
                    }
                }
                ("Question", t.amber, lines)
            }
        };
        let width = 60.min(free.width);
        let text = Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .style(t.text().bg(t.raised));
        let height = text.line_count(width.saturating_sub(4)) as u16 + 4;
        let inner = self.window(free, title, color, width, height);
        self.frame.render_widget(text, inner);
    }

    /// An empty window in the middle, and the space in it.
    fn window(&mut self, free: Rect, title: &str, color: Color, width: u16, height: u16) -> Rect {
        let height = height.min(free.height);
        let area = Rect::new(
            free.x + (free.width - width) / 2,
            free.y + (free.height - height) / 2,
            width,
            height,
        );
        self.frame.render_widget(Clear, area);
        let style = Style::new().fg(color).add_modifier(Modifier::BOLD);
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(color))
            .title(Span::styled(format!(" {title} "), style))
            .style(Style::new().bg(self.t.raised));
        self.frame.render_widget(block, area);
        Rect::new(
            area.x + 2,
            area.y + 2,
            width.saturating_sub(4),
            height.saturating_sub(4),
        )
    }

    fn choice(&self, key: &str, what: &str) -> Line<'static> {
        let style = Style::new().fg(self.t.green).add_modifier(Modifier::BOLD);
        Line::from(vec![
            Span::styled(format!("{key:>3}  "), style),
            Span::raw(what.to_owned()),
        ])
    }

    fn help(&self) -> Vec<Line<'static>> {
        let keys = [
            ("↑↓", "select, also with j and k"),
            ("tab", "Inbox or open questions"),
            ("e", "edit the values"),
            ("a", "accept"),
            ("i", "ignore"),
            ("u", "undo the last ignore"),
            ("?", "answer the question about the document"),
            ("←→", "pages of the PDF"),
            ("p", "large PDF"),
            ("t", "PDF as picture or text"),
            ("pgdn", "move the text, also pgup"),
            ("o", "open the PDF in its own program"),
            ("/", "search in the list"),
            ("r", "load everything again"),
            ("q", "quit"),
        ];
        let style = Style::new().fg(self.t.green).add_modifier(Modifier::BOLD);
        keys.iter()
            .map(|(key, what)| {
                let space = " ".repeat(6_usize.saturating_sub(key.width()));
                Line::from(vec![
                    Span::styled(format!("{key}{space}"), style),
                    Span::raw(*what),
                ])
            })
            .collect()
    }

    fn transfer(&self, transfer: &Transfer) -> Vec<Line<'static>> {
        let t = self.t;
        let line = |step: &Step, text: String| {
            let (sign, color) = match step {
                Step::Running => (self.spinner(), t.green),
                Step::Done(_) => ("✓", t.green),
                Step::Skipped => ("○", t.dim),
                Step::Failed(_) => ("✗", t.red),
            };
            Line::from(vec![
                Span::styled(format!("{sign} "), Style::new().fg(color)),
                Span::raw(text),
            ])
        };
        let first = match transfer.accepted {
            true => line(&Step::Done(""), format!("{} is accepted", transfer.name)),
            false => line(&Step::Running, format!("Accepting {}", transfer.name)),
        };
        let mut lines = vec![first];
        if transfer.accepted && transfer.asked == 0 {
            lines.push(line(&Step::Running, "Looking for ERP transfers".into()));
        }
        for (erp, step) in &transfer.erps {
            let text = match step {
                Step::Running => format!("Sending to {erp}"),
                Step::Done(state) => format!("In {erp} as {state}"),
                Step::Skipped => format!("Not sent to {erp} automatically"),
                Step::Failed(error) => format!("{erp}: {error}"),
            };
            lines.push(line(step, text));
        }
        lines.push(Line::default());
        // One part for accepting, and one for each ERP.
        let steps = transfer.erps.len() + 1;
        let waits = transfer
            .erps
            .iter()
            .filter(|(_, step)| *step == Step::Running);
        let finished = if transfer.done {
            steps
        } else {
            (steps - waits.count() - 1) + usize::from(transfer.accepted)
        };
        let length = 56;
        let full = length * finished / steps;
        let pulse = self.app.frame % (length - full).max(1);
        let spans = (0..length).map(|at| {
            let lit = at < full || !transfer.done && self.app.animations && at == full + pulse;
            let color = if lit { t.green } else { t.line };
            Span::styled("━", Style::new().fg(color))
        });
        lines.push(Line::from(spans.collect::<Vec<_>>()));
        lines
    }

    fn compare(&self, found: &Value, at: usize) -> Vec<Line<'static>> {
        let t = self.t;
        let this = &found["document"];
        let others = found["others"].as_array().map_or(&[][..], Vec::as_slice);
        let Some(other) = others.get(at) else {
            return Vec::new();
        };
        let total = |doc: &Value| {
            let total = doc["total"].as_f64().map(amount_text);
            total.map_or("–".into(), |total| {
                money(&total, &text_of(&doc["currency"]))
            })
        };
        let sent = |doc: &Value| {
            let list = doc["sent"].as_array().into_iter().flatten().map(text_of);
            list.collect::<Vec<_>>().join(", ")
        };
        let row = |name: &str, a: String, b: String| {
            let color = if a == b { t.text } else { t.amber };
            let cell = |text: &str| {
                let text = cut(text, 20);
                let space = " ".repeat(21_usize.saturating_sub(text.width()));
                Span::styled(format!("{text}{space}"), Style::new().fg(color))
            };
            let label = Span::styled(format!("{name:<11}"), t.dim());
            Line::from(vec![label, cell(&a), cell(&b)])
        };
        let text = |name: &'static str| (text_of(&this[name]), text_of(&other[name]));
        let mut lines = vec![row("", "This document".into(), "The other one".into())];
        for (name, key) in [("Vendor", "vendor"), ("Number", "number")] {
            let (a, b) = text(key);
            lines.push(row(name, a, b));
        }
        let (a, b) = text("date");
        lines.push(row("Date", date(&a), date(&b)));
        lines.push(row("Total", total(this), total(other)));
        let (a, b) = text("file");
        lines.push(row("File", a, b));
        let (a, b) = text("status");
        lines.push(row("State", a, b));
        lines.push(row("Sent to", sent(this), sent(other)));
        if others.len() > 1 {
            let text = format!(
                "{} of {} similar documents, ←→ for the next",
                at + 1,
                others.len()
            );
            lines.push(Line::styled(text, t.dim()));
        }
        lines.push(Line::default());
        lines.push(self.choice("1", "keep this one, the other goes to the trash"));
        lines.push(self.choice("2", "keep the other one, this goes to the trash"));
        lines.push(self.choice("3", "keep both, they are different"));
        lines
    }

    fn edit(&mut self, free: Rect, form: &Form) {
        let t = self.t;
        let width = 66.min(free.width);
        let below = match &form.error {
            Some(_) => 3,
            None => 1,
        };
        let count = form.fields.len() as u16;
        let inner = self.window(free, "Edit", t.green, width, count + below + 5);
        let room = usize::from(inner.width).saturating_sub(14);
        let shown = inner.height.saturating_sub(below + 1).max(1);
        let first = (form.at as u16 + 1).saturating_sub(shown);
        for (at, field) in form.fields.iter().enumerate().skip(first.into()) {
            let y = inner.y + at as u16 - first;
            if y >= inner.y + shown {
                break;
            }
            let here = at == form.at;
            let back = if here { t.bar } else { t.raised };
            let label_style = if here {
                Style::new().fg(t.green)
            } else {
                t.dim()
            };
            let sign = if here { "›" } else { " " };
            self.write(
                inner.x,
                y,
                inner.width,
                Span::styled(
                    format!("{sign} {:<11}", field.label),
                    label_style.bg(t.raised),
                ),
            );
            let color = match () {
                () if field.found => t.blue,
                () if field.changed() => t.amber,
                () => t.text,
            };
            let style = Style::new().fg(color).bg(back);
            let x = inner.x + 13;
            let space = inner.width.saturating_sub(13);
            self.write(x, y, space, Span::styled(" ".repeat(space.into()), style));
            if let Some(choice) = field.choice().filter(|_| !field.choices.is_empty()) {
                let text = if here {
                    format!("‹ {choice} ›")
                } else {
                    choice.to_owned()
                };
                self.write(x, y, space, Span::styled(text, style));
                continue;
            }
            let value = &field.input.text;
            if value.is_empty() && !here {
                continue;
            }
            if value.is_empty() {
                let hint = cut(field.hint, room);
                self.write(x, y, space, Span::styled(hint, t.dim().bg(back)));
            }
            // A long text moves along with the cursor.
            let letters: Vec<_> = value.chars().collect();
            let mut start = 0;
            let width = |start: usize| -> usize {
                let before: String = letters[start..field.input.cursor].iter().collect();
                before.width()
            };
            while here && start < field.input.cursor && width(start) > room {
                start += 1;
            }
            let left = width(start);
            let text: String = letters[start..].iter().collect();
            let text = if here { text } else { cut(&text, room) };
            if !text.is_empty() {
                self.write(x, y, space, Span::styled(text, style));
            }
            if here && !form.saving {
                let place = Position::new(x + left as u16, y);
                self.frame.set_cursor_position(place);
            }
        }
        let y = inner.bottom().saturating_sub(below);
        let note = if form.saving {
            (format!("{} Saving", self.spinner()), t.green)
        } else if let Some(error) = &form.error {
            let color = if form.new_vendor.is_some() {
                t.amber
            } else {
                t.red
            };
            (error.clone(), color)
        } else if form.fields.iter().any(|field| field.found) {
            (
                "Blue values are suggestions. Check them, then ⏎ saves".into(),
                t.blue,
            )
        } else {
            ("⏎ saves, esc cancels".into(), t.dim)
        };
        let text = Paragraph::new(note.0).wrap(Wrap { trim: true });
        let text = text.style(Style::new().fg(note.1).bg(t.raised));
        let place = Rect {
            y,
            height: below,
            ..inner
        };
        self.frame.render_widget(text, place.intersection(inner));
    }

    /// The message in place of the keys, so that it does not cover the PDF.
    fn notice_line(&mut self, area: Rect) {
        if let Some((text, tone, _)) = &self.app.notice {
            let color = match tone {
                Tone::Good => self.t.green,
                Tone::Bad => self.t.red,
                Tone::Plain => self.t.blue,
            };
            self.frame.render_widget(Clear, area);
            let width = usize::from(area.width);
            let text = cut(&format!(" {text}"), width);
            self.write(
                area.x,
                area.y,
                area.width,
                Span::styled(text, Style::new().fg(color)),
            );
        }
    }

    /// A short message at the bottom of the list and the values.
    fn notice(&mut self, free: Rect) {
        let t = self.t;
        let Some((text, tone, _)) = &self.app.notice else {
            return;
        };
        let (sign, color) = match tone {
            Tone::Good => ("✓", t.green),
            Tone::Bad => ("✗", t.red),
            Tone::Plain => ("●", t.blue),
        };
        let text = format!("{sign} {text}");
        let width = (text.width() as u16 + 4).min(free.width);
        let text = Paragraph::new(text).wrap(Wrap { trim: true });
        let height = (text.line_count(width.saturating_sub(4)) as u16 + 2).min(free.height);
        let area = Rect::new(
            free.x + (free.width - width) / 2,
            free.bottom() - height,
            width,
            height,
        );
        self.frame.render_widget(Clear, area);
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(color))
            .padding(ratatui::widgets::Padding::horizontal(1));
        let text = text.block(block).style(t.text().bg(t.raised));
        self.frame.render_widget(text, area);
    }
}

fn kind_name(kind: &str) -> String {
    let name = match kind {
        "type_question" => "Invoice or credit note?",
        "same_invoice" => "Same invoice twice?",
        "higher_price" => "Higher than usual",
        "payment_reminder" => "Payment reminder",
        "missing_tag" => "Tag missing",
        "missing_pdf" => "PDF missing",
        "missing_invoice" => "Invoice did not arrive",
        "erp_sync" => "ERP transfer",
        "vendor_sync" => "Vendor in the ERP",
        "erp_key" => "ERP key expires",
        other => {
            let mut name = other.replace('_', " ");
            if let Some(first) = name.get_mut(0..1) {
                first.make_ascii_uppercase();
            }
            return name;
        }
    };
    name.into()
}

#[cfg(test)]
mod tests {
    use super::super::app::tests::{app, press, shown};
    use super::super::theme::{PLAIN, POWERLINE};
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::KeyCode;
    use ratatui::Terminal;
    use serde_json::json;

    fn screen(app: &App, width: u16, height: u16, shapes: Shapes) -> (String, Option<Size>) {
        let look = Look {
            theme: Theme::new(false, true),
            shapes,
        };
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut room = None;
        terminal
            .draw(|frame| room = draw(frame, app, &look))
            .unwrap();
        (terminal.backend().to_string(), room)
    }

    #[test]
    fn the_inbox_shows_the_list_the_values_and_the_pdf() {
        let app = app();
        let (text, room) = screen(&app, 130, 32, POWERLINE);
        for part in [
            "Inbox 3",
            "Questions 1",
            "invoice or credit note?",
            "same invoice twice?",
            "ready to check",
            "Water Works",
            "33.33 €",
            "House",
            "Loading page 1",
            "1 of 3",
            "\u{e0b0}",
        ] {
            assert!(text.contains(part), "{part}\n{text}");
        }
        assert!(room.is_some());
        let (text, _) = screen(&app, 120, 32, PLAIN);
        assert!(!text.contains(|letter| ('\u{e000}'..'\u{f8ff}').contains(&letter)));
    }

    #[test]
    fn every_dialog_fits_into_every_size() {
        let mut app = app();
        // Names of files can contain anything.
        let odd = "❤️❤️ Rechnung\t2026\t12\tMuster GmbH long.pdf".repeat(3);
        let note = json!({"vendor": odd, "type": "invoice", "note": "❤️\n".repeat(80)});
        shown(&mut app, "one", json!({ "invoice": note }));
        let compared = json!({"document": {"id": "three", "vendor": "Paper & Co with a long name", "file": odd, "total": 1.5},
            "others": [{"id": "one"}]});
        shown(&mut app, "two", json!({"missing": ["total"]}));
        let sizes = [(1, 1), (10, 5), (40, 12), (80, 24), (200, 60)];
        let check = |app: &App| {
            for (width, height) in sizes {
                screen(app, width, height, POWERLINE);
            }
        };
        check(&app);
        for keys in ["h", "e", "ekk", "a", "ay", "jj?", "p", "/acme"] {
            for letter in keys.chars() {
                press(&mut app, KeyCode::Char(letter));
                check(&app);
            }
            app.message(super::super::app::Message::Compared(
                "three".into(),
                Ok(compared.clone()),
            ));
            check(&app);
            press(&mut app, KeyCode::Esc);
            press(&mut app, KeyCode::Esc);
            press(&mut app, KeyCode::Home);
        }
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Enter);
        check(&app);
        press(&mut app, KeyCode::Char('2'));
        check(&app);
    }

    #[test]
    fn values_from_the_pdf_are_told_apart_from_saved_ones() {
        let mut app = app();
        let more = json!({"missing": ["number"], "invoice": {"vendor": "Acme", "type": "invoice"},
            "suggestions": {"invoice_id": {"value": "A-77"}, "amount": {"value": "39.9"}},
            "details": {"fields": {}}});
        shown(&mut app, "one", more);
        let (text, _) = screen(&app, 120, 32, POWERLINE);
        assert!(text.contains("A-77") && text.contains("39.90"), "{text}");
        assert!(text.contains("read in the PDF") && text.contains("○ missing"));
    }

    #[test]
    fn control_characters_of_a_document_never_reach_the_terminal() {
        let mut app = app();
        app.as_text = true;
        let text = json!({"text": "before\u{1b}]0;title\u{7}\u{9b}31mafter"});
        app.message(super::super::app::Message::Text("one".into(), Ok(text)));
        let (text, _) = screen(&app, 120, 32, POWERLINE);
        assert!(text.contains("before"));
        assert!(!text.contains(|letter: char| letter != '\n' && letter.is_control()));
    }

    #[test]
    fn texts_are_shortened_by_their_width() {
        assert_eq!(cut("Müller", 6), "Müller");
        assert_eq!(cut("Müller GmbH", 6), "Mülle…");
        assert_eq!(cut("日本語", 5), "日本…");
        assert_eq!(cut("abc", 0), "");
        assert_eq!(money("-45.5", "EUR"), "−45.50 €");
        assert_eq!(money("312", ""), "312.00");
    }
}
