//! Commands for integrations, which collect invoices. Their passwords stay with people.
use super::{by_name, delete, patch, Output};
use crate::{
    api_client::ApiClient,
    cli_commands::{str_of, Args},
    cli_error::{fail, ErrorKind::*},
    cli_work::{find, get, list, names, post},
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Map, Value};

pub const HELP: &str = "  billcraft integrations list              with the result of the last run
  billcraft integrations show INTEGRATION its settings, and which ones can be changed
  billcraft integrations plugins           what can be added, with the settings of each plugin
  billcraft integrations add PLUGIN|email|test [--name NAME] [the options of set]
  billcraft integrations set INTEGRATION [--name NAME] [--config SETTING=VALUE]... [--username NAME]
                            for a mailbox: [--server HOST] [--port N] [--tls yes|no] [--username NAME]
                            [--mailboxes NAME,NAME] [--since DATE] [--recipients MAIL,MAIL]
                            Only a person can enter passwords, or change where a saved one is sent
  billcraft integrations enable|disable INTEGRATION
                            whether it runs when all integrations collect
  billcraft integrations remove INTEGRATION --yes
                            also removes its saved password and sign-in. Its invoices stay";

#[derive(Debug)]
pub enum Command {
    List,
    Show(String),
    Plugins,
    Add(String, Change),
    Set(String, Change),
    Enable(String, bool),
    Remove(String),
}

#[derive(Debug, Default, PartialEq)]
pub struct Change {
    name: Option<String>,
    username: Option<String>,
    config: Vec<(String, String)>,
    /// Settings of a mailbox, as the server reads them.
    mail: Map<String, Value>,
}

fn change(args: &mut Args) -> Result<Change> {
    let mut mail = Map::new();
    if let Some(server) = args.take("--server") {
        mail.insert("imap_server".into(), server.trim().into());
    }
    if let Some(port) = args.take("--port") {
        let port: u16 = port.parse().ok().context("Enter a number with --port")?;
        mail.insert("imap_port".into(), port.into());
    }
    if let Some(tls) = args.take("--tls") {
        let tls = yes_or_no(&tls).context("Choose --tls yes or no")?;
        mail.insert("tls".into(), tls.into());
    }
    if let Some(date) = args.take("--since") {
        let date = date.trim();
        ensure!(
            date.is_empty() || chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok(),
            "The date must look like 2025-01-31"
        );
        mail.insert("start_date".into(), date.into());
    }
    for (option, key) in [("--mailboxes", "mailboxes"), ("--recipients", "recipients")] {
        if let Some(given) = args.take(option) {
            mail.insert(key.into(), names(Some(given)).into());
        }
    }
    let config = args.take("--config").unwrap_or_default();
    let config = config.lines().map(|line| {
        let (key, value) = line
            .split_once('=')
            .context("Write a setting as --config SETTING=VALUE")?;
        Ok((key.trim().to_owned(), value.to_owned()))
    });
    Ok(Change {
        name: args.take("--name"),
        username: args.take("--username").map(|name| name.trim().to_owned()),
        config: config.collect::<Result<_>>()?,
        mail,
    })
}

fn yes_or_no(word: &str) -> Option<bool> {
    match word {
        "yes" | "true" => Some(true),
        "no" | "false" => Some(false),
        _ => None,
    }
}

/// The command, or `None` if these words are none about integrations.
pub fn parse(args: &mut Args, words: &[&str]) -> Result<Option<Command>> {
    let owned = |word: &str| word.to_owned();
    Ok(Some(match words {
        ["list"] => Command::List,
        ["show", integration] => Command::Show(owned(integration)),
        ["plugins"] => Command::Plugins,
        ["add", plugin] => Command::Add(owned(plugin), change(args)?),
        ["set", integration] => {
            let change = change(args)?;
            ensure!(
                change != Change::default(),
                "Say what to change; use --help"
            );
            Command::Set(owned(integration), change)
        }
        ["enable", integration] => Command::Enable(owned(integration), true),
        ["disable", integration] => Command::Enable(owned(integration), false),
        ["remove", integration] => {
            ensure!(
                args.flag("--yes"),
                "This also removes the saved password and sign-in. Add --yes to remove the integration"
            );
            Command::Remove(owned(integration))
        }
        _ => return Ok(None),
    }))
}

