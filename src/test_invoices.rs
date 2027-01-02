//! The included integration "Test invoices" makes random invoices whose values BillCraft knows. They
//! arrive like real ones, but stay in BillCraft until a person allows more in the integration.
mod content;
mod file;
mod page;
mod xml;

use crate::model::{
    file_metadata, new_id, DocStatus, Document, EmailMeta, Integration, State, Vendor,
};
use crate::plugin::Outcome;
use crate::runner::App;
use crate::store::{IntakeError, Store};
use anyhow::{ensure, Context, Result};
use chrono::Utc;
use content::{Invoice, Language, Oddities, Random, Supplier};
use file::Format;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

/// The kind of the integration, and the provider of its documents.
pub const KIND: &str = "test";
/// Metadata key with the known values, and whether the document may leave BillCraft.
const KEY: &str = "test_invoice";

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Languages {
    #[default]
    Mixed,
    De,
    En,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Arrival {
    /// Like an email attachment: in the Inbox, and BillCraft has to read the values.
    #[default]
    Inbox,
    /// Like an invoice from a website: accepted, with the correct values.
    Accepted,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Content {
    #[default]
    Single,
    Series,
}

/// The files in which the invoices arrive.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Files {
    #[default]
    Text,
    Scan,
    EInvoice,
    Xml,
    /// One after the other. A series has only one kind.
    Mixed,
}

impl Files {
    /// The kinds to take in turn.
    fn formats(self, can_scan: bool) -> Vec<Format> {
        match self {
            Self::Text => vec![Format::Text],
            Self::Scan => vec![Format::Scan],
            Self::EInvoice => vec![Format::EInvoice],
            Self::Xml => vec![Format::Xml],
            Self::Mixed => Format::ALL
                .into_iter()
                .filter(|format| can_scan || *format != Format::Scan)
                .collect(),
        }
    }
}

/// The names, types and choices of `Settings`, for programs, which have no form.
pub const SETTINGS: &[(&str, &str, &[&str])] = &[
    ("language", "string", &["mixed", "de", "en"]),
    (
        "files",
        "string",
        &["text", "scan", "e_invoice", "xml", "mixed"],
    ),
    ("arrival", "string", &["inbox", "accepted"]),
    ("content", "string", &["single", "series"]),
    ("count", "number", &[]),
    ("credit_notes", "boolean", &[]),
    ("months", "number", &[]),
    ("missing", "boolean", &[]),
    ("twice", "boolean", &[]),
    ("expensive", "boolean", &[]),
    ("allow_export", "boolean", &[]),
];

/// `SETTINGS` as a plugin describes its own.
pub fn schema() -> Value {
    let settings = SETTINGS.iter().map(|(name, kind, options)| {
        let mut setting = json!({ "type": kind });
        if !options.is_empty() {
            let options = options.iter().map(|option| json!({ "value": option }));
            setting["options"] = options.collect();
        }
        ((*name).to_owned(), setting)
    });
    Value::Object(settings.collect())
}

/// The configuration of the integration.
#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct Settings {
    language: Languages,
    files: Files,
    arrival: Arrival,
    content: Content,
    /// Single invoices in one run.
    count: u32,
    credit_notes: bool,
    /// Invoices in a series.
    months: u32,
    missing: bool,
    twice: bool,
    expensive: bool,
    allow_export: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Languages::Mixed,
            files: Files::Text,
            arrival: Arrival::Inbox,
            content: Content::Single,
            count: 5,
            credit_notes: true,
            months: 12,
            missing: false,
            twice: false,
            expensive: false,
            allow_export: false,
        }
    }
}

impl Settings {
    pub fn read(config: &BTreeMap<String, Value>) -> Result<Self> {
        let settings: Self =
            serde_json::from_value(json!(config)).context("A setting is not valid")?;
        ensure!(
            (1..=50).contains(&settings.count),
            "Make 1 to 50 invoices in one run"
        );
        ensure!(
            (3..=36).contains(&settings.months),
            "A series has 3 to 36 months"
        );
        Ok(settings)
    }

    fn language(&self, random: &mut Random) -> Language {
        match self.language {
            Languages::De => Language::German,
            Languages::En => Language::English,
            Languages::Mixed => *random.pick(&[Language::German, Language::English]),
        }
    }
}

