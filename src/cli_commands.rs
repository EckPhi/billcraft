//! Remote commands are dispatched before any local archive, window, or worker is opened.
//!
//! Output contract (version 1, see README "Automation CLI"): with `--json`, stdout carries exactly
//! one JSON document, `{"ok": true, ...}` or `{"ok": false, "error": {"code", "message"}}`, and
//! human-readable diagnostics go to stderr. The exit code follows `cli_error::ErrorKind`.
use crate::{
    api_client::ApiClient,
    cli_error::{classify, fail, kind_of, CliError, ErrorKind},
    cli_profiles::{config_path, Profile, Profiles},
    cli_settings, cli_work,
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Map, Value};
use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
};

const HELP: &str = "Terminal interface:\n  billcraft tui [--profile NAME] [--theme light|dark] [--plain] [--no-animations]\n                            the Inbox, open questions and PDFs in the terminal (not on Windows)\n\nAutomation:\n  billcraft profile add NAME --url URL --org ID [--credential-env NAME | --credential-file PATH] [--replace]\n  billcraft profile list [--json]\n  billcraft profile default NAME\n  billcraft profile remove NAME\n  billcraft [--profile NAME] status [--json]\n  billcraft [--profile NAME] invoices list [--json]\n  billcraft [--profile NAME] invoices upload PDF [--metadata FILE] [--auto-export] [--json]\n  billcraft [--profile NAME] collect [--mode ready|smart|force] [--only ID,ID] [--json]\n\nDaily work (add --json for programs; the credential needs the scopes read and edit, or read and erp for erp):\n  billcraft invoices list [--status pending|accepted|ignored|all] [--search TEXT]\n                            pending is the Inbox and says why each one waits\n  billcraft invoices show ID              values, source, tags, suggestions, questions, ERP state\n  billcraft invoices text ID              text of the PDF\n  billcraft invoices pdf ID [--output FILE]\n  billcraft invoices set ID [--vendor NAME [--new-vendor]] [--number N] [--date DATE] [--total N] [--net N]\n                            [--taxes RATE:NET:TAX,...] [--currency EUR] [--due DATE] [--service-from DATE]\n                            [--discount 3%|12.50 --discount-until DATE]\n                            [--service-through DATE] [--payment transfer|direct_debit|paid]\n                            [--type invoice|refund|other] [--note TEXT] [--tag NAME,NAME] [--remove-tag NAME,NAME]\n  billcraft invoices accept ID... [--incomplete]\n  billcraft invoices ignore ID...\n  billcraft invoices reopen ID...         back to the Inbox\n  billcraft questions list [--all]\n  billcraft questions answer ID --type invoice|refund|other\n  billcraft questions answer ID --same keep-this|keep-other|different --other DOCUMENT\n                                          (keep moves the other one to the trash)\n  billcraft questions answer ID --decision acknowledge|ignore|reopen [--reason TEXT]\n  billcraft vendors list\n  billcraft vendors set NAME_OR_ID [--name NAME] [--email MAIL] [--website URL] [--address TEXT] [--tax-id ID] [--vat-id ID]\n                            [--usual-payment transfer|direct_debit|paid|none]\n  billcraft tags list\n  billcraft erp list\n  billcraft erp mappings [--erp NAME] [--all]     only what is missing, without --all\n  billcraft erp preview ID... [--erp NAME]        shows a code for each invoice that can be sent\n  billcraft erp send CODE...\n  billcraft erp status [ID...]                   draft, posted, settled or paid in each ERP; all invoices without ID\n  billcraft erp failed [--erp NAME]\n  billcraft erp retry ID [--erp NAME]\n  billcraft erp cancel ID [--erp NAME]\n\nAccepting an invoice also starts the exports and ERP transfers that are set to run automatically.\nDates are YYYY-MM-DD, numbers use a dot.\n\nThe profile selects the server and organization: --profile NAME, else the configured default.\nExport is opt-in: uploads are only exported with --auto-export and complete metadata.\nCredentials: --credential-file PATH, else the profile's own source, else BC_API_TOKEN or BC_API_TOKEN_FILE.\nConfiguration: BC_CLI_CONFIG overrides the CLI profiles file. No token values in arguments.\n\n--json prints one JSON document on stdout ({\"ok\": true, ...} or {\"ok\": false, \"error\": {\"code\", \"message\"}});\ndiagnostics go to stderr. Exit codes: 0 ok, 1 internal, 2 usage or rejected request, 3 configuration\nor credential, 4 authentication or permission, 5 not found, 6 collection already running\nor changed in the meantime,\n7 server unreachable, 8 server error.";

