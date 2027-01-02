use super::{columns, credit, discount, layout, period, Evidence, Suggestion};
use crate::invoice_details::{
    balance_label, label_key, payable_label, printed_decimal, subtotal_label, total_label,
    weak_label, AccountField, Details, Field, Fields, ItemField, TaxField,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct DetailedSuggestions {
    pub details: Details<Suggestion>,
    pub collection_notices: Vec<Evidence>,
    /// The invoice prints different service periods, so a person has to decide.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub several_periods: bool,
    /// The document names different credited invoices, so none is suggested.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub several_credited: bool,
    /// The pages print different cash discounts, or one that is not for the whole invoice.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unclear_discount: bool,
    /// The heading of a credit note. It can mean something else, so a person has to decide.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credit_note: Option<Evidence>,
}

impl DetailedSuggestions {
    pub fn mark_ocr(&mut self, is_ocr_page: impl Fn(u32) -> bool) {
        let mark = |field: &mut Suggestion| field.ocr = is_ocr_page(field.evidence.page);
        fn mark_fields<K>(fields: &mut Fields<K, Suggestion>, mark: impl Fn(&mut Suggestion)) {
            fields.values_mut().flatten().for_each(mark);
        }
        mark_fields(&mut self.details.fields, mark);
        self.details
            .items
            .iter_mut()
            .flatten()
            .for_each(|row| mark_fields(row, mark));
        self.details
            .tax_breakdown
            .iter_mut()
            .flatten()
            .for_each(|row| mark_fields(row, mark));
        self.details
            .accounts
            .iter_mut()
            .flatten()
            .for_each(|row| mark_fields(row, mark));
    }

    pub fn is_empty(&self) -> bool {
        self.details.is_empty()
            && self.collection_notices.is_empty()
            && !self.several_periods
            && !self.several_credited
            && !self.unclear_discount
            && self.credit_note.is_none()
    }

    /// Takes the service period of `other`, unless the two contradict each other. The dates belong
    /// together, so they are never compared or taken one by one.
    fn merge_period(&mut self, other: &mut Self) {
        let take = |fields: &mut Fields<Field, Suggestion>| {
            [Field::ServiceStart, Field::ServiceEnd].map(|key| fields.remove(&key).flatten())
        };
        let known = take(&mut self.details.fields);
        let new = take(&mut other.details.fields);
        let values = |pair: &[Option<Suggestion>; 2]| {
            pair.each_ref()
                .map(|date| date.as_ref().map(|date| date.value.clone()))
        };
        let given = |pair: &[Option<Suggestion>; 2]| pair.iter().all(Option::is_some);
        self.several_periods |=
            other.several_periods || given(&known) && given(&new) && values(&known) != values(&new);
        if self.several_periods {
            return;
        }
        let [start, end] = if given(&known) { known } else { new };
        if let (Some(start), Some(end)) = (start, end) {
            let fields = &mut self.details.fields;
            fields.insert(Field::ServiceStart, Some(start));
            fields.insert(Field::ServiceEnd, Some(end));
        }
    }

    /// Like the service period: the discount and its last day belong together.
    fn merge_discount(&mut self, other: &mut Self) {
        let take = |fields: &mut Fields<Field, Suggestion>| {
            let [value, until] =
                [Field::Discount, Field::DiscountDate].map(|key| fields.remove(&key).flatten());
            value.zip(until)
        };
        let known = take(&mut self.details.fields);
        let new = take(&mut other.details.fields);
        let values = |pair: &(Suggestion, Suggestion)| (pair.0.value.clone(), pair.1.value.clone());
        let differ = known.as_ref().zip(new.as_ref());
        let differ = differ.is_some_and(|(known, new)| values(known) != values(new));
        self.unclear_discount |= other.unclear_discount || differ;
        if self.unclear_discount {
            return;
        }
        if let Some((value, until)) = known.or(new) {
            self.details.fields.insert(Field::Discount, Some(value));
            self.details.fields.insert(Field::DiscountDate, Some(until));
        }
    }

    pub fn with_local(mut self, mut local: Self) -> Self {
        self.merge_period(&mut local);
        self.merge_discount(&mut local);
        self.credit_note = self.credit_note.or(local.credit_note.take());
        // Two readings with different numbers prove neither.
        let numbers = [&self, &local].map(|found| {
            let number = found.details.fields.get(&Field::CreditedInvoice)?;
            number.as_ref().map(|number| number.value.clone())
        });
        let differ = matches!(&numbers, [Some(first), Some(second)] if first != second);
        self.several_credited |= local.several_credited || differ;
        if self.several_credited {
            self.details.fields.remove(&Field::CreditedInvoice);
            local.details.fields.remove(&Field::CreditedInvoice);
        }
        for (field, candidate) in local.details.fields {
            self.details.fields.entry(field).or_insert(candidate);
        }
        prefer_more_rows(&mut self.details.items, local.details.items);
        prefer_more_rows(&mut self.details.tax_breakdown, local.details.tax_breakdown);
        if let Some(accounts) = local.details.accounts {
            let combined = self.details.accounts.get_or_insert_with(Vec::new);
            // A partial reading cannot identify an additional account when its
            // entire evidence is already represented by a fuller printed block.
            combined.retain(|row| !accounts.iter().any(|local| covers_account(local, row)));
            for row in accounts {
                if let Some(prior) = combined.iter_mut().find(|prior| same_account(prior, &row)) {
                    for (field, candidate) in row {
                        prior.entry(field).or_insert(candidate);
                    }
                } else if combined.len() < 100
                    && !combined.iter().any(|prior| covers_account(prior, &row))
                {
                    combined.push(row);
                }
            }
        }
        for notice in local.collection_notices {
            if self.collection_notices.len() < 100
                && !self
                    .collection_notices
                    .iter()
                    .any(|prior| prior.page == notice.page && prior.quote == notice.quote)
            {
                self.collection_notices.push(notice);
            }
        }
        self
    }
}

fn covers_account(
    full: &Fields<AccountField, Suggestion>,
    partial: &Fields<AccountField, Suggestion>,
) -> bool {
    full.len() > partial.len()
        && !partial.is_empty()
        && partial.iter().all(|(field, candidate)| {
            let Some((full, partial)) = full
                .get(field)
                .and_then(Option::as_ref)
                .zip(candidate.as_ref())
            else {
                return false;
            };
            let full_quote = &full.evidence.quote;
            let partial_quote = &partial.evidence.quote;
            full.evidence.page == partial.evidence.page
                && full
                    .value
                    .split_whitespace()
                    .eq(partial.value.split_whitespace())
                && (full_quote
                    .split_whitespace()
                    .eq(partial_quote.split_whitespace())
                    || full_quote
                        .lines()
                        .any(|line| line.split_whitespace().eq(partial_quote.split_whitespace()))
                    || partial_quote
                        .lines()
                        .any(|line| line.split_whitespace().eq(full_quote.split_whitespace())))
        })
}

fn same_account(
    a: &Fields<AccountField, Suggestion>,
    b: &Fields<AccountField, Suggestion>,
) -> bool {
    let matching =
        |a: &Suggestion, b: &Suggestion| a.value == b.value && a.evidence.page == b.evidence.page;
    let same_field = |field: &AccountField| {
        a.get(field)
            .and_then(Option::as_ref)
            .zip(b.get(field).and_then(Option::as_ref))
    };
    if same_field(&AccountField::Iban).is_some_and(|(a, b)| matching(a, b)) {
        return [AccountField::Reference, AccountField::Remittance]
            .iter()
            .all(|field| same_field(field).is_none_or(|(a, b)| matching(a, b)));
    }
    a.len() == b.len()
        && !a.is_empty()
        && a.keys()
            .all(|field| same_field(field).is_some_and(|(a, b)| matching(a, b)))
}

fn prefer_more_rows<T>(rows: &mut Option<Vec<T>>, local: Option<Vec<T>>) {
    if local.as_ref().map_or(0, Vec::len) > rows.as_ref().map_or(0, Vec::len) {
        *rows = local;
    }
}

fn evidence(line: &layout::Line, page: u32) -> Evidence {
    Evidence {
        page,
        quote: line.text.trim().chars().take(1024).collect(),
        region: line.region,
    }
}

fn suggestion(value: String, line: &layout::Line, page: u32) -> Suggestion {
    Suggestion {
        remembered: false,
        ocr: false,
        e_invoice: false,
        value,
        evidence: evidence(line, page),
    }
}

pub(super) fn invoice_lines(page: &layout::Page) -> impl Iterator<Item = &layout::Line> {
    page.lines
        .iter()
        .take_while(|line| !layout::form(&line.text))
}

fn label_value(text: &str) -> Option<(String, &str)> {
    let (label, value) = text
        .split_once(':')
        .or_else(|| text.split_once("  "))
        .or_else(|| text.split_once('\t'))?;
    Some((
        label.trim().trim_matches(['*', '_']).to_lowercase(),
        value.trim().trim_matches(['*', '_']).trim(),
    ))
}

/// The field of a label in the form of `label_key`.
pub(super) fn scalar(label: &str) -> Option<Field> {
    Some(match label {
        label if columns::due_label(label) => Field::DueDate,
        "payment terms" | "zahlungsbedingungen" | "zahlungsziel" => Field::PaymentTerms,
        "po number" | "po no" | "purchase order number" | "bestellnummer" | "bestell nr" => {
            Field::PoNumber
        }
        "project" | "projekt" => Field::Project,
        "bill to" | "rechnung an" | "rechnungsempfänger" => Field::RecipientName,
        "attention" | "attn" | "z hd" | "zu händen" => Field::Attention,
        "billing address" | "rechnungsadresse" | "rechnungsanschrift" => Field::BillingAddress,
        label if total_label(label) => Field::Total,
        label if subtotal_label(label) => Field::Subtotal,
        label if balance_label(label) => Field::OutstandingBalance,
        _ => return None,
    })
}

fn normalize_scalar(field: Field, raw: &str) -> Option<String> {
    match field {
        Field::DueDate => columns::date(raw),
        Field::Subtotal | Field::Total | Field::OutstandingBalance => decimal(raw, false),
        _ => safe_text(raw),
    }
}

pub(in crate::payment) fn scalar_from_quote(field: Field, quote: &str) -> Option<String> {
    let quote = quote.trim().trim_start_matches(['#', '*', '_']).trim();
    if field == Field::CreditedInvoice {
        return credit::credited_invoice(quote);
    }
    let pairs = columns::pairs_of_quote(quote);
    if let Some(pair) = pairs
        .iter()
        .find(|pair| scalar(&pair.label) == Some(field) && !weak_label(&pair.label))
    {
        return scalar_value(field, pair);
    }
    (field == Field::DueDate)
        .then(|| columns::due_sentence(quote))
        .flatten()
}

fn scalar_value(field: Field, pair: &columns::Pair) -> Option<String> {
    match field {
        Field::Subtotal | Field::Total | Field::OutstandingBalance => {
            normalize_scalar(field, &pair.amount()?)
        }
        _ => normalize_scalar(field, pair.value),
    }
}

pub(crate) fn is_detail_label(text: &str) -> bool {
    let key = text.trim().trim_end_matches(':').to_lowercase();
    scalar(&label_key(text)).is_some()
        || account_field(&key).is_some()
        || period::is_label(&key)
        || credit::is_label(&key)
}

pub(crate) fn is_table_header(cells: &[&str]) -> bool {
    Table::header(cells).is_some()
}

fn safe_text(raw: &str) -> Option<String> {
    (!raw.is_empty() && raw.len() <= 512 && !raw.chars().any(char::is_control)).then(|| raw.into())
}

fn decimal(raw: &str, rate: bool) -> Option<String> {
    (rate || !raw.contains('%'))
        .then(|| printed_decimal(raw))
        .flatten()
}

fn cells(text: &str) -> Vec<&str> {
    if text.contains('|') {
        return text
            .trim()
            .trim_matches('|')
            .split('|')
            .map(str::trim)
            .collect();
    }
    static COLUMNS: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r" {2,}|\t").expect("column separator"));
    COLUMNS.split(text.trim()).map(str::trim).collect()
}

