//! Remote commands that manage settings. The key needs a scope with a colon, such as `rules:change`,
//! and the server has to let programs manage settings.
mod erp;
mod integrations;
mod plugins;
mod server;

use crate::{
    api_client::ApiClient,
    cli_commands::{str_of, Args, Output},
    cli_error::{fail, kind_of, ErrorKind::*},
    cli_work::{find, get, list, names, post, tag_names, tags},
};
use anyhow::{bail, ensure, Context, Result};
use reqwest::Method;
use serde_json::{json, Map, Value};

/// Options that take a value, next to those of `cli_work`.
pub const VALUES: &[&str] = &[
    "--group",
    "--requirement",
    "--since",
    "--to",
    "--field",
    "--skip-before",
    "--timezone",
    "--overdue-after",
    "--price-notice",
    "--username",
    "--server",
    "--port",
    "--tls",
    "--mailboxes",
    "--recipients",
    "--source",
];
/// Options that can be given several times. `Args` joins their values with line breaks.
pub const REPEATED: &[&str] = &["--subject", "--pdf-text", "--config"];
pub const FLAGS: &[&str] = &["--yes", "--disabled", "--without-undated"];

const HELP: &str = "Settings (the credential needs scopes such as tags:change or rules:change, and the server has to allow it:
Settings, Server, Programs may read and change settings; add --json for programs):
  billcraft tags add NAME [--group GROUP]
  billcraft tags rename TAG --name NAME
  billcraft tags remove TAG [--yes]       --yes takes it off invoices that have it
  billcraft tags group add NAME [--requirement optional|warning|error]
                            error holds exports until an invoice has a tag of the group
  billcraft tags group set GROUP [--name NAME] [--requirement optional|warning|error]
  billcraft tags group remove GROUP       its tags stay, without a group
  billcraft rules list                    the first matching rule decides about the tag of a group
  billcraft rules add NAME [--vendor VENDOR] [--subject TEXT]... [--pdf-text TEXT]... --tag TAG,TAG [--disabled]
                            an invoice has to meet all conditions
  billcraft rules set RULE [--name NAME] [--vendor VENDOR] [--subject TEXT]... [--pdf-text TEXT]... [--tag TAG,TAG]
                            conditions replace all earlier ones, tags too
  billcraft rules enable|disable|remove RULE
  billcraft rules move RULE --to POSITION
  billcraft rules preview [--since DATE] [--without-undated]
                            what the rules would change on existing invoices, and a code
                            includes invoices without a date, unless you add --without-undated
  billcraft rules apply CODE

ERP (scopes mappings:read and mappings:change):
{ERP}

Integrations (scopes integrations:read and integrations:change):
{INTEGRATIONS}

Plugins (scopes plugins:read and plugins:change):
{PLUGINS}

Organizations, server and backups (scopes organizations:read, organizations:change, server:read and backups:create):
{SERVER}

A value that starts with a dash is written as --option=-VALUE, and a name after --: billcraft tags add -- -NAME";

pub fn help() -> String {
    HELP.replace("{ERP}", erp::HELP)
        .replace("{SERVER}", server::HELP)
        .replace("{INTEGRATIONS}", integrations::HELP)
        .replace("{PLUGINS}", plugins::HELP)
}

#[derive(Debug)]
pub enum Settings {
    Erp(erp::Erp),
    Integrations(integrations::Command),
    Plugins(plugins::Command),
    Server(server::Command),
    AddTag { name: String, group: Option<String> },
    RenameTag { tag: String, name: String },
    RemoveTag { tag: String, sure: bool },
    AddGroup(Value),
    SetGroup { group: String, change: Value },
    RemoveGroup(String),
    Rules,
    AddRule(Rule),
    SetRule { rule: String, change: Rule },
    RemoveRule(String),
    MoveRule { rule: String, to: usize },
    Preview(Scope),
    Apply(Scope, String),
}

#[derive(Debug, Default)]
pub struct Rule {
    name: Option<String>,
    enabled: Option<bool>,
    vendor: Option<String>,
    /// Conditions on texts, as the server reads them.
    texts: Vec<Value>,
    /// Names, separated by commas, or one name that contains a comma.
    tags: Option<String>,
}

