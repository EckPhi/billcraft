//! Commands for organizations, backups and the settings of the server.
use super::{by_name, done, patch, Output};
use crate::{
    api_client::ApiClient,
    cli_commands::{str_of, Args},
    cli_error::{fail, kind_of, ErrorKind::*},
    cli_work::{find, get, list, post},
};
use anyhow::{bail, ensure, Result};
use serde_json::{json, Map, Value};
use std::time::Duration;

pub const HELP: &str = "  billcraft organizations list
  billcraft organizations add NAME [the options of set]
                            needs a credential for all organizations
  billcraft organizations set ORGANIZATION [--name NAME] [--vat-id ID] [--timezone Europe/Vienna]
                            [--skip-before DATE]        collects no older invoices
                            [--overdue-after DAYS]      0 turns these notices off
                            [--price-notice PERCENT]    for unusually high invoices; 0 turns them off
                            [--price-notice-holds yes|no]  these wait in the Inbox
                            \" \" empties the VAT ID, the time zone or the date
  billcraft server show                   without passwords
  billcraft backups show                  the last backup, and the schedule
  billcraft backups create                writes one into the backup folder of the server and waits for it.
                            The oldest one is removed if there are more than the server keeps";

/// How long `backups create` waits.
const WAIT: Duration = Duration::from_secs(90);

#[derive(Debug)]
pub enum Command {
    Show,
    Organizations,
    AddOrganization(Value),
    SetOrganization { organization: String, change: Value },
    Backups,
    CreateBackup,
}

fn change(args: &mut Args, name: Option<String>) -> Result<Value> {
    let mut change = Map::new();
    for (key, value) in [
        ("name", name),
        ("vat_number", args.take("--vat-id")),
        ("timezone", args.take("--timezone")),
        ("skip_before", args.take("--skip-before")),
    ] {
        if let Some(value) = value {
            change.insert(key.into(), value.trim().into());
        }
    }
    for (key, option) in [
        ("overdue_after_days", "--overdue-after"),
        ("price_notice_percent", "--price-notice"),
    ] {
        if let Some(number) = args.take(option) {
            let Ok(number) = number.parse::<u16>() else {
                bail!("Enter a whole number with {option}");
            };
            change.insert(key.into(), number.into());
        }
    }
    if let Some(holds) = args.take("--price-notice-holds") {
        ensure!(
            ["yes", "no"].contains(&holds.as_str()),
            "Choose --price-notice-holds yes or no"
        );
        change.insert("price_notice_holds".into(), (holds == "yes").into());
    }
    ensure!(!change.is_empty(), "Say what to change; use --help");
    Ok(change.into())
}

/// The command, or `None` if these words are none about the server.
pub fn parse(args: &mut Args, words: &[&str]) -> Result<Option<Command>> {
    Ok(Some(match words {
        ["server", "show"] => Command::Show,
        ["organizations", "list"] => Command::Organizations,
        ["organizations", "add", name] => {
            Command::AddOrganization(change(args, Some((*name).to_owned()))?)
        }
        ["organizations", "set", organization] => {
            let name = args.take("--name");
            Command::SetOrganization {
                organization: (*organization).to_owned(),
                change: change(args, name)?,
            }
        }
        ["backups", "show"] => Command::Backups,
        ["backups", "create"] => Command::CreateBackup,
        _ => return Ok(None),
    }))
}