/// Whether the label, in the form of `label_key`, heads a column of a table.
pub(super) fn is_column(label: &str) -> bool {
    item_header(label).is_some() || tax_header(label).is_some() || is_item_column(label)
}

/// A column that only a list of items has.
pub(super) fn is_item_column(label: &str) -> bool {
    matches!(
        item_header(label),
        Some(ItemField::Description | ItemField::Quantity | ItemField::UnitPrice)
    ) || matches!(
        label,
        "pos" | "position" | "preis" | "price" | "einheit" | "unit"
    )
}

fn item_header(text: &str) -> Option<ItemField> {
    Some(match text {
        "item" | "description" | "artikel" | "beschreibung" | "bezeichnung" | "leistung" => {
            ItemField::Description
        }
        "quantity" | "qty" | "menge" | "anzahl" => ItemField::Quantity,
        "unit price" | "einzelpreis" => ItemField::UnitPrice,
        "line amount" | "net amount" | "amount" | "nettobetrag" | "gesamtpreis" | "betrag" => {
            ItemField::Amount
        }
        "tax rate" | "vat rate" | "steuersatz" | "mwst-satz" | "ust-satz" => ItemField::TaxRate,
        "tax amount" | "vat amount" | "steuerbetrag" | "mwst-betrag" | "ust-betrag" => {
            ItemField::TaxAmount
        }
        "zeitraum" | "period" => ItemField::ServiceStart,
        label if period::is_label(label) => ItemField::ServiceStart,
        _ => return None,
    })
}

