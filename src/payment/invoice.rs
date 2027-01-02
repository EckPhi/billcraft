//! Invoice suggestions with source evidence, separate from printed slip values.
use super::{layout, Evidence};
mod columns;
mod credit;
mod details;
mod discount;
#[cfg(test)]
#[path = "invoice/tests.rs"]
mod layouts;
mod method;
mod period;
pub(crate) mod remembered;
mod sender;
pub(super) use details::scalar_from_quote;
pub(crate) use details::{
    details_from_layout, is_detail_label, is_table_header, DetailedSuggestions,
};
pub(crate) use method::{
    suggest as suggest_method, weigh_usual, Data as PaymentData, State as UsualState,
};
/// Whether the text is the heading of a credit note.
pub(crate) fn credit_note_heading(text: &str) -> bool {
    credit::heading(text)
}
/// Whether the text mentions a direct debit or an earlier payment, so that a printed account can be
/// the customer's own.
pub(crate) fn mentions_collection(text: &str) -> bool {
    text.lines().any(details::collection_notice)
}
pub(crate) use columns::{
    before_tax, clear_date, cut, number as printed_number, unsure_totals, DAY,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const FIELDS: &[&str] = &[
    "vendor",
    "invoice_id",
    "date",
    "amount",
    "currency",
    "vendor_address",
    "vendor_vat_id",
    "vendor_tax_id",
    "vendor_email",
    "vendor_phone",
    "vendor_website",
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Suggestion {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ocr: bool,
    /// From the invoice data in or beside the PDF, not from a page.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub e_invoice: bool,
    /// From the place where an earlier invoice of the vendor had it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remembered: bool,
    pub value: String,
    pub evidence: Evidence,
}

pub type Suggestions = BTreeMap<String, Suggestion>;

pub fn record_review(
    metadata: &mut BTreeMap<String, serde_json::Value>,
    fields: &serde_json::Value,
) {
    let Some(fields) = fields.as_array() else {
        return;
    };
    let key = "invoice_ocr_reviewed";
    let prior = metadata.get(key).and_then(serde_json::Value::as_array);
    let reviewed: Vec<_> = FIELDS
        .iter()
        .copied()
        .filter(|field| {
            fields
                .iter()
                .chain(prior.into_iter().flatten())
                .any(|value| value.as_str() == Some(field))
        })
        .collect();
    if !reviewed.is_empty() {
        metadata.insert(key.into(), serde_json::json!(reviewed));
    }
}

pub fn record_vendor_details(
    metadata: &mut BTreeMap<String, serde_json::Value>,
    details: &serde_json::Value,
) {
    let Some(details) = details.as_object() else {
        return;
    };
    let key = "invoice_vendor_details";
    let mut saved = metadata
        .get(key)
        .and_then(serde_json::Value::as_object)
        .cloned()
        .unwrap_or_default();
    for field in FIELDS.iter().filter(|field| field.starts_with("vendor_")) {
        if let Some(value) = details.get(*field).and_then(serde_json::Value::as_str) {
            if value.trim().is_empty() {
                saved.remove(*field);
            } else if let Some(value) = normalize(field, value) {
                saved.insert((*field).into(), value.into());
            }
        }
    }
    if saved.is_empty() {
        metadata.remove(key);
    } else {
        metadata.insert(key.into(), serde_json::Value::Object(saved));
    }
}

pub fn normalize(field: &str, raw: &str) -> Option<String> {
    let address;
    let raw = if field == "vendor_address" {
        address = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        address.as_str()
    } else {
        raw.trim()
    };
    if raw.is_empty() || raw.len() > 256 || raw.chars().any(char::is_control) {
        return None;
    }
    match field {
        "vendor" | "invoice_id" | "vendor_address" | "vendor_vat_id" | "vendor_tax_id" => {
            Some(raw.to_owned())
        }
        "vendor_email" => {
            let (local, domain) = raw.split_once('@')?;
            (!local.is_empty()
                && domain.contains('.')
                && !domain.contains('@')
                && !raw.chars().any(char::is_whitespace))
            .then(|| raw.into())
        }
        "vendor_phone" => (raw.bytes().filter(u8::is_ascii_digit).count() >= 5
            && raw
                .chars()
                .all(|c| c.is_ascii_digit() || "+()./ -".contains(c)))
        .then(|| raw.into()),
        "vendor_website" => {
            let url = if raw.contains("://") {
                raw.to_owned()
            } else {
                format!("https://{raw}")
            };
            let url = reqwest::Url::parse(&url).ok()?;
            (matches!(url.scheme(), "http" | "https")
                && url.username().is_empty()
                && url.password().is_none()
                && url.host_str().is_some_and(|host| host.contains('.')))
            .then(|| raw.into())
        }
        "date" => {
            let date = crate::template::parse_date(raw)?;
            chrono::NaiveDate::parse_from_str(&date, "%Y-%m-%d").ok()?;
            Some(date)
        }
        "amount" if !raw.contains('%') => crate::invoice_details::printed_decimal(raw),
        "currency" => match raw {
            "£" => Some("GBP".into()),
            _ => super::normalize(field, &raw.to_ascii_uppercase()),
        },
        _ => None,
    }
}

/// The fields that describe the supplier.
fn vendor_value(line: &str) -> Option<(&'static str, &str)> {
    let line = line.trim();
    // Only the text next to the label: more columns can follow.
    let (label, raw) = line
        .split_once(':')
        .or_else(|| line.split_once("  "))
        .or_else(|| line.split_once('\t'))?;
    let field = match label.trim().to_lowercase().trim_end_matches('.') {
        "vendor" | "supplier" | "lieferant" | "rechnungsaussteller" => "vendor",
        "supplier address"
        | "vendor address"
        | "lieferantenanschrift"
        | "anschrift des rechnungsausstellers" => "vendor_address",
        "uid" | "uid-nr" | "ust-idnr" | "ust-id" | "vat id" | "vat number" => "vendor_vat_id",
        "supplier tax id" | "tax id" | "steuernummer" => "vendor_tax_id",
        "supplier email" | "vendor email" | "e-mail" | "email" => "vendor_email",
        "supplier phone" | "vendor phone" | "telefon" | "tel" => "vendor_phone",
        "web" | "website" | "homepage" => "vendor_website",
        _ => return None,
    };
    let raw = invoice_columns(raw).next().unwrap_or_default();
    (field != "vendor" || !columns::is_label(raw)).then_some((field, raw))
}

fn pdf_pages(extraction: &crate::pdf_text::Extraction) -> Vec<layout::Page> {
    if extraction.status != crate::pdf_text::TextStatus::Extracted || extraction.pages > 20 {
        return Vec::new();
    }
    first_pages(extraction)
}

/// Also those of a PDF that could not be read completely.
fn first_pages(extraction: &crate::pdf_text::Extraction) -> Vec<layout::Page> {
    extraction
        .text
        .split('\u{c}')
        .take(20)
        .enumerate()
        .map(|(index, text)| layout::Page {
            number: index as u32 + 1,
            lines: text
                .lines()
                .map(|line| layout::Line {
                    text: line.into(),
                    region: None,
                })
                .collect(),
        })
        .collect()
}

/// The total that the pages print, unless they print several.
pub(crate) fn printed_total(extraction: &crate::pdf_text::Extraction) -> Option<Suggestion> {
    let pages = first_pages(extraction);
    let mut details = details_from_layout(&pages).details.fields;
    let total = details.remove(&crate::invoice_details::Field::Total);
    total
        .flatten()
        .or_else(|| from_layout(&pages).remove("amount"))
}

pub fn from_pdf_text(extraction: &crate::pdf_text::Extraction) -> Suggestions {
    let mut suggestions = from_layout(&pdf_pages(extraction));
    for field in suggestions.values_mut() {
        field.ocr = extraction.ocr_text_pages.contains(&field.evidence.page);
    }
    suggestions
}

pub fn include_local_payments(
    analysis: &mut Option<super::Analysis>,
    text: &crate::pdf_text::Extraction,
) {
    if analysis
        .as_ref()
        .is_some_and(|result| result.classification == "standalone_slip")
    {
        return;
    }
    let pages = pdf_pages(text);
    let mut printed = payment_from_layout(&pages);
    let mut detailed = details_from_layout(&pages);
    detailed.mark_ocr(|page| text.ocr_text_pages.contains(&page));
    for instruction in &mut printed {
        instruction.printed_ocr = text.ocr_text_pages.contains(&instruction.evidence.page);
    }
    if printed.is_empty() && detailed.is_empty() {
        return;
    }
    let analysis = analysis.get_or_insert_with(|| super::Analysis {
        classification: if !from_layout(&pages).is_empty() {
            "ordinary_invoice"
        } else {
            "uncertain"
        }
        .into(),
        pages: text.pages,
        partial: false,
        model: "local-pdf-text".into(),
        instructions: Vec::new(),
        warnings: Vec::new(),
        detailed_invoice: Default::default(),
        qr_locations: Vec::new(),
        invoice: Suggestions::new(),
    });
    analysis.detailed_invoice = std::mem::take(&mut analysis.detailed_invoice).with_local(detailed);
    printed.retain(|candidate| {
        !analysis
            .instructions
            .iter()
            .any(|prior| same_printed_instruction(prior, candidate))
    });
    let local_pages: BTreeSet<_> = printed
        .iter()
        .map(|instruction| instruction.evidence.page)
        .collect();
    let mut codes = Vec::new();
    analysis.instructions.retain_mut(|instruction| {
        if instruction.qr_code.is_some() && local_pages.contains(&instruction.evidence.page) {
            let mut code = super::Instruction::new(instruction.evidence.page, "QR code".into());
            if instruction.printed.is_empty() {
                code.warnings = std::mem::take(&mut instruction.warnings);
                code.warnings
                    .retain(|warning| warning != super::worker::UNPAIRED_QR);
            }
            code.qr = std::mem::take(&mut instruction.qr);
            code.qr_code = instruction.qr_code.take();
            if let Some(observation) = &code.qr_code {
                code.evidence.clone_from(&observation.evidence);
            }
            instruction
                .warnings
                .retain(|warning| warning != super::worker::UNPAIRED_QR);
            codes.push(code);
            !instruction.printed.is_empty()
        } else {
            true
        }
    });
    analysis.instructions.extend(printed);
    if !codes.is_empty() {
        super::worker::attach_codes(analysis, codes);
    }
    enforce_invoice_transfer_amounts(analysis);
}

fn same_printed_instruction(a: &super::Instruction, b: &super::Instruction) -> bool {
    if !a.invoice_text || !b.invoice_text || a.evidence.page != b.evidence.page {
        return false;
    }
    let iban = |instruction: &super::Instruction| {
        instruction
            .printed
            .get("iban")
            .and_then(|value| value.normalized("iban"))
    };
    match (iban(a), iban(b)) {
        (Some(a_iban), Some(b_iban)) => {
            a_iban == b_iban
                && ["reference", "remittance"].iter().all(|field| {
                    let value = |instruction: &super::Instruction| {
                        instruction
                            .printed
                            .get(*field)
                            .and_then(|value| value.normalized(field))
                    };
                    value(a).zip(value(b)).is_none_or(|(a, b)| a == b)
                })
        }
        _ => a.evidence.quote == b.evidence.quote && a.printed.keys().eq(b.printed.keys()),
    }
}

pub(super) fn merge_printed_instructions(
    instructions: &mut Vec<super::Instruction>,
    printed: Vec<super::Instruction>,
) {
    for instruction in printed {
        if !instructions
            .iter()
            .any(|prior| same_printed_instruction(prior, &instruction))
        {
            instructions.push(instruction);
        }
    }
}

pub(crate) fn invoice_total_from_quote(quote: &str) -> Option<String> {
    let mut pairs = columns::pairs_of_quote(quote.trim().trim_start_matches('#')).into_iter();
    let total = pairs.find(|pair| {
        use crate::invoice_details::{total_label, weak_label};
        total_label(&pair.label) && !weak_label(&pair.label)
    })?;
    normalize("amount", &total.amount()?)
}

pub(super) fn invoice_currency_from_quote(quote: &str) -> Option<String> {
    let pairs = columns::pairs_of_quote(quote.trim().trim_start_matches('#'));
    pairs.iter().find_map(|pair| {
        if currency_label(&pair.label) {
            return normalize("currency", pair.value);
        }
        let total = crate::invoice_details::total_label(&pair.label);
        printed_currency(pair).filter(|_| total)
    })
}

fn currency_label(label: &str) -> bool {
    matches!(label, "currency" | "währung")
}

/// The currency of an amount, from its value or its label.
fn printed_currency(pair: &columns::Pair) -> Option<String> {
    let raw = pair.amount()?;
    normalize("amount", &raw)?;
    let (_, code) = crate::template::parse_amount(&raw)?;
    let code = code.or_else(|| {
        let last = pair.label.rsplit(' ').next()?.to_uppercase();
        let last = if last == "EURO" { "EUR" } else { &last };
        matches!(last, "EUR" | "USD" | "GBP" | "CHF" | "€" | "$" | "£").then(|| last.to_owned())
    })?;
    normalize("currency", &code)
}

/// The fields of a printed label, with how clearly it names them: the lowest rank counts.
fn printed_fields(
    pair: &columns::Pair,
    near_heading: bool,
    credit_note: bool,
    invoice: bool,
) -> Vec<(&'static str, u8, String)> {
    use columns::Number;
    let mut found = Vec::new();
    let label = pair.label.as_str();
    if pair.entry()
        && (columns::number_label(label).is_some() || columns::date_label(label).is_some())
    {
        // Another invoice in a list, for example one that was already paid.
    } else if let Some(kind) = columns::number_label(label) {
        let rank = match kind {
            // Next to it, the number of the credited invoice can have the usual label.
            Number::Credit if credit_note => 0,
            Number::Invoice => 1,
            Number::Credit if invoice => 3,
            Number::Credit => 1,
            Number::Plain if near_heading => 2,
            Number::Plain => return found,
        };
        if let Some(number) = columns::number(pair.value) {
            found.push(("invoice_id", rank, number));
            let date = columns::date_of_number(pair.value);
            found.extend(date.map(|date| ("date", rank, date)));
        }
    } else if let Some(clear) = columns::date_label(label) {
        let date = columns::date(pair.value);
        found.extend(date.map(|date| ("date", if clear { 1 } else { 2 }, date)));
    } else if currency_label(label) {
        let code = normalize("currency", pair.value);
        found.extend(code.map(|code| ("currency", 1, code)));
    } else {
        let total = crate::invoice_details::total_label(label);
        if total {
            let amount = pair.amount().and_then(|raw| normalize("amount", &raw));
            let clear = !crate::invoice_details::weak_label(label);
            let amount = amount.filter(|_| clear);
            found.extend(amount.map(|amount| ("amount", 1, amount)));
        }
        if total
            || crate::invoice_details::subtotal_label(label)
            || crate::invoice_details::balance_label(label)
        {
            found.extend(printed_currency(pair).map(|code| ("currency", 1, code)));
        }
    }
    found
}

/// The candidates for each field. Different values with the same rank leave it empty.
#[derive(Default)]
struct Found(BTreeMap<String, (u8, Option<Suggestion>)>);

impl Found {
    fn add(&mut self, field: &str, rank: u8, value: String, evidence: &Evidence) {
        let new = || {
            Some(Suggestion {
                remembered: false,
                ocr: false,
                e_invoice: false,
                value: value.clone(),
                evidence: evidence.clone(),
            })
        };
        match self.0.get_mut(field) {
            Some((known, _)) if *known < rank => {}
            Some((known, found)) if *known == rank => {
                if found.as_ref().is_some_and(|found| found.value != value) {
                    *found = None;
                }
            }
            _ => {
                self.0.insert(field.to_owned(), (rank, new()));
            }
        }
    }
}

pub(crate) fn explicit_transfer_amount(quote: &str) -> bool {
    let quote = quote
        .trim_start_matches(|c: char| c.is_whitespace() || "*_#".contains(c))
        .to_lowercase();
    ["zahlbetrag", "zu zahlen", "amount to pay", "payment amount"]
        .iter()
        .any(|label| {
            quote
                .strip_prefix(label)
                .is_some_and(|tail| tail.starts_with(|c: char| c == ':' || c.is_whitespace()))
        })
}

pub(crate) fn enforce_invoice_transfer_amounts(analysis: &mut super::Analysis) {
    let collection_notice = !analysis.detailed_invoice.collection_notices.is_empty();
    for instruction in analysis
        .instructions
        .iter_mut()
        .filter(|instruction| instruction.invoice_text)
    {
        if instruction.printed.get("amount").is_some_and(|candidate| {
            collection_notice || !explicit_transfer_amount(&candidate.evidence.quote)
        }) {
            instruction.printed.remove("amount");
            if collection_notice
                && !instruction
                    .warnings
                    .iter()
                    .any(|warning| warning == COLLECTION_WARNING)
            {
                instruction.warnings.push(COLLECTION_WARNING.into());
            }
            instruction.bind_identity();
        }
    }
}

fn invoice_columns(text: &str) -> impl Iterator<Item = &str> {
    text.trim()
        .split("  ")
        .map(str::trim)
        .filter(|cell| !cell.is_empty())
}

pub fn from_layout(pages: &[layout::Page]) -> Suggestions {
    let mut suggestions = Found::default();
    let mut senders = sender::Senders::default();
    let mut credited = BTreeSet::new();
    let on_first_page = |title: fn(&str) -> bool| {
        let page = pages.first();
        page.is_some_and(|page| details::invoice_lines(page).any(|line| title(&line.text)))
    };
    let invoice = on_first_page(invoice_title);
    let credit_note = !invoice && on_first_page(credit::title);
    for (page_index, page) in pages.iter().enumerate() {
        let texts: Vec<_> = details::invoice_lines(page)
            .map(|line| line.text.as_str())
            .collect();
        let pairs = columns::pairs(&texts);
        senders.read(page_index, &texts);
        let mut heading = None;
        let mut supplier_heading = None;
        for (index, line) in page
            .lines
            .iter()
            .take_while(|line| !layout::form(&line.text))
            .enumerate()
        {
            if invoice_title(&line.text) || credit::title(&line.text) {
                heading = Some(index);
            }
            let near_invoice_heading =
                heading.is_some_and(|heading| (1..=6).contains(&(index - heading)));
            let label = line.text.trim().to_ascii_lowercase();
            if ["bill to", "customer", "buyer", "rechnung an", "kunde"]
                .iter()
                .any(|prefix| label.starts_with(prefix))
            {
                supplier_heading = None;
            }
            if ["supplier:", "vendor:", "lieferant:", "rechnungsaussteller:"]
                .iter()
                .any(|prefix| label.starts_with(prefix))
            {
                supplier_heading = Some(index);
            }
            let supplier_section = supplier_heading.is_some_and(|heading| index - heading <= 6);
            let footer = page.lines[index.saturating_sub(2)..(index + 3).min(page.lines.len())]
                .iter()
                .flat_map(|line| invoice_columns(&line.text))
                .map(str::to_ascii_lowercase)
                .collect::<Vec<_>>();
            let supplier_footer = footer.iter().any(|cell| cell.starts_with("iban "))
                && footer
                    .iter()
                    .any(|cell| cell.starts_with("uid ") || cell.starts_with("vat "));
            let evidence = Evidence {
                page: page.number,
                quote: line.text.trim().to_owned(),
                region: line.region,
            };
            credited.extend(credit::credited_invoice(&line.text));
            for pair in &pairs[index] {
                credited.extend(credit::credited_by(pair));
                for (field, rank, value) in
                    printed_fields(pair, near_invoice_heading, credit_note, invoice)
                {
                    suggestions.add(field, rank, value, &evidence);
                }
            }
            for (field, raw) in vendor_value(&line.text)
                .into_iter()
                .chain(invoice_columns(&line.text).filter_map(|cell| {
                    let (field, raw) = vendor_value(cell).or_else(|| {
                        let (label, raw) = cell.split_once(' ')?;
                        let field = match label.to_ascii_lowercase().as_str() {
                            "uid" => "vendor_vat_id",
                            "web" => "vendor_website",
                            "tel" => "vendor_phone",
                            "e-mail" | "mail" => "vendor_email",
                            _ => return None,
                        };
                        Some((field, raw.trim()))
                    })?;
                    field.starts_with("vendor_").then_some((field, raw))
                }))
                .filter(|(field, _)| {
                    !field.starts_with("vendor_") || supplier_footer || supplier_section || {
                        let label = line.text.trim().to_ascii_lowercase();
                        [
                            "supplier ",
                            "vendor ",
                            "lieferanten",
                            "anschrift des rechnungsausstellers",
                        ]
                        .iter()
                        .any(|prefix| label.starts_with(prefix))
                    }
                })
            {
                if let Some(value) = normalize(field, raw) {
                    suggestions.add(field, 1, value, &evidence);
                }
            }
        }
    }
    if let Some((name, page, line)) = senders.only() {
        let (page, line) = (&pages[page], &pages[page].lines[line]);
        let evidence = Evidence {
            page: page.number,
            quote: line.text.trim().to_owned(),
            region: line.region,
        };
        // A label for the supplier is clearer.
        suggestions.add("vendor", 2, name, &evidence);
    }
    if let Some((value, evidence)) = details::unlabelled_total(pages) {
        // A label for the total is clearer, also if there are several different ones.
        suggestions.add("amount", 2, value, &evidence);
    }
    let mut suggestions: Suggestions = (suggestions.0.into_iter())
        .filter_map(|(field, (_, found))| Some((field, found?)))
        .collect();
    // A credit note can print only the number of the invoice that it is for.
    if suggestions
        .get("invoice_id")
        .is_some_and(|number| credited.contains(&number.value))
    {
        suggestions.remove("invoice_id");
    }
    suggestions
}

pub(crate) struct Suggested {
    pub values: Suggestions,
    /// The PDF text would not add anything.
    pub complete: bool,
}

/// What the review of a document suggests: the invoice data first, then the analysis, then the text.
pub(crate) fn suggestions(
    analysis: Option<&super::Analysis>,
    text: Option<&crate::pdf_text::Extraction>,
    organization: &str,
) -> Suggested {
    let mut values = analysis
        .map(|analysis| analysis.invoice.clone())
        .unwrap_or_default();
    if let Some(mut candidate) = values.remove("amount") {
        if let Some(value) = invoice_total_from_quote(&candidate.evidence.quote) {
            candidate.value = value;
            values.insert("amount".into(), candidate);
        }
    }
    drop_recipient(&mut values, organization);
    let complete = analysis.is_some_and(|found| found.classification == "standalone_slip")
        || values.len() >= FIELDS.len();
    if let Some(text) = text.filter(|_| !complete) {
        for (field, suggestion) in from_pdf_text(text) {
            values.entry(field).or_insert(suggestion);
        }
        drop_recipient(&mut values, organization);
    }
    let data = text.and_then(|text| text.e_invoice.as_ref());
    if let Some(data) = data.and_then(|read| read.data()) {
        values.extend(data.suggestions());
    }
    Suggested { values, complete }
}

/// The organization receives the invoices, so it is not the supplier.
pub(crate) fn drop_recipient(found: &mut Suggestions, organization: &str) {
    if found
        .get("vendor")
        .is_some_and(|vendor| sender::same(&vendor.value) == sender::same(organization))
    {
        found.remove("vendor");
    }
}

fn invoice_title(line: &str) -> bool {
    invoice_columns(line).any(|cell| {
        matches!(
            cell.to_lowercase().as_str(),
            "rechnung" | "invoice" | "tax invoice"
        )
    })
}

/// Only use explicit payment labels on the invoice portion of each page.
pub fn payment_from_layout(pages: &[layout::Page]) -> Vec<super::Instruction> {
    let columns = regex::Regex::new(r"\s{2,}|\t").expect("valid column separator");
    let bank = regex::Regex::new(r"(?i)^(IBAN|BIC|SWIFT(?:[/ -]BIC)?(?:-CODE)?)\s*[:.]?\s+(.+)$")
        .expect("valid bank label");
    let mut instructions = Vec::new();
    for page in pages {
        let lines: Vec<_> = details::invoice_lines(page).collect();
        let mut blocks = Vec::new();
        let mut start = 0;
        let mut has_iban = false;
        for (index, line) in lines.iter().enumerate() {
            let text = line.text.trim();
            let label = text
                .split_once(':')
                .map_or(text, |(label, _)| label)
                .trim()
                .to_lowercase();
            let iban = label == "iban"
                || bank
                    .captures(text)
                    .is_some_and(|capture| capture[1].eq_ignore_ascii_case("iban"));
            if index > start && (details::account_heading(&label) || iban && has_iban) {
                blocks.push(&lines[start..index]);
                start = index;
                has_iban = false;
            }
            has_iban |= iban;
        }
        blocks.push(&lines[start..]);
        for lines in blocks {
            let mut instruction = super::Instruction::new(page.number, String::new());
            instruction.invoice_text = true;
            for line in lines {
                let cells: Vec<_> = columns.split(line.text.trim()).collect();
                for (index, cell) in cells.iter().enumerate() {
                    let colons = cell.split_once(':').map(|(label, value)| {
                        (
                            label,
                            if value.trim().is_empty() {
                                cells.get(index + 1).copied().unwrap_or("")
                            } else {
                                value
                            },
                        )
                    });
                    let (label, value) = if let Some(fields) = colons {
                        fields
                    } else if let Some(matched) = bank.captures(cell) {
                        (
                            matched.get(1).unwrap().as_str(),
                            matched.get(2).unwrap().as_str(),
                        )
                    } else {
                        (*cell, cells.get(index + 1).copied().unwrap_or(""))
                    };
                    let key = label.trim().to_lowercase();
                    let field = match key.as_str() {
                        "zahlbetrag" | "zu zahlen" | "amount to pay" | "payment amount" => {
                            Some("amount")
                        }
                        "zahlungsreferenz" | "payment reference" => Some("reference"),
                        "kontoinhaber" | "account holder" => Some("payee"),
                        _ => layout::field(label).filter(|field| {
                            matches!(*field, "iban" | "bic" | "payee" | "remittance")
                        }),
                    };
                    let Some(field) = field else { continue };
                    if value.trim().is_empty() || value.len() > 512 {
                        continue;
                    }
                    let quote = line.text.trim();
                    let (raw, currency) = if field == "amount" {
                        layout::amount_currency(value)
                    } else {
                        (value, None)
                    };
                    let candidate = layout::candidate(field, raw, quote, page.number, line.region);
                    layout::insert(&mut instruction, field, candidate);
                    if let Some(currency) = currency {
                        let candidate = layout::candidate(
                            "currency",
                            currency,
                            quote,
                            page.number,
                            line.region,
                        );
                        layout::insert(&mut instruction, "currency", candidate);
                    }
                }
            }
            // Without a distinguishing payment label, an invoice total alone cannot produce
            // a transfer instruction. Conflicting accounts also make nearby fields ambiguous.
            if instruction.printed.is_empty() {
                continue;
            }
            let invoice_text = lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            if !payment_block_supports(
                &invoice_text,
                instruction
                    .printed
                    .values()
                    .map(|candidate| candidate.evidence.quote.as_str()),
            ) || instruction
                .printed
                .get("iban")
                .is_some_and(|candidate| candidate.state == "unsupported")
            {
                instruction.warnings.push("Printed payment fields could not be tied to one account block; verify the original page.".into());
                for field in instruction.printed.values_mut() {
                    field.state = "unsupported".into();
                    field.value = None;
                }
            }
            if let Some(anchor) = instruction
                .printed
                .get("iban")
                .or_else(|| instruction.printed.values().next())
            {
                instruction.evidence = anchor.evidence.clone();
            }
            flag_collection_method(
                &mut instruction,
                &page
                    .lines
                    .iter()
                    .map(|line| line.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
            );
            instruction.bind_identity();
            instructions.push(instruction);
        }
    }
    if pages
        .iter()
        .flat_map(details::invoice_lines)
        .any(|line| details::collection_notice(&line.text))
    {
        for instruction in &mut instructions {
            if instruction.printed.remove("amount").is_some() {
                instruction.warnings.push(COLLECTION_WARNING.into());
                instruction.bind_identity();
            }
        }
    }
    instructions
}

/// A payment group must be grounded in one independently delimited block.
pub(super) fn payment_block_supports<'a>(
    text: &str,
    quotes: impl IntoIterator<Item = &'a str>,
) -> bool {
    static ACCOUNT_START: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)\b[A-Z]{2}[ \t]*[0-9][ \t]*[0-9]").expect("IBAN prefix")
    });
    let text_key = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let quotes: Vec<_> = quotes.into_iter().map(text_key).collect();
    if quotes.is_empty() || quotes.iter().any(String::is_empty) {
        return false;
    }
    let mut blocks = vec![Vec::new()];
    for line in text.lines() {
        let heading = line
            .trim_matches(|c: char| c.is_whitespace() || "#*_".contains(c))
            .to_lowercase();
        let boundary = heading.is_empty()
            || [
                "bank name:",
                "alternative bank name:",
                "bank details:",
                "bank account:",
                "bankverbindung:",
                "alternative bankverbindung:",
            ]
            .iter()
            .any(|label| heading.starts_with(label));
        if boundary && blocks.last().is_some_and(|block| !block.is_empty()) {
            blocks.push(Vec::new());
        }
        if !heading.is_empty() {
            blocks.last_mut().expect("at least one block").push(line);
        }
    }
    static ACCOUNT_LABEL: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)\bIBAN\s*:").expect("IBAN label"));
    let mut matching = blocks.iter().filter(|block| {
        let text = text_key(&block.join(" "));
        if ACCOUNT_LABEL.find_iter(&text).count() > 1
            || !quotes.iter().all(|quote| {
                text.match_indices(quote).any(|(start, _)| {
                    let end = start + quote.len();
                    text[..start]
                        .chars()
                        .next_back()
                        .is_none_or(|ch| !ch.is_alphanumeric())
                        && text[end..]
                            .chars()
                            .next()
                            .is_none_or(|ch| !ch.is_alphanumeric())
                })
            })
        {
            return false;
        }
        let accounts: BTreeSet<_> = block
            .iter()
            .flat_map(|line| {
                ACCOUNT_START.find_iter(line).filter_map(|start| {
                    let tail = &line[start.start()..];
                    let end = tail
                        .char_indices()
                        .find(|(index, ch)| {
                            *index > 72 || !(ch.is_ascii_alphanumeric() || ch.is_whitespace())
                        })
                        .map_or(tail.len(), |(index, _)| index);
                    let account_text = &tail[..end];
                    account_text
                        .char_indices()
                        .filter(|(index, ch)| *index >= 15 && ch.is_whitespace())
                        .map(|(index, _)| &account_text[..index])
                        .chain(std::iter::once(account_text.trim_end()))
                        .find_map(|raw| super::normalize("iban", raw))
                })
            })
            .collect();
        accounts.len() <= 1
    });
    matching.next().is_some() && matching.next().is_none()
}

