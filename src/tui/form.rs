//! The values of an invoice while somebody changes them.
use super::{amount_text, text_of};
use crate::cli_work::Change;
use anyhow::Result;
use serde_json::Value;

/// A line of text with a cursor.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Input {
    pub text: String,
    /// In characters.
    pub cursor: usize,
}

impl Input {
    pub fn new(text: String) -> Self {
        let cursor = text.chars().count();
        Self { text, cursor }
    }

    fn at(&self, cursor: usize) -> usize {
        let mut places = self.text.char_indices().map(|(place, _)| place);
        places.nth(cursor).unwrap_or(self.text.len())
    }

    pub fn insert(&mut self, letter: char) {
        self.text.insert(self.at(self.cursor), letter);
        self.cursor += 1;
    }

    pub fn remove_before(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
            self.text.remove(self.at(self.cursor));
        }
    }

    pub fn remove_after(&mut self) {
        if self.cursor < self.text.chars().count() {
            self.text.remove(self.at(self.cursor));
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn step(&mut self, right: bool) {
        self.cursor = if right {
            (self.cursor + 1).min(self.text.chars().count())
        } else {
            self.cursor.saturating_sub(1)
        };
    }

    pub fn end(&mut self, right: bool) {
        self.cursor = if right { self.text.chars().count() } else { 0 };
    }
}

#[derive(Clone, Debug)]
pub struct Field {
    /// "vendor", "type", "tags", or a field of `Change::put`.
    pub name: &'static str,
    pub label: &'static str,
    pub input: Input,
    saved: String,
    /// BillCraft read the value in the PDF, and nobody saved it yet.
    pub found: bool,
    /// The value is how the vendor is usually paid. The PDF does not say it.
    pub usual: bool,
    /// The only possible values, as (value, text).
    pub choices: &'static [(&'static str, &'static str)],
    pub hint: &'static str,
}

pub const PAYMENTS: &[(&str, &str)] = &[
    ("", "–"),
    ("transfer", "Transfer"),
    ("direct_debit", "Direct debit"),
    ("paid", "Already paid"),
];
pub const TYPES: &[(&str, &str)] = &[
    ("invoice", "Invoice"),
    ("refund", "Credit note"),
    ("other", "Other document"),
];

impl Field {
    pub fn changed(&self) -> bool {
        self.input.text.trim() != self.saved
    }

    /// The text of a choice.
    pub fn choice(&self) -> Option<&'static str> {
        let value = self.input.text.as_str();
        let mut choices = self.choices.iter();
        choices
            .find(|(known, _)| *known == value)
            .map(|(_, text)| *text)
    }

    pub fn step(&mut self, right: bool) {
        if self.choices.is_empty() {
            return self.input.step(right);
        }
        let value = self.input.text.as_str();
        let count = self.choices.len();
        let now = self.choices.iter().position(|(known, _)| *known == value);
        let now = now.unwrap_or(0);
        let next = (now + if right { 1 } else { count - 1 }) % count;
        self.input = Input::new(self.choices[next].0.into());
    }
}

#[derive(Clone, Debug)]
pub struct Form {
    pub id: String,
    pub fields: Vec<Field>,
    pub at: usize,
    pub saving: bool,
    pub error: Option<String>,
    /// The name of a vendor that does not exist yet. Saving again creates it.
    pub new_vendor: Option<String>,
}