fn tax_header(text: &str) -> Option<TaxField> {
    Some(match item_header(text) {
        Some(ItemField::TaxRate) => TaxField::Rate,
        Some(ItemField::TaxAmount) => TaxField::TaxAmount,
        _ if matches!(
            text,
            "taxable base"
                | "taxable amount"
                | "net amount"
                | "bemessungsgrundlage"
                | "nettobetrag"
        ) =>
        {
            TaxField::TaxableAmount
        }
        _ => return None,
    })
}

enum Table {
    Items(Vec<Option<ItemField>>),
    Tax(Vec<Option<TaxField>>),
}

impl Table {
    fn header(cells: &[&str]) -> Option<Self> {
        let labels: Vec<_> = cells
            .iter()
            .map(|name| name.trim_matches(['*', '_']).to_lowercase())
            .collect();
        let items: Vec<_> = labels.iter().map(|name| item_header(name)).collect();
        if items.contains(&Some(ItemField::Description)) && items.iter().flatten().count() > 1 {
            return Some(Self::Items(items));
        }
        let tax: Vec<_> = labels.iter().map(|name| tax_header(name)).collect();
        (tax.contains(&Some(TaxField::Rate)) && tax.contains(&Some(TaxField::TaxAmount)))
            .then_some(Self::Tax(tax))
    }