/// The invoices that `rules preview` looked at. It is part of the code, so `apply` takes the same.
#[derive(Debug)]
pub struct Scope {
    since: Option<String>,
    undated: bool,
}

impl Scope {
    fn body(&self) -> Map<String, Value> {
        let body = json!({"since": self.since, "include_undated": self.undated});
        body.as_object().cloned().unwrap_or_default()
    }
    fn code(&self, token: &str) -> String {
        let since = self.since.as_deref().unwrap_or("all");
        let undated = if self.undated { "undated" } else { "dated" };
        format!("{token}:{since}:{undated}")
    }
    fn read(code: &str) -> Option<(Self, String)> {
        let mut parts = code.split(':');
        let (token, since, undated) = (parts.next()?, parts.next()?, parts.next()?);
        let scope = Self {
            since: (since != "all").then(|| since.to_owned()),
            undated: undated == "undated",
        };
        (!token.is_empty() && scope.code(token) == code).then(|| (scope, token.to_owned()))
    }
}

fn group(args: &mut Args, name: Option<String>) -> Result<Value> {
    let mut change = Map::new();
    if let Some(name) = name {
        change.insert("name".into(), name.into());
    }
    if let Some(requirement) = args.take("--requirement") {
        ensure!(
            ["optional", "warning", "error"].contains(&requirement.as_str()),
            "Choose --requirement optional, warning or error"
        );
        change.insert("requirement".into(), requirement.into());
    }
    ensure!(!change.is_empty(), "Say what to change; use --help");
    Ok(change.into())
}

fn rule(args: &mut Args, name: Option<String>) -> Result<Rule> {
    let mut texts = Vec::new();
    for (option, field) in [
        ("--subject", "subject_contains"),
        ("--pdf-text", "pdf_contains"),
    ] {
        let given = args.take(option).unwrap_or_default();
        let given = given.lines().filter(|text| !text.trim().is_empty());
        texts.extend(given.map(|text| json!({"field": field, "text": text})));
    }
    let tags = args.take("--tag");
    ensure!(
        tags.is_none() || !names(tags.clone()).is_empty(),
        "Name at least one tag with --tag"
    );
    Ok(Rule {
        name,
        enabled: None,
        vendor: args.take("--vendor"),
        texts,
        tags,
    })
}

