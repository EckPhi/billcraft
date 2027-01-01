//! Commands for the mappings of an ERP, the vendors that stay the same in both, and existing invoices.
use super::{short_code, Output};
use crate::{
    api_client::ApiClient,
    cli_commands::{str_of, Args},
    cli_error::{fail, ErrorKind::*},
    cli_work::{erp, find, get, list, mapping_list, post},
};
use anyhow::{bail, ensure, Context, Result};
use reqwest::Method;
use serde_json::{json, Map, Value};

/// The server checks so many mappings at once.
const VENDORS: usize = 20;
const TAGS: usize = 100;

pub const HELP: &str = "  billcraft erp search vendor|tag TEXT    records of the ERP with their IDs
  billcraft erp map vendor|tag NAME RECORD_ID
  billcraft erp unmap vendor|tag NAME
  billcraft erp exclude TAG               invoices with this tag never go to an ERP; erp include TAG undoes it
  billcraft erp check                     asks the ERP whether the mapped records still exist, and for suggestions
  billcraft erp refresh                   compares all sent invoices with the ERP again
  billcraft erp backfill start [--since DATE]
                            checks the existing invoices that the ERP does not have. Sends nothing
  billcraft erp backfill show             the result, with a code for each invoice that can be sent
  billcraft erp backfill send CODE...
  billcraft erp backfill close
  billcraft erp vendors                   vendors that differ from the main ERP, each with a code
  billcraft erp vendors start CODE...     keeps them the same from now on. This comes first
  billcraft erp vendors use billcraft|erp CODE --field FIELD
                            whose value counts. Only a person can decide about bank details
  billcraft erp vendors unlinked          vendors that only one side has, with codes for those of the ERP
  billcraft erp vendors add CODE          adds a vendor of the ERP to BillCraft
                            --erp NAME chooses another one than the main ERP, except for vendors";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Vendor,
    Tag,
}

impl Kind {
    fn read(word: &str) -> Result<Self> {
        match word {
            "vendor" => Ok(Self::Vendor),
            "tag" => Ok(Self::Tag),
            _ => bail!("Say vendor or tag before the name"),
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Vendor => "vendor",
            Self::Tag => "tag",
        }
    }
    fn list(self) -> &'static str {
        match self {
            Self::Vendor => "vendors",
            Self::Tag => "tags",
        }
    }
}

#[derive(Debug)]
pub struct Erp {
    /// The name of the ERP, or the main one.
    erp: Option<String>,
    what: What,
}

#[derive(Debug)]
enum What {
    Search(Kind, String),
    Map {
        kind: Kind,
        name: String,
        record: Option<String>,
    },
    Exclude {
        tag: String,
        excluded: bool,
    },
    Check,
    Refresh,
    StartBackfill(Option<String>),
    Backfill,
    SendBackfill(Vec<String>),
    CloseBackfill,
    Vendors,
    StartVendors(Vec<String>),
    Use {
        side: String,
        code: String,
        field: String,
    },
    Unlinked,
    AddVendor(String),
}

pub fn parse(args: &mut Args, words: &[&str]) -> Result<Option<Erp>> {
    let owned = |word: &str| word.to_owned();
    let all = |words: &[&str]| words.iter().map(|word| owned(word)).collect::<Vec<_>>();
    let what = match words {
        ["search", kind, text] => What::Search(Kind::read(kind)?, owned(text)),
        ["map", kind, name, record] => What::Map {
            kind: Kind::read(kind)?,
            name: owned(name),
            record: Some(owned(record)),
        },
        ["unmap", kind, name] => What::Map {
            kind: Kind::read(kind)?,
            name: owned(name),
            record: None,
        },
        [word @ ("exclude" | "include"), tag] => What::Exclude {
            tag: owned(tag),
            excluded: *word == "exclude",
        },
        ["check"] => What::Check,
        ["refresh"] => What::Refresh,
        ["backfill", "start"] => {
            let since = args.take("--since");
            let date = |text: &String| chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok();
            ensure!(
                since.as_ref().is_none_or(date),
                "The date must look like 2025-01-31"
            );
            What::StartBackfill(since)
        }
        ["backfill", "show"] => What::Backfill,
        ["backfill", "send", codes @ ..] if !codes.is_empty() => What::SendBackfill(all(codes)),
        ["backfill", "close"] => What::CloseBackfill,
        ["vendors"] => What::Vendors,
        ["vendors", "start", codes @ ..] if !codes.is_empty() => What::StartVendors(all(codes)),
        ["vendors", "use", side @ ("billcraft" | "erp"), code] => What::Use {
            side: owned(side),
            code: owned(code),
            field: args
                .take("--field")
                .context("Name the detail with --field, as erp vendors shows it")?,
        },
        ["vendors", "unlinked"] => What::Unlinked,
        ["vendors", "add", code] => What::AddVendor(owned(code)),
        _ => return Ok(None),
    };
    // The vendors are only kept the same in the main ERP.
    let erp = match words[0] {
        "vendors" => None,
        _ => args.take("--erp"),
    };
    Ok(Some(Erp { erp, what }))
}