/// A plugin can have the ID "test" as well, but its documents have no known values.
fn known(doc: &Document) -> Option<&Value> {
    doc.metadata.get(KEY).filter(|_| doc.provider == KIND)
}

/// A test invoice that nobody allowed to leave BillCraft.
pub fn held(doc: &Document) -> bool {
    known(doc).is_some_and(|test| test["export"] != true)
}

pub const HELD: &str =
    "This is a test invoice. The integration that made it does not allow exports";

/// Whether all documents of the vendor are test invoices that stay in BillCraft.
pub fn only_for_tests(state: &State, vendor: &Vendor) -> bool {
    let docs = state.documents.iter();
    let mut docs = docs
        .filter(|doc| doc.vendor_id.as_ref() == Some(&vendor.id))
        .peekable();
    docs.peek().is_some() && docs.all(held)
}

/// The values that a reader has to find in the document.
pub fn expected(doc: &Document) -> Option<&Value> {
    known(doc)?.get("expected")
}

/// Whether the integration lets its documents leave BillCraft. A removed one does not.
fn allows_export(state: &State, integration: &str) -> bool {
    let mut integrations = state.integrations.iter();
    let found = integrations.find(|found| found.id == integration && found.kind == KIND);
    found.is_some_and(|found| {
        Settings::read(&found.config).is_ok_and(|settings| settings.allow_export)
    })
}

/// Saves the choice of the integration in its documents.
pub fn apply_permission(state: &mut State, integration: &str) {
    let allowed = allows_export(state, integration);
    let docs = state.documents.iter_mut();
    for doc in docs.filter(|doc| made_by(doc, integration)) {
        if let Some(test) = doc.metadata.get_mut(KEY) {
            test["export"] = json!(allowed);
        }
    }
}

/// The same for all test invoices, for example after settings were left out of a backup.
pub fn apply_permissions(state: &mut State) {
    let docs = state.documents.iter().filter(|doc| known(doc).is_some());
    let made: HashSet<String> = docs.filter_map(|doc| doc.integration_id.clone()).collect();
    for integration in made {
        apply_permission(state, &integration);
    }
}

pub fn made_by(doc: &Document, integration: &str) -> bool {
    known(doc).is_some() && doc.integration_id.as_deref() == Some(integration)
}

/// Deletes the invoices of the integration for good, and the vendors that only they had. Returns the
/// number of invoices.
pub fn delete_all(store: &Store, integration: &str) -> Result<usize> {
    let files = store.update_documents(|state| {
        let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut state.documents)
            .into_iter()
            .partition(|doc| made_by(doc, integration));
        state.documents = kept;
        let used: HashSet<_> = state
            .documents
            .iter()
            .filter_map(|doc| doc.vendor_id.as_ref())
            .collect();
        // A person can have given a test invoice to a real vendor, which has another name.
        let unused: Vec<String> = state
            .vendors
            .iter()
            .filter(|vendor| {
                !used.contains(&vendor.id)
                    && gone.iter().any(|doc| {
                        doc.vendor_id.as_ref() == Some(&vendor.id)
                            && expected(doc).is_some_and(|known| known["vendor"] == *vendor.name)
                    })
            })
            .map(|vendor| vendor.id.clone())
            .collect();
        state.vendors.retain(|vendor| !unused.contains(&vendor.id));
        for vendor in &unused {
            crate::rules::disable_for_vendor(state, vendor);
        }
        gone.into_iter().map(|doc| doc.pdf_file).collect::<Vec<_>>()
    })?;
    for file in &files {
        store.remove_files(file);
    }
    Ok(files.len())
}

struct Planned {
    invoice: Invoice,
    format: Format,
    arrival: Arrival,
    /// Tells the second copy of an invoice from the first.
    edition: &'static str,
}