const COLLECTION_WARNING: &str =
    "The invoice mentions direct debit or prior payment. Check whether any transfer is required.";

pub fn flag_collection_method(instruction: &mut super::Instruction, text: &str) {
    if details::collection_notice(text) {
        instruction.printed.remove("amount");
        instruction.warnings.push(COLLECTION_WARNING.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn layout_keeps_leading_zeros_and_excludes_slip_amounts() {
        let pages = [layout::Page {
            number: 2,
            lines: [
                "Recipient column  RECHNUNG  Right column",
                "Datum  21.12.2026",
                "Nummer  00042",
                "Endbetrag  1.234,56 €",
                "Zahlungsanweisung",
                "Rechnungsbetrag: 9,99 EUR",
            ]
            .into_iter()
            .map(|text| layout::Line {
                text: text.into(),
                region: None,
            })
            .collect(),
        }];
        let suggestions = from_layout(&pages);
        assert_eq!(suggestions["invoice_id"].value, "00042");
        assert_eq!(suggestions["amount"].value, "1234.56");
        assert_eq!(suggestions["currency"].value, "EUR");
        assert_eq!(suggestions["date"].value, "2026-12-21");
        assert_eq!(suggestions["amount"].evidence.page, 2);
    }

    #[test]
    fn local_layout_with_conflicting_totals_abstains() {
        let pages = [layout::Page {
            number: 1,
            lines: ["Endbetrag: 100 EUR", "Endbetrag: 120 EUR"]
                .into_iter()
                .map(|text| layout::Line {
                    text: text.into(),
                    region: None,
                })
                .collect(),
        }];
        assert!(!from_layout(&pages).contains_key("amount"));
    }

    #[test]
    fn invoice_footer_supplies_vendor_and_bank_details_without_a_transfer_amount() {
        let pages = [layout::Page {
            number: 1,
            lines: [
                "RECHNUNG",
                "Customer Email: buyer@example.test",
                "Endbetrag: 82,00 EUR",
                "Der Betrag wird eingezogen",
                "Example GmbH  MAIL contact@example.test  IBAN AT61 1904 3002 3457 3201",
                "WEB https://example.test  SWIFT-BIC-CODE BKAUATWW  UID ATU12345678",
            ]
            .into_iter()
            .map(|text| layout::Line {
                text: text.into(),
                region: None,
            })
            .collect(),
        }];
        let suggestions = from_layout(&pages);
        assert_eq!(suggestions["vendor"].value, "Example GmbH");
        assert_eq!(suggestions["vendor_email"].value, "contact@example.test");
        assert_eq!(suggestions["vendor_vat_id"].value, "ATU12345678");
        let payment = payment_from_layout(&pages);
        assert_eq!(payment.len(), 1);
        assert!(payment[0].invoice_text);
        assert_eq!(payment[0].printed["iban"].state, "value");
        assert_eq!(payment[0].printed["bic"].value.as_deref(), Some("BKAUATWW"));
        assert!(!payment[0].printed.contains_key("amount"));
        assert!(payment[0].warnings[0].contains("direct debit"));
    }

    #[test]
    fn local_layout_does_not_combine_bank_fields_across_labeled_blocks() {
        let pages = [layout::Page {
            number: 1,
            lines: [
                "Invoice number: A",
                "Bank name: A",
                "IBAN: AT61 1904 3002 3457 3201",
                "Alternative bank name: B",
                "Payment reference: B-REF",
            ]
            .into_iter()
            .map(|text| layout::Line {
                text: text.into(),
                region: None,
            })
            .collect(),
        }];
        let analysis = payment_from_layout(&pages);
        assert_eq!(analysis.len(), 2);
        assert_eq!(
            analysis[0].printed["iban"].normalized("iban").as_deref(),
            Some("AT611904300234573201")
        );
        assert!(!analysis[0].printed.contains_key("reference"));
        assert!(!analysis[1].printed.contains_key("iban"));
        assert_eq!(
            analysis[1].printed["reference"]
                .normalized("reference")
                .as_deref(),
            Some("B-REF")
        );
    }

    #[test]
    fn recorded_review_preserves_explicitly_cleared_fields_across_saves() {
        let mut metadata = BTreeMap::new();
        record_review(&mut metadata, &json!(["vendor", "unknown"]));
        record_review(&mut metadata, &json!(["amount"]));
        assert_eq!(
            metadata["invoice_ocr_reviewed"],
            json!(["vendor", "amount"])
        );
    }
}

#[test]
fn detailed_invoice_extracts_rows_accounts_and_page_evidence() {
    use crate::invoice_details::{AccountField, Field, ItemField, TaxField};

    let manifest: serde_json::Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/payment-slips/detailed-pilot-manifest.json"
    ))
    .unwrap();
    let page = |number, text: &str| layout::Page {
        number,
        lines: text
            .lines()
            .map(|line| layout::Line {
                text: line.into(),
                region: None,
            })
            .collect(),
    };
    let first = manifest["cases"][0]["transcript"][0].as_str().unwrap();
    let (items, rest) = first.split_once("Notebook").unwrap();
    let pages = [
        page(1, items),
        page(2, &format!("Notebook{rest}\nDirect debit")),
    ];
    let suggestions = details_from_layout(&pages);
    assert_eq!(
        suggestions.details.fields[&Field::Total]
            .as_ref()
            .unwrap()
            .value,
        "41"
    );
    assert_eq!(
        suggestions.details.fields[&Field::OutstandingBalance]
            .as_ref()
            .unwrap()
            .value,
        "40"
    );
    let items = suggestions.details.items.unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(
        items[1][&ItemField::Description]
            .as_ref()
            .unwrap()
            .evidence
            .page,
        2
    );
    let taxes = suggestions.details.tax_breakdown.unwrap();
    assert_eq!(taxes[0][&TaxField::Rate].as_ref().unwrap().value, "20");
    assert_eq!(taxes[1][&TaxField::Rate].as_ref().unwrap().value, "10");
    let accounts = suggestions.details.accounts.unwrap();
    assert_eq!(accounts.len(), 2);
    assert_eq!(
        accounts[0][&AccountField::Reference]
            .as_ref()
            .unwrap()
            .value,
        "EXAMPLE-A"
    );
    assert_eq!(
        accounts[1][&AccountField::Reference]
            .as_ref()
            .unwrap()
            .value,
        "EXAMPLE-B"
    );
    assert_eq!(suggestions.collection_notices[0].page, 2);
    let no_due_date = details_from_layout(&[page(
        1,
        "Invoice number: 2\nAmount due: EUR 40.00\nPayment terms: Within 14 days",
    )]);
    assert!(!no_due_date.details.fields.contains_key(&Field::DueDate));
    assert!(!no_due_date.details.fields.contains_key(&Field::Total));
    assert!(payment_from_layout(&pages)
        .iter()
        .all(|instruction| !instruction.printed.contains_key("amount")));
}