/// The command, or `None` if these words are none about settings.
pub fn parse(args: &mut Args, words: &[&str]) -> Result<Option<Settings>> {
    let owned = |word: &str| word.to_owned();
    Ok(Some(match words {
        ["tags", "add", name] => Settings::AddTag {
            name: owned(name),
            group: args.take("--group"),
        },
        ["tags", "rename", tag] => Settings::RenameTag {
            tag: owned(tag),
            name: args.take("--name").context("Enter the new --name")?,
        },
        ["tags", "remove", tag] => Settings::RemoveTag {
            tag: owned(tag),
            sure: args.flag("--yes"),
        },
        ["tags", "group", "add", name] => Settings::AddGroup(group(args, Some(owned(name)))?),
        ["tags", "group", "set", name] => {
            let new_name = args.take("--name");
            Settings::SetGroup {
                group: owned(name),
                change: group(args, new_name)?,
            }
        }
        ["tags", "group", "remove", group] => Settings::RemoveGroup(owned(group)),
        ["rules", "list"] => Settings::Rules,
        ["rules", "add", name] => {
            let mut rule = rule(args, Some(owned(name)))?;
            rule.enabled = Some(!args.flag("--disabled"));
            ensure!(
                rule.vendor.is_some() || !rule.texts.is_empty(),
                "Add a condition: --vendor, --subject or --pdf-text"
            );
            ensure!(rule.tags.is_some(), "Choose the tags with --tag");
            Settings::AddRule(rule)
        }
        ["rules", "set", name] => {
            let new_name = args.take("--name");
            let change = rule(args, new_name)?;
            ensure!(
                change.name.is_some()
                    || change.vendor.is_some()
                    || !change.texts.is_empty()
                    || change.tags.is_some(),
                "Say what to change; use --help"
            );
            Settings::SetRule {
                rule: owned(name),
                change,
            }
        }
        ["rules", word @ ("enable" | "disable"), rule] => Settings::SetRule {
            rule: owned(rule),
            change: Rule {
                enabled: Some(*word == "enable"),
                ..Default::default()
            },
        },
        ["rules", "remove", rule] => Settings::RemoveRule(owned(rule)),
        ["rules", "move", rule] => {
            let to = args.take("--to").and_then(|to| to.parse().ok());
            let to = to.filter(|to| *to > 0);
            Settings::MoveRule {
                rule: owned(rule),
                to: to.context("Enter the position with --to, where 1 is the first")?,
            }
        }
        ["rules", "preview"] => Settings::Preview(Scope {
            since: args.take("--since"),
            undated: !args.flag("--without-undated"),
        }),
        ["rules", "apply", code] => match Scope::read(code) {
            Some((scope, token)) => Settings::Apply(scope, token),
            None => bail!("Use the code from rules preview"),
        },
        ["integrations", rest @ ..] => match integrations::parse(args, rest)? {
            Some(command) => Settings::Integrations(command),
            None => return Ok(None),
        },
        ["plugins", rest @ ..] => match plugins::parse(args, rest)? {
            Some(command) => Settings::Plugins(command),
            None => return Ok(None),
        },
        ["erp", rest @ ..] if !rest.is_empty() => match erp::parse(args, rest)? {
            Some(command) => Settings::Erp(command),
            None => return Ok(None),
        },
        _ => match server::parse(args, words)? {
            Some(command) => Settings::Server(command),
            None => return Ok(None),
        },
    }))
}

pub async fn run(client: &ApiClient, settings: Settings) -> Result<Output> {
    match settings {
        Settings::Erp(command) => erp::run(client, command).await,
        Settings::Integrations(command) => integrations::run(client, command).await,
        Settings::Plugins(command) => plugins::run(client, command).await,
        Settings::Server(command) => server::run(client, command).await,
        Settings::AddTag { name, group } => {
            let group_id = match group {
                Some(group) => Some(find_group(&tags(client).await?.1, &group)?),
                None => None,
            };
            let body = json!({"name": name, "group_id": group_id});
            let tag = post(client, "/api/tags", body).await?;
            done("Added tag", "tag", tag)
        }
        Settings::RenameTag { tag, name } => {
            let id = find(&tags(client).await?.0, &tag, "tag", tag_names)?;
            let path = format!("/api/tags/{id}");
            let tag = patch(client, &path, json!({ "name": name })).await?;
            done("Saved tag", "tag", tag)
        }
        Settings::RemoveTag { tag, sure } => {
            let (tags, _) = tags(client).await?;
            let id = find(&tags, &tag, "tag", tag_names)?;
            let known = tags.iter().find(|known| known["id"] == id.as_str());
            let used = known.map_or(0, |tag| tag["invoices"].as_u64().unwrap_or(0));
            if used > 0 && !sure {
                let message = format!(
                    "{used} invoices have this tag and would lose it. Add --yes to remove it"
                );
                return fail(Usage, message);
            }
            let answer = delete(client, &format!("/api/tags/{id}")).await?;
            let disabled = &answer["disabled_rules"];
            let mut text = format!("Removed tag {id} from {used} invoices");
            for rule in disabled.as_array().into_iter().flatten() {
                text += &format!("\n  Disabled rule without tags: {}", str_of(rule));
            }
            Ok(Output {
                value: json!({"removed": id, "invoices": used, "disabled_rules": disabled}),
                text,
            })
        }
        Settings::AddGroup(body) => {
            let group = post(client, "/api/tag-groups", body).await?;
            done("Added group", "group", group)
        }
        Settings::SetGroup { group, change } => {
            let id = find_group(&tags(client).await?.1, &group)?;
            let group = patch(client, &format!("/api/tag-groups/{id}"), change).await?;
            done("Saved group", "group", group)
        }
        Settings::RemoveGroup(group) => {
            let id = find_group(&tags(client).await?.1, &group)?;
            delete(client, &format!("/api/tag-groups/{id}")).await?;
            removed("group", &id)
        }
        Settings::Rules => rules(client).await,
        Settings::AddRule(rule) => {
            let body = rule_body(client, rule).await?;
            let rule = post(client, "/api/tagging-rules", body).await?;
            done("Added rule", "rule", rule)
        }
        Settings::SetRule { rule, change } => {
            let id = find_rule(&rule_list(client).await?, &rule)?;
            let body = rule_body(client, change).await?;
            let rule = patch(client, &format!("/api/tagging-rules/{id}"), body).await?;
            done("Saved rule", "rule", rule)
        }
        Settings::RemoveRule(rule) => {
            let id = find_rule(&rule_list(client).await?, &rule)?;
            delete(client, &format!("/api/tagging-rules/{id}")).await?;
            removed("rule", &id)
        }
        Settings::MoveRule { rule, to } => {
            let rules = rule_list(client).await?;
            let id = find_rule(&rules, &rule)?;
            let mut ids: Vec<&str> = rules.iter().map(|rule| str_of(&rule["id"])).collect();
            ids.retain(|known| *known != id);
            let to = to.min(rules.len());
            ids.insert(to - 1, &id);
            post(client, "/api/tagging-rules/order", json!({ "ids": ids })).await?;
            Ok(Output {
                value: json!({"rule_id": id, "position": to}),
                text: format!("Rule {id} is now number {to}"),
            })
        }
        Settings::Preview(scope) => {
            let mut body = scope.body();
            body.insert("dry_run".into(), true.into());
            let report = post(client, "/api/tagging-rules/reevaluate", body.into()).await?;
            let code = scope.code(str_of(&report["token"]));
            reevaluation(client, report, Some(code)).await
        }
        Settings::Apply(scope, token) => {
            let mut body = scope.body();
            body.insert("token".into(), token.into());
            let report = post(client, "/api/tagging-rules/reevaluate", body.into()).await?;
            reevaluation(client, report, None).await
        }
    }
}

