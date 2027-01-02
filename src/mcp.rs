//! Opt-in Streamable HTTP MCP at /mcp on the main web server.
//! No separate listener or background task is needed. People use their own keys. The shared token
//! lives outside serializable settings/backups, in a private file. Only a server without people
//! gets a new one.
use crate::{cdp::Browser, runner::App};
use anyhow::{anyhow, bail, ensure, Context, Result};
use axum::{
    extract::{DefaultBodyLimit, Request, State},
    http::{header, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::post,
    Extension, Json, Router,
};
use base64::Engine;
use serde_json::{json, Value};
use std::{
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::sync::{watch, Semaphore};

#[derive(Default)]
pub struct Control {
    enabled: Option<Enabled>,
}

pub struct Enabled {
    connection: Arc<Connection>,
    active: watch::Sender<bool>,
}

impl Enabled {
    fn new(app: &Arc<App>, token: Option<String>) -> Self {
        let (active, rx) = watch::channel(true);
        Self {
            connection: Arc::new(Connection {
                app: Arc::downgrade(app),
                token,
                active: rx,
                requests: Semaphore::new(4),
            }),
            active,
        }
    }
}

impl Drop for Enabled {
    fn drop(&mut self) {
        let _ = self.active.send(false);
    }
}

impl Control {
    pub fn status(&self) -> Value {
        match &self.enabled {
            // Without a token, only the keys of people work.
            Some(r) => json!({"running":true,"url":"/mcp","token":r.connection.token}),
            None => json!({"running":false}),
        }
    }

    pub fn prepare(&self, app: &Arc<App>, enabled: bool) -> Result<Option<Enabled>> {
        if !enabled || self.enabled.is_some() {
            return Ok(None);
        }
        let token = match read_token(app) {
            // Keys work without it.
            Err(error) if app.store.has_people()? => {
                eprintln!("Could not read the shared MCP token: {error:#}");
                None
            }
            token => token?,
        };
        Ok(Some(Enabled::new(app, token)))
    }

    /// Ends the access with the shared token. A server without people gets a new one, because keys
    /// belong to people.
    pub fn forget_token(&mut self, app: &Arc<App>) -> Result<()> {
        let has_people = app.store.has_people()?;
        match std::fs::remove_file(app.store.dir.join("mcp-token")) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        if self.enabled.is_some() {
            let token = match has_people {
                true => None,
                false => read_token(app)?,
            };
            self.enabled = Some(Enabled::new(app, token));
        }
        Ok(())
    }

    pub fn apply(&mut self, enabled: bool, prepared: Option<Enabled>) {
        if !enabled {
            self.enabled = None;
        } else if let Some(prepared) = prepared {
            self.enabled = Some(prepared);
        }
    }
}

pub async fn initialize(app: Arc<App>) -> Result<()> {
    let mut control = app.mcp.lock().await;
    let enabled = app.store.read(|s| s.settings.mcp_enabled);
    let prepared = control.prepare(&app, enabled)?;
    control.apply(enabled, prepared);
    Ok(())
}

/// This route intentionally sits outside the web-session/API credential middleware.
/// It checks the key of a person, or the shared token from before keys belonged to people.
pub fn router<S: Clone + Send + Sync + 'static>(app: Arc<App>) -> Router<S> {
    Router::new()
        .route("/mcp", post(message))
        .layer(DefaultBodyLimit::max(2 << 20))
        .route_layer(middleware::from_fn_with_state(app, authorize))
}

fn read_token(app: &App) -> Result<Option<String>> {
    use std::io::Write;
    let path = app.store.dir.join("mcp-token");
    match std::fs::read_to_string(&path) {
        Ok(token) => {
            ensure!(
                token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()),
                "Invalid MCP token file"
            );
            Ok(Some(token))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if app.store.has_people()? {
                return Ok(None);
            }
            let mut random = [0; 32];
            getrandom::fill(&mut random).map_err(|_| anyhow!("Could not generate MCP token"))?;
            let token = crate::store::hex(&random);
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            options.open(path)?.write_all(token.as_bytes())?;
            Ok(Some(token))
        }
        Err(e) => Err(e.into()),
    }
}

struct Connection {
    app: Weak<App>,
    token: Option<String>,
    active: watch::Receiver<bool>,
    requests: Semaphore,
}