pub async fn run(client: &ApiClient, command: Command) -> Result<Output> {
    match command {
        Command::List => {
            let integrations = integrations(client).await?;
            let mut text = format!("{} integrations", integrations.len());
            for integration in &integrations {
                text += &format!("\n  {}", line(integration));
            }
            Ok(Output {
                value: json!({ "integrations": integrations }),
                text,
            })
        }
        Command::Show(wanted) => {
            let integration = chosen(client, &wanted).await?;
            let settings = match integration["kind"] == "plugin" {
                true => settings(&plugin_of(client, &integration).await?),
                false if integration["kind"] == "test" => settings(&test_invoices()),
                false => Vec::new(),
            };
            let mut text = line(&integration);
            let account = &integration["credentials"]["username"];
            if !str_of(account).is_empty() {
                text += &format!("\n  User name: {}", str_of(account));
            }
            for key in ["config", "email"] {
                for (name, value) in integration[key].as_object().into_iter().flatten() {
                    text += &format!("\n  {name} = {value}");
                }
            }
            text += &describe(&settings);
            Ok(Output {
                value: json!({"integration": integration, "settings": settings}),
                text,
            })
        }
        Command::Plugins => {
            let mut plugins = collectors(client).await?;
            plugins.push(test_invoices());
            let mut text = "For a mailbox: integrations add email --server HOST".to_owned();
            let mut shown = Vec::new();
            for plugin in &plugins {
                let settings = settings(plugin);
                text += &format!(
                    "\n{}  {}{}",
                    str_of(&plugin["name"]),
                    str_of(&plugin["id"]),
                    describe(&settings)
                );
                shown.push(json!({
                    "id": plugin["id"],
                    "name": plugin["name"],
                    "homepage": plugin["homepage"],
                    "settings": settings,
                }));
            }
            Ok(Output {
                value: json!({ "plugins": shown }),
                text,
            })
        }
        Command::Add(what, change) => {
            let mut body = json!({"kind": what, "name": change.name});
            let mut settings = None;
            if what != "email" {
                let mut plugins = collectors(client).await?;
                plugins.push(test_invoices());
                let id = find(&plugins, &what, "plugin", by_name)?;
                if id == "test" {
                    body["kind"] = "test".into();
                } else {
                    body["kind"] = "plugin".into();
                    body["plugin_id"] = id.as_str().into();
                }
                settings = plugins.into_iter().find(|plugin| plugin["id"] == *id);
            }
            if what == "email" {
                let server = change.mail.get("imap_server").map_or("", str_of);
                if server.is_empty() {
                    return fail(Usage, "Enter the mail server with --server");
                }
                body["email"] =
                    json!({"imap_server": "", "imap_port": 0, "username": "", "password": ""});
            }
            fill(&mut body, change, settings.as_ref())?;
            let saved = post(client, "/api/integrations", body).await?;
            let mut text = format!("Added integration {}", line(&saved));
            if saved["kind"] != "test" {
                text += "\nIf it needs a password, a person has to enter it in the web interface under Collect";
            }
            text += &format!("\nTry it with: collect --only {}", str_of(&saved["id"]));
            Ok(Output {
                value: json!({ "integration": saved }),
                text,
            })
        }
        Command::Set(wanted, change) => {
            let integration = chosen(client, &wanted).await?;
            let mut body = json!({
                "kind": integration["kind"],
                "name": change.name,
                "email": integration["email"],
            });
            if integration["kind"] == "test" {
                body["config"] = integration["config"].clone();
            }
            let plugin = match str_of(&integration["kind"]) {
                "plugin" if !change.config.is_empty() => {
                    Some(plugin_of(client, &integration).await?)
                }
                "test" => Some(test_invoices()),
                _ => None,
            };
            fill(&mut body, change, plugin.as_ref())?;
            save(client, &integration, body).await
        }
        Command::Enable(wanted, on) => {
            let integration = chosen(client, &wanted).await?;
            save(client, &integration, json!({ "in_run_all": on })).await
        }
        Command::Remove(wanted) => {
            let integration = chosen(client, &wanted).await?;
            let id = str_of(&integration["id"]);
            delete(client, &format!("/api/integrations/{id}")).await?;
            super::removed("integration", id)
        }
    }
}

async fn save(client: &ApiClient, integration: &Value, body: Value) -> Result<Output> {
    let path = format!("/api/integrations/{}", str_of(&integration["id"]));
    let saved = patch(client, &path, body).await?;
    Ok(Output {
        text: format!("Saved integration {}", line(&saved)),
        value: json!({ "integration": saved }),
    })
}

async fn integrations(client: &ApiClient) -> Result<Vec<Value>> {
    let found = list(get(client, "/api/integrations").await?)?;
    // Without the scope, the server only names them.
    if found.iter().any(|entry| entry.get("in_run_all").is_none()) {
        let message = "The credential only reads the names of integrations. Add the scope integrations:read, and let the server allow it: Settings, Server, Programs may read and change settings";
        return fail(Auth, message);
    }
    Ok(found)
}

async fn chosen(client: &ApiClient, wanted: &str) -> Result<Value> {
    let integrations = integrations(client).await?;
    let id = find(&integrations, wanted, "integration", by_name)?;
    let mut integrations = integrations.into_iter();
    let found = integrations.find(|integration| integration["id"] == *id);
    found.context("Not found")
}