    /// Whether the cells are a line item: with a number, or with a period in the description.
    fn item(&self, cells: &[&str]) -> bool {
        let Self::Items(columns) = self else {
            return false;
        };
        let number = |(key, raw): (&Option<ItemField>, &&str)| match key {
            None
            | Some(ItemField::Description | ItemField::ServiceStart | ItemField::ServiceEnd) => {
                false
            }
            Some(key) => decimal(raw, *key == ItemField::TaxRate).is_some(),
        };
        let described = |(key, raw): (&Option<ItemField>, &&str)| {
            let (periods, leads) = period::labelled(raw);
            *key == Some(ItemField::Description) && !periods.is_empty() && !leads
        };
        let mut pairs = columns.iter().zip(cells);
        cells.len() == columns.len() && pairs.any(|pair| number(pair) || described(pair))
    }

    fn push_row(
        &self,
        out: &mut Details<Suggestion>,
        cells: &[&str],
        line: &layout::Line,
        page: u32,
    ) {
        match self {
            Self::Items(columns) if cells.len() == columns.len() => {
                let mut row: Fields<_, _> = columns
                    .iter()
                    .zip(cells)
                    .filter_map(|(&key, raw)| {
                        let key = key?;
                        let value = match key {
                            ItemField::Description => safe_text(raw),
                            // One column has both dates, which are added below.
                            ItemField::ServiceStart | ItemField::ServiceEnd => None,
                            _ => decimal(raw, key == ItemField::TaxRate),
                        }?;
                        Some((key, Some(suggestion(value, line, page))))
                    })
                    .collect();
                let column = columns
                    .iter()
                    .position(|key| *key == Some(ItemField::ServiceStart));
                let printed = match column {
                    Some(index) => period::parse(cells[index]),
                    None => match period::labelled(&line.text).0[..] {
                        [only] if self.item(cells) => Some(only),
                        _ => None,
                    },
                };
                if let Some((from, through)) = printed {
                    let value = |date: chrono::NaiveDate| suggestion(date.to_string(), line, page);
                    row.insert(ItemField::ServiceStart, Some(value(from)));
                    row.insert(ItemField::ServiceEnd, Some(value(through)));
                }
                if row.contains_key(&ItemField::Description) && row.len() > 1 {
                    push(&mut out.items, row, 1000);
                }
            }
            Self::Tax(columns) if cells.len() == columns.len() => {
                let row: Fields<_, _> = columns
                    .iter()
                    .zip(cells)
                    .filter_map(|(&key, raw)| {
                        let key = key?;
                        Some((
                            key,
                            Some(suggestion(decimal(raw, key == TaxField::Rate)?, line, page)),
                        ))
                    })
                    .collect();
                if row.contains_key(&TaxField::Rate) && row.len() > 1 {
                    push(&mut out.tax_breakdown, row, 100);
                }
            }
            _ => {}
        }
    }
}

fn push<T>(rows: &mut Option<Vec<T>>, row: T, limit: usize) {
    let rows = rows.get_or_insert_with(Vec::new);
    if rows.len() < limit {
        rows.push(row);
    }
}

pub(super) fn account_heading(label: &str) -> bool {
    matches!(
        label,
        "bank name"
            | "alternative bank name"
            | "bank"
            | "bankname"
            | "bank details"
            | "bank account"
            | "bankverbindung"
            | "alternative bankverbindung"
    )
}

fn account_field(label: &str) -> Option<AccountField> {
    if account_heading(label) {
        return Some(AccountField::BankName);
    }
    if matches!(label, "payment method" | "zahlungsart" | "zahlungsweise") {
        return Some(AccountField::PaymentMethod);
    }
    Some(
        match layout::field(label).or(match label {
            "account holder" | "kontoinhaber" => Some("payee"),
            _ => None,
        })? {
            "iban" => AccountField::Iban,
            "bic" => AccountField::Bic,
            "payee" => AccountField::Payee,
            "reference" => AccountField::Reference,
            "remittance" => AccountField::Remittance,
            _ => return None,
        },
    )
}

fn push_account(account: &mut Fields<AccountField, Suggestion>, output: &mut Details<Suggestion>) {
    if !account.is_empty() {
        push(&mut output.accounts, std::mem::take(account), 100);
    }
}

pub(super) fn collection_notice(text: &str) -> bool {
    let lower = text.to_lowercase();
    [
        "eingezogen",
        "lastschrift",
        "direct debit",
        "already paid",
        "bereits bezahlt",
    ]
    .iter()
    .any(|pattern| lower.contains(pattern))
        || super::method::mentioned(text)
}

