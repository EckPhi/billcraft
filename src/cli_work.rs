//! Remote commands for the daily work on invoices, so that a program needs no web page.
//! Commands for settings are in `cli_settings`. Bank details of vendors and deleting for good stay in the
//! web interface.
use crate::{
    api_client::ApiClient,
    cli_commands::{invalid_response, invoice_lines, or_dash, str_of, Args, Output},
    cli_error::{fail, kind_of, ErrorKind::*},
};
use anyhow::{bail, ensure, Result};
use reqwest::Method;
use serde_json::{json, Map, Value};
use std::{io::Write, path::PathBuf};

/// Options that take a value, next to those of the other remote commands.
pub const VALUES: &[&str] = &[
    "--status",
    "--search",
    "--output",
    "--vendor",
    "--number",
    "--date",
    "--total",
    "--net",
    "--taxes",
    "--currency",
    "--due",
    "--discount",
    "--discount-until",
    "--service-from",
    "--service-through",
    "--payment",
    "--type",
    "--note",
    "--tag",
    "--remove-tag",
    "--same",
    "--other",
    "--decision",
    "--reason",
    "--name",
    "--email",
    "--website",
    "--address",
    "--tax-id",
    "--vat-id",
    "--usual-payment",
    "--erp",
];

/// The server sends this many invoices at once.
const SEND: usize = 20;
/// It asks the ERP about one invoice after the other, so a preview of more could time out.
const PREVIEW: usize = 5;

#[derive(Debug)]
pub enum Work {
    Invoices {
        status: String,
        search: Option<String>,
    },
    Show(String),
    Text(String),
    Pdf {
        id: String,
        output: Option<PathBuf>,
    },
    Set {
        id: String,
        change: Change,
    },
    Accept {
        ids: Vec<String>,
        incomplete: bool,
    },
    Status {
        ids: Vec<String>,
        status: &'static str,
    },
    Questions {
        all: bool,
    },
    Answer {
        id: String,
        answer: Answer,
    },
    Vendors,
    Vendor {
        vendor: String,
        change: Value,
    },
    Tags,
    Erps,
    Mappings {
        erp: Option<String>,
        all: bool,
    },
    Preview {
        ids: Vec<String>,
        erp: Option<String>,
    },
    Send(Vec<String>),
    ErpStatus(Vec<String>),
    Failed(Option<String>),
    Act {
        id: String,
        erp: Option<String>,
        action: &'static str,
    },
}

#[derive(Clone, Debug, Default)]
pub struct Change {
    /// The fields of `PATCH /api/documents/{id}`.
    fields: Map<String, Value>,
    pub vendor: Option<String>,
    pub new_vendor: bool,
    pub doc_type: Option<String>,
    /// Names of tags.
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

/// The values of an invoice that `invoices set` changes, as the options name them.
const FIELDS: [&str; 13] = [
    "number",
    "date",
    "currency",
    "note",
    "total",
    "net",
    "due",
    "discount",
    "discount-until",
    "service-from",
    "service-through",
    "payment",
    "taxes",
];

impl Change {
    /// Changes one value. `field` is one of `FIELDS`.
    pub fn put(&mut self, field: &str, value: String) -> Result<()> {
        let detail = match field {
            "number" => {
                self.fields.insert("invoice_id".into(), value.into());
                return Ok(());
            }
            "date" | "currency" | "note" => {
                self.fields.insert(field.into(), value.into());
                return Ok(());
            }
            "taxes" => {
                let rows = tax_rows(&value)?;
                self.details().insert("tax_breakdown".into(), rows);
                return Ok(());
            }
            "total" | "discount" => field,
            "payment" => "payment_method",
            "net" => "subtotal",
            "due" => "due_date",
            "discount-until" => "discount_date",
            "service-from" => "service_start",
            "service-through" => "service_end",
            _ => bail!("Unknown field {field}"),
        };
        let fields = self.details().entry("fields").or_insert_with(|| json!({}));
        fields[detail] = value.into();
        Ok(())
    }

    fn details(&mut self) -> &mut Map<String, Value> {
        let details = self.fields.entry("invoice_details");
        let details = details.or_insert_with(|| Map::new().into());
        details.as_object_mut().expect("only set as an object here")
    }

    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
            && self.vendor.is_none()
            && self.doc_type.is_none()
            && self.add.is_empty()
            && self.remove.is_empty()
    }
}

fn tax_rows(taxes: &str) -> Result<Value> {
    let mut rows = Vec::new();
    for row in taxes.split(',').filter(|row| !row.trim().is_empty()) {
        let parts: Vec<_> = row.split(':').map(str::trim).collect();
        let [rate, net, tax] = parts[..] else {
            bail!("Write taxes as RATE:NET:TAX, such as 20:100.00:20.00");
        };
        rows.push(json!({"rate": rate, "taxable_amount": net, "tax_amount": tax}));
    }
    Ok(rows.into())
}

#[derive(Clone, Debug)]
pub enum Answer {
    Type(String),
    Same {
        other: String,
        answer: String,
    },
    Decision {
        action: &'static str,
        reason: String,
    },
}