impl Form {
    /// From the answer of `invoices show`.
    pub fn new(id: &str, shown: &Value) -> Self {
        let doc = &shown["invoice"];
        let details = &shown["details"];
        let found = &shown["suggestions"];
        let more = &shown["detail_suggestions"]["details"];
        let read = |value: &Value| text_of(&value["value"]);
        let tags = shown["tags"].as_array().into_iter().flatten();
        let tags: Vec<_> = tags.map(text_of).collect();
        let total = match details["fields"]["total"].as_str() {
            Some(total) => total.to_owned(),
            None => doc["amount"].as_f64().map(amount_text).unwrap_or_default(),
        };
        let missing = |name: &str| {
            let mut missing = shown["missing"].as_array().into_iter().flatten();
            missing.any(|one| one == name)
        };
        // A deleted vendor leaves only its name.
        let vendor = text_of(&doc["vendor"]);
        let (vendor, vendor_found) = match missing("vendor") && !vendor.is_empty() {
            true => (String::new(), vendor),
            false => (vendor, read(&found["vendor"])),
        };
        let field = |name, label, saved: String, found: String, hint| {
            let use_found = saved.is_empty() && !found.is_empty();
            Field {
                name,
                label,
                input: Input::new(if use_found { found } else { saved.clone() }),
                saved,
                found: use_found,
                usual: use_found
                    && name == "payment"
                    && more["fields"]["payment_method"]["vendor"] == true,
                choices: match name {
                    "payment" => PAYMENTS,
                    "type" => TYPES,
                    _ => &[],
                },
                hint,
            }
        };
        let none = String::new;
        let detail = |name: &str| text_of(&details["fields"][name]);
        let suggested = |name: &str| read(&more["fields"][name]);
        let fields = vec![
            field("vendor", "Vendor", vendor, vendor_found, "name"),
            field(
                "number",
                "Number",
                text_of(&doc["invoice_id"]),
                read(&found["invoice_id"]),
                "invoice number",
            ),
            field(
                "date",
                "Date",
                text_of(&doc["date"]),
                read(&found["date"]),
                "2026-12-31",
            ),
            field("total", "Total", total, read(&found["amount"]), "120.00"),
            field(
                "currency",
                "Currency",
                text_of(&doc["currency"]),
                read(&found["currency"]),
                "EUR",
            ),
            field(
                "net",
                "Net",
                detail("subtotal"),
                suggested("subtotal"),
                "100.00",
            ),
            field(
                "taxes",
                "VAT",
                tax_text(&details["tax_breakdown"]),
                none(),
                "rate:net:tax, such as 20:100.00:20.00",
            ),
            field(
                "due",
                "Due",
                detail("due_date"),
                suggested("due_date"),
                "2026-12-31",
            ),
            field(
                "payment",
                "Payment",
                detail("payment_method"),
                // Nobody pays a credit note.
                if doc["type"] == "refund" {
                    none()
                } else {
                    suggested("payment_method")
                },
                "",
            ),
            field("type", "Type", text_of(&doc["type"]), none(), ""),
            field(
                "tags",
                "Tags",
                tags.join(", "),
                none(),
                "names with a comma between them",
            ),
            field("note", "Note", text_of(&doc["note"]), none(), ""),
        ];
        // The first value that somebody has to enter.
        let needed = ["vendor", "number", "date", "total", "currency"];
        let pays = missing("payment");
        let at = fields.iter().position(|field| {
            let needed = needed.contains(&field.name) || (field.name == "payment" && pays);
            needed && field.input.text.is_empty()
        });
        let at = at.unwrap_or(0);
        Self {
            id: id.into(),
            fields,
            at,
            saving: false,
            error: None,
            new_vendor: None,
        }
    }

    pub fn field(&mut self) -> &mut Field {
        &mut self.fields[self.at]
    }

    /// What to send. `known` are the names of all vendors, if they are loaded.
    pub fn change(&mut self, known: Option<&[String]>) -> Result<Change> {
        let mut change = Change::default();
        let asked = self.new_vendor.take();
        for field in self.fields.iter().filter(|field| field.changed()) {
            let value = field.input.text.trim().to_owned();
            match field.name {
                "vendor" => {
                    anyhow::ensure!(!value.is_empty(), "Enter a vendor");
                    let same = |name: &String| name.to_lowercase() == value.to_lowercase();
                    let exists = known.is_none_or(|known| known.iter().any(same));
                    if !exists && asked.as_ref() != Some(&value) {
                        self.new_vendor = Some(value.clone());
                        anyhow::bail!(
                            "{value} is a new vendor. Press Enter again to create it, or correct the name"
                        );
                    }
                    change.new_vendor = !exists;
                    change.vendor = Some(value);
                }
                "type" => change.doc_type = Some(value),
                "tags" => {
                    let (new, old) = (names(&value), names(&field.saved));
                    let missing = |list: &[String], other: &[String]| -> Vec<String> {
                        let same = |name: &&String| {
                            !other
                                .iter()
                                .any(|other| other.to_lowercase() == name.to_lowercase())
                        };
                        list.iter().filter(same).cloned().collect()
                    };
                    change.add = missing(&new, &old);
                    change.remove = missing(&old, &new);
                }
                name => change.put(name, value)?,
            }
        }
        Ok(change)
    }
}

fn names(list: &str) -> Vec<String> {
    let names = list.split(',').map(str::trim);
    let names = names.filter(|name| !name.is_empty());
    names.map(str::to_owned).collect()
}