pub(crate) const FIELD_SOURCES: &str = "invoice_field_sources";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum FieldSource {
    Manual,
    Ocr {
        page: u32,
    },
    PdfText {
        page: u32,
    },
    EInvoice {
        page: u32,
    },
    /// The place where an earlier invoice of the vendor had it.
    Remembered {
        page: u32,
    },
    /// What a person saved for the vendor, such as how it is usually paid.
    Vendor,
}

impl FieldSource {
    /// The saved name of where the value comes from.
    fn origin(&self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Ocr { .. } => "ocr",
            Self::PdfText { .. } => "pdf_text",
            Self::EInvoice { .. } => "e_invoice",
            Self::Remembered { .. } => "remembered",
            Self::Vendor => "vendor",
        }
    }

    pub(crate) fn page(&self) -> Option<u32> {
        match self {
            Self::Ocr { page }
            | Self::PdfText { page }
            | Self::EInvoice { page }
            | Self::Remembered { page } => Some(*page),
            Self::Manual | Self::Vendor => None,
        }
    }
}

pub(crate) type FieldSources = BTreeMap<String, FieldSource>;

fn detail_cells(value: &serde_json::Value) -> Vec<(String, &serde_json::Value)> {
    let mut cells = Vec::new();
    if let Some(fields) = value["fields"].as_object() {
        cells.extend(
            fields
                .iter()
                .map(|(key, value)| (format!("fields.{key}"), value)),
        );
    }
    for group in ["items", "tax_breakdown", "accounts"] {
        if let Some(rows) = value[group].as_array() {
            for (index, row) in rows.iter().enumerate() {
                if let Some(row) = row.as_object() {
                    cells.extend(
                        row.iter()
                            .map(|(key, value)| (format!("{group}.{index}.{key}"), value)),
                    );
                }
            }
        }
    }
    cells
}