/// The command, or nothing if it is unknown. Options that stay in `args` are refused later.
pub fn parse(args: &mut Args, words: &[&str]) -> Result<Option<Work>> {
    let owned = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
    for id in words.iter().skip(2) {
        // Names of vendors, tags and rules are never part of an address.
        ensure!(
            matches!(words[0], "vendors" | "questions" | "tags" | "rules") || id.bytes().all(plain),
            "Invalid ID"
        );
    }
    Ok(Some(match words {
        ["invoices", "list"] => {
            let status = args.take("--status").unwrap_or("accepted".into());
            ensure!(
                ["pending", "accepted", "ignored", "all"].contains(&status.as_str()),
                "Choose --status pending, accepted, ignored or all"
            );
            Work::Invoices {
                status,
                search: args.take("--search"),
            }
        }
        ["invoices", "show", id] => Work::Show((*id).into()),
        ["invoices", "text", id] => Work::Text((*id).into()),
        ["invoices", "pdf", id] => Work::Pdf {
            id: (*id).into(),
            output: args.take("--output").map(PathBuf::from),
        },
        ["invoices", "set", id] => Work::Set {
            id: (*id).into(),
            change: change(args)?,
        },
        ["invoices", "accept", ids @ ..] if !ids.is_empty() => Work::Accept {
            ids: owned(ids),
            incomplete: args.flag("--incomplete"),
        },
        ["invoices", "ignore", ids @ ..] if !ids.is_empty() => Work::Status {
            ids: owned(ids),
            status: "ignored",
        },
        ["invoices", "reopen", ids @ ..] if !ids.is_empty() => Work::Status {
            ids: owned(ids),
            status: "pending",
        },
        ["questions", "list"] => Work::Questions {
            all: args.flag("--all"),
        },
        ["questions", "answer", id] => Work::Answer {
            id: (*id).into(),
            answer: answer(args)?,
        },
        ["vendors", "list"] => Work::Vendors,
        ["vendors", "set", vendor] => {
            let mut change = Map::new();
            for (option, field) in [
                ("--name", "name"),
                ("--email", "contact_email"),
                ("--website", "website"),
                ("--address", "postal_address"),
                ("--tax-id", "tax_id"),
                ("--vat-id", "vat_id"),
            ] {
                if let Some(value) = args.take(option) {
                    change.insert(field.into(), value.into());
                }
            }
            if let Some(usual) = args.take("--usual-payment") {
                ensure!(
                    ["transfer", "direct_debit", "paid", "none"].contains(&usual.as_str()),
                    "Choose --usual-payment transfer, direct_debit, paid or none"
                );
                let usual = if usual == "none" { "" } else { &usual };
                change.insert("usual_payment".into(), usual.into());
            }
            ensure!(!change.is_empty(), "Say what to change; use --help");
            Work::Vendor {
                vendor: (*vendor).into(),
                change: change.into(),
            }
        }
        ["tags", "list"] => Work::Tags,
        ["erp", "list"] => Work::Erps,
        ["erp", "mappings"] => Work::Mappings {
            erp: args.take("--erp"),
            all: args.flag("--all"),
        },
        ["erp", "preview", ids @ ..] if !ids.is_empty() => Work::Preview {
            ids: distinct(ids)?,
            erp: args.take("--erp"),
        },
        ["erp", "send", codes @ ..] if !codes.is_empty() => Work::Send(distinct(codes)?),
        ["erp", "status", ids @ ..] => Work::ErpStatus(distinct(ids)?),
        ["erp", "failed"] => Work::Failed(args.take("--erp")),
        ["erp", word @ ("retry" | "cancel"), id] => Work::Act {
            id: (*id).into(),
            erp: args.take("--erp"),
            action: if *word == "retry" { "retry" } else { "cancel" },
        },
        _ => return Ok(None),
    }))
}

/// IDs become part of an address.
pub fn plain(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')
}

fn distinct(ids: &[&str]) -> Result<Vec<String>> {
    let mut list: Vec<String> = Vec::new();
    for id in ids {
        ensure!(!list.iter().any(|known| known == id), "An ID is repeated");
        list.push((*id).to_owned());
    }
    Ok(list)
}

pub fn names(list: Option<String>) -> Vec<String> {
    let list = list.unwrap_or_default();
    let names = list.split(',').map(str::trim);
    let names = names.filter(|name| !name.is_empty());
    names.map(str::to_owned).collect()
}

fn document_type(args: &mut Args) -> Result<Option<String>> {
    let chosen = args.take("--type");
    ensure!(
        chosen
            .as_deref()
            .is_none_or(|chosen| ["invoice", "refund", "other"].contains(&chosen)),
        "Choose --type invoice, refund or other"
    );
    Ok(chosen)
}

fn change(args: &mut Args) -> Result<Change> {
    let mut change = Change {
        vendor: args.take("--vendor"),
        new_vendor: args.flag("--new-vendor"),
        doc_type: document_type(args)?,
        add: names(args.take("--tag")),
        remove: names(args.take("--remove-tag")),
        ..Default::default()
    };
    ensure!(
        !change.new_vendor || change.vendor.is_some(),
        "--new-vendor needs --vendor"
    );
    for field in FIELDS {
        if let Some(value) = args.take(&format!("--{field}")) {
            change.put(field, value)?;
        }
    }
    ensure!(!change.is_empty(), "Say what to change; use --help");
    Ok(change)
}