fn plan(
    settings: &Settings,
    random: &mut Random,
    today: chrono::NaiveDate,
    known: &HashSet<String>,
    can_scan: bool,
) -> Vec<Planned> {
    let arrival = settings.arrival;
    let formats = settings.files.formats(can_scan);
    // A single invoice in a run is not always of the same kind.
    let turn = random.next() as usize % formats.len();
    let first = |mut invoice: Invoice, turn: usize| {
        let format = formats[turn % formats.len()];
        // The data of a credit note has no minus, and the page has to say the same.
        invoice.negative &= !format.has_data();
        Planned {
            invoice,
            format,
            arrival,
            edition: "1",
        }
    };
    if settings.content == Content::Single {
        return (0..settings.count)
            .map(|index| {
                let language = settings.language(random);
                // The third is one for sure, so that a small run has one as well.
                let credit = settings.credit_notes && (index == 2 || random.one_in(6));
                first(
                    content::single(random, language, today, credit),
                    turn + index as usize,
                )
            })
            .collect();
    }
    let language = settings.language(random);
    let mut supplier = Supplier::random(random, language, true);
    // A second series of the same supplier would hide what is unusual in the first.
    for _ in 0..200 {
        if !known.contains(&supplier.name) {
            break;
        }
        supplier = Supplier::random(random, language, true);
    }
    let odd = Oddities {
        missing: settings.missing,
        expensive: settings.expensive,
    };
    let list = content::series(random, supplier, today, settings.months, odd);
    // Not the newest one, because that one may be expensive.
    let repeated = settings.twice.then(|| list[list.len() - 2].clone());
    let mut planned: Vec<_> = list
        .into_iter()
        .map(|invoice| first(invoice, turn))
        .collect();
    planned.extend(repeated.map(|invoice| Planned {
        invoice,
        format: formats[turn],
        arrival: match arrival {
            Arrival::Inbox => Arrival::Accepted,
            Arrival::Accepted => Arrival::Inbox,
        },
        edition: "2",
    }));
    planned
}

pub fn run(app: &App, integration: &Integration, run_id: &str) -> Outcome {
    let outcome = |status: &str, message: String, new: usize| Outcome {
        status: status.into(),
        message,
        found: new,
        new,
    };
    let mut new = 0;
    match make(app, integration, run_id, &mut new) {
        Ok(true) => outcome("success", format!("Made {new} test invoices"), new),
        Ok(false) => outcome("stopped", "Stopped".into(), new),
        Err(error) => outcome("failed", format!("{error:#}"), new),
    }
}

/// Returns whether all invoices were made. `new` counts those that were saved.
fn make(app: &App, integration: &Integration, run_id: &str, new: &mut usize) -> Result<bool> {
    let settings = Settings::read(&integration.config)?;
    let mut seed = [0; 8];
    getrandom::fill(&mut seed).map_err(|error| anyhow::anyhow!("No random numbers: {error}"))?;
    let mut random = Random::new(u64::from_le_bytes(seed));
    let org = app.store.org(&integration.org_id);
    let known = app.store.read(|state| {
        let docs = state.documents.iter().filter_map(expected);
        docs.filter_map(|known| known["vendor"].as_str().map(str::to_owned))
            .collect()
    });
    let today = org.date(Utc::now());
    for planned in plan(&settings, &mut random, today, &known, file::can_scan()) {
        if app.stopping() {
            return Ok(false);
        }
        let pdf = file::render(&planned.invoice, planned.edition, planned.format)?;
        let doc = document(app, integration, &planned, run_id);
        let name = &planned.invoice.supplier.name;
        let number = &planned.invoice.number;
        match app.store.store_document(doc, &pdf) {
            Ok(doc) => {
                *new += 1;
                app.item_log(
                    &integration.id,
                    match planned.format {
                        Format::Xml => format!("{number} from {name}, XML file"),
                        format => format!(
                            "{number} from {name}, layout “{}”{}",
                            planned.invoice.supplier.layout.name(),
                            match format {
                                Format::Scan => ", scan",
                                Format::EInvoice => ", with e-invoice data",
                                _ => "",
                            }
                        ),
                    },
                );
                app.item_update(&integration.id, |item| item.new = *new);
                // The choice may have changed while the invoice was saved.
                if held(&doc)
                    == app
                        .store
                        .read(|state| allows_export(state, &integration.id))
                {
                    app.store
                        .update_documents(|state| apply_permission(state, &integration.id))?;
                }
                if doc.status == DocStatus::Accepted {
                    app.auto_export(doc.id);
                }
            }
            Err(IntakeError::Duplicate { .. }) => app.item_log(
                &integration.id,
                format!("{number} from {name} is already there"),
            ),
            Err(IntakeError::Storage(error)) => {
                return Err(anyhow::anyhow!("Could not save a test invoice: {error}"))
            }
        }
    }
    Ok(true)
}