pub fn help() -> String {
    format!("{HELP}\n\n{}", cli_settings::help())
}

/// Options of the remote commands that take a value.
const VALUES: &[&str] = &[
    "--profile",
    "--url",
    "--org",
    "--credential-env",
    "--credential-file",
    "--metadata",
    "--mode",
    "--only",
    "--theme",
];

/// An option that takes a value, and the value if it is given as `--option=VALUE`.
fn value_option(arg: &str) -> Option<(&str, Option<&str>)> {
    let (name, value) = match arg.split_once('=') {
        Some((name, value)) => (name, Some(value)),
        None => (arg, None),
    };
    let lists = [
        VALUES,
        cli_work::VALUES,
        cli_settings::VALUES,
        cli_settings::REPEATED,
    ];
    let known = lists.iter().any(|list| list.contains(&name));
    known.then_some((name, value))
}

pub(crate) struct Args {
    words: Vec<String>,
    values: BTreeMap<String, String>,
    flags: HashSet<String>,
}
impl Args {
    fn parse(args: &[String]) -> Result<Self> {
        let mut result = Self {
            words: vec![],
            values: BTreeMap::new(),
            flags: HashSet::new(),
        };
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--json" | "--replace" | "--auto-export" | "--all" | "--new-vendor" | "--incomplete" | "--plain" | "--no-animations" => { ensure!(result.flags.insert(arg.clone()), "Duplicate option"); }
                name if cli_settings::FLAGS.contains(&name) => {
                    ensure!(result.flags.insert(arg.clone()), "Duplicate option");
                }
                "--" => result.words.extend(args.by_ref().cloned()),
                _ if value_option(arg).is_some() => {
                    let (name, value) = value_option(arg).unwrap_or_default();
                    // A credit note has a negative amount.
                    let number = |v: &str| v.strip_prefix('-').is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit()));
                    let value = match value {
                        Some(value) => Some(value),
                        None => args.next().map(String::as_str).filter(|v| !v.starts_with('-') || number(v)),
                    };
                    let repeated = cli_settings::REPEATED.contains(&name);
                    // A space empties a field of an invoice or a vendor.
                    let value = value.filter(|v| !v.is_empty() && !(repeated && v.trim().is_empty()));
                    let value = value.context("Missing option value. Write one that starts with a dash as --option=VALUE")?;
                    if repeated {
                        let values = result.values.entry(name.into()).or_default();
                        if !values.is_empty() {
                            values.push('\n');
                        }
                        *values += &value.replace(['\r', '\n'], " ");
                    } else {
                        ensure!(result.values.insert(name.into(), value.into()).is_none(), "Duplicate option");
                    }
                }
                _ if arg.starts_with('-') => bail!("Unknown option; use --help (credential values must never be passed as arguments)"),
                _ => result.words.push(arg.clone()),
            }
        }
        Ok(result)
    }
    pub(crate) fn take(&mut self, key: &str) -> Option<String> {
        self.values.remove(key)
    }
    // Argument errors carry their own kind, so callers classifying a whole step as
    // `Config` (e.g. profile commands) still report them as usage errors.
    fn required(&mut self, key: &str) -> Result<String> {
        match self.take(key) {
            Some(value) => Ok(value),
            None => fail(ErrorKind::Usage, "Missing required option; use --help"),
        }
    }
    pub(crate) fn flag(&mut self, key: &str) -> bool {
        self.flags.remove(key)
    }
    fn finish(&self) -> Result<()> {
        if self.values.is_empty() && self.flags.is_empty() {
            Ok(())
        } else {
            fail(ErrorKind::Usage, "Option not supported for this command")
        }
    }
}

/// A successful result: the JSON document and its human-readable rendering.
#[derive(Debug)]
pub(crate) struct Output {
    pub value: Value,
    pub text: String,
}