/// Compares without telling by its time where two secrets differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (a, b)| d | (a ^ b)) == 0
}

async fn authorize(State(app): State<Arc<App>>, mut req: Request, next: Next) -> Response {
    let connection = app
        .mcp
        .lock()
        .await
        .enabled
        .as_ref()
        .map(|r| r.connection.clone());
    let Some(connection) = connection else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !*connection.active.borrow() {
        return StatusCode::NOT_FOUND.into_response();
    }
    // Native MCP clients send no Origin. Browser-origin requests are deliberately
    // refused, including localhost pages, so no web page can control this browser.
    if req.headers().contains_key(header::ORIGIN) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let supplied = req.headers().get(header::AUTHORIZATION);
    let supplied = supplied.and_then(|value| value.to_str().ok());
    let supplied = supplied.and_then(|value| value.strip_prefix("Bearer "));
    let Some(supplied) = supplied.filter(|token| !token.is_empty() && token.len() <= 4096) else {
        return (StatusCode::UNAUTHORIZED, "Send a key as a bearer token").into_response();
    };
    let shared = connection.token.as_deref();
    if !shared.is_some_and(|token| same(token.as_bytes(), supplied.as_bytes())) {
        match app.store.refuses_plugin_development(supplied) {
            Ok(None) => {}
            Ok(Some(reason)) => return (StatusCode::UNAUTHORIZED, reason).into_response(),
            Err(error) => {
                eprintln!("Could not check a key for plugin development: {error:#}");
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
        }
    }
    if req
        .headers()
        .get("MCP-Protocol-Version")
        .is_some_and(|v| v != "2025-06-18")
    {
        return (StatusCode::BAD_REQUEST, "Unsupported MCP protocol version").into_response();
    }
    let Ok(_permit) = connection.requests.try_acquire() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let mut active = connection.active.clone();
    req.extensions_mut().insert(connection.clone());
    tokio::select! {
        response = next.run(req) => response,
        _ = active.changed() => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

fn rpc_error(id: Value, code: i64, message: impl ToString) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message.to_string()}})
}

async fn message(
    Extension(connection): Extension<Arc<Connection>>,
    body: axum::body::Bytes,
) -> Response {
    let request: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return Json(rpc_error(Value::Null, -32700, "Parse error")).into_response(),
    };
    // Stateless Streamable HTTP with JSON responses (no server-initiated stream).
    if request["jsonrpc"] != "2.0"
        || !request["method"].is_string()
        || request
            .get("id")
            .is_some_and(|id| !id.is_string() && !id.is_number())
    {
        return Json(rpc_error(Value::Null, -32600, "Invalid Request")).into_response();
    }
    let Some(id) = request.get("id").cloned() else {
        return StatusCode::ACCEPTED.into_response();
    };
    let Some(app) = connection.app.upgrade() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let params = &request["params"];
    let result = match request["method"].as_str().unwrap() {
        "initialize" => {
            let version = "2025-06-18";
            json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"billcraft-plugins","version":env!("CARGO_PKG_VERSION")},
                "instructions":"Develop BillCraft vendor plugins. Read plugin_reference first. Use integration_list to select an existing integration. integration_run starts asynchronously; poll run_status for logs and browser_list for live sessions. Browser tools act on the live signed-in browser; coordinate actions with the running plugin. Saving a plugin applies to the next run. Collection runs may save invoices and trigger configured exports."})
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools":tool_definitions()}),
        "tools/call" => {
            if !params["name"].is_string()
                || params.get("arguments").is_some_and(|v| !v.is_object())
            {
                return Json(rpc_error(
                    id,
                    -32602,
                    "Expected tool name and object arguments",
                ))
                .into_response();
            }
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            let name = params["name"].as_str().unwrap();
            if let Err(error) = validate_arguments(name, &args) {
                return Json(rpc_error(id, -32602, error)).into_response();
            }
            match tokio::time::timeout(Duration::from_secs(60), call(&app, name, &args)).await {
                Ok(Ok(content)) => json!({"content":content,"isError":false}),
                result => {
                    let error = match result {
                        Ok(Err(e)) => e.to_string(),
                        _ => "Tool timed out after 60 seconds".into(),
                    };
                    json!({"content":[{"type":"text","text":error}],"isError":true})
                }
            }
        }
        _ => return Json(rpc_error(id, -32601, "Method not found")).into_response(),
    };
    Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response()
}