fn answer(args: &mut Args) -> Result<Answer> {
    if let Some(doc_type) = document_type(args)? {
        return Ok(Answer::Type(doc_type));
    }
    if let Some(same) = args.take("--same") {
        let answer = match same.as_str() {
            "keep-this" | "keep-other" | "different" => same.replace('-', "_"),
            _ => bail!("Choose --same keep-this, keep-other or different"),
        };
        let Some(other) = args.take("--other") else {
            bail!("Name the other document with --other");
        };
        return Ok(Answer::Same { other, answer });
    }
    let action = match args.take("--decision").as_deref() {
        Some("acknowledge") => "acknowledged",
        Some("ignore") => "ignored",
        Some("reopen") => "open",
        _ => bail!("Answer with --type, --same or --decision; use --help"),
    };
    let reason = args.take("--reason").unwrap_or_default();
    ensure!(
        action != "ignored" || !reason.is_empty(),
        "Say with --reason why this can be ignored"
    );
    Ok(Answer::Decision { action, reason })
}

pub async fn run(client: &ApiClient, work: Work) -> Result<Output> {
    match work {
        Work::Invoices { status, search } => invoices(client, &status, search.as_deref()).await,
        Work::Show(id) => show(client, &id).await,
        Work::Text(id) => {
            let value = get(client, &format!("/api/documents/{id}/text")).await?;
            let text = value["text"].as_str().map_or_else(
                || format!("No text yet: {}", str_of(&value["status"])),
                str::to_owned,
            );
            Ok(Output {
                value: json!({"id": id, "status": value["status"], "text": value["text"]}),
                text,
            })
        }
        Work::Pdf { id, output } => pdf(client, &id, output).await,
        Work::Set { id, change } => set(client, &id, change).await,
        Work::Accept { ids, incomplete } => {
            if !incomplete {
                complete(client, &ids).await?;
            }
            statuses(client, ids, "accepted", incomplete).await
        }
        Work::Status { ids, status } => statuses(client, ids, status, false).await,
        Work::Questions { all } => questions(client, all).await,
        Work::Answer { id, answer } => reply(client, &id, answer).await,
        Work::Vendors => {
            let vendors = list(get(client, "/api/vendors").await?)?;
            let mut text = format!("{} vendors", vendors.len());
            for vendor in &vendors {
                text += &format!("\n  {}  {}", str_of(&vendor["name"]), str_of(&vendor["id"]));
                if let Some(usual) = vendor["usual_payment"].as_str() {
                    text += &format!("  usually paid: {usual}");
                }
            }
            Ok(Output {
                value: json!({ "vendors": vendors }),
                text,
            })
        }
        Work::Vendor { vendor, change } => {
            let vendors = list(get(client, "/api/vendors").await?)?;
            let id = find(&vendors, &vendor, "vendor", |v| {
                vec![str_of(&v["name"]).into()]
            })?;
            let path = format!("/api/vendors/{id}");
            client.explained(Method::PATCH, &path, Some(change)).await?;
            Ok(Output {
                value: json!({ "vendor_id": id }),
                text: format!("Saved vendor {id}"),
            })
        }
        Work::Tags => {
            let (tags, groups) = tags(client).await?;
            let mut text = format!("{} tags", tags.len());
            for tag in &tags {
                text += &format!("\n  {}  {}", str_of(&tag["label"]), str_of(&tag["id"]));
            }
            for group in groups.as_array().into_iter().flatten() {
                text += &format!(
                    "\nGroup {}  {}  {}",
                    str_of(&group["name"]),
                    str_of(&group["requirement"]),
                    str_of(&group["id"])
                );
            }
            Ok(Output {
                value: json!({ "tags": tags, "groups": groups }),
                text,
            })
        }
        Work::Erps => {
            let erps = erps(client, None).await?;
            let mut text = format!("{} ERP connections", erps.len());
            for erp in &erps {
                let copies = erp["copies"] == true;
                text += &format!(
                    "\n  {}  {}  {}  {}",
                    str_of(&erp["erp"]),
                    str_of(&erp["company"]),
                    if copies { "gets copies" } else { "main ERP" },
                    str_of(&erp["id"])
                );
            }
            Ok(Output {
                value: json!({ "connections": erps }),
                text,
            })
        }
        Work::Mappings { erp, all } => mappings(client, erp.as_deref(), all).await,
        Work::Preview { ids, erp } => preview(client, &ids, erp.as_deref()).await,
        Work::Send(codes) => send(client, &codes).await,
        Work::ErpStatus(ids) => {
            let states = erp_states(client, &ids).await?;
            let invoices = list(states["invoices"].clone())?;
            let mut text = format!("{} invoices", invoices.len());
            for invoice in &invoices {
                text += &format!(
                    "\n  {}  {} {}: {}",
                    str_of(&invoice["id"]),
                    str_of(&invoice["vendor"]),
                    str_of(&invoice["invoice_number"]),
                    state_line(invoice)
                );
            }
            Ok(Output {
                value: states,
                text,
            })
        }
        Work::Failed(erp) => failed(client, erp.as_deref()).await,
        Work::Act { id, erp, action } => act(client, &id, erp.as_deref(), action).await,
    }
}

pub async fn get(client: &ApiClient, path: &str) -> Result<Value> {
    client.explained(Method::GET, path, None).await
}