pub fn run_cli() -> Result<bool> {
    let raw: Vec<_> = std::env::args_os().skip(1).collect();
    let args: Vec<_> = raw.iter().map(|a| a.to_string_lossy()).collect();
    // The first positional word decides, so `--json status` and `--profile x status` both work.
    // Values of options (automation or local, e.g. `--data DIR`) are not positional words.
    let mut words = args.iter().map(|a| a.as_ref());
    let mut command = None;
    while let Some(arg) = words.next() {
        match arg {
            "--data" | "--data-dir" | "--host" | "--port" | "--instance" => {
                words.next();
            }
            _ if value_option(arg).is_some_and(|(_, value)| value.is_none()) => {
                words.next();
            }
            _ if arg.starts_with('-') => {}
            _ => {
                command = Some(arg);
                break;
            }
        }
    }
    // Credential-bearing flags always stay here: local argument errors echo the argument.
    let remote = matches!(
        command,
        Some(
            "profile"
                | "status"
                | "invoices"
                | "upload"
                | "collect"
                | "questions"
                | "organizations"
                | "integrations"
                | "plugins"
                | "backups"
                | "vendors"
                | "tags"
                | "rules"
                | "server"
                | "erp"
                | "tui"
        )
    ) || args.iter().any(|a| {
        matches!(
            a.split('=').next().unwrap_or(""),
            "--profile" | "--credential-file" | "--credential-env" | "--token"
        )
    });
    if !remote {
        return Ok(false);
    }
    // What follows "--" is never an option.
    let options = || args.iter().take_while(|a| *a != "--");
    let json = options().any(|a| a == "--json");
    if options().any(|a| a == "--help" || a == "-h") {
        let help = help();
        // Keep the --json contract: stdout is always exactly one JSON document.
        if json {
            println!("{}", json!({"ok": true, "help": help}));
        } else {
            println!("{help}");
        }
        return Ok(true);
    }
    let result = classify(
        raw.into_iter()
            .map(|a| {
                a.into_string()
                    .map_err(|_| anyhow::anyhow!("CLI arguments must contain valid UTF-8"))
            })
            .collect::<Result<Vec<_>>>(),
        ErrorKind::Usage,
    )
    .and_then(|args| execute(&args));
    match result {
        Ok(output) => {
            if json {
                println!("{}", serde_json::to_string(&output.value)?);
            } else if !output.text.is_empty() {
                println!("{}", output.text);
            }
        }
        Err(error) => {
            let kind = kind_of(&error);
            let message = error.to_string();
            if json {
                println!(
                    "{}",
                    json!({"ok": false, "error": {"code": kind.code(), "message": message}})
                );
            }
            eprintln!("billcraft: {message}");
            std::process::exit(kind.exit_code());
        }
    }
    Ok(true)
}

fn execute(raw: &[String]) -> Result<Output> {
    let mut args = classify(Args::parse(raw), ErrorKind::Usage)?;
    args.flag("--json");
    let words = args.words.clone();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    if words.first() == Some(&"profile") {
        return classify(profile_command(&mut args, &words), ErrorKind::Config);
    }
    let name = args.take("--profile");
    let credential_file = args.take("--credential-file").map(PathBuf::from);
    // Validate the operation before loading credentials or making requests.
    let operation = classify(operation(&mut args, &words), ErrorKind::Usage)?;
    let (name, profile) = classify(select_profile(name), ErrorKind::Config)?;
    let target = json!({"profile": name, "url": profile.url, "org": profile.org});
    let client = classify(client(&profile, credential_file), ErrorKind::Config)?;
    let rt = tokio::runtime::Runtime::new()?;
    if let Operation::Terminal(options) = operation {
        rt.block_on(terminal(client, name, profile.credential_env, options))?;
        return Ok(Output {
            value: json!({"ok": true}),
            text: String::new(),
        });
    }
    let mut output = rt.block_on(async {
        use reqwest::Method;
        match operation {
            Operation::Terminal(_) => unreachable!("it ran above"),
            Operation::Status => Ok(status(client.json(Method::GET, "/api/run", None).await?)),
            Operation::Invoices => all_invoices(&client).await,
            Operation::Work(work) => cli_work::run(&client, work).await,
            Operation::Settings(settings) => cli_settings::run(&client, settings).await,
            Operation::Upload {
                pdf,
                metadata,
                auto_export,
                deprecated,
            } => {
                if deprecated {
                    eprintln!("billcraft: `upload` is deprecated; use `invoices upload`");
                }
                let value = client
                    .upload(&pdf, metadata.as_deref(), auto_export)
                    .await?;
                uploaded(value, auto_export)
            }
            Operation::Collect { mode, only } => {
                let value = client
                    .json(
                        Method::POST,
                        "/api/run",
                        Some(json!({"mode": mode, "only": only})),
                    )
                    .await?;
                collected(value, mode, only)
            }
        }
    })?;
    let mut value = Map::new();
    value.insert("ok".into(), true.into());
    value.insert("target".into(), target);
    if let Value::Object(fields) = output.value {
        value.extend(fields);
    }
    output.value = value.into();
    output.text = format!(
        "{}\n{}",
        format_target(&name, &profile),
        output.text.trim_end()
    );
    Ok(output)
}

