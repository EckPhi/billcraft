//! Commands for the plugins of an organization. Approving what a plugin may do stays with people.
use super::{delete, Output};
use crate::{
    api_client::ApiClient,
    cli_commands::{str_of, Args},
    cli_error::{fail, ErrorKind::*},
    cli_work::{find, get, list, post},
};
use anyhow::{ensure, Result};
use serde_json::{json, Value};

pub const HELP: &str = "  billcraft plugins list                   installed plugins, with known updates
  billcraft plugins available [--source SOURCE]
                            what the plugin sources of the server offer
  billcraft plugins check                  looks for updates, which can take a while
                            needs plugins:change for plugins from other sources than BillCraft Plugins
  billcraft plugins install PLUGIN [--source SOURCE]
  billcraft plugins update PLUGIN
                            a person has to approve an updated ERP plugin or data provider before it works again
  billcraft plugins remove PLUGIN --yes
                            also removes its keys and approvals in this organization";

const OFFICIAL: &str = "BillCraft Plugins";

#[derive(Debug)]
pub enum Command {
    List,
    Available(Option<String>),
    Check,
    Install(String, Option<String>),
    Update(String),
    Remove(String),
}

/// The command, or `None` if these words are none about plugins.
pub fn parse(args: &mut Args, words: &[&str]) -> Result<Option<Command>> {
    let owned = |word: &str| word.to_owned();
    Ok(Some(match words {
        ["list"] => Command::List,
        ["available"] => Command::Available(args.take("--source")),
        ["check"] => Command::Check,
        ["install", plugin] => Command::Install(owned(plugin), args.take("--source")),
        ["update", plugin] => Command::Update(owned(plugin)),
        ["remove", plugin] => {
            ensure!(
                args.flag("--yes"),
                "This also removes the keys and approvals of the plugin in this organization. Add --yes to remove it"
            );
            Command::Remove(owned(plugin))
        }
        _ => return Ok(None),
    }))
}

pub async fn run(client: &ApiClient, command: Command) -> Result<Output> {
    match command {
        Command::List => {
            let (plugins, problems) = installed(client, false).await?;
            listed(&plugins, problems)
        }
        Command::Check => {
            let (plugins, mut problems) = installed(client, true).await?;
            for plugin in &plugins {
                // The official catalog already names the updates of its plugins.
                if plugin["managed"] == true && !official(plugin) {
                    let path = address(&[str_of(&plugin["id"]), "check"], &[]);
                    match post(client, &path, Value::Null).await {
                        Ok(checked) => problems.extend(blocked(plugin, &checked)),
                        Err(error) => {
                            problems.push(format!("{}: {error:#}", str_of(&plugin["name"])))
                        }
                    }
                }
            }
            listed(&installed(client, false).await?.0, problems)
        }
        Command::Available(source) => {
            let (plugins, problems) = available(client, source.as_deref()).await?;
            let mut text = format!("{} plugins", plugins.len());
            for plugin in &plugins {
                text += &format!(
                    "\n  {}  {}  {}  from {}",
                    str_of(&plugin["name"]),
                    str_of(&plugin["id"]),
                    str_of(&plugin["version"]),
                    str_of(&plugin["source"])
                );
                if let Some(reason) = plugin["incompatibility"].as_str() {
                    text += &format!("\n      Cannot be installed: {reason}");
                }
            }
            for problem in &problems {
                text += &format!("\nWarning: {problem}");
            }
            Ok(Output {
                value: json!({"plugins": plugins, "problems": problems}),
                text,
            })
        }
        Command::Install(wanted, source) => {
            let (plugins, problems) = available(client, source.as_deref()).await?;
            let plugin = match find(&plugins, &wanted, "plugin", offered) {
                Ok(id) => {
                    let same = plugins.iter().filter(|plugin| plugin["id"] == *id);
                    let same: Vec<_> = same.collect();
                    let file = same.iter().find(|plugin| plugin["file"] == *wanted);
                    match (&same[..], file) {
                        (_, Some(plugin)) => (**plugin).clone(),
                        ([plugin], _) => (*plugin).clone(),
                        _ if source.is_none() => {
                            return fail(Usage, "Several sources have this plugin. Add --source")
                        }
                        _ => {
                            let files: Vec<_> = same.iter().map(|p| str_of(&p["file"])).collect();
                            let files = files.join(", ");
                            return fail(Usage, format!("The source has it in several files. Use one of these instead of the name: {files}"));
                        }
                    }
                }
                Err(error) if problems.is_empty() => return Err(error),
                Err(error) => return Err(error.context(problems.join("; "))),
            };
            if let Some(reason) = plugin["incompatibility"].as_str() {
                return fail(Rejected, format!("It cannot be installed: {reason}"));
            }
            let body = json!({
                "source": plugin["source_id"], "file": plugin["file"],
                "version": plugin["version"], "sha256": plugin["sha256"],
            });
            let added = post(client, "/api/plugins/install", body).await?;
            let mut text = format!("Installed {}", line(&shown(&added)));
            if added["kind"] != "invoice-collector" && added["kind"] != "exporter" {
                text += "\n  A person has to set it up and turn it on under Settings → Plugins";
            }
            Ok(Output {
                value: json!({ "plugin": shown(&added) }),
                text,
            })
        }
        Command::Update(wanted) => update(client, &wanted).await,
        Command::Remove(wanted) => {
            let plugin = chosen(all(client).await?, &wanted)?;
            let id = str_of(&plugin["id"]);
            delete(client, &address(&[id], &[])).await?;
            super::removed("plugin", id)
        }
    }
}