pub async fn post(client: &ApiClient, path: &str, body: Value) -> Result<Value> {
    client.explained(Method::POST, path, Some(body)).await
}

pub fn list(value: Value) -> Result<Vec<Value>> {
    match value {
        Value::Array(list) => Ok(list),
        _ => Err(invalid_response().into()),
    }
}

/// The ID of the entry with this ID or name. `names` are all names that mean the entry.
pub fn find(
    entries: &[Value],
    wanted: &str,
    what: &str,
    names: impl Fn(&Value) -> Vec<String>,
) -> Result<String> {
    if entries.iter().any(|entry| str_of(&entry["id"]) == wanted) {
        return Ok(wanted.into());
    }
    let wanted = wanted.trim().to_lowercase();
    let mut found = entries.iter().filter(|entry| {
        names(entry)
            .iter()
            .any(|name| name.to_lowercase() == wanted)
    });
    match (found.next(), found.next()) {
        (Some(entry), None) => Ok(str_of(&entry["id"]).into()),
        (None, _) => fail(NotFound, format!("Unknown {what}: {wanted}")),
        _ => fail(
            Usage,
            format!("Several entries match the {what} {wanted}. Use the ID"),
        ),
    }
}

async fn invoices(client: &ApiClient, status: &str, search: Option<&str>) -> Result<Output> {
    let mut docs = list(get(client, "/api/documents").await?)?;
    let search = search.map(str::to_lowercase);
    docs.retain(|doc| {
        doc["deleted_at"].is_null()
            && (status == "all" || doc["status"] == status)
            && search.as_ref().is_none_or(|search| {
                ["vendor", "invoice_id", "note", "date", "id"]
                    .iter()
                    .any(|key| str_of(&doc[key]).to_lowercase().contains(search))
            })
    });
    let mut text = format!("{} documents", docs.len());
    for doc in &mut docs {
        text += &invoice_lines(std::slice::from_ref(doc));
        if doc["status"] == "pending" {
            let reasons = waits_for(doc);
            text += &format!("\n      Waits for: {}", reasons.join("; "));
            doc["waits_for"] = json!(reasons);
        }
    }
    Ok(Output {
        text,
        value: json!({"total": docs.len(), "invoices": docs}),
    })
}

/// What `accept` needs, as (field of the document, name). The server adds the way to pay.
const NEEDED: [(&str, &str); 5] = [
    ("vendor", "vendor"),
    ("invoice_id", "number"),
    ("date", "date"),
    ("amount", "total"),
    ("currency", "currency"),
];

fn missing(doc: &Value) -> Vec<String> {
    if let Some(missing) = doc["missing"].as_array() {
        return missing.iter().map(|name| str_of(name).to_owned()).collect();
    }
    // A server before 2.18.0.
    let empty = |value: &Value| value.is_null() || value == "";
    let fields = NEEDED.iter().filter(|(key, _)| empty(&doc[key]));
    fields.map(|(_, name)| (*name).to_owned()).collect()
}

/// Why a document is still in the Inbox. Somebody has to look at it in any case.
fn waits_for(doc: &Value) -> Vec<String> {
    let mut reasons: Vec<String> = Vec::new();
    if doc["not_invoice"] == true {
        reasons.push("check whether it is an invoice".into());
    }
    let missing = missing(doc);
    if !missing.is_empty() {
        reasons.push(format!("missing {}", missing.join(", ")));
    }
    for group in doc["missing_groups"].as_array().into_iter().flatten() {
        reasons.push(format!("tag of {}", str_of(&group["name"])));
    }
    if doc["type_question"] == true {
        reasons.push("answer: invoice or credit note".into());
    }
    for other in doc["same_invoice"].as_array().into_iter().flatten() {
        reasons.push(format!("answer: same invoice as {}", str_of(other)));
    }
    if reasons.is_empty() {
        reasons.push("review".into());
    }
    reasons
}