fn text(value: Value) -> Result<Value> {
    Ok(json!([{"type":"text","text":serde_json::to_string_pretty(&value)?}]))
}

fn string<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("Expected nonempty string: {key}"))
}

/// Validate the advertised top-level schemas; plugin definitions have their own
/// recursive validator. Keep protocol errors distinct from tool execution errors.
fn validate_arguments(name: &str, args: &Value) -> Result<()> {
    let tool = tool_definitions()
        .into_iter()
        .find(|t| t["name"] == name)
        .ok_or_else(|| anyhow!("Unknown tool: {name}"))?;
    let schema = &tool["inputSchema"];
    for key in schema["required"].as_array().unwrap() {
        let key = key.as_str().unwrap();
        ensure!(args.get(key).is_some(), "Missing required argument: {key}");
    }
    for (key, value) in args.as_object().context("Expected object arguments")? {
        let property = schema["properties"]
            .get(key)
            .ok_or_else(|| anyhow!("Unknown argument: {key}"))?;
        let matches = |kind: &str| match kind {
            "string" => value.is_string(),
            "number" => value.is_number(),
            "boolean" => value.is_boolean(),
            "object" => value.is_object(),
            "null" => value.is_null(),
            _ => false,
        };
        let valid_type = match &property["type"] {
            Value::String(kind) => matches(kind),
            Value::Array(kinds) => kinds.iter().any(|k| k.as_str().is_some_and(matches)),
            _ => false,
        };
        ensure!(valid_type, "Invalid type for argument: {key}");
        if let Some(choices) = property["enum"].as_array() {
            ensure!(choices.contains(value), "Invalid value for argument: {key}");
        }
    }
    Ok(())
}

fn browser(app: &App, args: &Value) -> Result<Arc<Browser>> {
    let id = string(args, "integration_id")?;
    let browser = app.live.lock().unwrap().get(id).cloned().context(
        "No live browser for this integration; start integration_run and inspect run_status",
    )?;
    app.touch_viewer(id);
    Ok(browser)
}

/// The organization whose plugin is meant. Plugins in two organizations can have the same ID, so this
/// never guesses.
fn organization(app: &App, args: &Value) -> Result<String> {
    let chosen = args
        .get("org_id")
        .map(|_| string(args, "org_id"))
        .transpose()?;
    app.store.read(|s| {
        let choices = || {
            let orgs = s.organizations.iter();
            let orgs = orgs.map(|org| format!("{} ({})", org.id, org.name));
            orgs.collect::<Vec<_>>().join(", ")
        };
        match (chosen, s.organizations.as_slice()) {
            (Some(id), orgs) if orgs.iter().any(|org| org.id == id) => Ok(id.to_owned()),
            (Some(_), _) => bail!(
                "Unknown organization. Use one of these as org_id: {}",
                choices()
            ),
            (None, [only]) => Ok(only.id.clone()),
            (None, _) => bail!(
                "Each organization has its own plugins. Add org_id, one of: {}",
                choices()
            ),
        }
    })
}