pub(crate) fn field_values(doc: &crate::model::Document) -> BTreeMap<String, String> {
    let details = serde_json::to_value(&doc.invoice_details).expect("serializable invoice details");
    let mut values: BTreeMap<_, _> = detail_cells(&details)
        .into_iter()
        .map(|(key, value)| (key, value.as_str().unwrap_or_default().into()))
        .collect();
    let amount = values.remove("fields.total").unwrap_or_else(|| {
        doc.amount
            .map(|amount| amount.to_string())
            .unwrap_or_default()
    });
    values.extend([
        ("amount".into(), amount),
        ("vendor".into(), doc.vendor.clone()),
        ("invoice_id".into(), doc.invoice_id.clone()),
        ("date".into(), doc.date.clone()),
        ("currency".into(), doc.currency.clone().unwrap_or_default()),
        ("type".into(), doc.doc_type.clone()),
        ("note".into(), doc.note.clone()),
    ]);
    for field in FIELDS
        .iter()
        .copied()
        .filter(|field| field.starts_with("vendor_"))
    {
        let value = doc
            .metadata
            .get("invoice_vendor_details")
            .and_then(|details| details[field].as_str());
        values.insert(field.into(), value.unwrap_or_default().into());
    }
    values
}

/// Takes back the usual way of payment of the previous vendor, so that the one of the new vendor
/// counts. A choice of a person or from the document stays.
pub(crate) fn forget_usual_payment(doc: &mut crate::model::Document) {
    use crate::invoice_details::Field;
    const PATH: &str = "fields.payment_method";
    if doc.status != crate::model::DocStatus::Pending {
        return;
    }
    let sources = doc.metadata.get_mut(FIELD_SOURCES);
    let mut sources = sources.and_then(serde_json::Value::as_object_mut);
    let usual = sources
        .as_ref()
        .is_some_and(|sources| sources.get(PATH).is_some_and(|s| s["kind"] == "vendor"));
    let fields = &mut doc.invoice_details.fields;
    if usual || fields.get(&Field::PaymentMethod) == Some(&None) {
        fields.remove(&Field::PaymentMethod);
        if let Some(sources) = &mut sources {
            sources.remove(PATH);
        }
    }
}