async fn show(client: &ApiClient, id: &str) -> Result<Output> {
    let doc = get(client, &format!("/api/documents/{id}")).await?;
    let review = get(client, &format!("/api/documents/{id}/payment")).await?;
    // A credential without the erp scope still shows the rest.
    let erp = match erp_states(client, &[id.to_owned()]).await {
        Ok(mut states) => Some(states["invoices"][0].take()),
        Err(error) if kind_of(&error) == Auth => None,
        Err(error) => return Err(error),
    };
    let missing = missing(&doc);
    let mut text = invoice_lines(std::slice::from_ref(&doc)).trim().to_owned();
    text += &format!(
        "\nStatus: {}\nType: {}\nSource: {}",
        str_of(&doc["status"]),
        str_of(&doc["type"]),
        or_dash(&doc["source"])
    );
    let labels = tag_labels(client, &doc).await?;
    let shown = if labels.is_empty() {
        "-".into()
    } else {
        labels.join(", ")
    };
    text += &format!("\nTags: {shown}");
    if let Some(parts) = doc["shares"]["parts"].as_array() {
        let parts = parts.iter().map(|part| {
            format!(
                "{} {} % = {}",
                str_of(&part["tag"]),
                or_dash(&part["percent"]),
                or_dash(&part["total"])
            )
        });
        text += &format!("\nDivided: {}", parts.collect::<Vec<_>>().join(", "));
    }
    if !doc["shares"]["problem"].is_null() {
        text +=
            "\nWarning: the shares do not add up to the total any more. Divide the invoice again";
    }
    if !missing.is_empty() {
        text += &format!("\nMissing: {}", missing.join(", "));
    }
    for (key, name) in NEEDED
        .iter()
        .filter(|(_, name)| missing.iter().any(|one| one == name))
    {
        if let Some(found) = review["invoice_suggestions"][key]["value"].as_str() {
            text += &format!("\nFound in the PDF: {name} {found}");
        }
    }
    let read = &review["invoice_detail_suggestions"]["details"]["fields"]["payment_method"];
    if let Some(found) = read["value"].as_str() {
        // The usual way of the vendor is no value of the PDF, and has its own line.
        if missing.iter().any(|one| one == "payment") && read["vendor"].is_null() {
            text += &format!("\nFound in the PDF: payment {found}");
        }
    }
    if doc["other_iban"] == true {
        text += "\nWarning: it shows another IBAN than those saved for the vendor. Only a person can accept it";
    }
    if doc["not_invoice"] == true {
        text += "\nWarning: it is probably not an invoice";
    }
    if let Some(percent) = doc["price_notice"]["percent"].as_f64() {
        text += &format!("\nWarning: the total is {percent} % higher than usual");
    }
    let usual = &review["usual_payment"];
    if let Some(method) = usual["method"].as_str().filter(|_| doc["type"] != "refund") {
        text += &match str_of(&usual["state"]) {
            "used" => format!("\nUsually paid: {method}. Save it with --payment {method}"),
            "unread" => {
                format!("\nWarning: usually paid: {method}, but BillCraft could not read all of the PDF to check that")
            }
            _ => match str_of(&usual["document"]) {
                "open" => format!(
                    "\nWarning: usually paid: {method}, but the invoice still expects money"
                ),
                "other" => {
                    format!("\nWarning: usually paid: {method}, but the invoice names another way")
                }
                other => format!("\nWarning: usually paid: {method}, but the invoice says {other}"),
            },
        };
    }
    if doc["type_question"] == true {
        text += "\nQuestion: is it an invoice or a credit note?";
    }
    for other in doc["same_invoice"].as_array().into_iter().flatten() {
        text += &format!("\nQuestion: is it the same invoice as {}?", str_of(other));
    }
    if let Some(erp) = &erp {
        text += &format!("\nERP: {}", state_line(erp));
    }
    Ok(Output {
        value: json!({
            "invoice": doc, "tags": labels, "missing": missing, "details": review["invoice_details"],
            "reading": review["status"], "suggestions": review["invoice_suggestions"],
            "detail_suggestions": review["invoice_detail_suggestions"],
            "usual_payment": usual,
            "field_sources": review["invoice_field_sources"], "erp": erp,
        }),
        text,
    })
}

async fn pdf(client: &ApiClient, id: &str, output: Option<PathBuf>) -> Result<Output> {
    let path = output.unwrap_or_else(|| format!("{id}.pdf").into());
    let bytes = client.download(&format!("/api/documents/{id}/pdf")).await?;
    let file = std::fs::File::create_new(&path);
    let written = file.and_then(|mut file| file.write_all(&bytes));
    if let Err(error) = written {
        return fail(
            Usage,
            format!("Could not write {}: {error}", path.display()),
        );
    }
    Ok(Output {
        text: format!("Saved {}", path.display()),
        value: json!({"id": id, "file": path, "bytes": bytes.len()}),
    })
}

async fn set(client: &ApiClient, id: &str, mut change: Change) -> Result<Output> {
    // Everything that can be wrong is checked before the first change.
    get(client, &format!("/api/documents/{id}")).await?;
    if let Some(vendor) = change.vendor {
        let vendors = list(get(client, "/api/vendors").await?)?;
        let known = find(&vendors, &vendor, "vendor", |entry| {
            let others = entry["other_names"].as_array().into_iter().flatten();
            let others = others.map(|name| str_of(name).to_owned());
            others.chain([str_of(&entry["name"]).to_owned()]).collect()
        });
        let (field, value) = match known {
            Ok(found) => ("vendor_id", found),
            Err(error) if kind_of(&error) == NotFound => {
                if !change.new_vendor {
                    return fail(
                        NotFound,
                        "Unknown vendor. Check `vendors list`, or add --new-vendor to create it",
                    );
                }
                ("vendor", vendor)
            }
            Err(error) => return Err(error),
        };
        change.fields.insert(field.into(), value.into());
    }
    let (mut add, mut remove) = (Vec::new(), Vec::new());
    if !change.add.is_empty() || !change.remove.is_empty() {
        let (tags, _) = tags(client).await?;
        let tag = |name: &String| find(&tags, name, "tag", tag_names);
        add = change.add.iter().map(tag).collect::<Result<Vec<_>>>()?;
        remove = change.remove.iter().map(tag).collect::<Result<Vec<_>>>()?;
        let body = json!({"ids": [id], "add": add, "remove": remove, "dry_run": true});
        let plan = post(client, "/api/documents/tags", body).await?;
        if plan["still_divided"].as_u64() > Some(0) {
            return fail(
                Rejected,
                "Nothing was changed: the invoice is divided with a tag to remove. \
                 Change its shares in BillCraft instead",
            );
        }
    }
    let path = format!("/api/documents/{id}");
    if !change.fields.is_empty() {
        let fields = change.fields.into();
        client.explained(Method::PATCH, &path, Some(fields)).await?;
    }
    if let Some(doc_type) = change.doc_type {
        post(client, &format!("{path}/type"), json!({ "type": doc_type })).await?;
    }
    if !add.is_empty() || !remove.is_empty() {
        let body = json!({"ids": [id], "add": add, "remove": remove});
        post(client, "/api/documents/tags", body).await?;
    }
    let mut output = show(client, id).await?;
    output.text = format!("Saved\n{}", output.text);
    Ok(output)
}