async fn call(app: &Arc<App>, name: &str, args: &Value) -> Result<Value> {
    match name {
        "plugin_reference" => text(json!({"guide":include_str!("../PLUGINS.md"),"actions":crate::plugin::STEP_ACTIONS,"example":crate::plugin::example_plugin()})),
        "plugin_list" => text(app.store.read(|s| json!(s.included_plugins.iter().chain(s.plugins.every()).map(|p| json!({"id":p.id,"org_id":p.org_id,"organization":s.organizations.iter().find(|org| org.id == p.org_id).map(|org| &org.name),"name":p.name,"description":p.description,"source":p.file_path,"is_modified":p.is_modified,"kind":crate::plugin_store::package::catalog_kind(&p.definition, false)})).collect::<Vec<_>>()))),
        "plugin_get" => {
            let id = string(args, "plugin_id")?;
            let included = app.store.read(|s| s.included_plugins.iter().any(|p| p.id == id));
            let org = if included { String::new() } else { organization(app, args)? };
            text(app.store.read(|s| s.included_plugins.iter().find(|p| p.id == id).or_else(|| s.plugins.get(&org, id)).map(|p| { let mut p = p.clone(); p.wasm_module = Default::default(); json!(p) })).context("Plugin not found")?)
        }
        "plugin_validate" => {
            let definition = args.get("definition").context("Expected definition")?;
            let metadata = crate::plugin_store::package::validate(definition, false)?;
            let mut result = json!({"valid":true,"id":metadata.id,"name":metadata.name,"kind":metadata.kind,"schema_version":metadata.schema_version,"version":metadata.version});
            // An installed plugin with a reserved ID can still be edited, so this is not an error.
            if crate::plugin_store::included::reserved(&definition["id"]) {
                result["warning"] = json!(format!("{}. A new plugin with this ID cannot be saved.", crate::plugin_store::included::reserved_message(&definition["id"])));
            }
            text(result)
        }
        "plugin_save" => {
            // Same lock order as start_run: reserve the idle worker through the save
            // so UI/scheduled runs cannot start between the check and the write.
            let current = app.current.lock().unwrap();
            ensure!(current.is_none(), "Stop the current run before editing its plugin");
            let id = args.get("plugin_id").map(|_| string(args, "plugin_id")).transpose()?;
            let definition = args.get("definition").context("Expected definition")?.clone();
            let org = organization(app, args)?;
            text(json!(crate::plugin_store::save(&app.store, &org, id, definition)?))
        }
        "integration_list" => text(app.store.read(|s| json!(s.integrations.iter().filter(|i| i.kind == "plugin").map(|i| json!({"id":i.id,"org_id":i.org_id,"name":i.name,"plugin_id":i.plugin_id,"last_run":i.last_run})).collect::<Vec<_>>()))),
        "integration_run" => {
            let id = string(args, "integration_id")?;
            let org = app.store.read(|s| s.integrations.iter().find(|i| i.id == id && i.kind == "plugin").map(|i| i.org_id.clone())).context("Website integration not found")?;
            let mode = match args.get("mode") { None => "sign-in", Some(v) => v.as_str().context("Expected mode string")? };
            ensure!(["sign-in", "options", "force"].contains(&mode), "Mode must be sign-in, options, or force");
            let run = app.start_run(mode, "mcp", Some(vec![id.into()]), true, Some(org))?;
            text(json!({"run_id":run}))
        }
        "run_status" => text(json!({"run":app.latest_run().map(|(run, running)| json!({"running":running,"record":run}))})),
        "run_stop" => { app.request_stop(); text(json!({"ok":true})) }
        "browser_list" => {
            let browsers: Vec<_> = app.live.lock().unwrap().iter().map(|(id,b)| (id.clone(),b.clone())).collect();
            let mut list = Vec::new();
            for (id, b) in browsers {
                app.touch_viewer(&id);
                list.push(json!({"integration_id":id,"url":b.url().await}));
            }
            text(json!(list))
        }
        "browser_evaluate" => text(browser(app, args)?.eval(string(args, "expression")?).await?),
        "browser_screenshot" => {
            let data = browser(app, args)?.screenshot_jpeg().await?;
            Ok(json!([{"type":"image","mimeType":"image/jpeg","data":base64::engine::general_purpose::STANDARD.encode(data)}]))
        }
        "browser_input" => {
            let b = browser(app, args)?;
            match string(args, "action")? {
                "click" => b.mouse_click(args["x"].as_f64().context("Expected x coordinate")?, args["y"].as_f64().context("Expected y coordinate")?).await?,
                "text" => b.insert_text(string(args, "text")?).await?,
                "key" => b.press_key(string(args, "text")?).await?,
                "navigate" => {
                    let url = string(args, "text")?;
                    ensure!(url.starts_with("https://") || url.starts_with("http://"), "Use an HTTP or HTTPS URL");
                    b.navigate(url).await?;
                }
                "reload" => b.reload().await?,
                "scroll" => { b.call("Input.dispatchMouseEvent", json!({"type":"mouseWheel","x":args["x"].as_f64().unwrap_or(0.0),"y":args["y"].as_f64().unwrap_or(0.0),"deltaX":0,"deltaY":args["delta_y"].as_f64().context("Expected delta_y")?})).await?; }
                _ => bail!("Unknown browser action"),
            }
            text(json!({"ok":true}))
        }
        "browser_network" => {
            let b = browser(app, args)?;
            let pattern = args["pattern"].as_str().unwrap_or("");
            let responses = b.response_candidates(pattern);
            let mut list = Vec::new();
            for r in responses.iter().rev().take(30) {
                let mut value = json!({"url":r.url,"method":r.method,"status":r.status,"mime_type":r.mime_type});
                if args["include_body"] == true { value["body"] = json!(b.captured_body(r).await); }
                list.push(value);
            }
            text(json!(list))
        }
        "browser_signed_in" => {
            let _ = browser(app, args)?;
            app.hint_signed_in(string(args, "integration_id")?);
            text(json!({"ok":true}))
        }
        "run_answer" => {
            app.answer_choice(string(args, "integration_id")?, string(args, "prompt_id")?, args.get("value").filter(|v| !v.is_null()).map(|_| string(args,"value").map(str::to_owned)).transpose()?).map_err(|e| anyhow!(e))?;
            text(json!({"ok":true}))
        }
        _ => bail!("Unknown tool: {name}"),
    }
}