async fn collectors(client: &ApiClient) -> Result<Vec<Value>> {
    let mut plugins = list(get(client, "/api/plugins").await?)?;
    plugins.retain(|plugin| plugin["collector"] == true);
    Ok(plugins)
}

async fn plugin_of(client: &ApiClient, integration: &Value) -> Result<Value> {
    let mut plugins = collectors(client).await?.into_iter();
    let found = plugins.find(|plugin| plugin["id"] == integration["plugin_id"]);
    match found {
        Some(plugin) => Ok(plugin),
        None => fail(
            NotFound,
            "The plugin of this integration is not installed any more",
        ),
    }
}

/// The included test invoices, described like a plugin.
fn test_invoices() -> Value {
    json!({
        "id": "test",
        "name": "Test invoices",
        "definition": {"configSchema": crate::test_invoices::schema()},
    })
}

/// The settings of a plugin, without those that it hides.
fn settings(plugin: &Value) -> Vec<Value> {
    let schema = plugin["definition"]["configSchema"].as_object();
    let shown = schema.into_iter().flatten();
    let shown = shown.filter(|(_, setting)| setting["hidden"] != true);
    let shown = shown.map(|(key, setting)| {
        let mut setting = setting.clone();
        setting["setting"] = key.as_str().into();
        setting
    });
    shown.collect()
}

fn describe(settings: &[Value]) -> String {
    let lines = settings.iter().map(|setting| {
        let options = setting["options"].as_array().into_iter().flatten();
        let options: Vec<_> = options.map(|option| option["value"].to_string()).collect();
        format!(
            "\n  Setting {}: {}{}{}{}",
            str_of(&setting["setting"]),
            setting["type"].as_str().unwrap_or("string"),
            match str_of(&setting["title"]) {
                "" => String::new(),
                title => format!(", {title}"),
            },
            if setting["required"] == true {
                ", required"
            } else {
                ""
            },
            if options.is_empty() {
                String::new()
            } else {
                format!(", one of {}", options.join(", "))
            },
        )
    });
    lines.collect()
}

fn line(integration: &Value) -> String {
    let run = &integration["last_run"];
    format!(
        "{}  {}  {}{}",
        str_of(&integration["name"]),
        str_of(&integration["id"]),
        match str_of(&run["status"]) {
            "" => "never run",
            status => status,
        },
        if integration["in_run_all"] == false {
            "  (only runs on its own)"
        } else {
            ""
        },
    )
}

/// Writes the change into the request. Only the server knows what a key may not change.
fn fill(body: &mut Value, change: Change, plugin: Option<&Value>) -> Result<()> {
    let kind = str_of(&body["kind"]).to_owned();
    if kind != "email" {
        if !change.mail.is_empty() {
            let message =
                "--server, --port, --tls, --mailboxes, --since and --recipients are for mailboxes";
            return fail(Usage, message);
        }
        body["email"] = Value::Null;
    }
    if let Some(name) = change.username {
        match kind.as_str() {
            "email" => body["email"]["username"] = name.into(),
            "plugin" => body["credentials"] = json!({ "username": name }),
            _ => return fail(Usage, "Test invoices have no user name"),
        }
    }
    for (key, value) in change.mail {
        body["email"][key] = value;
    }
    for (key, text) in change.config {
        if kind == "email" {
            let message = "A mailbox has no --config; see --help for its options";
            return fail(Usage, message);
        }
        let setting = plugin.map(|plugin| &plugin["definition"]["configSchema"][&key]);
        let value = typed(setting.unwrap_or(&Value::Null), &text);
        body["config"][key] = value;
    }
    Ok(())
}

/// The value in the type that the plugin expects. The server refuses one that does not fit.
fn typed(setting: &Value, text: &str) -> Value {
    let options = setting["options"].as_array().into_iter().flatten();
    for option in options {
        let value = &option["value"];
        let number = value.as_f64().map(|number| number.to_string());
        if value == text || number.as_deref() == Some(text) {
            return value.clone();
        }
    }
    let other = match setting["type"].as_str() {
        Some("boolean") => yes_or_no(text).map(Value::from),
        Some("number") => serde_json::from_str(text).ok().filter(Value::is_number),
        _ => None,
    };
    other.unwrap_or(json!(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_get_the_type_of_the_plugin() {
        let number = json!({"options": [{"value": 1}, {"value": "x"}]});
        for (setting, text, expected) in [
            (json!({"type": "boolean"}), "yes", json!(true)),
            (json!({"type": "boolean"}), "maybe", json!("maybe")),
            (json!({"type": "number"}), "3", json!(3)),
            (json!({"type": "string"}), "3", json!("3")),
            (number.clone(), "1", json!(1)),
            (number, "x", json!("x")),
        ] {
            assert_eq!(typed(&setting, text), expected, "{setting} {text}");
        }
    }
}