/// Refuses to accept invoices whose values nobody entered, as the review page would show them.
async fn complete(client: &ApiClient, ids: &[String]) -> Result<()> {
    for id in ids {
        let doc = get(client, &format!("/api/documents/{id}")).await?;
        let missing = missing(&doc);
        // What is accepted already stays so, and the server says the same.
        let open = doc["status"] != "accepted" && doc["type"] != "other";
        if !missing.is_empty() && open {
            return fail(
                Rejected,
                format!(
                    "Nothing was accepted: {id} has no {}. `invoices show` lists what BillCraft \
                     found; enter it with `invoices set`, or add --incomplete",
                    missing.join(", ")
                ),
            );
        }
    }
    Ok(())
}

async fn statuses(
    client: &ApiClient,
    ids: Vec<String>,
    status: &str,
    incomplete: bool,
) -> Result<Output> {
    // The server skips unknown IDs, which would look like success.
    let docs = list(get(client, "/api/documents").await?)?;
    for id in &ids {
        let mut docs = docs.iter();
        if !docs.any(|doc| str_of(&doc["id"]) == id && doc["deleted_at"].is_null()) {
            return fail(
                NotFound,
                format!("Nothing was changed: {id} is unknown or in the trash"),
            );
        }
    }
    let body = json!({"ids": ids, "status": status, "incomplete": incomplete});
    let answer = post(client, "/api/documents/status", body).await?;
    let docs = list(get(client, "/api/documents").await?)?;
    let state = |id: &String| {
        let doc = docs.iter().find(|doc| str_of(&doc["id"]) == id);
        doc.map_or("unknown", |doc| str_of(&doc["status"]))
            .to_owned()
    };
    let rows: Vec<_> = ids.iter().map(|id| (id, state(id))).collect();
    let changed = rows.iter().filter(|(_, now)| now == status).count();
    let mut text = format!("{changed} of {} documents are now {status}", ids.len());
    for (id, now) in rows.iter().filter(|(_, now)| now != status) {
        text += &format!("\n  {id}: {now}");
    }
    let asked = answer["asked"].as_array().cloned().unwrap_or_default();
    if !asked.is_empty() {
        text += "\nAnother document may be the same invoice; see `invoices show`";
    }
    let rows: Vec<_> = rows
        .iter()
        .map(|(id, now)| json!({"id": id, "status": now}))
        .collect();
    Ok(Output {
        value: json!({"documents": rows, "changed": changed, "same_invoice": asked}),
        text,
    })
}

async fn questions(client: &ApiClient, all: bool) -> Result<Output> {
    let overview = get(client, "/api/attention").await?;
    let mut issues = list(overview["issues"].clone())?;
    issues.retain(|issue| all || issue["state"] == "open");
    let mut text = format!("{} questions and problems", issues.len());
    for issue in &issues {
        let about: Vec<_> = ["vendor", "invoice_number"]
            .iter()
            .map(|key| str_of(&issue[key]))
            .filter(|value| !value.is_empty())
            .collect();
        text += &format!(
            "\n  {}\n    {} {}",
            str_of(&issue["id"]),
            about.join(" "),
            str_of(&issue["detail"])
        );
        if let Some(payment) = issue["payment"].as_str() {
            text += &format!(". {payment}");
        }
    }
    Ok(Output {
        value: json!({ "questions": issues }),
        text,
    })
}

async fn reply(client: &ApiClient, id: &str, answer: Answer) -> Result<Output> {
    // An invoice in the Inbox has no entry in the list, so its own ID works as well.
    let document = |kind: &str| -> Result<String> {
        match id.split_once(':') {
            None if id.bytes().all(plain) => Ok(id.to_owned()),
            Some((found, document)) if found == kind && document.bytes().all(plain) => {
                Ok(document.to_owned())
            }
            _ => fail(Usage, "This answer does not fit the question"),
        }
    };
    match answer {
        Answer::Type(doc_type) => {
            let path = format!("/api/documents/{}/type", document("type_question")?);
            post(client, &path, json!({ "type": doc_type })).await?;
        }
        Answer::Same { other, answer } => {
            let path = format!("/api/documents/{}/same-invoice", document("same_invoice")?);
            post(client, &path, json!({"other": other, "answer": answer})).await?;
        }
        Answer::Decision { action, reason } => {
            let overview = get(client, "/api/attention").await?;
            let issues = list(overview["issues"].clone())?;
            let Some(issue) = issues.iter().find(|issue| str_of(&issue["id"]) == id) else {
                return fail(NotFound, "This question is not open any more");
            };
            let body =
                json!({"issue": id, "facts": issue["facts"], "action": action, "reason": reason});
            post(client, "/api/attention/decisions", body).await?;
        }
    }
    Ok(Output {
        value: json!({ "id": id }),
        text: format!("Answered {id}"),
    })
}