/// Row candidates can be adopted in any order. Keep the group and column when checking evidence.
fn candidate_key(path: &str) -> String {
    if let Some((group, rest)) = path.split_once('.') {
        if let Some((_, column)) = rest.split_once('.') {
            return format!("{group}.{column}");
        }
    }
    path.to_owned()
}

pub(crate) fn record_field_sources(
    doc: &mut crate::model::Document,
    previous: &BTreeMap<String, String>,
    requested: BTreeMap<String, Option<FieldSource>>,
    evidence: &serde_json::Value,
) -> Result<(), String> {
    let current = field_values(doc);
    let saved: FieldSources = doc
        .metadata
        .get(FIELD_SOURCES)
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default();
    let mut candidates = BTreeSet::new();
    let mut add_candidate = |path: &str, value: &serde_json::Value| {
        if let (Some(text), Some(page)) =
            (value["value"].as_str(), value["evidence"]["page"].as_u64())
        {
            candidates.insert((
                candidate_key(path),
                text.to_owned(),
                page,
                if value["e_invoice"] == true {
                    "e_invoice"
                } else if value["remembered"] == true {
                    "remembered"
                } else if value["ocr"] == true {
                    "ocr"
                } else {
                    "pdf_text"
                },
            ));
        }
    };
    let details = &evidence["invoice_detail_suggestions"]["details"];
    if let Some(fields) = evidence["invoice_suggestions"].as_object() {
        for (path, value) in fields {
            if path != "amount"
                || details["fields"]["total"].is_null()
                    && details["fields"]["outstanding_balance"].is_null()
            {
                add_candidate(path, value);
            }
        }
    }
    for (path, value) in detail_cells(details) {
        add_candidate(
            if path == "fields.total" {
                "amount"
            } else {
                &path
            },
            value,
        );
    }
    // Where a layout and the page differ, the person chooses one of them.
    for (path, both) in evidence["differing_places"]
        .as_object()
        .into_iter()
        .flatten()
    {
        for value in both.as_array().into_iter().flatten() {
            add_candidate(path, value);
        }
    }
    for (path, source) in &saved {
        if let (Some(page), Some(value)) = (source.page(), previous.get(path)) {
            candidates.insert((
                candidate_key(path),
                value.clone(),
                u64::from(page),
                source.origin(),
            ));
        }
    }
    let mut next = saved;
    next.retain(|path, _| {
        current
            .get(path)
            .is_some_and(|value| previous.get(path) == Some(value))
    });
    for (path, source) in requested {
        match source {
            // The person confirmed what the form showed, even if the vendor has something else now.
            Some(FieldSource::Vendor) if current.contains_key(&path) => {
                let candidate = path
                    .strip_prefix("fields.")
                    .map(|field| &details["fields"][field]);
                let same = candidate.is_some_and(|candidate| {
                    candidate["vendor"] == true
                        && candidate["value"].as_str() == current.get(&path).map(String::as_str)
                });
                let source = if same {
                    FieldSource::Vendor
                } else {
                    FieldSource::Manual
                };
                next.insert(path, source);
            }
            Some(FieldSource::Manual) if current.contains_key(&path) => {
                next.insert(path, FieldSource::Manual);
            }
            Some(
                source @ (FieldSource::Ocr { page }
                | FieldSource::PdfText { page }
                | FieldSource::EInvoice { page }
                | FieldSource::Remembered { page }),
            ) => {
                if !current.get(&path).is_some_and(|value| {
                    candidates.contains(&(
                        candidate_key(&path),
                        value.clone(),
                        u64::from(page),
                        source.origin(),
                    ))
                }) {
                    return Err(path);
                }
                next.insert(path, source);
            }
            _ => {
                next.remove(&path);
            }
        }
    }
    if next.is_empty() {
        doc.metadata.remove(FIELD_SOURCES);
    } else {
        doc.metadata.insert(
            FIELD_SOURCES.into(),
            serde_json::to_value(next).expect("serializable field sources"),
        );
    }
    Ok(())
}