pub async fn run(client: &ApiClient, command: Erp) -> Result<Output> {
    let wanted = command.erp.as_deref();
    match command.what {
        What::Search(kind, text) => search(client, wanted, kind, &text).await,
        What::Map { kind, name, record } => map(client, wanted, kind, &name, record).await,
        What::Exclude { tag, excluded } => exclude(client, wanted, &tag, excluded).await,
        What::Check => check(client, wanted).await,
        What::Refresh => {
            let erp = erp(client, wanted).await?;
            let body = json!({"revision": mapping_list(client, &erp).await?["revision"]});
            let sync = post(client, "/api/erp-sync/check", body).await?;
            let linked = &sync["linked"];
            Ok(Output {
                text: format!(
                    "Comparing {linked} invoices with the ERP. See the result with: erp failed"
                ),
                value: json!({"erp": erp["erp"], "linked": linked}),
            })
        }
        What::StartBackfill(since) => {
            let erp = erp(client, wanted).await?;
            let revision = mapping_list(client, &erp).await?["revision"].take();
            let body = json!({"revision": revision, "start": since});
            let sync = post(client, "/api/erp-backfill", body).await?;
            backfill(&erp, sync)
        }
        What::Backfill => {
            let erp = erp(client, wanted).await?;
            let sync = sync_of(client, &erp).await?;
            backfill(&erp, sync)
        }
        What::SendBackfill(codes) => {
            let open = open_backfill(client, wanted).await?;
            let rows = open["rows"].as_array();
            let known = |code: &String| {
                let mut rows = rows.into_iter().flatten();
                rows.any(|row| row["token"] == code.as_str())
            };
            if let Some(code) = codes.iter().find(|code| !known(code)) {
                let message = format!(
                    "Nothing was sent. No invoice has the code {code} any more: it was sent, or it changed. \
                     See the codes with: erp backfill show"
                );
                return fail(Conflict, message);
            }
            let body = json!({"backfill": open["id"], "tokens": codes});
            let sent = post(client, "/api/erp-backfill/send", body).await?;
            Ok(Output {
                text: format!(
                    "{} invoices are on their way, {} changed and are checked again. Check them with: erp status",
                    sent["queued"], sent["changed"]
                ),
                value: json!({"queued": sent["queued"], "changed": sent["changed"]}),
            })
        }
        What::CloseBackfill => {
            let id = open_backfill(client, wanted).await?["id"].take();
            let body = Some(json!({ "backfill": id }));
            let path = "/api/erp-backfill";
            client.explained(Method::DELETE, path, body).await?;
            Ok(Output {
                value: json!({ "closed": id }),
                text: "Closed. Invoices that were already on their way are still sent".into(),
            })
        }
        What::Vendors => vendors(vendor_sync(client).await?),
        What::StartVendors(codes) => {
            let overview = vendor_sync(client).await?;
            let mut seen = Vec::new();
            for code in &codes {
                let row = by_code(&overview["vendors"], "vendor", code, "erp vendors")?;
                check_link(row)?;
                seen.push(json!({"vendor": row["vendor"], "version": row["version"]}));
            }
            let body = json!({"revision": overview["revision"], "vendors": seen});
            vendors(post(client, "/api/erp-vendors/start", body).await?)
        }
        What::Use { side, code, field } => {
            let overview = vendor_sync(client).await?;
            let row = by_code(&overview["vendors"], "vendor", &code, "erp vendors")?;
            check_link(row)?;
            if row["condition"] == "start" {
                let message = format!(
                    "This vendor is not kept the same yet. Run this first: erp vendors start {code}"
                );
                return fail(Rejected, message);
            }
            let mut details = row["details"].as_array().into_iter().flatten();
            let Some(detail) = details.find(|detail| detail["field"] == field.as_str()) else {
                return fail(NotFound, format!("The vendor has no difference in {field}"));
            };
            let body = json!({"revision": overview["revision"], "vendor": row["vendor"], "use": side,
                "field": field, "billcraft": str_of(&detail["billcraft"]), "erp": str_of(&detail["erp"])});
            vendors(post(client, "/api/erp-vendors/decide", body).await?)
        }
        What::Unlinked => {
            let (_, found) = unlinked(client).await?;
            shown_unlinked(found)
        }
        What::AddVendor(code) => {
            let (revision, found) = unlinked(client).await?;
            let row = by_code(&found["erp"], "id", &code, "erp vendors unlinked")?;
            let body =
                json!({"revision": revision, "record": row["id"], "version": row["version"]});
            post(client, "/api/erp-vendors/create", body).await?;
            let name = str_of(&row["name"]);
            Ok(Output {
                value: json!({"added": name, "record": row["id"]}),
                text: format!(
                    "Added {name}. A person has to confirm its bank details, if it has any"
                ),
            })
        }
    }
}