pub async fn run(client: &ApiClient, command: Command) -> Result<Output> {
    match command {
        Command::Show => {
            let settings = get(client, "/api/settings").await?;
            let text = serde_json::to_string_pretty(&settings)?;
            Ok(Output {
                value: json!({ "settings": settings }),
                text,
            })
        }
        Command::Organizations => {
            let organizations = list(get(client, "/api/orgs").await?)?;
            let mut text = format!("{} organizations", organizations.len());
            for organization in &organizations {
                text += &format!(
                    "\n  {}  {}  {} invoices",
                    str_of(&organization["name"]),
                    str_of(&organization["id"]),
                    organization["invoices"]
                );
            }
            Ok(Output {
                value: json!({ "organizations": organizations }),
                text,
            })
        }
        Command::AddOrganization(body) => {
            let saved = post(client, "/api/orgs", body).await?;
            let mut output = done("Added organization", "organization", saved)?;
            output.text += "\nTo work in it, add a profile with this ID: profile add NAME --org ID";
            Ok(output)
        }
        Command::SetOrganization {
            organization,
            change,
        } => {
            let known = list(get(client, "/api/orgs").await?)?;
            let id = find(&known, &organization, "organization", by_name)?;
            let saved = patch(client, &format!("/api/orgs/{id}"), change).await?;
            done("Saved organization", "organization", saved)
        }
        Command::Backups => {
            let state = get(client, "/api/backup/schedule").await?;
            Ok(Output {
                text: describe(&state),
                value: json!({ "backups": state }),
            })
        }
        Command::CreateBackup => create(client).await,
    }
}

fn describe(state: &Value) -> String {
    let settings = &state["settings"];
    let mut text = match &state["last"] {
        Value::Null => "No backup yet".to_owned(),
        last => format!("Last backup: {}", file(last)),
    };
    if state["running"] == true {
        text += "\nA backup is running";
    }
    if let Some(at) = state["failed"]["at"].as_str() {
        text += &format!(
            "\nThe backup at {at} failed. An administrator finds the reason in the web interface under Settings, Backup & Restore"
        );
    }
    text += &match state["next"].as_str() {
        Some(next) => format!("\nNext: {next}"),
        None if settings["paused"] == true => format!("\n{PAUSED}"),
        None => "\nNo schedule is active".to_owned(),
    };
    text + &format!("\nThe server keeps {} backups", settings["keep"])
}

fn file(backup: &Value) -> String {
    format!(
        "{}  {}  {} bytes",
        str_of(&backup["name"]),
        str_of(&backup["at"]),
        backup["size"]
    )
}

const PAUSED: &str = "Backups are paused because this server was restored from a backup. An administrator can turn them on again in the web interface: save the settings under Settings, Backup & Restore";

async fn create(client: &ApiClient) -> Result<Output> {
    const PATH: &str = "/api/backup/schedule";
    let before = get(client, PATH).await?;
    if before["settings"]["has_folder"] == false {
        let message = "The server has no backup folder yet. An administrator can choose one in the web interface under Settings, Backup & Restore";
        return fail(Rejected, message);
    }
    if before["settings"]["paused"] == true {
        return fail(Rejected, PAUSED);
    }
    if before["running"] == true {
        return fail(Conflict, "A backup is already running. See: backups show");
    }
    let mut state = match post(client, &format!("{PATH}/run"), json!({})).await {
        Err(error) if unclear(&error) => Value::Null,
        answer => answer?,
    };
    let started = std::time::Instant::now();
    while state["running"] != false && started.elapsed() < WAIT {
        tokio::time::sleep(Duration::from_millis(500)).await;
        // The backup goes on without this command, so a lost answer does not end it.
        state = match get(client, PATH).await {
            Err(error) if unclear(&error) => Value::Null,
            answer => answer?,
        };
    }
    if state.is_null() {
        let message = "The server stopped answering, so it is unknown whether the backup worked. Before you start another one, see: backups show";
        return fail(Network, message);
    }
    let finished = state["running"] == false;
    if finished && state["last"] == before["last"] && state["failed"] == before["failed"] {
        let message = "The server recorded no result, so the backup may not have started. Before you start another one, see: backups show";
        return fail(Server, message);
    }
    if finished && state["last"] == before["last"] {
        let message = "The backup failed. An administrator finds the reason in the web interface under Settings, Backup & Restore";
        return fail(Server, message);
    }
    Ok(Output {
        text: match finished {
            true => format!("Created backup {}", file(&state["last"])),
            false => "The backup is still running. See the result with: backups show".into(),
        },
        value: json!({"finished": finished, "backup": finished.then_some(&state["last"])}),
    })
}

/// Whether the server may have done what it was asked for.
fn unclear(error: &anyhow::Error) -> bool {
    matches!(kind_of(error), Network | Server)
}