/// The tags, each with the `label` "Group/Name", and the groups.
pub async fn tags(client: &ApiClient) -> Result<(Vec<Value>, Value)> {
    let mut value = get(client, "/api/tags").await?;
    let groups = value["groups"].take();
    let mut tags = list(value["tags"].take())?;
    for tag in &mut tags {
        let mut known = groups.as_array().into_iter().flatten();
        let group =
            known.find(|group| !tag["group_id"].is_null() && group["id"] == tag["group_id"]);
        let name = str_of(&tag["name"]);
        let label = group.map_or(name.to_owned(), |group| {
            format!("{}/{name}", str_of(&group["name"]))
        });
        tag["label"] = label.into();
    }
    Ok((tags, groups))
}

/// The tags that an invoice has, by their labels. The document only names their IDs.
async fn tag_labels(client: &ApiClient, doc: &Value) -> Result<Vec<String>> {
    let ids = doc["effective_tags"].as_array();
    let ids = ids.filter(|ids| !ids.is_empty());
    let Some(ids) = ids else {
        return Ok(Vec::new());
    };
    let (tags, _) = tags(client).await?;
    let used = tags.iter().filter(|tag| ids.contains(&tag["id"]));
    Ok(used.map(|tag| str_of(&tag["label"]).to_owned()).collect())
}

pub fn tag_names(tag: &Value) -> Vec<String> {
    vec![str_of(&tag["name"]).into(), str_of(&tag["label"]).into()]
}

async fn erps(client: &ApiClient, wanted: Option<&str>) -> Result<Vec<Value>> {
    let mut all = list(get(client, "/api/erp-connections").await?)?;
    if let Some(wanted) = wanted {
        let id = find(&all, wanted, "ERP", |erp| vec![str_of(&erp["erp"]).into()])?;
        all.retain(|erp| str_of(&erp["id"]) == id);
    }
    Ok(all)
}

/// The ERP of a command that works with one: the named one, or the main one.
pub async fn erp(client: &ApiClient, wanted: Option<&str>) -> Result<Value> {
    let erps = erps(client, wanted).await?;
    match erps.into_iter().next() {
        // Without a main ERP, copies must not take its place unnoticed.
        Some(erp) if wanted.is_some() || erp["copies"] != true => Ok(erp),
        _ => fail(NotFound, "No ERP is connected"),
    }
}

pub async fn mapping_list(client: &ApiClient, erp: &Value) -> Result<Value> {
    let path = format!("/api/erp-mappings?connection={}", str_of(&erp["id"]));
    get(client, &path).await
}

async fn mappings(client: &ApiClient, wanted: Option<&str>, all: bool) -> Result<Output> {
    let mut rows = Vec::new();
    let mut text = String::new();
    for erp in erps(client, wanted).await? {
        let found = mapping_list(client, &erp).await?;
        for (list, kind) in [("vendors", "vendor"), ("tags", "tag")] {
            for entry in found[list].as_array().into_iter().flatten() {
                let missing = (entry["target"].is_null() || entry["regrouped"] == true)
                    && entry["excluded"] != true;
                if !all && !missing {
                    continue;
                }
                text += &format!(
                    "\n  {}  {kind} {}: {}",
                    str_of(&erp["erp"]),
                    str_of(&entry["name"]),
                    if missing { "missing" } else { "mapped" }
                );
                rows.push(json!({
                    "erp": erp["erp"], "kind": kind, "missing": missing, "id": entry["id"],
                    "name": entry["name"], "group": entry["group"], "target": entry["target"],
                    "excluded": entry["excluded"],
                }));
            }
        }
    }
    let shown = if all { "mappings" } else { "missing mappings" };
    Ok(Output {
        text: format!("{} {shown}{text}", rows.len()),
        value: json!({ "mappings": rows }),
    })
}

async fn preview(client: &ApiClient, ids: &[String], wanted: Option<&str>) -> Result<Output> {
    let erp = erp(client, wanted).await?;
    let revision = mapping_list(client, &erp).await?["revision"].take();
    let mut rows = Vec::new();
    let mut problem = None;
    for ids in ids.chunks(PREVIEW) {
        let body = json!({"revision": revision, "ids": ids});
        let found = post(client, "/api/erp-preview", body).await;
        let mut found = match found {
            Ok(found) => found,
            Err(error) if rows.is_empty() => return Err(error),
            // The codes so far are still good.
            Err(error) => {
                problem = Some(error.to_string());
                break;
            }
        };
        for mut row in list(found["invoices"].take())? {
            if let Some(fields) = row.as_object_mut() {
                let code = fields.remove("transfer_token").unwrap_or_default();
                fields.insert("code".into(), code);
            }
            rows.push(row);
        }
    }
    let name = str_of(&erp["erp"]);
    let mut text = format!("Preview for {name}. A code is valid for 30 minutes.");
    for row in &rows {
        let findings = row["findings"].as_array().into_iter().flatten();
        let findings: Vec<_> = findings.map(|found| str_of(&found["code"])).collect();
        text += &format!(
            "\n  {}  {} {}: {} {}\n    {}",
            str_of(&row["id"]),
            str_of(&row["vendor"]),
            str_of(&row["invoice_number"]),
            str_of(&row["status"]),
            findings.join(", "),
            match row["code"].as_str() {
                Some(code) => format!("code {code}"),
                None => format!("cannot be sent. {}", str_of(&row["transfer_issue"])),
            }
        );
    }
    if let Some(problem) = &problem {
        text += &format!("\nThe preview of the other invoices stopped: {problem}");
    }
    Ok(Output {
        value: json!({"erp": name, "invoices": rows, "stopped": problem}),
        text,
    })
}