/// Refuses a vendor whose link itself is the problem.
fn check_link(row: &Value) -> Result<()> {
    let problem = match str_of(&row["condition"]) {
        "shared" => "Several vendors are linked to this ERP vendor. Correct one with erp map or erp unmap",
        "missing" => "The linked ERP vendor no longer exists. Choose another one with erp map, or use erp unmap",
        "inactive" => "The linked ERP vendor is disabled. Turn it on in the ERP, or choose another one with erp map",
        "reading" => "BillCraft has not read this vendor from the ERP yet. Try again in a minute",
        _ => return Ok(()),
    };
    fail(Rejected, problem)
}

/// Names exactly what was shown for an entry.
fn code_of(row: &Value, key: &str) -> Option<String> {
    let version = row["version"].as_str()?;
    Some(short_code(str_of(&row[key]), version))
}

/// The entry whose code this is, if nothing changed since.
fn by_code<'a>(rows: &'a Value, key: &str, code: &str, command: &str) -> Result<&'a Value> {
    let mut all = rows.as_array().into_iter().flatten();
    match all.find(|row| code_of(row, key).as_deref() == Some(code)) {
        Some(row) => Ok(row),
        None => fail(
            Conflict,
            format!("Nothing has the code {code}, or it changed. Run {command} again"),
        ),
    }
}

/// The mapping of a vendor or a tag in a list of the server.
fn row_of<'a>(mappings: &'a Value, kind: Kind, name: &str) -> Result<&'a Value> {
    let rows = mappings[kind.list()].as_array().cloned();
    let id = find(&rows.unwrap_or_default(), name, kind.name(), |row| {
        let name = str_of(&row["name"]);
        let grouped = row["group"].as_str().map(|group| format!("{group}/{name}"));
        [Some(name.to_owned()), grouped]
            .into_iter()
            .flatten()
            .collect()
    })?;
    let mut rows = mappings[kind.list()].as_array().into_iter().flatten();
    rows.find(|row| row["id"] == id.as_str())
        .context("Unknown entry")
}

async fn search(
    client: &ApiClient,
    wanted: Option<&str>,
    kind: Kind,
    text: &str,
) -> Result<Output> {
    let erp = erp(client, wanted).await?;
    let revision = mapping_list(client, &erp).await?["revision"].take();
    let body = json!({"revision": revision, "subject": kind.name(), "text": text});
    let found = post(client, "/api/erp-mappings/search", body).await?;
    let records = list(found["items"].clone())?;
    let mut text = format!("{} records in {}", records.len(), str_of(&erp["erp"]));
    for record in &records {
        text += &format!("\n  {}", record_line(record));
    }
    if found["more"] == true {
        text += "\nThere are more. Search for a longer text";
    }
    Ok(Output {
        value: json!({"erp": erp["erp"], "records": records, "more": found["more"]}),
        text,
    })
}

fn record_line(record: &Value) -> String {
    let mut line = format!("{}  {}", str_of(&record["id"]), str_of(&record["label"]));
    if let Some(detail) = record["detail"].as_str() {
        line += &format!("  {detail}");
    }
    line
}

async fn map(
    client: &ApiClient,
    wanted: Option<&str>,
    kind: Kind,
    name: &str,
    record: Option<String>,
) -> Result<Output> {
    let erp = erp(client, wanted).await?;
    let mappings = mapping_list(client, &erp).await?;
    let id = row_of(&mappings, kind, name)?["id"].clone();
    let body = json!({"revision": mappings["revision"], "subject": kind.name(), "id": id, "target": record});
    let saved = client
        .explained(Method::PUT, "/api/erp-mappings", Some(body))
        .await?;
    let row = row_of(&saved, kind, str_of(&id))?;
    let target = &row["target"];
    let (name, system) = (str_of(&row["name"]), str_of(&erp["erp"]));
    Ok(Output {
        text: match target.is_null() {
            true => format!("{name} is no longer mapped in {system}"),
            false => format!("{name} is now {} in {system}", record_line(target)),
        },
        value: json!({"erp": system, "kind": kind.name(), "id": id, "name": name, "target": target}),
    })
}