/// Runs a command that manages settings, as tests give it, and returns its fields and its text.
#[cfg(test)]
pub(crate) async fn run_settings(client: &ApiClient, words: &[&str]) -> Result<(Value, String)> {
    let words: Vec<_> = words.iter().map(|word| word.to_string()).collect();
    let mut args = Args::parse(&words)?;
    let words = args.words.clone();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let Operation::Settings(settings) = operation(&mut args, &words)? else {
        bail!("Not about settings");
    };
    let output = cli_settings::run(client, settings).await?;
    Ok((output.value, output.text))
}

#[cfg(unix)]
use crate::tui::Options as Look;

/// The terminal interface needs a console, which the Windows app does not have.
#[cfg(not(unix))]
#[derive(Debug)]
#[allow(dead_code, reason = "The options are still checked")]
struct Look {
    plain: bool,
    no_animations: bool,
    light: Option<bool>,
}

#[cfg(unix)]
async fn terminal(
    client: ApiClient,
    name: String,
    credential: Option<String>,
    look: Look,
) -> Result<()> {
    crate::tui::run(client, name, credential, look).await
}

#[cfg(not(unix))]
async fn terminal(_: ApiClient, _: String, _: Option<String>, _: Look) -> Result<()> {
    fail(
        ErrorKind::Usage,
        "The terminal interface is not available on Windows yet",
    )
}

fn operation(args: &mut Args, words: &[&str]) -> Result<Operation> {
    let upload = |args: &mut Args, pdf: &str, deprecated| Operation::Upload {
        pdf: pdf.into(),
        metadata: args.take("--metadata").map(PathBuf::from),
        auto_export: args.flag("--auto-export"),
        deprecated,
    };
    let operation = match words {
        ["status"] => Operation::Status,
        ["tui"] => Operation::Terminal(Look {
            plain: args.flag("--plain"),
            no_animations: args.flag("--no-animations"),
            light: match args.take("--theme").as_deref() {
                None => None,
                Some("light") => Some(true),
                Some("dark") => Some(false),
                _ => bail!("Choose --theme light or dark"),
            },
        }),
        ["invoices", "list"]
            if !["--status", "--search"]
                .iter()
                .any(|key| args.values.contains_key(*key)) =>
        {
            Operation::Invoices
        }
        ["invoices", "upload", pdf] => upload(args, pdf, false),
        ["upload", pdf] => upload(args, pdf, true),
        ["collect"] => {
            let mode = args.take("--mode").unwrap_or("ready".into());
            ensure!(
                ["ready", "smart", "force"].contains(&mode.as_str()),
                "Invalid collection mode"
            );
            let only = args
                .take("--only")
                .map(|v| v.split(',').map(str::to_owned).collect::<Vec<_>>());
            ensure!(
                only.as_ref()
                    .is_none_or(|ids| ids.iter().all(|id| !id.is_empty())),
                "Enter integration IDs"
            );
            Operation::Collect { mode, only }
        }
        // Names of tags and rules can contain anything, IDs of invoices cannot.
        words => match cli_settings::parse(args, words)? {
            Some(settings) => Operation::Settings(settings),
            None => match cli_work::parse(args, words)? {
                Some(work) => Operation::Work(work),
                None => bail!("Invalid automation command; use --help"),
            },
        },
    };
    args.finish()?;
    Ok(operation)
}

/// Selection is never implicit beyond the configured default: no profile means no request.
fn select_profile(name: Option<String>) -> Result<(String, Profile)> {
    let config = Profiles::load(&config_path()?)?;
    let name = name
        .or_else(|| config.default.clone())
        .context("Select --profile NAME or configure a default profile")?;
    let profile = config.select(Some(&name))?.clone();
    Ok((name, profile))
}

