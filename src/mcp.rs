//! Opt-in, localhost-only Streamable HTTP MCP for vendor plugin development.
//! No listener or background task exists while disabled. The bearer secret lives
//! outside serializable settings/backups, in a private file created on first enable.
use crate::{cdp::Browser, runner::App};
use anyhow::{anyhow, bail, ensure, Context, Result};
use axum::{
    extract::{DefaultBodyLimit, Request, State},
    http::{header, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use base64::Engine;
use serde_json::{json, Value};
use std::{
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{watch, Semaphore},
    task::JoinHandle,
};

#[derive(Default)]
pub struct Control {
    running: Option<Running>,
}

pub struct Prepared {
    listener: TcpListener,
    url: String,
    token: String,
}

struct Running {
    port: u16,
    url: String,
    token: String,
    active: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.active.send(false);
        self.task.abort();
    }
}

impl Control {
    pub fn status(&self) -> Value {
        match self.running.as_ref().filter(|r| !r.task.is_finished()) {
            Some(r) => json!({"running":true,"url":r.url,"token":r.token}),
            None => json!({"running":false}),
        }
    }

    pub async fn prepare(&self, app: &App, enabled: bool, port: u16) -> Result<Option<Prepared>> {
        if !enabled
            || self
                .running
                .as_ref()
                .is_some_and(|r| r.port == port && !r.task.is_finished())
        {
            return Ok(None);
        }
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))
            .await
            .with_context(|| format!("Could not bind MCP port {port} on localhost"))?;
        let url = format!("http://{}/mcp", listener.local_addr()?);
        let token = read_token(app)?;
        Ok(Some(Prepared {
            listener,
            url,
            token,
        }))
    }

    pub async fn apply(
        &mut self,
        app: Arc<App>,
        enabled: bool,
        port: u16,
        prepared: Option<Prepared>,
    ) {
        if enabled && prepared.is_none() {
            return;
        }
        if let Some(mut old) = self.running.take() {
            let _ = old.active.send(false);
            old.task.abort();
            let _ = (&mut old.task).await;
        }
        if let Some(Prepared {
            listener,
            url,
            token,
        }) = prepared.filter(|_| enabled)
        {
            let (active, rx) = watch::channel(true);
            let connection = Arc::new(Connection {
                app: Arc::downgrade(&app),
                token: token.clone(),
                active: rx,
                requests: Semaphore::new(4),
            });
            let router = Router::new()
                .route("/mcp", post(message))
                .layer(DefaultBodyLimit::max(2 << 20))
                .layer(middleware::from_fn_with_state(
                    connection.clone(),
                    authorize,
                ))
                .with_state(connection);
            let task = tokio::spawn(async move {
                if let Err(error) = axum::serve(listener, router).await {
                    eprintln!("Plugin development MCP server stopped: {error}");
                }
            });
            self.running = Some(Running {
                port,
                url,
                token,
                active,
                task,
            });
        }
    }
}

pub async fn start(app: Arc<App>) -> Result<()> {
    let mut control = app.mcp.lock().await;
    let (enabled, port) = app
        .store
        .read(|s| (s.settings.mcp_enabled, s.settings.mcp_port));
    let prepared = control.prepare(&app, enabled, port).await?;
    control.apply(app.clone(), enabled, port, prepared).await;
    Ok(())
}

fn read_token(app: &App) -> Result<String> {
    use std::io::Write;
    let path = app.store.dir.join("mcp-token");
    match std::fs::read_to_string(&path) {
        Ok(token) => {
            ensure!(
                token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()),
                "Invalid MCP token file"
            );
            Ok(token)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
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
            Ok(token)
        }
        Err(e) => Err(e.into()),
    }
}

struct Connection {
    app: Weak<App>,
    token: String,
    active: watch::Receiver<bool>,
    requests: Semaphore,
}

async fn authorize(
    State(connection): State<Arc<Connection>>,
    req: Request,
    next: Next,
) -> Response {
    if !*connection.active.borrow() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    // Native MCP clients send no Origin. Browser-origin requests are deliberately
    // refused, including localhost pages, so no web page can control this browser.
    if req.headers().contains_key(header::ORIGIN) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let expected = format!("Bearer {}", connection.token);
    let supplied = req
        .headers()
        .get(header::AUTHORIZATION)
        .map(|h| h.as_bytes())
        .unwrap_or_default();
    let same = supplied.len() == expected.len()
        && supplied
            .iter()
            .zip(expected.as_bytes())
            .fold(0u8, |d, (a, b)| d | (a ^ b))
            == 0;
    if !same {
        return StatusCode::UNAUTHORIZED.into_response();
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
    tokio::select! {
        response = next.run(req) => response,
        _ = active.changed() => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

fn rpc_error(id: Value, code: i64, message: impl ToString) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message.to_string()}})
}

async fn message(State(connection): State<Arc<Connection>>, body: axum::body::Bytes) -> Response {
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

async fn call(app: &Arc<App>, name: &str, args: &Value) -> Result<Value> {
    match name {
        "plugin_reference" => text(json!({"guide":include_str!("../PLUGINS.md"),"actions":crate::plugin::STEP_ACTIONS,"example":crate::plugin::example_plugin()})),
        "plugin_list" => text(app.store.read(|s| json!(s.plugins.iter().map(|p| json!({"id":p.id,"name":p.name,"description":p.description,"source":p.file_path,"is_modified":p.is_modified})).collect::<Vec<_>>()))),
        "plugin_get" => {
            let id = string(args, "plugin_id")?;
            text(app.store.read(|s| s.plugins.iter().find(|p| p.id == id).map(|p| json!(p))).context("Plugin not found")?)
        }
        "plugin_validate" => {
            let definition = args.get("definition").context("Expected definition")?;
            let (id, name) = crate::plugin::validate(definition)?;
            text(json!({"valid":true,"id":id,"name":name}))
        }
        "plugin_save" => {
            // Same lock order as start_run: reserve the idle worker through the save
            // so UI/scheduled runs cannot start between the check and the write.
            let current = app.current.lock().unwrap();
            ensure!(current.is_none(), "Stop the current run before editing its plugin");
            let id = args.get("plugin_id").map(|_| string(args, "plugin_id")).transpose()?;
            let definition = args.get("definition").context("Expected definition")?.clone();
            text(json!(crate::plugin_store::save(&app.store, id, definition)?))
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
        "List installed vendor plugins and their source locations.",
        json!({}),
        &[],
    );
    add(
        "plugin_get",
        "Read a plugin definition and source metadata.",
        json!({"plugin_id":string}),
        &["plugin_id"],
    );
    add(
        "plugin_validate",
        "Validate a plugin definition without saving or executing it.",
        json!({"definition":{"type":"object"}}),
        &["definition"],
    );
    add("plugin_save", "Create a local plugin, or edit an installed plugin by plugin_id. Does not write to the source repository. Stop active runs first; changes apply to the next run.", json!({"plugin_id":string,"definition":{"type":"object"}}), &["definition"]);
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