fn tool_definitions() -> Vec<Value> {
    let string = json!({"type":"string"});
    let number = json!({"type":"number"});
    let integration = json!({"integration_id":string});
    let mut tools = Vec::new();
    let mut add = |name: &str, description: &str, properties: Value, required: &[&str]| {
        tools.push(json!({"name":name,"description":description,"inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false}}));
    };
    add(
        "plugin_reference",
        "Read the plugin format, supported actions, and example before editing.",
        json!({}),
        &[],
    );
    add(
        "plugin_list",
        "List the installed vendor plugins of every organization and their source locations. Plugins of different organizations can have the same id, so use it together with org_id.",
        json!({}),
        &[],
    );
    add(
        "plugin_get",
        "Read a plugin definition and source metadata. With several organizations, org_id is needed.",
        json!({"plugin_id":string,"org_id":string}),
        &["plugin_id"],
    );
    add(
        "plugin_validate",
        "Validate a plugin definition without saving or executing it.",
        json!({"definition":{"type":"object"}}),
        &["definition"],
    );
    add("plugin_save", "Create a local plugin, or edit an installed plugin by plugin_id, in one organization. With several organizations, org_id is needed. Does not write to the source repository. Stop active runs first; changes apply to the next run.", json!({"plugin_id":string,"org_id":string,"definition":{"type":"object"}}), &["definition"]);
    add(
        "integration_list",
        "List website integrations without stored credentials or config values.",
        json!({}),
        &[],
    );
    add("integration_run", "Start a run asynchronously. Default sign-in tests authentication only; options loads choices; force collects invoices and may trigger exports. Poll run_status and browser_list.", json!({"integration_id":string,"mode":{"type":"string","enum":["sign-in","options","force"]}}), &["integration_id"]);
    add(
        "run_status",
        "Read the latest/current run, per-step logs, errors, and pending prompts.",
        json!({}),
        &[],
    );
    add(
        "run_stop",
        "Request that the current collection stops; poll run_status until it has stopped.",
        json!({}),
        &[],
    );
    add("run_answer", "Answer a pending configuration choice using its prompt_id from run_status. Null or omitted value cancels it.", json!({"integration_id":string,"prompt_id":string,"value":{"type":["string","null"]}}), &["integration_id","prompt_id"]);
    add(
        "browser_list",
        "List live integration browsers available during a run.",
        json!({}),
        &[],
    );
    add("browser_evaluate", "Evaluate JavaScript in the live page to inspect DOM, test selectors, or interact. Operates on the same signed-in browser as the running plugin.", json!({"integration_id":string,"expression":string}), &["integration_id","expression"]);
    add(
        "browser_screenshot",
        "Capture the live integration browser as a JPEG image.",
        integration.clone(),
        &["integration_id"],
    );
    add("browser_input", "Interact with a live browser. click: x/y; text/key/navigate: text; scroll: delta_y and optional x/y; reload: no extra fields.", json!({"integration_id":string,"action":{"type":"string","enum":["click","text","key","navigate","reload","scroll"]},"x":number,"y":number,"text":string,"delta_y":number}), &["integration_id","action"]);
    add("browser_network", "Inspect up to 30 captured responses matching a URL pattern; optionally include response bodies. Useful for extractNetworkResponse steps.", json!({"integration_id":string,"pattern":string,"include_body":{"type":"boolean"}}), &["integration_id"]);
    add(
        "browser_signed_in",
        "Signal that manual sign-in is complete so the plugin rechecks authentication.",
        integration,
        &["integration_id"],
    );
    tools
}