fn client(profile: &Profile, credential_file: Option<PathBuf>) -> Result<ApiClient> {
    // Read every candidate source so a malformed variable fails closed; resolve picks the order.
    let mut credential_env = BTreeMap::new();
    if credential_file.is_none() {
        let profile_key = profile.credential_env.as_deref();
        for key in ["BC_API_TOKEN", "BC_API_TOKEN_FILE"]
            .into_iter()
            .chain(profile_key)
        {
            if let Some(value) = credential_environment(key)? {
                credential_env.insert(key.to_owned(), value);
            }
        }
    }
    let secret = crate::cli_credentials::resolve(profile, credential_file.as_deref(), |key| {
        credential_env.get(key).cloned()
    })?;
    ApiClient::new(profile, secret)
}

fn profile_command(args: &mut Args, words: &[&str]) -> Result<Output> {
    let path = config_path()?;
    let _config_lock = if words.get(1) != Some(&"list") {
        Some(crate::cli_profiles::config_lock(&path)?)
    } else {
        None
    };
    let mut config = Profiles::load(&path)?;
    let text = match words {
        ["profile", "list"] => {
            args.finish()?;
            let mut value = serde_json::to_value(&config)?;
            value["ok"] = true.into();
            let mut text = String::new();
            for (name, profile) in &config.profiles {
                let mark = if config.default.as_deref() == Some(name) {
                    "*"
                } else {
                    " "
                };
                text += &format!(
                    "{mark} {name}  {}  organization {}\n",
                    profile.url, profile.org
                );
            }
            if text.is_empty() {
                text = "No profiles configured; add one with `billcraft profile add`".into();
            }
            return Ok(Output {
                value,
                text: text.trim_end().into(),
            });
        }
        ["profile", "add", name] => {
            let url = args.required("--url")?;
            let org = args.required("--org")?;
            let env = args.take("--credential-env");
            let file = args
                .take("--credential-file")
                .map(absolute_file)
                .transpose()?;
            let replace = args.flag("--replace");
            args.finish()?;
            config.add(name, &url, &org, env, file, replace)?;
            format!("Saved profile {name}")
        }
        ["profile", "default", name] => {
            args.finish()?;
            config.select(Some(name))?;
            config.default = Some((*name).into());
            format!("Default profile: {name}")
        }
        ["profile", "remove", name] => {
            args.finish()?;
            config.remove(name)?;
            format!("Removed profile {name}")
        }
        _ => return fail(ErrorKind::Usage, "Invalid profile command; use --help"),
    };
    config.save(&path)?;
    Ok(Output {
        value: json!({"ok": true}),
        text,
    })
}

fn format_target(name: &str, profile: &Profile) -> String {
    format!(
        "Profile {name}: {} (organization {})",
        profile.url, profile.org
    )
}

const RUN_FIELDS: &[&str] = &[
    "id",
    "org_id",
    "mode",
    "started_at",
    "finished_at",
    "new_documents",
];
const RUN_ITEM_FIELDS: &[&str] = &["integration_id", "name", "status", "found", "new"];

/// Keep only documented run fields, so later server additions do not change the contract.
fn status(value: Value) -> Output {
    let run = match &value["run"] {
        Value::Object(run) => {
            let mut out = pick(run, RUN_FIELDS);
            let items: Vec<Value> = run
                .get("items")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_object)
                .map(|item| Value::Object(pick(item, RUN_ITEM_FIELDS)))
                .collect();
            out.insert("items".into(), items.into());
            Value::Object(out)
        }
        _ => Value::Null,
    };
    let running = value["running"].as_bool().unwrap_or(false);
    let text = match &run {
        Value::Null => "No collection has run for this organization yet".to_owned(),
        run => {
            let mut text = format!(
                "Collection {} ({}) {}: {} new documents",
                str_of(&run["id"]),
                str_of(&run["mode"]),
                if running { "running" } else { "finished" },
                run["new_documents"].as_u64().unwrap_or(0)
            );
            for item in run["items"].as_array().into_iter().flatten() {
                text += &format!(
                    "\n  {}: {} (found {}, new {})",
                    str_of(&item["name"]),
                    str_of(&item["status"]),
                    item["found"].as_u64().unwrap_or(0),
                    item["new"].as_u64().unwrap_or(0)
                );
            }
            text
        }
    };
    Output {
        value: json!({"running": running, "run": run}),
        text,
    }
}