/// A short name for exactly this version of an entry.
fn short_code(id: &str, version: &str) -> String {
    use sha2::{Digest, Sha256};
    crate::store::hex(&Sha256::digest(format!("{id}\n{version}")))[..12].to_owned()
}

async fn patch(client: &ApiClient, path: &str, body: Value) -> Result<Value> {
    client.explained(Method::PATCH, path, Some(body)).await
}

async fn delete(client: &ApiClient, path: &str) -> Result<Value> {
    client.explained(Method::DELETE, path, None).await
}

fn done(text: &str, key: &str, saved: Value) -> Result<Output> {
    let text = format!(
        "{text} {}  {}",
        str_of(&saved["name"]),
        str_of(&saved["id"])
    );
    Ok(Output {
        value: json!({ key: saved }),
        text,
    })
}

fn removed(what: &str, id: &str) -> Result<Output> {
    Ok(Output {
        value: json!({ "removed": id }),
        text: format!("Removed {what} {id}"),
    })
}

fn by_name(entry: &Value) -> Vec<String> {
    vec![str_of(&entry["name"]).into()]
}

fn find_group(groups: &Value, wanted: &str) -> Result<String> {
    find(&list(groups.clone())?, wanted, "group", by_name)
}

async fn rule_list(client: &ApiClient) -> Result<Vec<Value>> {
    list(get(client, "/api/tagging-rules").await?)
}

fn find_rule(rules: &[Value], wanted: &str) -> Result<String> {
    find(rules, wanted, "rule", by_name)
}

/// The vendors, or `None` if the key may not read them.
async fn vendors(client: &ApiClient) -> Result<Option<Vec<Value>>> {
    match get(client, "/api/vendors").await {
        Ok(vendors) => Ok(Some(list(vendors)?)),
        Err(error) if kind_of(&error) == Auth => Ok(None),
        Err(error) => Err(error),
    }
}