async fn update(client: &ApiClient, wanted: &str) -> Result<Output> {
    let (plugins, _) = installed(client, false).await?;
    let plugin = chosen(plugins, wanted)?;
    let id = str_of(&plugin["id"]);
    let mut problems = Vec::new();
    if official(&plugin) {
        problems = with_updates(client, &mut [plugin.clone()], false).await?;
    }
    let (mut version, mut sha256) = (plugin["update"].clone(), plugin["sha256"].clone());
    if !official(&plugin) {
        let checked = post(client, &address(&[id, "check"], &[]), Value::Null).await?;
        if let Some(problem) = blocked(&plugin, &checked) {
            return fail(Rejected, problem);
        }
        (version, sha256) = (checked["latest_version"].clone(), Value::Null);
    }
    let Some(version) = version.as_str() else {
        if let Some(problem) = problems.first() {
            return fail(Rejected, problem.clone());
        }
        return Ok(Output {
            value: json!({"updated": false, "plugin": plugin}),
            text: format!("{} is up to date", str_of(&plugin["name"])),
        });
    };
    let mut query = vec![("operation", "update")];
    if let Some(sha256) = sha256.as_str() {
        query.extend([("version", version), ("sha256", sha256)]);
    }
    let preview = get(client, &address(&[id, "preview"], &query)).await?;
    let body = json!({"version": preview["version"], "token": preview["token"]});
    let saved = post(client, &address(&[id, "update"], &[]), body).await?;
    let mut text = format!(
        "Updated {} from {} to {}",
        str_of(&saved["name"]),
        str_of(&plugin["version"]),
        str_of(&saved["version"])
    );
    if saved["kind"] != "invoice-collector" {
        text += "\n  If this organization uses it, a person may have to approve it again under Settings → Plugins";
    }
    Ok(Output {
        value: json!({"updated": true, "plugin": shown(&saved)}),
        text,
    })
}

/// The address of something about a plugin. IDs can contain characters with a meaning there.
fn address(parts: &[&str], query: &[(&str, &str)]) -> String {
    let mut url = reqwest::Url::parse("http://localhost/api/plugins").expect("a valid address");
    if let Ok(mut path) = url.path_segments_mut() {
        path.extend(parts);
    }
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query);
    }
    url.as_str()
        .trim_start_matches("http://localhost")
        .to_owned()
}

fn official(plugin: &Value) -> bool {
    plugin["source"] == crate::export::package::SOURCE
}

/// Why the newest version does not fit, if so.
fn blocked(plugin: &Value, checked: &Value) -> Option<String> {
    let blocked = checked["blocked_update"].as_object()?;
    Some(format!(
        "{}: version {} needs BillCraft {} or later",
        str_of(&plugin["name"]),
        str_of(&blocked["version"]),
        str_of(&blocked["minimum"])
    ))
}

/// Sources without a catalog of their own only tell the ID and the file.
fn offered(plugin: &Value) -> Vec<String> {
    let names = [&plugin["name"], &plugin["file"]];
    names.map(|name| str_of(name).to_owned()).into()
}

fn names(plugin: &Value) -> Vec<String> {
    let names = [&plugin["name"], &plugin["package"]];
    names.map(|name| str_of(name).to_owned()).into()
}

/// An installed plugin in the words of these commands.
fn shown(plugin: &Value) -> Value {
    json!({
        "id": plugin["id"], "package": plugin["definition"]["id"], "name": plugin["name"], "kind": plugin["kind"],
        "version": plugin["version"], "update": plugin["latest_version"], "included": plugin["included"] == true,
        "edited": plugin["is_modified"] == true, "managed": plugin["managed"] == true, "source": plugin["source_category"],
    })
}

async fn all(client: &ApiClient) -> Result<Vec<Value>> {
    let plugins = list(get(client, "/api/plugins").await?)?;
    Ok(plugins.iter().map(shown).collect())
}