/// Values that contradict each other leave the field empty.
fn add_scalar(
    fields: &mut Fields<Field, Suggestion>,
    conflicts: &mut BTreeSet<Field>,
    key: Field,
    found: Suggestion,
) {
    if let Some(known) = fields.get(&key).and_then(Option::as_ref) {
        if known.value != found.value {
            fields.remove(&key);
            conflicts.insert(key);
        }
    } else if !conflicts.contains(&key) {
        fields.insert(key, Some(found));
    }
}

/// A total without a clear label: the amount to pay, if the items or the tax add up to it, so that
/// nothing was paid before. Or else a price that is the sum of all items. A higher amount on the
/// pages can be the real total.
pub(super) fn unlabelled_total(pages: &[layout::Page]) -> Option<(String, Evidence)> {
    #[derive(Default)]
    struct Only(Option<(String, Evidence)>, bool);
    impl Only {
        fn add(&mut self, value: String, place: Evidence) {
            match &self.0 {
                Some((known, _)) => self.1 |= *known != value,
                None => self.0 = Some((value, place)),
            }
        }
        fn value(self) -> Option<(String, Evidence)> {
            self.0.filter(|_| !self.1)
        }
    }
    let (mut payable, mut weak) = (Only::default(), Only::default());
    let mut sums = columns::Sums::default();
    for page in pages {
        let lines: Vec<_> = invoice_lines(page).collect();
        let texts: Vec<_> = lines.iter().map(|line| line.text.as_str()).collect();
        for (line, pairs) in lines.iter().zip(columns::pairs(&texts)) {
            sums.add(&line.text, &pairs);
            for pair in &pairs {
                let found = if payable_label(&pair.label) {
                    &mut payable
                } else if total_label(&pair.label) && weak_label(&pair.label) {
                    &mut weak
                } else {
                    continue;
                };
                if let Some(value) = pair.amount().and_then(|raw| decimal(&raw, false)) {
                    found.add(value, evidence(line, page.number));
                }
            }
        }
    }
    let proven = |(value, _): &(String, Evidence)| sums.contain(value) && sums.highest(value);
    let payable = payable.value().filter(proven);
    payable.or_else(|| weak.value().filter(proven))
}

/// The date of the invoice, from which a number of days counts.
fn from_layout_date(pages: &[&layout::Page]) -> Option<chrono::NaiveDate> {
    let pages: Vec<_> = pages.iter().map(|page| (*page).clone()).collect();
    super::from_layout(&pages).get("date")?.value.parse().ok()
}