/// `/api/invoices` is paginated; follow `offset` until every document has been read.
/// The server clamps offsets past the end, so stop as soon as a page adds no new IDs.
async fn all_invoices(client: &ApiClient) -> Result<Output> {
    let invalid = invalid_response;
    let mut docs = Vec::new();
    let mut seen = HashSet::new();
    loop {
        let path = format!("/api/invoices?offset={}", docs.len());
        let page = client.json(reqwest::Method::GET, &path, None).await?;
        let total = page["total"].as_u64().ok_or_else(invalid)?;
        let page_docs = page["docs"].as_array().ok_or_else(invalid)?;
        let before = docs.len();
        for doc in page_docs {
            let id = doc["id"].as_str().ok_or_else(invalid)?;
            if seen.insert(id.to_owned()) {
                docs.push(doc.clone());
            }
        }
        if docs.len() == before || docs.len() as u64 >= total {
            break;
        }
    }
    let noun = if docs.len() == 1 {
        "invoice"
    } else {
        "invoices"
    };
    let text = format!("{} {noun}{}", docs.len(), invoice_lines(&docs));
    Ok(Output {
        value: json!({"total": docs.len(), "invoices": docs}),
        text,
    })
}

pub(crate) fn invoice_lines(docs: &[Value]) -> String {
    let mut text = String::new();
    for doc in docs {
        let amount = match (doc["amount"].as_f64(), doc["currency"].as_str()) {
            (Some(amount), Some(currency)) => format!("{amount:.2} {currency}"),
            (Some(amount), None) => format!("{amount:.2}"),
            _ => "-".into(),
        };
        text += &format!(
            "\n  {}  {}  {}  {}  {}",
            or_dash(&doc["date"]),
            or_dash(&doc["vendor"]),
            or_dash(&doc["invoice_id"]),
            amount,
            str_of(&doc["id"])
        );
    }
    text
}

fn uploaded(value: Value, auto_export: bool) -> Result<Output> {
    let id = value["id"].as_str().ok_or_else(invalid_response)?;
    let status = str_of(&value["status"]);
    let duplicate = value["duplicate"].as_bool().unwrap_or(false);
    let review = match status {
        "pending" => "needs_review",
        "accepted" => "accepted",
        other => other,
    };
    // Servers before `export` existed only report `export_queued`.
    let export = value["export"].as_str().unwrap_or(if !auto_export {
        "not_requested"
    } else if value["export_queued"].as_bool() == Some(true) {
        "queued"
    } else {
        "not_eligible"
    });
    let mut text = if duplicate {
        format!("Already uploaded as {id} ({status})")
    } else {
        format!("Uploaded as {id}")
    };
    text += &format!(
        "\nReview: {}\nExport: {}",
        match review {
            "needs_review" => "waiting in the Inbox for review",
            "accepted" => "accepted",
            other => other,
        },
        match export {
            "not_requested" => "not requested (add --auto-export with complete metadata)",
            "queued" => "queued",
            "held_for_tag" => "held until a required tag is assigned",
            "held_for_text" => "held until the PDF text is read",
            "held_for_same_invoice" => "held: another document seems to be the same invoice",
            "not_eligible" if duplicate => "skipped for a duplicate",
            "not_eligible" => "skipped: metadata was incomplete, so the scan needs review",
            other => other,
        }
    );
    Ok(Output {
        value: json!({"document_id": id, "duplicate": duplicate, "status": status,
            "review": review, "export": export}),
        text,
    })
}

fn collected(value: Value, mode: String, only: Option<Vec<String>>) -> Result<Output> {
    let run = value["run"].as_str().ok_or_else(invalid_response)?;
    Ok(Output {
        text: format!("Started collection {run} ({mode})"),
        value: json!({"run_id": run, "mode": mode, "only": only}),
    })
}

pub(crate) fn invalid_response() -> CliError {
    CliError::new(ErrorKind::Server, "Invalid server response")
}
fn pick(object: &Map<String, Value>, keys: &[&str]) -> Map<String, Value> {
    keys.iter()
        .map(|k| (k.to_string(), object.get(*k).cloned().unwrap_or_default()))
        .collect()
}
pub(crate) fn str_of(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}
pub(crate) fn or_dash(value: &Value) -> &str {
    value.as_str().filter(|s| !s.is_empty()).unwrap_or("-")
}

fn credential_environment(key: &str) -> Result<Option<String>> {
    match std::env::var(key) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => {
            bail!("Credential environment variables must contain valid UTF-8")
        }
    }
}