/// The fields that the server changes; missing ones stay as they are.
async fn rule_body(client: &ApiClient, rule: Rule) -> Result<Value> {
    let mut body = Map::new();
    if let Some(name) = rule.name {
        body.insert("name".into(), name.into());
    }
    if let Some(enabled) = rule.enabled {
        body.insert("enabled".into(), enabled.into());
    }
    let mut conditions = rule.texts;
    if let Some(vendor) = rule.vendor {
        let id = match vendors(client).await? {
            Some(vendors) => find(&vendors, &vendor, "vendor", by_name)?,
            // The server checks it.
            None if vendor.len() == 16 && vendor.bytes().all(|byte| byte.is_ascii_hexdigit()) => {
                vendor
            }
            None => {
                let message = "The credential may not read vendors. Use the ID of the vendor, or add the scope edit";
                return fail(Auth, message);
            }
        };
        conditions.insert(0, json!({"field": "vendor", "vendor_id": id}));
    }
    if !conditions.is_empty() {
        body.insert("conditions".into(), conditions.into());
    }
    if let Some(given) = rule.tags {
        let (known, _) = tags(client).await?;
        body.insert("tags".into(), chosen_tags(&known, given)?.into());
    }
    Ok(body.into())
}

/// The IDs of the tags. A comma separates names, but can also be part of one.
fn chosen_tags(known: &[Value], given: String) -> Result<Vec<String>> {
    let parts = names(Some(given.clone()));
    let several = parts.iter().map(|tag| find(known, tag, "tag", tag_names));
    let several: Result<Vec<String>> = several.collect();
    let parts: Vec<String> = parts.iter().map(|part| part.to_lowercase()).collect();
    let with_comma = known.iter().flat_map(tag_names).any(|name| {
        let name = names(Some(name.to_lowercase()));
        name.len() > 1 && parts.windows(name.len()).any(|run| run == name)
    });
    match (find(known, &given, "tag", tag_names), several) {
        (Ok(one), Err(_)) => Ok(vec![one]),
        (_, Ok(_)) if with_comma => {
            let message =
                "--tag can mean a tag with a comma in its name or several tags. Use their IDs";
            fail(Usage, message)
        }
        (_, several) => several,
    }
}

/// The name for an ID, or the ID itself if it is not known.
fn name_of<'a>(entries: &'a [Value], id: &'a Value, key: &str) -> &'a str {
    let known = entries.iter().find(|entry| entry["id"] == *id);
    known.map_or(str_of(id), |entry| str_of(&entry[key]))
}

async fn rules(client: &ApiClient) -> Result<Output> {
    let mut rules = rule_list(client).await?;
    let (tags, _) = tags(client).await?;
    let about_vendors = rules.iter().any(|rule| {
        let mut conditions = rule["conditions"].as_array().into_iter().flatten();
        conditions.any(|condition| condition["field"] == "vendor")
    });
    let vendors = match about_vendors {
        true => vendors(client).await?.unwrap_or_default(),
        false => Vec::new(),
    };
    let saved = match rules.iter().any(|rule| rule["shares"].is_string()) {
        true => list(get(client, "/api/tags").await?["shares"].take())?,
        false => Vec::new(),
    };
    let mut text = format!("{} rules", rules.len());
    for (index, rule) in rules.iter_mut().enumerate() {
        let conditions = rule["conditions"].as_array().into_iter().flatten();
        let conditions: Vec<String> = conditions
            .map(|condition| match str_of(&condition["field"]) {
                "vendor" => {
                    let vendor = name_of(&vendors, &condition["vendor_id"], "name");
                    format!("vendor is {vendor}")
                }
                "subject_contains" => format!("subject contains {}", condition["text"]),
                _ => format!("PDF contains {}", condition["text"]),
            })
            .collect();
        let labels = rule["tags"].as_array().into_iter().flatten();
        let mut labels: Vec<&str> = labels.map(|id| name_of(&tags, id, "label")).collect();
        let divided = match rule["shares"].is_string() {
            true => format!("divided by {}", name_of(&saved, &rule["shares"], "name")),
            false => String::new(),
        };
        let tag_labels = json!(labels);
        labels.extend((!divided.is_empty()).then_some(divided.as_str()));
        text += &format!(
            "\n  {}. {}  {}{}\n      if {}\n      then {}",
            index + 1,
            str_of(&rule["name"]),
            str_of(&rule["id"]),
            if rule["enabled"] == true {
                ""
            } else {
                "  (disabled)"
            },
            conditions.join(" and "),
            if labels.is_empty() {
                "-".into()
            } else {
                labels.join(", ")
            },
        );
        let (labels, conditions) = (tag_labels, json!(conditions));
        rule["position"] = json!(index + 1);
        rule["tag_labels"] = labels;
        rule["summary"] = conditions;
    }
    Ok(Output {
        value: json!({ "rules": rules }),
        text,
    })
}