async fn exclude(
    client: &ApiClient,
    wanted: Option<&str>,
    name: &str,
    excluded: bool,
) -> Result<Output> {
    let erp = erp(client, wanted).await?;
    let mappings = mapping_list(client, &erp).await?;
    let row = row_of(&mappings, Kind::Tag, name)?;
    let body = json!({"tag": row["id"], "excluded": excluded, "connection": erp["id"]});
    client
        .explained(Method::PUT, "/api/erp-mappings/exclusion", Some(body))
        .await?;
    let name = str_of(&row["name"]);
    Ok(Output {
        value: json!({"id": row["id"], "name": name, "excluded": excluded}),
        text: match excluded {
            true => format!("Invoices with the tag {name} no longer go to an ERP"),
            false => format!("Invoices with the tag {name} go to the ERP again"),
        },
    })
}

async fn check(client: &ApiClient, wanted: Option<&str>) -> Result<Output> {
    let erp = erp(client, wanted).await?;
    let mappings = mapping_list(client, &erp).await?;
    let mut rows = Vec::new();
    let mut text = String::new();
    for (kind, size) in [(Kind::Vendor, VENDORS), (Kind::Tag, TAGS)] {
        // The ERP has suggestions for tags only.
        let wanted = |row: &&Value| match kind {
            Kind::Vendor => !row["target"].is_null(),
            Kind::Tag => row["excluded"] != true,
        };
        let entries = mappings[kind.list()].as_array().into_iter().flatten();
        let entries: Vec<_> = entries.filter(wanted).collect();
        for batch in entries.chunks(size) {
            let ids: Vec<_> = batch.iter().map(|row| &row["id"]).collect();
            let mut body = json!({"revision": mappings["revision"], "vendors": [], "tags": []});
            body[kind.list()] = json!(ids);
            let found = post(client, "/api/erp-mappings/check", body).await?;
            for row in batch {
                let result = &found[kind.list()][str_of(&row["id"])];
                let status = str_of(&result["status"]);
                let records: Vec<Value> = match result["records"].as_array() {
                    Some(records) => records.clone(),
                    None => result.get("record").cloned().into_iter().collect(),
                };
                if status != "mapped" {
                    let (name, kind) = (str_of(&row["name"]), kind.name());
                    text += &format!("\n  {kind} {name}: {status}");
                    for record in &records {
                        text += &format!("\n      {}", record_line(record));
                    }
                }
                rows.push(
                    json!({"kind": kind.name(), "id": row["id"], "name": row["name"],
                    "status": status, "records": records}),
                );
            }
        }
    }
    Ok(Output {
        text: format!(
            "Checked {} mappings with {}{text}",
            rows.len(),
            str_of(&erp["erp"])
        ),
        value: json!({"erp": erp["erp"], "mappings": rows}),
    })
}

async fn sync_of(client: &ApiClient, erp: &Value) -> Result<Value> {
    let path = format!("/api/erp-sync?connection={}", str_of(&erp["id"]));
    get(client, &path).await
}

async fn open_backfill(client: &ApiClient, wanted: Option<&str>) -> Result<Value> {
    let erp = erp(client, wanted).await?;
    let mut sync = sync_of(client, &erp).await?;
    match sync["backfill"].take() {
        open @ Value::Object(_) => Ok(open),
        _ => fail(
            NotFound,
            "No check of existing invoices is open. Start with: erp backfill start",
        ),
    }
}

fn backfill(erp: &Value, mut sync: Value) -> Result<Output> {
    let mut backfill = sync["backfill"].take();
    let name = &erp["erp"];
    let Some(rows) = backfill["rows"].as_array_mut() else {
        return Ok(Output {
            value: json!({"erp": name, "backfill": null}),
            text: "No check of existing invoices is open. Start with: erp backfill start".into(),
        });
    };
    let mut lines = String::new();
    for row in rows.iter_mut() {
        if let Some(row) = row.as_object_mut() {
            let code = row.remove("token").unwrap_or_default();
            row.insert("code".into(), code);
        }
        let findings = row["preview"]["findings"].as_array().into_iter().flatten();
        let mut reasons: Vec<_> = findings.map(|found| str_of(&found["code"])).collect();
        reasons.extend(row["message"].as_str());
        if reasons.is_empty() {
            reasons.push(str_of(&row["preview"]["status"]));
        }
        lines += &format!(
            "\n  {}  {} {} {}: {}\n      {}",
            str_of(&row["document"]),
            str_of(&row["date"]),
            str_of(&row["vendor"]),
            str_of(&row["invoice_number"]),
            reasons.join(", "),
            match row["code"].as_str() {
                Some(code) => format!("code {code}"),
                None => "cannot be sent".into(),
            }
        );
    }
    let mut text = format!("{} invoices checked for {}", rows.len(), str_of(name));
    if backfill["pending"].as_u64().unwrap_or(0) > 0 {
        let pending = &backfill["pending"];
        text += &format!(", {pending} still to check. Look again with: erp backfill show");
    }
    Ok(Output {
        text: text + &lines,
        value: json!({"erp": name, "backfill": backfill}),
    })
}