/// The installed plugins with the updates that the server knows, and what it could not find out.
async fn installed(client: &ApiClient, refresh: bool) -> Result<(Vec<Value>, Vec<String>)> {
    let mut plugins = all(client).await?;
    let problems = if plugins.iter().any(official) {
        let found = with_updates(client, &mut plugins, refresh).await;
        found.unwrap_or_else(|error| vec![format!("{OFFICIAL}: {error:#}")])
    } else {
        Vec::new()
    };
    Ok((plugins, problems))
}

/// Adds the updates from the official catalog.
async fn with_updates(
    client: &ApiClient,
    plugins: &mut [Value],
    refresh: bool,
) -> Result<Vec<String>> {
    let catalog = catalog(client, crate::export::package::SOURCE, refresh).await?;
    let mut problems: Vec<_> = warning(OFFICIAL, &catalog).into_iter().collect();
    for plugin in plugins.iter_mut().filter(|plugin| official(plugin)) {
        let id = str_of(&plugin["id"]).to_owned();
        let update = &catalog["updates"][&id];
        let checked = json!({"blocked_update": catalog["blocked_updates"][&id]});
        problems.extend(blocked(plugin, &checked));
        plugin["update"] = update["version"].clone();
        plugin["sha256"] = update["sha256"].clone();
    }
    Ok(problems)
}

/// Why a catalog can be out of date, if so.
fn warning(source: &str, catalog: &Value) -> Option<String> {
    let warning = catalog["warning"].as_str()?;
    Some(format!("{source}: {warning}"))
}

async fn catalog(client: &ApiClient, source: &str, refresh: bool) -> Result<Value> {
    let mut query = vec![("source", source)];
    if refresh {
        query.push(("refresh", "true"));
    }
    get(client, &address(&["catalog"], &query)).await
}

/// An installed plugin that is not included with BillCraft.
fn chosen(mut plugins: Vec<Value>, wanted: &str) -> Result<Value> {
    plugins.retain(|plugin| plugin["included"] != true);
    let id = find(&plugins, wanted, "plugin", names)?;
    let mut plugins = plugins.into_iter();
    Ok(plugins
        .find(|plugin| plugin["id"] == *id)
        .unwrap_or_default())
}

/// What the sources offer, and which of them could not be read.
async fn available(client: &ApiClient, wanted: Option<&str>) -> Result<(Vec<Value>, Vec<String>)> {
    let mut sources = list(get(client, "/api/plugin-sources").await?)?;
    if let Some(wanted) = wanted {
        let id = find(&sources, wanted, "source", super::by_name)?;
        sources.retain(|source| source["id"] == *id);
    }
    let (mut found, mut problems) = (Vec::new(), Vec::new());
    for source in &sources {
        let name = str_of(&source["name"]);
        let catalog = match catalog(client, str_of(&source["id"]), false).await {
            Ok(catalog) => catalog,
            Err(error) => {
                problems.push(format!("{name}: {error:#}"));
                continue;
            }
        };
        problems.extend(warning(name, &catalog));
        for plugin in catalog["plugins"].as_array().into_iter().flatten() {
            let file = str_of(&plugin["file"]);
            let stem = file.rsplit('/').next().unwrap_or(file);
            let stem = stem.trim_end_matches(".json").trim_end_matches(".zip");
            found.push(json!({
                "id": plugin["id"].as_str().unwrap_or(stem), "name": plugin["name"].as_str().unwrap_or(stem),
                "kind": plugin["kind"], "version": plugin["version"], "incompatibility": plugin["incompatibility"],
                "source": name, "source_id": source["id"], "file": file, "sha256": plugin["sha256"],
            }));
        }
    }
    Ok((found, problems))
}

fn line(plugin: &Value) -> String {
    format!(
        "{}  {}  {}",
        str_of(&plugin["name"]),
        str_of(&plugin["id"]),
        str_of(&plugin["version"])
    )
}

fn listed(plugins: &[Value], problems: Vec<String>) -> Result<Output> {
    let mut text = format!("{} plugins", plugins.len());
    for plugin in plugins {
        text += &format!("\n  {}", line(plugin));
        if plugin["included"] == true {
            text += "  included with BillCraft";
        } else if let Some(version) = plugin["update"].as_str() {
            text += &format!("  update to {version}");
        }
        if plugin["included"] != true && plugin["managed"] != true {
            text += "\n      Only an administrator can change it, because somebody wrote, edited or added it without a source";
        }
    }
    for problem in &problems {
        text += &format!("\nWarning: {problem}");
    }
    Ok(Output {
        value: json!({"plugins": plugins, "problems": problems}),
        text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_keeps_an_id_in_one_part() {
        let path = address(&["a/b ?", "check"], &[]);
        assert_eq!(path, "/api/plugins/a%2Fb%20%3F/check");
        let path = address(&["catalog"], &[("source", "a&b")]);
        assert_eq!(path, "/api/plugins/catalog?source=a%26b");
    }
}