fn tax_text(rows: &Value) -> String {
    let rows = rows.as_array().into_iter().flatten();
    let rows: Vec<_> = rows
        .map(|row| {
            let part = |name: &str| text_of(&row[name]);
            format!(
                "{}:{}:{}",
                part("rate"),
                part("taxable_amount"),
                part("tax_amount")
            )
        })
        .collect();
    rows.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn type_in(form: &mut Form, name: &str, text: &str) {
        form.at = form
            .fields
            .iter()
            .position(|field| field.name == name)
            .unwrap();
        form.field().input.clear();
        text.chars()
            .for_each(|letter| form.field().input.insert(letter));
    }

    #[test]
    fn the_cursor_moves_by_characters() {
        let mut input = Input::new("Müller".into());
        input.step(false);
        input.insert('é');
        assert_eq!(input.text, "Mülleér");
        input.end(false);
        input.remove_before();
        input.remove_after();
        input.remove_after();
        assert_eq!(input.text, "lleér");
        input.end(true);
        input.remove_after();
        input.remove_before();
        assert_eq!(input.text, "lleé");
    }

    #[test]
    fn only_what_changed_is_sent() {
        let shown = json!({"invoice": {"vendor": "Acme", "amount": 12.5, "type": "invoice"},
            "details": {"fields": {}}, "tags": ["House", "Old"],
            "suggestions": {"invoice_id": {"value": "A-1"}, "vendor": {"value": "Other"}}});
        let mut form = Form::new("one", &shown);
        // The number was only read in the PDF, and the vendor is saved already.
        assert!(form.fields[1].found && !form.fields[0].found);
        assert_eq!(form.at, 2);
        type_in(&mut form, "tags", "house, Car");
        let change = form.change(None).unwrap();
        assert!(change.vendor.is_none() && change.doc_type.is_none());
        assert_eq!(
            (change.add, change.remove),
            (vec!["Car".into()], vec!["Old".into()])
        );
    }

    #[test]
    fn a_new_vendor_needs_a_second_enter() {
        let shown = json!({"invoice": {"type": "invoice"}});
        let mut form = Form::new("one", &shown);
        let known = ["Acme".to_owned()];
        type_in(&mut form, "vendor", "Amce");
        assert!(form.change(Some(&known)).is_err());
        type_in(&mut form, "vendor", "Acme Ltd");
        assert!(form.change(Some(&known)).is_err());
        assert!(form.change(Some(&known)).unwrap().new_vendor);
        type_in(&mut form, "vendor", "acme");
        assert!(!form.change(Some(&known)).unwrap().new_vendor);
    }

    #[test]
    fn choices_go_around() {
        let mut form = Form::new("one", &json!({"invoice": {"type": "invoice"}}));
        form.at = 9;
        form.field().step(false);
        assert_eq!(form.field().choice(), Some("Other document"));
        form.field().step(true);
        assert!(!form.field().changed());
    }

    #[test]
    fn the_usual_payment_is_marked_and_no_credit_note_gets_one() {
        let shown = |doc_type: &str| {
            json!({"invoice": {"id": "a", "type": doc_type},
                "detail_suggestions": {"details": {"fields": {"payment_method": {"value": "paid", "vendor": true}}}}})
        };
        let payment = |doc_type: &str| {
            let form = Form::new("a", &shown(doc_type));
            let mut fields = form.fields.into_iter();
            fields.find(|field| field.name == "payment").unwrap()
        };
        assert!(payment("invoice").usual);
        assert!(!payment("refund").changed());
    }

    #[test]
    fn the_form_starts_at_what_is_missing() {
        let mut shown = json!({"invoice": {"id": "a", "type": "invoice", "vendor": "Acme", "invoice_id": "1",
            "date": "2026-12-01", "amount": 5.0, "currency": "EUR"}, "missing": ["payment"]});
        assert_eq!(Form::new("a", &shown).field().name, "payment");
        shown["missing"] = json!([]);
        assert_eq!(Form::new("a", &shown).field().name, "vendor");
        // The record of this vendor was deleted. Only its name is left, so it has to be saved again.
        assert!(!Form::new("a", &shown).fields[0].changed());
        shown["missing"] = json!(["vendor"]);
        let vendor = &Form::new("a", &shown).fields[0];
        assert!(vendor.changed() && vendor.found && vendor.input.text == "Acme");
    }
}