pub(crate) fn details_from_layout(pages: &[layout::Page]) -> DetailedSuggestions {
    let mut result = DetailedSuggestions::default();
    let mut table = None;
    let mut conflicts = BTreeSet::new();
    // The sum before tax, if no label says it clearly.
    let mut weak = Fields::new();
    let mut weak_conflicts = BTreeSet::new();
    let mut prior = None;
    let mut invoice_seen = false;
    let unlabelled = unlabelled_total(pages);
    let mut pages: Vec<_> = pages.iter().collect();
    pages.sort_by_key(|page| page.number);
    let first = pages.first().map(|page| page.number);
    let issued = from_layout_date(&pages);
    for page in pages {
        if prior.is_some_and(|number| page.number != number + 1) {
            table = None;
        }
        prior = Some(page.number);
        let mut account = Fields::new();
        let mut saw_iban_label = false;
        let texts: Vec<_> = invoice_lines(page).map(|line| line.text.as_str()).collect();
        let pairs = columns::pairs(&texts);
        for (at, line) in invoice_lines(page).enumerate() {
            let next = texts.get(at + 1).copied().unwrap_or_default();
            let mut own = DetailedSuggestions::default();
            match discount::read(&line.text, next, issued) {
                discount::Reading::Nothing => continue,
                discount::Reading::Unclear => own.unclear_discount = true,
                discount::Reading::Found(value, until) => {
                    let found = |value: String| Some(suggestion(value, line, page.number));
                    let fields = &mut own.details.fields;
                    fields.insert(Field::Discount, found(value.text()));
                    fields.insert(Field::DiscountDate, found(until.to_string()));
                }
            }
            result.merge_discount(&mut own);
        }
        for (line, pairs) in invoice_lines(page).zip(&pairs) {
            let text = line.text.trim();
            if text.is_empty() {
                push_account(&mut account, &mut result.details);
                saw_iban_label = false;
                continue;
            }
            invoice_seen |= layout::invoice(text);
            // Later pages can list credit notes, for example in a statement.
            if result.credit_note.is_none() && first == Some(page.number) && credit::title(text) {
                result.credit_note = Some(evidence(line, page.number));
            }
            let credited = credit::credited_invoice(text)
                .or_else(|| pairs.iter().find_map(credit::credited_by));
            if let Some(number) = credited {
                add_scalar(
                    &mut result.details.fields,
                    &mut conflicts,
                    Field::CreditedInvoice,
                    suggestion(number, line, page.number),
                );
            }
            if collection_notice(text) && result.collection_notices.len() < 100 {
                result.collection_notices.push(evidence(line, page.number));
            }
            let (mut periods, mut leads) = period::labelled(text);
            let own = pairs
                .iter()
                .filter(|pair| columns::period_label(&pair.label) || period::is_label(&pair.label));
            for found in own.filter_map(|pair| period::parse(pair.value)) {
                if !periods.contains(&found) {
                    periods.push(found);
                    leads = true;
                }
            }
            let row = cells(text);
            // A period within a table row belongs to that line item. Other text, such as a summary
            // below the table, can look like a row but has no amount.
            let whole = match &table {
                Some(table @ Table::Items(columns)) => {
                    !table.item(&row) && (leads || row.len() == 1 || row.len() == columns.len())
                }
                Some(Table::Tax(_)) => leads || row.len() == 1,
                None => true,
            };
            if whole {
                for (from, through) in periods {
                    let found = |date: chrono::NaiveDate| {
                        Some(suggestion(date.to_string(), line, page.number))
                    };
                    let mut own = DetailedSuggestions::default();
                    let fields = &mut own.details.fields;
                    fields.insert(Field::ServiceStart, found(from));
                    fields.insert(Field::ServiceEnd, found(through));
                    result.merge_period(&mut own);
                }
            }
            let mut scalars = false;
            // The labels of a table are not the labels of the invoice.
            let header = Table::header(&row).is_some();
            for pair in pairs.iter().filter(|_| !header) {
                let Some(key) = scalar(&pair.label) else {
                    continue;
                };
                scalars = true;
                if let Some(value) = scalar_value(key, pair) {
                    let (fields, conflicts) = if weak_label(&pair.label) {
                        (&mut weak, &mut weak_conflicts)
                    } else {
                        (&mut result.details.fields, &mut conflicts)
                    };
                    add_scalar(fields, conflicts, key, suggestion(value, line, page.number));
                    if matches!(
                        key,
                        Field::Subtotal | Field::Total | Field::OutstandingBalance
                    ) {
                        table = None;
                    }
                }
            }
            let due = columns::due_sentence(text).filter(|_| {
                !pairs
                    .iter()
                    .any(|pair| scalar(&pair.label) == Some(Field::DueDate))
            });
            if let Some(due) = due {
                add_scalar(
                    &mut result.details.fields,
                    &mut conflicts,
                    Field::DueDate,
                    suggestion(due, line, page.number),
                );
            }
            if scalars {
                continue;
            }
            if let Some((label, raw)) = label_value(text) {
                if !header && scalar(&label_key(&label)).is_some() {
                    continue;
                }
                if let Some(key) = account_field(&label) {
                    table = None;
                    if account_heading(&label)
                        && (saw_iban_label
                            || account
                                .keys()
                                .any(|field| *field != AccountField::PaymentMethod))
                        || key == AccountField::Iban && saw_iban_label
                    {
                        push_account(&mut account, &mut result.details);
                        saw_iban_label = false;
                    }
                    saw_iban_label |= key == AccountField::Iban;
                    let value = match key {
                        AccountField::Iban => super::super::normalize("iban", raw),
                        AccountField::Bic => super::super::normalize("bic", raw),
                        _ => safe_text(raw),
                    };
                    if let Some(value) = value {
                        let candidate = suggestion(value, line, page.number);
                        account
                            .entry(key)
                            .and_modify(|prior| {
                                if prior
                                    .as_ref()
                                    .is_some_and(|prior| prior.value != candidate.value)
                                {
                                    *prior = None;
                                }
                            })
                            .or_insert(Some(candidate));
                    }
                    continue;
                }
            }
            if line.text == layout::SECTION_BREAK {
                table = None;
                push_account(&mut account, &mut result.details);
                saw_iban_label = false;
                continue;
            }
            let cells = cells(text);
            if let Some(header) = Table::header(&cells) {
                table = Some(header);
            } else if let Some(table) = &table {
                table.push_row(&mut result.details, &cells, line, page.number);
            }
        }
        if invoice_lines(page).count() < page.lines.len() {
            table = None;
        }
        push_account(&mut account, &mut result.details);
    }
    if !conflicts.contains(&Field::Total) && !result.details.fields.contains_key(&Field::Total) {
        let fields = &mut result.details.fields;
        if let Some((value, evidence)) = unlabelled {
            let total = Suggestion {
                remembered: false,
                ocr: false,
                e_invoice: false,
                value,
                evidence,
            };
            fields.insert(Field::Total, Some(total));
            let subtotal = weak.remove(&Field::Subtotal).flatten();
            if let Some(subtotal) = subtotal.filter(|_| !conflicts.contains(&Field::Subtotal)) {
                fields.entry(Field::Subtotal).or_insert(Some(subtotal));
            }
        }
    }
    result.several_credited = conflicts.contains(&Field::CreditedInvoice);
    if !invoice_seen && result.details.fields.is_empty() && result.details.items.is_none() {
        result.details.accounts = None;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(lines: &[&str]) -> layout::Page {
        layout::Page {
            number: 1,
            lines: lines
                .iter()
                .map(|text| layout::Line {
                    text: (*text).into(),
                    region: None,
                })
                .collect(),
        }
    }

    #[test]
    fn payment_references_do_not_cross_blank_account_boundaries() {
        let pages = [page(&[
            "Invoice number: A",
            "IBAN: AT61 1904 3002 3457 3201",
            "",
            "Payment reference: B-REF",
            "IBAN: DE89 3704 0044 0532 0130 00",
        ])];
        let details = details_from_layout(&pages);
        let accounts = details.details.accounts.unwrap();
        assert_eq!(accounts.len(), 2);
        assert!(!accounts[0].contains_key(&AccountField::Reference));
        assert_eq!(
            accounts[1][&AccountField::Reference]
                .as_ref()
                .unwrap()
                .value,
            "B-REF"
        );
    }

    #[test]
    fn unreadable_iban_still_starts_a_separate_account() {
        let pages = [page(&[
            "Invoice number: A",
            "IBAN: AT6119 OCR-ERROR",
            "Payment reference: FIRST-ACCOUNT",
            "IBAN: DE89 3704 0044 0532 0130 00",
        ])];
        let accounts = details_from_layout(&pages).details.accounts.unwrap();
        assert_eq!(accounts.len(), 2);
        assert_eq!(
            accounts[0][&AccountField::Reference]
                .as_ref()
                .unwrap()
                .value,
            "FIRST-ACCOUNT"
        );
        assert!(!accounts[0].contains_key(&AccountField::Iban));
        assert_eq!(
            accounts[1][&AccountField::Iban].as_ref().unwrap().value,
            "DE89370400440532013000"
        );
        assert!(!accounts[1].contains_key(&AccountField::Reference));
    }

    #[test]
    fn a_service_period_comes_only_from_its_label() {
        let dates = |lines: &[&str]| {
            let fields = details_from_layout(&[page(lines)]).details.fields;
            [Field::ServiceStart, Field::ServiceEnd].map(|key| {
                let found = fields.get(&key).and_then(Option::as_ref)?;
                assert_eq!(found.evidence.page, 1);
                Some(found.value.clone())
            })
        };
        let none = [None, None];
        assert_eq!(
            dates(&["Invoice number: A", "Invoice date: 2026-12-05"]),
            none
        );
        let november = "Leistungszeitraum: November 2026";
        let found = dates(&[
            "Rechnungsnummer: A",
            "Rechnungsdatum: 05.12.2026",
            november,
            november,
        ]);
        assert_eq!(
            found,
            [Some("2026-11-01".into()), Some("2026-11-30".into())]
        );
        let two = "Service period: November 2026; Service period: December 2026";
        assert_eq!(dates(&["Invoice number: A", two]), none);
        // Two periods, also with the same end, belong to different line items.
        for other in [
            "Leistungszeitraum: Oktober 2026",
            "Leistungszeitraum: Oktober - November 2026",
        ] {
            assert_eq!(
                dates(&["Rechnungsnummer: A", november, other, november]),
                none
            );
        }
    }

    #[test]
    fn sources_that_disagree_give_no_period() {
        let read = |lines: &[&str]| details_from_layout(&[page(lines)]);
        let november = || read(&["Rechnungsnummer: A", "Leistungsmonat: 11/2026"]);
        let december = || read(&["Rechnungsnummer: A", "Leistungsmonat: 12/2026"]);
        let nothing = || read(&["Rechnungsnummer: A"]);
        let both = || {
            read(&[
                "Rechnungsnummer: A",
                "Leistungsmonat: 11/2026",
                "Leistungsmonat: 12/2026",
            ])
        };
        assert!(both().several_periods);
        for (remote, local, found) in [
            (november(), november(), true),
            (nothing(), november(), true),
            (november(), nothing(), true),
            (november(), december(), false),
            (both(), november(), false),
            (november(), both(), false),
        ] {
            let merged = remote.with_local(local);
            assert_eq!(
                merged.details.fields.contains_key(&Field::ServiceStart),
                found
            );
            assert_eq!(
                merged.details.fields.contains_key(&Field::ServiceEnd),
                found
            );
            assert_eq!(merged.several_periods, !found);
        }
    }

    #[test]
    fn a_period_in_a_row_belongs_to_the_line_item() {
        let found = details_from_layout(&[page(&[
            "Invoice number: A",
            "Description | Amount",
            "Electricity (Service period: November 2026) | 100.00",
            "Network (Service period: December 2026) | 50.00",
        ])]);
        assert!(!found.several_periods);
        assert!(!found.details.fields.contains_key(&Field::ServiceStart));
        let items = found.details.items.unwrap();
        let start = |row: usize| items[row][&ItemField::ServiceStart].clone().unwrap().value;
        assert_eq!([start(0), start(1)], ["2026-11-01", "2026-12-01"]);

        // The label can come first in the row.
        let row = "Service period: November 2026 (Electricity) | 100.00";
        let found =
            details_from_layout(&[page(&["Invoice number: A", "Description | Amount", row])]);
        assert!(!found.details.fields.contains_key(&Field::ServiceStart));
        assert!(found.details.items.unwrap()[0].contains_key(&ItemField::ServiceStart));

        // The period stays with the item, even if its amount cannot be read.
        let row = "Electricity (Service period: November 2026) | N/A";
        let found =
            details_from_layout(&[page(&["Invoice number: A", "Description | Amount", row])]);
        assert!(!found.details.fields.contains_key(&Field::ServiceStart));
        assert!(found.details.items.unwrap()[0].contains_key(&ItemField::ServiceStart));

        // A summary below the table is about the whole invoice.
        let found = details_from_layout(&[page(&[
            "Invoice number: A",
            "Description | Amount",
            "Electricity | 100.00",
            "Contract 123 | Service period: November 2026",
        ])]);
        assert!(found.details.fields.contains_key(&Field::ServiceStart));
        assert_eq!(found.details.items.unwrap().len(), 1);
    }

    #[test]
    fn line_items_have_their_own_periods() {
        let details = details_from_layout(&[page(&[
            "Rechnungsnummer: A",
            "Bezeichnung | Leistungszeitraum | Betrag",
            "Strom | 01.01.2025 - 31.12.2025 | 100,00",
            "Netz | laufend | 50,00",
        ])]);
        let items = details.details.items.unwrap();
        let value = |row: usize, key| Some(items[row].get(&key)?.as_ref()?.value.clone());
        assert_eq!(value(0, ItemField::ServiceStart).unwrap(), "2025-01-01");
        assert_eq!(value(0, ItemField::ServiceEnd).unwrap(), "2025-12-31");
        assert_eq!(value(0, ItemField::Amount).unwrap(), "100");
        assert_eq!(value(1, ItemField::ServiceStart), None);
    }

    #[test]
    fn credit_notes_are_a_question_and_name_one_invoice() {
        let found = details_from_layout(&[page(&[
            "Gutschrift Nr. GS-7",
            "Gutschrift zu Rechnung RE-1",
            "Bezug Rechnung: RE-1",
        ])]);
        assert_eq!(found.credit_note.unwrap().quote, "Gutschrift Nr. GS-7");
        let number = found.details.fields[&Field::CreditedInvoice].clone();
        assert_eq!(number.unwrap().value, "RE-1");

        // Several credited invoices are not one of them.
        let found = details_from_layout(&[page(&[
            "Rechnungsnummer: A",
            "Zu Rechnung: RE-1",
            "Zu Rechnung: RE-2",
            "Zu Rechnung: RE-1",
        ])]);
        assert!(found.credit_note.is_none());
        assert!(!found.details.fields.contains_key(&Field::CreditedInvoice));

        // Neither are two readings with different numbers.
        let read = |number: &str| {
            let line = format!("Zu Rechnung: {number}");
            details_from_layout(&[page(&["Rechnungsnummer: A", &line])])
        };
        let merged = |number| read("RE-1").with_local(read(number)).details.fields;
        assert!(merged("RE-1").contains_key(&Field::CreditedInvoice));
        assert!(!merged("RE-7").contains_key(&Field::CreditedInvoice));

        // One reading that finds several outweighs one that missed the others.
        let several = || {
            let lines = [
                "Rechnungsnummer: A",
                "Zu Rechnung: RE-1",
                "Zu Rechnung: RE-2",
            ];
            details_from_layout(&[page(&lines)])
        };
        for merged in [
            several().with_local(read("RE-1")),
            read("RE-1").with_local(several()),
            read("RE-1")
                .with_local(read("RE-2"))
                .with_local(read("RE-1")),
        ] {
            assert!(!merged.details.fields.contains_key(&Field::CreditedInvoice));
        }

        let later = layout::Page {
            number: 2,
            ..page(&["Gutschrift"])
        };
        let found = details_from_layout(&[page(&["Rechnungsnummer: A"]), later]);
        assert!(found.credit_note.is_none());
    }

    #[test]
    fn terms_and_paid_notice_work_without_an_account() {
        let pages = [page(&[
            "Invoice number: A",
            "Payment terms: Within 14 days",
            "Already paid by direct debit",
        ])];
        let details = details_from_layout(&pages);
        assert!(!details.details.fields.contains_key(&Field::DueDate));
        assert!(details.details.accounts.is_none());
        assert_eq!(
            details.collection_notices[0].quote,
            "Already paid by direct debit"
        );
    }
}