fn vendors(mut overview: Value) -> Result<Output> {
    let mut lines = String::new();
    let mut rows = list(overview["vendors"].take())?;
    for row in &mut rows {
        row["code"] = json!(code_of(row, "vendor"));
        if let Some(row) = row.as_object_mut() {
            row.remove("version");
        }
        if row["condition"] == "synced" {
            continue;
        }
        lines += &format!(
            "\n  {} = {} {}: {}{}",
            str_of(&row["name"]),
            str_of(&row["record"]),
            str_of(&row["label"]),
            str_of(&row["condition"]),
            row["code"]
                .as_str()
                .map_or(String::new(), |code| format!("  code {code}")),
        );
        for detail in row["details"].as_array().into_iter().flatten() {
            let shown = |side: &str| match detail[side].as_str() {
                Some(value) => format!("\"{value}\""),
                None => "hidden".into(),
            };
            lines += &format!(
                "\n      {}: BillCraft {}, ERP {} ({})",
                str_of(&detail["field"]),
                shown("billcraft"),
                shown("erp"),
                str_of(&detail["step"])
            );
        }
    }
    let synced = rows.iter().filter(|row| row["condition"] == "synced");
    let mut text = format!(
        "{} of {} linked vendors are the same. {} vendors have no link",
        synced.count(),
        rows.len(),
        overview["unlinked"]
    );
    let changed = overview["changed"].as_u64().unwrap_or(0);
    if changed > 0 {
        text += &format!("\n{changed} vendors changed in the meantime and still wait");
    }
    let mut value = Map::new();
    value.insert("vendors".into(), json!(rows));
    value.insert("unlinked".into(), overview["unlinked"].take());
    value.insert("changed".into(), json!(changed));
    Ok(Output {
        value: value.into(),
        text: text + &lines,
    })
}

/// The linked vendors, if the sync is on.
async fn vendor_sync(client: &ApiClient) -> Result<Value> {
    let overview = get(client, "/api/erp-vendors").await?;
    if overview["revision"].is_null() {
        return fail(NotFound, "No ERP is connected");
    }
    if overview["enabled"] != true {
        let message =
            "The vendor sync is off. An administrator can turn it on, on the page of the ERP plugin";
        return fail(Rejected, message);
    }
    Ok(overview)
}

async fn unlinked(client: &ApiClient) -> Result<(Value, Value)> {
    let revision = vendor_sync(client).await?["revision"].take();
    let body = json!({ "revision": revision });
    let found = post(client, "/api/erp-vendors/unlinked", body).await?;
    Ok((revision, found))
}

fn shown_unlinked(mut found: Value) -> Result<Output> {
    let mut text = String::new();
    for (side, title) in [
        ("billcraft", "Only in BillCraft"),
        ("erp", "Only in the ERP"),
    ] {
        let rows = found[side].as_array_mut();
        let rows = rows.map(std::mem::take).unwrap_or_default();
        text += &format!("{title}: {}", rows.len());
        let mut shown = Vec::new();
        for mut row in rows {
            if side == "erp" {
                row["code"] = json!(code_of(&row, "id"));
            }
            if let Some(row) = row.as_object_mut() {
                row.remove("version");
            }
            text += &format!("\n  {}  {}", str_of(&row["id"]), str_of(&row["name"]));
            if let Some(code) = row["code"].as_str() {
                text += &format!("  code {code}");
            }
            for other in row["matches"].as_array().into_iter().flatten() {
                text += &format!(
                    "\n      probably {} {} (same {})",
                    str_of(&other["id"]),
                    str_of(&other["name"]),
                    str_of(&other["reason"])
                );
            }
            shown.push(row);
        }
        found[side] = shown.into();
        text += "\n";
    }
    text += "Link a vendor of both sides with: erp map vendor NAME RECORD_ID";
    Ok(Output { value: found, text })
}