async fn send(client: &ApiClient, codes: &[String]) -> Result<Output> {
    let mut transfers = Vec::new();
    for batch in codes.chunks(SEND) {
        let sent = post(client, "/api/erp-transfers", json!({ "tokens": batch })).await;
        match sent.and_then(list) {
            Ok(sent) => transfers.extend(sent),
            Err(error) if transfers.is_empty() => return Err(error),
            // The same codes can be sent again without a second transfer.
            Err(error) => {
                return fail(
                    kind_of(&error),
                    format!(
                        "{error}. {} of {} invoices are on their way",
                        transfers.len(),
                        codes.len()
                    ),
                )
            }
        }
    }
    Ok(Output {
        text: format!(
            "{} invoices are on their way. Check them with `erp status ID`",
            transfers.len()
        ),
        value: json!({ "transfers": transfers }),
    })
}

/// Where the invoices stand in each ERP, or all accepted ones without IDs.
async fn erp_states(client: &ApiClient, ids: &[String]) -> Result<Value> {
    let path = match ids {
        [] => "/api/erp-states".into(),
        ids => format!("/api/erp-states?ids={}", ids.join(",")),
    };
    get(client, &path).await
}

fn words(value: &Value) -> String {
    str_of(value).replace('_', " ")
}

fn state_line(invoice: &Value) -> String {
    let erps = invoice["erps"].as_array().into_iter().flatten();
    let mut parts: Vec<_> = erps
        .map(|erp| {
            let mut part = format!("{} {}", str_of(&erp["erp"]), words(&erp["state"]));
            if erp["settlement"].is_string() {
                part += &format!(" ({})", words(&erp["settlement"]));
            }
            if let Some(error) = erp["transfer"]["error"].as_str() {
                part += &format!(": {error}");
            }
            part
        })
        .collect();
    if parts.is_empty() {
        parts.push("no ERP".into());
    }
    if invoice["bank"].is_object() {
        parts.push(format!("bank {}", words(&invoice["bank"]["status"])));
    }
    parts.join(" | ")
}

async fn failed(client: &ApiClient, wanted: Option<&str>) -> Result<Output> {
    let mut rows = Vec::new();
    let mut text = String::new();
    for erp in erps(client, wanted).await? {
        let path = format!("/api/erp-sync?connection={}", str_of(&erp["id"]));
        let sync = get(client, &path).await?;
        for (list, kind) in [
            ("transfers", "stopped transfer"),
            ("waiting", "not sent"),
            ("links", "differs from the ERP"),
        ] {
            for entry in sync[list].as_array().into_iter().flatten() {
                let error = entry["transfer"]["error"].as_str();
                text += &format!(
                    "\n  {}  {} {} ({}): {kind}. {}",
                    str_of(&erp["erp"]),
                    str_of(&entry["vendor"]),
                    str_of(&entry["invoice_number"]),
                    str_of(&entry["document"]),
                    error.unwrap_or_default()
                );
                rows.push(json!({"erp": erp["erp"], "problem": list, "entry": entry}));
            }
        }
    }
    Ok(Output {
        text: format!("{} invoices need a look{text}", rows.len()),
        value: json!({ "problems": rows }),
    })
}

async fn act(
    client: &ApiClient,
    id: &str,
    wanted: Option<&str>,
    action: &'static str,
) -> Result<Output> {
    let possible = if action == "retry" {
        "can_retry"
    } else {
        "can_cancel"
    };
    let mut fitting = Vec::new();
    for erp in erps(client, wanted).await? {
        let connection = str_of(&erp["id"]).to_owned();
        let path = format!("/api/erp-transfers/{id}?connection={connection}");
        let transfer = get(client, &path).await?;
        if transfer[possible] == true {
            fitting.push((path, transfer));
        }
    }
    let (path, transfer) = match fitting.len() {
        1 => fitting.remove(0),
        0 => {
            return fail(
                Rejected,
                format!(
                    "No transfer of this invoice can be {} now. To send a stopped one again, \
                     start with `erp preview`",
                    if action == "retry" {
                        "retried"
                    } else {
                        "cancelled"
                    }
                ),
            )
        }
        _ => return fail(Usage, "Several ERPs fit. Name one with --erp"),
    };
    let body = json!({"transfer": transfer["id"], "action": action});
    let transfer = post(client, &path, body).await?;
    Ok(Output {
        text: format!("Transfer: {}", str_of(&transfer["phase"]).replace('_', " ")),
        value: json!({"id": id, "transfer": transfer}),
    })
}