fn document(app: &App, integration: &Integration, planned: &Planned, run_id: &str) -> Document {
    let (invoice, supplier) = (&planned.invoice, &planned.invoice.supplier);
    let german = supplier.language == Language::German;
    let file = format!(
        "{}.{}",
        invoice.number.replace(|c: char| !c.is_alphanumeric(), "-"),
        if planned.format == Format::Xml {
            "xml"
        } else {
            "pdf"
        }
    );
    // The choice can change during the run, so read it now.
    let allowed = app
        .store
        .read(|state| allows_export(state, &integration.id));
    let mut metadata = file_metadata(&file);
    metadata.insert(
        KEY.into(),
        json!({
            "expected": invoice.expected(),
            "layout": supplier.layout.name(),
            "format": planned.format.name(),
            "export": allowed,
        }),
    );
    let mut doc = Document {
        id: new_id(),
        org_id: integration.org_id.clone(),
        doc_type: "invoice".into(),
        date: Utc::now().format("%Y-%m-%d").to_string(),
        vendor: String::new(),
        vendor_id: None,
        invoice_id: String::new(),
        amount: None,
        currency: None,
        note: String::new(),
        provider: KIND.into(),
        integration_id: Some(integration.id.clone()),
        status: DocStatus::Pending,
        created_at: Utc::now(),
        deleted_at: None,
        exported_at: None,
        pdf_file: String::new(),
        pdf_sha256: String::new(),
        invoice_details: Default::default(),
        payment_review: None,
        email: None,
        metadata,
        exports: Default::default(),
        run_id: Some(run_id.into()),
        tags: Default::default(),
        type_check: None,
        same_invoice: None,
        accepted_by_person: false,
        auto_accepted: false,
    };
    match planned.arrival {
        Arrival::Inbox => {
            let title = match (invoice.credit, german) {
                (false, true) => "Ihre Rechnung",
                (false, false) => "Your invoice",
                (true, true) => "Ihre Gutschrift",
                (true, false) => "Your credit note",
            };
            doc.date = invoice.date.to_string();
            doc.email = Some(EmailMeta {
                from_name: supplier.name.clone(),
                from_address: format!("billing@{}", supplier.domain),
                to: "test@customer.example".into(),
                subject: format!("{title} {}", invoice.number),
                message_id: format!("{}@{}", doc.id, supplier.domain),
                forwarded_by: None,
                forged: false,
                check: Some(Default::default()),
            });
        }
        Arrival::Accepted => {
            doc.status = DocStatus::Accepted;
            doc.date = invoice.date.to_string();
            doc.vendor = supplier.name.clone();
            let vendor = app
                .store
                .vendor_for(&doc.org_id, &supplier.name, Some(&supplier.domain));
            if let Some(vendor) = vendor {
                (doc.vendor_id, doc.vendor) = (Some(vendor.id), vendor.name);
            }
            doc.invoice_id = invoice.number.clone();
            doc.amount = Some(invoice.total() as f64 / 100.0);
            doc.currency = Some(supplier.country.currency().into());
            if invoice.credit {
                doc.doc_type = "refund".into();
            }
        }
    }
    doc
}

/// One value of a test invoice as BillCraft read it.
#[derive(Debug, PartialEq, serde::Serialize)]
pub struct Compared {
    pub field: String,
    pub expected: String,
    /// Missing if BillCraft found nothing.
    pub read: Option<String>,
    pub correct: bool,
}

/// Compares the known values with what `read` found for each field.
pub fn compare(known: &Value, read: impl Fn(&str) -> Option<String>) -> Vec<Compared> {
    let known = known.as_object().into_iter().flatten();
    known
        .map(|(field, expected)| {
            let expected = expected.as_str().unwrap_or_default().to_owned();
            let found = read(field).filter(|text| !text.is_empty());
            let same = |found: &str| match field.as_str() {
                "amount" | "subtotal" => {
                    let number = |text: &str| text.parse::<f64>().ok();
                    let pair = number(found).zip(number(&expected));
                    pair.is_some_and(|(a, b)| (a - b).abs() < 0.005)
                }
                _ => found == expected,
            };
            Compared {
                correct: found.as_deref().is_some_and(same),
                field: field.clone(),
                expected,
                read: found,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests;