/// What running the rules again changes. With a code it is a preview.
async fn reevaluation(
    client: &ApiClient,
    mut report: Value,
    code: Option<String>,
) -> Result<Output> {
    let (tags, _) = tags(client).await?;
    let count = |key: &str| report[key].as_u64().unwrap_or(0);
    let (invoices, changed) = (count("invoices"), count("effective_changed"));
    let mut text = match &code {
        Some(_) => format!("The tags of {changed} of {invoices} invoices would change"),
        None => format!("Changed the tags of {changed} of {invoices} invoices"),
    };
    for entry in report["listed"].as_array().into_iter().flatten() {
        let mut changes = Vec::new();
        for (key, sign) in [("added", "+"), ("removed", "-")] {
            let ids = entry["effective"][key].as_array().into_iter().flatten();
            changes.extend(ids.map(|id| format!("{sign}{}", name_of(&tags, id, "label"))));
        }
        if !changes.is_empty() {
            text += &format!(
                "\n  {}  {} {} {}: {}",
                str_of(&entry["id"]),
                str_of(&entry["date"]),
                str_of(&entry["vendor"]),
                str_of(&entry["invoice_id"]),
                changes.join(", ")
            );
        }
    }
    if count("unlisted") > 0 {
        text += &format!("\n  and {} more", count("unlisted"));
    }
    if count("overrides_kept") > 0 {
        let kept = count("overrides_kept");
        text += &format!("\n{kept} invoices keep a tag that somebody chose");
    }
    if count("undecided") > 0 {
        let undecided = count("undecided");
        text += &format!("\n{undecided} invoices have no readable PDF text for a rule");
    }
    if let Some(code) = &code {
        text += &format!("\nApply it with the same profile: rules apply {code}");
    }
    if let Some(report) = report.as_object_mut() {
        report.remove("token");
    }
    Ok(Output {
        value: json!({"code": code, "report": report}),
        text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_comma_separates_tags_or_belongs_to_one() {
        let tag = |id: &str, name: &str| json!({"id": id, "name": name, "label": name});
        let mut known = vec![tag("1", "Rent, House"), tag("2", "Rent")];
        let chosen = |known: &[Value], given: &str| chosen_tags(known, given.into());
        assert_eq!(chosen(&known, "rent, house").unwrap(), ["1"]);
        assert_eq!(chosen(&known, "1,Rent").unwrap(), ["1", "2"]);
        assert!(chosen(&known, "Rent,Hose").is_err());
        known.push(tag("3", "House"));
        assert!(chosen(&known, "Rent, House").is_err());
        assert!(chosen(&known, "House,Rent,House").is_err());
        assert_eq!(chosen(&known, "House,Rent").unwrap(), ["3", "2"]);
    }

    #[test]
    fn a_code_names_the_invoices_of_its_preview() {
        for (since, undated) in [(Some("2026-01-01"), false), (None, true)] {
            let since = since.map(str::to_owned);
            let code = Scope { since, undated }.code("abc");
            let (scope, token) = Scope::read(&code).unwrap();
            assert_eq!((scope.code("abc"), token.as_str()), (code, "abc"));
        }
        for code in [
            "abc",
            "abc:all",
            ":all:dated",
            "abc:all:other",
            "abc:all:dated:x",
        ] {
            assert!(Scope::read(code).is_none(), "{code}");
        }
    }
}