fn absolute_file(value: String) -> Result<PathBuf> {
    let path = PathBuf::from(value);
    Ok(if path.is_absolute() {
        path
    } else {
        std::env::current_dir()?.join(path)
    })
}
#[derive(Debug)]
enum Operation {
    Terminal(Look),
    Status,
    Invoices,
    Work(cli_work::Work),
    Settings(cli_settings::Settings),
    Upload {
        pdf: PathBuf,
        metadata: Option<PathBuf>,
        auto_export: bool,
        deprecated: bool,
    },
    Collect {
        mode: String,
        only: Option<Vec<String>>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_missing_duplicate_and_secret_arguments_without_echoing_them() {
        for input in [
            vec!["status", "--profile"],
            vec!["status", "--profile", "one", "--profile", "two"],
            vec!["status", "--token=sentinel-secret"],
        ] {
            let args = input.into_iter().map(str::to_owned).collect::<Vec<_>>();
            let error = Args::parse(&args)
                .err()
                .expect("must reject invalid arguments");
            assert!(!error.to_string().contains("sentinel-secret"));
        }
    }

    #[test]
    fn values_and_names_can_start_with_a_dash() {
        let parse = |args: &[&str]| {
            let args: Vec<_> = args.iter().map(|arg| arg.to_string()).collect();
            Args::parse(&args)
        };
        let mut args = parse(&["tags", "add", "--group=-a=b", "--", "-x", "--yes"]).unwrap();
        assert_eq!(args.take("--group").as_deref(), Some("-a=b"));
        assert_eq!(args.words, ["tags", "add", "-x", "--yes"]);
        let mut args = parse(&["--subject=--- a", "--subject", "b"]).unwrap();
        assert_eq!(args.take("--subject").as_deref(), Some("--- a\nb"));
        assert!(parse(&["--group", "-a"]).is_err());
        assert!(parse(&["--group="]).is_err());
        assert!(parse(&["--subject", " "]).is_err());
        let mut args = parse(&["--note", " "]).unwrap();
        assert_eq!(args.take("--note").as_deref(), Some(" "));
        assert!(parse(&["--group", "a", "--group=b"]).is_err());
    }

    #[test]
    fn upload_results_explain_review_and_export() {
        let output = uploaded(
            json!({"id": "d1", "status": "pending", "duplicate": false, "export": "not_requested"}),
            false,
        )
        .unwrap();
        assert_eq!(
            output.value,
            json!({"document_id": "d1", "duplicate": false, "status": "pending",
                "review": "needs_review", "export": "not_requested"})
        );
        // Older servers without `export` still map to the documented values.
        let output = uploaded(
            json!({"id": "d2", "status": "accepted", "duplicate": false, "export_queued": true}),
            true,
        )
        .unwrap();
        assert_eq!(output.value["export"], "queued");
        assert_eq!(output.value["review"], "accepted");
        let error = uploaded(json!({"status": "accepted"}), false).unwrap_err();
        assert_eq!(kind_of(&error), ErrorKind::Server);
    }

    #[test]
    fn status_keeps_only_documented_run_fields() {
        let output = status(json!({"running": true, "live": ["x"], "run": {
            "id": "r", "org_id": "o", "mode": "ready", "started_at": "t", "finished_at": null,
            "new_documents": 1, "trigger": "manual",
            "items": [{"integration_id": "i", "name": "N", "status": "done", "found": 2, "new": 1, "log": ["secret"]}]}}));
        assert_eq!(
            output.value,
            json!({"running": true, "run": {"id": "r", "org_id": "o", "mode": "ready",
                "started_at": "t", "finished_at": null, "new_documents": 1,
                "items": [{"integration_id": "i", "name": "N", "status": "done", "found": 2, "new": 1}]}})
        );
    }

    #[test]
    fn commands_are_validated_before_any_profile_lookup() {
        let mut args = Args::parse(&["invoices".into(), "frobnicate".into()]).unwrap();
        let result = operation(&mut args, &["invoices", "frobnicate"]);
        let error = classify(result, ErrorKind::Usage).unwrap_err();
        assert_eq!(kind_of(&error), ErrorKind::Usage);
        let mut args = Args::parse(&["status".into(), "--auto-export".into()]).unwrap();
        assert!(operation(&mut args, &["status"]).is_err());
    }
}
