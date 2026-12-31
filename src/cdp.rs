//! A small Chrome DevTools Protocol client: starts Chromium headless with its own profile
//! (so sign-ins are remembered between runs), opens one page and drives it. A tab that page
//! opens can be followed for a while (`follow_page`) and closed again (`close_page`).
use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

pub const USER_AGENT: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

struct PendingCall {
    session: Option<String>,
    tx: oneshot::Sender<std::result::Result<Value, String>>,
}

type Pending = Mutex<HashMap<u64, PendingCall>>;

/// Remove a request on response, send failure, transport timeout, or caller cancellation.
struct PendingRequest<'a> {
    pending: &'a Pending,
    id: u64,
}

impl Drop for PendingRequest<'_> {
    fn drop(&mut self) {
        self.pending.lock().unwrap().remove(&self.id);
    }
}

/// Release lookup handles even if a step deadline cancels the caller between CDP replies.
struct ObjectGroup<'a> {
    conn: &'a Conn,
    session: String,
    name: String,
}

impl Drop for ObjectGroup<'_> {
    fn drop(&mut self) {
        let id = self.conn.next_id.fetch_add(1, Ordering::SeqCst);
        let _ = self.conn.tx.send(Message::Text(
            json!({
                "id": id, "sessionId": self.session, "method": "Runtime.releaseObjectGroup",
                "params": {"objectGroup": self.name}
            })
            .to_string()
            .into(),
        ));
    }
}

/// A target was observed missing until its selector wait expired.
/// Authentication defaults may skip this, but never selector/CDP execution errors.
#[derive(Debug)]
pub struct MissingTarget(String);

impl std::fmt::Display for MissingTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Element {} did not appear", self.0)
    }
}

impl std::error::Error for MissingTarget {}

/// What a step needs before it may act on an element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Actionability {
    /// `click`: the target must be connected, visible and enabled.
    Click,
    /// `type`: the target must also accept text.
    Type,
}

/// A target was there throughout its wait but never became usable.
/// Optional steps skip this; a target that never appeared stays `MissingTarget`.
#[derive(Debug)]
pub struct NotActionable {
    selector: String,
    condition: &'static str,
    timeout: Duration,
}

impl std::fmt::Display for NotActionable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Element {} stayed {} for {} ms",
            self.selector,
            self.condition,
            self.timeout.as_millis()
        )
    }
}

impl std::error::Error for NotActionable {}

/// JavaScript reporting why the target cannot be used yet, or "ready".
///
/// The lookup is `document.querySelector`, so row scope keeps rewriting it. Visibility comes
/// from the computed style and the client rect, not `offsetParent`, which is null for
/// `position:fixed` controls.
fn actionability_script(element: &str, need: Actionability) -> String {
    format!(
        "(() => {{ const el = {element}; if (!el || !el.isConnected) return 'missing'; \
         const s = getComputedStyle(el); const r = el.getBoundingClientRect(); \
         if (s.display === 'none' || s.visibility === 'hidden' || s.visibility === 'collapse' || r.width <= 0 || r.height <= 0) return 'hidden'; \
         if (el.matches(':disabled') || el.getAttribute('aria-disabled') === 'true') return 'disabled'; \
         {} return 'ready'; }})()",
        match need {
            Actionability::Click => "",
            Actionability::Type => "if (el.readOnly) return 'read only';",
        }
    )
}

/// The condition behind a `wait_actionable` state that is not "ready" and not "missing".
fn unmet_condition(state: &Value) -> Option<&'static str> {
    match state.as_str() {
        Some("hidden") => Some("hidden"),
        Some("disabled") => Some("disabled"),
        Some("read only") => Some("read only"),
        _ => None,
    }
}

#[derive(Default)]
struct NavigationState {
    main_frame: Option<String>,
    generation: u64,
    url: String,
}

/// A step's frame selection, independent of its row/document selector scope.
#[derive(Clone, Debug, Default)]
pub enum FrameTarget {
    #[default]
    Main,
    First,
    SrcContains(String),
}

impl FrameTarget {
    /// Resolve the owner in the main page, without accessing a cross-origin child document.
    fn owner_expression(&self) -> Option<String> {
        match self {
            Self::Main => None,
            Self::First => Some("document.querySelector('iframe')".to_owned()),
            Self::SrcContains(pattern) => Some(format!(
                "[...document.querySelectorAll('iframe')].find(el => el.src.includes({}))",
                js_str(pattern)
            )),
        }
    }
}

#[derive(Clone, Debug)]
struct ExecutionContext {
    frame: String,
    session: String,
    unique_id: String,
}

/// A document view never changes the Browser's default page session.
pub struct Document<'a> {
    browser: &'a Browser,
    target: FrameTarget,
    timeout: Duration,
    pinned: Option<ExecutionContext>,
}

struct Conn {
    tx: mpsc::UnboundedSender<Message>,
    next_id: AtomicU64,
    pending: Pending,
    closed: AtomicBool,
    inflight: AtomicI64,
    last_network: Mutex<Instant>,
    navigation: Mutex<NavigationState>,
    /// The tab steps act on is the last; earlier ones are the tabs that opened it.
    pages: Mutex<Vec<Page>>,
    /// Tabs opened by another tab that no step list has claimed yet.
    opened: Mutex<Vec<OpenedPage>>,
    /// Orders `opened`; a marker taken before a step finds the tabs it opened.
    opened_seq: AtomicU64,
    contexts: Mutex<Vec<ExecutionContext>>,
    detached_sessions: Mutex<HashSet<String>>,
    /// Responses seen, oldest first, for extractNetworkResponse.
    responses: Mutex<Vec<CapturedResponse>>,
    /// Requests still waiting for their response, by (session, requestId).
    requests: Mutex<HashMap<(String, String), PendingNetworkRequest>>,
}

/// A tab the collector is attached to.
#[derive(Clone, Debug)]
struct Page {
    target_id: String,
    session: String,
    /// Its main frame, kept while a tab it opened is followed.
    main_frame: Option<String>,
    /// Cached diagnostic URL, including navigations while another tab is active.
    url: String,
}

/// A tab some page opened (`window.open`, `target=_blank`).
#[derive(Clone, Debug)]
struct OpenedPage {
    seq: u64,
    target_id: String,
    opener_id: String,
}

/// Most requests kept while they wait for a response; the oldest are evicted first.
const MAX_PENDING_REQUESTS: usize = 1000;

/// What a request sent, kept until its response arrives.
#[derive(Clone, Debug)]
struct PendingNetworkRequest {
    /// Arrival order, so eviction drops the oldest requests rather than all of them.
    seq: u64,
    method: String,
    post_data: Option<String>,
    has_post_data: bool,
    headers: Value,
}

impl Default for PendingNetworkRequest {
    fn default() -> Self {
        Self {
            seq: 0,
            method: "GET".into(),
            post_data: None,
            has_post_data: false,
            headers: Value::Null,
        }
    }
}

/// A response the page received, with the request that produced it.
#[derive(Clone, Debug, Default)]
pub struct CapturedResponse {
    pub request_id: String,
    /// The CDP session that saw it; its body is fetched there.
    pub session: String,
    pub url: String,
    pub method: String,
    pub post_data: Option<String>,
    pub has_post_data: bool,
    pub request_headers: Value,
    pub status: Value,
    pub mime_type: String,
    pub response_headers: Value,
}

pub struct Browser {
    child: tokio::process::Child,
    conn: Arc<Conn>,
    pub download_dir: PathBuf,
}

/// Where Chromium is: CHROME_PATH, then the usual install places.
pub fn find_chrome() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("CHROME_PATH") {
        if Path::new(&p).exists() {
            return Some(p.into());
        }
    }
    let candidates = [
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
        "/usr/bin/google-chrome",
        "/usr/bin/google-chrome-stable",
        "/snap/bin/chromium",
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
    ];
    candidates
        .iter()
        .map(PathBuf::from)
        .chain(windows_browsers())
        .find(|p| p.exists())
}

/// Chrome can be installed for everybody or only for one person.
fn windows_browsers() -> impl Iterator<Item = PathBuf> {
    let browsers = [
        r"Google\Chrome\Application\chrome.exe",
        r"Chromium\Application\chrome.exe",
        r"Microsoft\Edge\Application\msedge.exe",
        r"BraveSoftware\Brave-Browser\Application\brave.exe",
    ];
    let folders = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"];
    browsers.into_iter().flat_map(move |browser| {
        let folders = folders.into_iter().filter(|_| cfg!(windows));
        folders.filter_map(move |name| Some(PathBuf::from(std::env::var_os(name)?).join(browser)))
    })
}

/// A deadline expiry, distinct from browser/transport errors for best-effort waits.
#[derive(Debug)]
pub struct WaitTimeout {
    action: String,
    timeout: Duration,
}

impl std::fmt::Display for WaitTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} timed out after {} ms",
            self.action,
            self.timeout.as_millis()
        )
    }
}

impl std::error::Error for WaitTimeout {}

/// Bound the entire operation, including CDP calls and polling sleeps.
/// Dropping the future does not roll back side effects already performed in the page.
pub async fn with_timeout<T>(
    action: &str,
    timeout: Duration,
    future: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    if timeout.is_zero() {
        return Err(WaitTimeout {
            action: action.to_owned(),
            timeout,
        }
        .into());
    }
    match tokio::time::timeout(timeout, future).await {
        Ok(result) => result.map_err(|error| {
            let message = format!("{action}: {error}");
            error.context(message)
        }),
        Err(_) => Err(WaitTimeout {
            action: action.to_owned(),
            timeout,
        }
        .into()),
    }
}

impl Browser {
    /// `display`: an X display to show the browser window on (the noVNC live view); then it runs as a
    /// normal window instead of headless.
    pub async fn launch(
        profile: &Path,
        headless: bool,
        user_agent: Option<String>,
        display: Option<&str>,
    ) -> Result<Browser> {
        let chrome = find_chrome().ok_or_else(|| {
            anyhow!("No Chromium or Chrome browser was found. Install one or set CHROME_PATH (the Docker image includes Chromium).")
        })?;
        std::fs::create_dir_all(profile)?;
        let download_dir = profile.join("downloads");
        let _ = std::fs::remove_dir_all(&download_dir);
        std::fs::create_dir_all(&download_dir)?;
        // A browser that crashed leaves its lock behind; remove it so the profile opens again.
        for f in ["SingletonLock", "SingletonSocket", "SingletonCookie"] {
            let _ = std::fs::remove_file(profile.join(f));
        }
        // Port 0 makes even a visible Chrome window report navigator.webdriver=true.
        // Select a concrete loopback port so interactive sign-in keeps Chrome's native
        // identity. Headless Chrome still identifies itself as headless.
        let debug_listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .context("Could not select a browser control port")?;
        let debug_port = debug_listener.local_addr()?.port();
        drop(debug_listener);
        let mut cmd = tokio::process::Command::new(chrome);
        crate::secrets::WithoutSecrets::without_secrets(&mut cmd);
        cmd.arg(format!("--user-data-dir={}", profile.display()))
            .arg("--remote-debugging-address=127.0.0.1")
            .arg(format!("--remote-debugging-port={debug_port}"))
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .arg("--disable-dev-shm-usage")
            .arg("--disable-background-networking")
            .arg("--disable-features=Translate,MediaRouter")
            .arg("--window-size=1280,900")
            .arg("--lang=en-US");
        if let Some(d) = display {
            cmd.env("DISPLAY", d)
                .arg("--window-position=0,0")
                .arg("--disable-gpu")
                .arg("--disable-infobars")
                .arg("--disable-session-crashed-bubble")
                .arg("--test-type");
        } else if headless {
            cmd.arg("--headless=new").arg("--disable-gpu");
        }
        if std::env::var("BC_NO_SANDBOX")
            .map(|v| v != "0")
            .unwrap_or(false)
            || running_as_root()
        {
            cmd.arg("--no-sandbox");
        }
        if let Some(ua) = &user_agent {
            cmd.arg(format!("--user-agent={ua}"));
        }
        cmd.arg("about:blank");
        cmd.stderr(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .kill_on_drop(true);
        let mut child = cmd.spawn().context("Could not start the browser")?;
        #[cfg(windows)]
        if let Some(process) = child.raw_handle() {
            crate::windows::stop_with_billcraft(process);
        }
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| anyhow!("no browser output"))?;
        let mut lines = BufReader::new(stderr).lines();
        let ws_url = tokio::time::timeout(Duration::from_secs(30), async {
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(i) = line.find("ws://") {
                    return Some(line[i..].trim().to_string());
                }
            }
            None
        })
        .await
        .ok()
        .flatten()
        .ok_or_else(|| anyhow!("The browser started but did not open its control port"))?;
        // Keep draining the browser's output so it never blocks.
        tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });

        let mut config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default();
        config.max_message_size = Some(256 << 20);
        config.max_frame_size = Some(256 << 20);
        let (ws, _) =
            tokio_tungstenite::connect_async_with_config(&ws_url, Some(config), false).await?;
        let (mut sink, mut stream) = ws.split();
        let (tx, mut rx) = mpsc::unbounded_channel::<Message>();
        tokio::spawn(async move {
            while let Some(m) = rx.recv().await {
                if sink.send(m).await.is_err() {
                    break;
                }
            }
        });
        let conn = Arc::new(Conn {
            tx,
            next_id: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
            inflight: AtomicI64::new(0),
            last_network: Mutex::new(Instant::now()),
            navigation: Mutex::new(NavigationState::default()),
            pages: Mutex::new(Vec::new()),
            opened: Mutex::new(Vec::new()),
            opened_seq: AtomicU64::new(0),
            contexts: Mutex::new(Vec::new()),
            detached_sessions: Mutex::new(HashSet::new()),
            responses: Mutex::new(Vec::new()),
            requests: Mutex::new(HashMap::new()),
        });
        let c2 = conn.clone();
        tokio::spawn(async move {
            while let Some(Ok(msg)) = stream.next().await {
                let text = match msg {
                    Message::Text(t) => t.to_string(),
                    Message::Binary(b) => String::from_utf8_lossy(&b).to_string(),
                    _ => continue,
                };
                let Ok(v) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                if let Some(id) = v.get("id").and_then(|x| x.as_u64()) {
                    if let Some(tx) = c2.pending.lock().unwrap().remove(&id) {
                        let r = if let Some(e) = v.get("error") {
                            Err(e
                                .get("message")
                                .and_then(|m| m.as_str())
                                .unwrap_or("error")
                                .to_string())
                        } else {
                            Ok(v.get("result").cloned().unwrap_or(Value::Null))
                        };
                        let _ = tx.tx.send(r);
                    }
                    continue;
                }
                let method = v.get("method").and_then(|m| m.as_str()).unwrap_or("");
                let session = v["sessionId"].as_str().unwrap_or("");
                let main_session = !session.is_empty() && session == c2.active_session();
                match method {
                    "Runtime.executionContextCreated" => {
                        let context = &v["params"]["context"];
                        if context["auxData"]["isDefault"] == true {
                            if let (Some(frame), Some(unique_id)) = (
                                context["auxData"]["frameId"].as_str(),
                                context["uniqueId"].as_str(),
                            ) {
                                let mut contexts = c2.contexts.lock().unwrap();
                                contexts.retain(|c| c.session != session || c.frame != frame);
                                contexts.push(ExecutionContext {
                                    frame: frame.into(),
                                    session: session.into(),
                                    unique_id: unique_id.into(),
                                });
                            }
                        }
                    }
                    "Runtime.executionContextDestroyed" => {
                        let id = v["params"]["executionContextUniqueId"].as_str();
                        c2.contexts
                            .lock()
                            .unwrap()
                            .retain(|c| c.session != session || Some(c.unique_id.as_str()) != id);
                    }
                    "Runtime.executionContextsCleared" => {
                        c2.contexts.lock().unwrap().retain(|c| c.session != session);
                    }
                    "Target.attachedToTarget" if v["params"]["targetInfo"]["type"] == "iframe" => {
                        let child_session =
                            v["params"]["sessionId"].as_str().unwrap_or("").to_owned();
                        let conn = c2.clone();
                        // The reader must keep handling replies while initialization awaits them.
                        tokio::spawn(async move {
                            for method in ["Page.enable", "Runtime.enable"] {
                                let _ = conn.send(method, json!({}), Some(&child_session)).await;
                            }
                            let _ = conn
                                .send(
                                    "Target.setAutoAttach",
                                    auto_attach_params(),
                                    Some(&child_session),
                                )
                                .await;
                        });
                    }
                    "Target.detachedFromTarget" => {
                        let detached = v["params"]["sessionId"].as_str().unwrap_or("");
                        c2.detach_session(detached);
                        if let Some(children) = c2.drop_page(|page| page.session == detached) {
                            c2.close_tabs(children);
                        }
                    }
                    "Target.targetCreated" if v["params"]["targetInfo"]["type"] == "page" => {
                        let info = &v["params"]["targetInfo"];
                        if let (Some(target), Some(opener)) =
                            (info["targetId"].as_str(), info["openerId"].as_str())
                        {
                            let seq = c2.opened_seq.fetch_add(1, Ordering::SeqCst);
                            c2.opened.lock().unwrap().push(OpenedPage {
                                seq,
                                target_id: target.to_owned(),
                                opener_id: opener.to_owned(),
                            });
                        }
                    }
                    "Target.targetDestroyed" => {
                        let target = v["params"]["targetId"].as_str().unwrap_or("");
                        c2.opened.lock().unwrap().retain(|p| p.target_id != target);
                        if let Some(children) = c2.drop_page(|page| page.target_id == target) {
                            c2.close_tabs(children);
                        }
                    }
                    "Page.frameNavigated" => {
                        let frame = &v["params"]["frame"];
                        if frame.get("parentId").is_none() {
                            let frame_id = frame["id"].as_str().map(str::to_owned);
                            let url = frame["url"].as_str().unwrap_or_default().to_owned();
                            let mut pages = c2.pages.lock().unwrap();
                            if let Some(page) = pages.iter_mut().find(|p| p.session == session) {
                                page.main_frame = frame_id.clone();
                                page.url = url.clone();
                            }
                            if main_session {
                                let mut navigation = c2.navigation.lock().unwrap();
                                navigation.main_frame = frame_id;
                                navigation.url = url;
                                navigation.generation += 1;
                            }
                        }
                    }
                    "Page.navigatedWithinDocument" => {
                        let frame_id = v["params"]["frameId"].as_str();
                        let mut pages = c2.pages.lock().unwrap();
                        let mut navigation = c2.navigation.lock().unwrap();
                        if let Some(page) = pages.iter_mut().find(|p| p.session == session) {
                            let main_frame = if main_session {
                                navigation.main_frame.as_deref()
                            } else {
                                page.main_frame.as_deref()
                            };
                            if main_frame == frame_id {
                                page.url =
                                    v["params"]["url"].as_str().unwrap_or_default().to_owned();
                                if main_session {
                                    navigation.url = page.url.clone();
                                    navigation.generation += 1;
                                }
                            }
                        }
                    }
                    "Network.requestWillBeSent" => {
                        c2.inflight.fetch_add(1, Ordering::SeqCst);
                        *c2.last_network.lock().unwrap() = Instant::now();
                        let p = &v["params"];
                        let request = &p["request"];
                        let mut requests = c2.requests.lock().unwrap();
                        if requests.len() >= MAX_PENDING_REQUESTS {
                            evict_oldest_requests(&mut requests, MAX_PENDING_REQUESTS / 10);
                        }
                        // Any increasing counter orders arrivals; reuse the command id sequence.
                        let seq = c2.next_id.fetch_add(1, Ordering::SeqCst);
                        requests.insert(
                            (
                                session.to_owned(),
                                p["requestId"].as_str().unwrap_or("").to_owned(),
                            ),
                            PendingNetworkRequest {
                                seq,
                                method: request["method"].as_str().unwrap_or("GET").to_owned(),
                                post_data: request["postData"].as_str().map(str::to_owned),
                                has_post_data: request["hasPostData"] == true,
                                headers: request["headers"].clone(),
                            },
                        );
                    }
                    "Network.loadingFinished" | "Network.loadingFailed" => {
                        if method == "Network.loadingFailed" {
                            let id = v["params"]["requestId"].as_str().unwrap_or("");
                            c2.requests
                                .lock()
                                .unwrap()
                                .remove(&(session.to_owned(), id.to_owned()));
                        }
                        let n = c2.inflight.fetch_sub(1, Ordering::SeqCst);
                        if n <= 0 {
                            c2.inflight.store(0, Ordering::SeqCst);
                        }
                        *c2.last_network.lock().unwrap() = Instant::now();
                    }
                    "Network.responseReceived" => {
                        let p = &v["params"];
                        let response = &p["response"];
                        let id = p["requestId"].as_str().unwrap_or("").to_string();
                        let request = c2
                            .requests
                            .lock()
                            .unwrap()
                            .remove(&(session.to_owned(), id.clone()))
                            .unwrap_or_default();
                        let captured = CapturedResponse {
                            request_id: id,
                            session: session.to_owned(),
                            url: response["url"].as_str().unwrap_or("").to_string(),
                            method: request.method,
                            post_data: request.post_data,
                            has_post_data: request.has_post_data,
                            request_headers: request.headers,
                            status: response["status"].clone(),
                            mime_type: response["mimeType"].as_str().unwrap_or("").to_string(),
                            response_headers: response["headers"].clone(),
                        };
                        let mut r = c2.responses.lock().unwrap();
                        r.push(captured);
                        if r.len() > 500 {
                            r.drain(0..100);
                        }
                    }
                    _ => {}
                }
            }
            c2.closed.store(true, Ordering::SeqCst);
            // Connection closed: fail everything still waiting.
            for (_, tx) in c2.pending.lock().unwrap().drain() {
                let _ = tx.tx.send(Err("The browser closed".into()));
            }
        });

        let b = Browser {
            child,
            conn,
            download_dir,
        };
        let targets = b.call_browser("Target.getTargets", json!({})).await?;
        let page = targets["targetInfos"]
            .as_array()
            .and_then(|a| a.iter().find(|t| t["type"] == "page"))
            .and_then(|t| t["targetId"].as_str().map(String::from));
        let target_id = match page {
            Some(t) => t,
            None => b
                .call_browser("Target.createTarget", json!({"url": "about:blank"}))
                .await?["targetId"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
        };
        let att = b
            .call_browser(
                "Target.attachToTarget",
                json!({"targetId": target_id, "flatten": true}),
            )
            .await?;
        let session = att["sessionId"].as_str().unwrap_or_default().to_string();
        b.conn.pages.lock().unwrap().push(Page {
            target_id,
            session: session.clone(),
            main_frame: None,
            url: String::new(),
        });
        b.prepare_page(&session).await?;
        // Report tabs the page opens, with their opener, so steps can follow them.
        b.call_browser("Target.setDiscoverTargets", json!({"discover": true}))
            .await?;
        let _ = b
            .call_browser(
                "Browser.setDownloadBehavior",
                json!({"behavior": "allow", "downloadPath": b.download_dir.to_string_lossy(), "eventsEnabled": true}),
            )
            .await;
        Ok(b)
    }

    /// Enable the events a page session needs and seed its main frame. The session must
    /// already be the active page so its navigation events are tracked from the start.
    async fn prepare_page(&self, session: &str) -> Result<()> {
        let send =
            |method: &'static str, params: Value| self.conn.send(method, params, Some(session));
        send("Target.setAutoAttach", auto_attach_params()).await?;
        for m in ["Page.enable", "Runtime.enable", "Network.enable"] {
            send(m, json!({})).await?;
        }
        // Native passkey dialogs can block collection without a usable authenticator.
        // Install before navigation so sites can fall back to password/OTP sign-in.
        send(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({"source": include_str!("browser_auth.js")}),
        )
        .await?;
        // Seed the frame ID for same-document navigations before the first full navigation.
        let tree = send("Page.getFrameTree", json!({})).await?;
        {
            let frame = &tree["frameTree"]["frame"];
            let mut pages = self.conn.pages.lock().unwrap();
            if let Some(page) = pages.iter_mut().find(|p| p.session == session) {
                page.main_frame = frame["id"].as_str().map(str::to_owned);
                page.url = frame["url"].as_str().unwrap_or_default().to_owned();
            }
            if let Some(page) = pages.last().filter(|p| p.session == session) {
                let mut navigation = self.conn.navigation.lock().unwrap();
                navigation.main_frame = page.main_frame.clone();
                navigation.url = page.url.clone();
            }
        }
        let _ = send(
            "Emulation.setDeviceMetricsOverride",
            json!({"width": 1280, "height": 900, "deviceScaleFactor": 1, "mobile": false}),
        )
        .await;
        Ok(())
    }

    /// The session of the tab steps currently act on.
    pub fn session(&self) -> String {
        self.conn.active_session()
    }

    /// Taken before a step: `take_opened_pages` then reports the tabs opened after it.
    pub fn page_marker(&self) -> u64 {
        self.conn.opened_seq.load(Ordering::SeqCst)
    }

    /// Tabs the active tab opened since `marker`, oldest first. Each tab is reported once,
    /// so an enclosing step list never picks up a tab a nested list already handled.
    pub fn take_opened_pages(&self, marker: u64) -> Vec<String> {
        self.conn.take_opened_pages(marker)
    }

    /// Make a tab the active page: the following steps, the live view and PDF printing act
    /// on it until `close_page`, or until it closes itself.
    pub async fn follow_page(&self, target_id: &str) -> Result<()> {
        let att = self
            .call_browser(
                "Target.attachToTarget",
                json!({"targetId": target_id, "flatten": true}),
            )
            .await?;
        let session = att["sessionId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("The new tab could not be attached"))?
            .to_owned();
        {
            let mut pages = self.conn.pages.lock().unwrap();
            let mut navigation = self.conn.navigation.lock().unwrap();
            if let Some(opener) = pages.last_mut() {
                opener.main_frame = navigation.main_frame.take();
                opener.url = std::mem::take(&mut navigation.url);
            }
            pages.push(Page {
                target_id: target_id.to_owned(),
                session: session.clone(),
                main_frame: None,
                url: String::new(),
            });
            // Switching tabs counts as a navigation, so a waitForNavigation after the click
            // that opened the tab is satisfied once the tab has loaded.
            navigation.generation += 1;
        }
        let prepared = async {
            self.prepare_page(&session).await?;
            self.wait_for_tab_document(&session).await
        }
        .await;
        if let Err(error) = prepared {
            self.close_page(target_id).await;
            return Err(error);
        }
        Ok(())
    }

    /// A popup can have a usable blank context before its opener assigns a URL or writes
    /// its invoice. Give that initial empty document a bounded chance to be replaced.
    async fn wait_for_tab_document(&self, session: &str) -> Result<()> {
        let wait = async {
            loop {
                let result = self
                    .conn
                    .send(
                        "Runtime.evaluate",
                        json!({
                            "expression": "document.readyState !== 'loading' && (location.href !== 'about:blank' || !!document.body?.children.length)",
                            "returnByValue": true,
                        }),
                        Some(session),
                    )
                    .await;
                match result {
                    Ok(result) if result["result"]["value"] == true => return Ok(()),
                    Err(error) if !context_lost(&error) => return Err(error),
                    _ => {}
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        // Intentionally blank tabs must remain usable by the plugin's following steps.
        tokio::time::timeout(Duration::from_secs(2), wait)
            .await
            .unwrap_or(Ok(()))
    }

    /// Close a followed tab and make the tab that opened it active again. Tabs it opened that
    /// no step claimed close with it. Does nothing to tabs that are not followed; a tab that
    /// already closed itself is just forgotten.
    pub async fn close_page(&self, target_id: &str) {
        self.conn
            .opened
            .lock()
            .unwrap()
            .retain(|p| p.target_id != target_id);
        if let Some(children) = self.conn.drop_page(|page| page.target_id == target_id) {
            for child in children {
                self.close_tab(&child).await;
            }
            self.close_tab(target_id).await;
        }
    }

    /// Close every followed tab, newest first, so the first page is active again.
    pub async fn close_followed_pages(&self) {
        loop {
            let top = {
                let pages = self.conn.pages.lock().unwrap();
                (pages.len() > 1).then(|| pages.last().map(|p| p.target_id.clone()))
            };
            match top.flatten() {
                Some(target) => self.close_page(&target).await,
                None => return,
            }
        }
    }

    /// Close a tab that is not followed (one a step opened besides the tab it follows).
    pub async fn close_tab(&self, target_id: &str) {
        // Chrome acknowledges the request before the target necessarily disappears.
        // Wait for removal so list cleanup cannot leave a closing tab visible to callers.
        // Keep cleanup bounded if Chrome stops answering or refuses to close a tab.
        let _ = tokio::time::timeout(Duration::from_secs(2), async {
            self.call_browser("Target.closeTarget", json!({"targetId": target_id}))
                .await?;
            loop {
                let targets = self.call_browser("Target.getTargets", json!({})).await?;
                let present = targets["targetInfos"]
                    .as_array()
                    .is_some_and(|targets| targets.iter().any(|t| t["targetId"] == target_id));
                if !present {
                    return Ok::<(), anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await;
    }

    pub async fn call(&self, method: &str, params: Value) -> Result<Value> {
        let s = self.session();
        self.conn.send(method, params, Some(&s)).await
    }

    pub async fn call_browser(&self, method: &str, params: Value) -> Result<Value> {
        self.conn.send(method, params, None).await
    }

    pub fn document(&self, target: FrameTarget, timeout: Duration) -> Document<'_> {
        Document {
            browser: self,
            target,
            timeout,
            pinned: None,
        }
    }

    pub fn main_document(&self) -> Document<'_> {
        self.document(FrameTarget::Main, Duration::from_secs(15))
    }

    pub async fn eval(&self, expression: &str) -> Result<Value> {
        self.main_document().eval(expression).await
    }

    pub async fn url(&self) -> String {
        self.eval("location.href")
            .await
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default()
    }

    pub async fn navigate(&self, url: &str) -> Result<()> {
        // One budget includes the protocol command, settling and load polling.
        with_timeout(
            &format!("Navigation/page load for {url}"),
            Duration::from_secs(10),
            async {
                let r = self.call("Page.navigate", json!({"url": url})).await?;
                if let Some(e) = r.get("errorText").and_then(|e| e.as_str()) {
                    if !e.is_empty() && e != "net::ERR_ABORTED" {
                        bail!("Could not open {url}: {e}");
                    }
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
                self.wait_load(Duration::from_secs(10)).await
            },
        )
        .await
        .map_err(|error| {
            let message = format!("{error} (last observed URL: {})", self.observed_url());
            error.context(message)
        })
    }

    /// Last main-frame URL from CDP events; safe even when the renderer is unresponsive.
    pub fn observed_url(&self) -> String {
        let navigation = self.conn.navigation.lock().unwrap();
        if navigation.url.is_empty() {
            "about:blank".into()
        } else {
            navigation.url.clone()
        }
    }

    /// Snapshot of completed main-frame navigations, including history/hash changes.
    pub fn navigation_marker(&self) -> u64 {
        self.conn.navigation.lock().unwrap().generation
    }

    pub async fn wait_load(&self, timeout: Duration) -> Result<()> {
        self.main_document().wait_load(timeout).await
    }

    /// Wait for 500 ms without requests, or the compatibility long-poll quiet period.
    pub async fn wait_network_idle(&self, timeout: Duration) -> Result<()> {
        with_timeout("Network idle", timeout, async {
            loop {
                if self.conn.closed.load(Ordering::SeqCst) {
                    bail!("The browser closed");
                }
                let quiet = self.conn.last_network.lock().unwrap().elapsed();
                if (self.conn.inflight.load(Ordering::SeqCst) <= 0
                    && quiet > Duration::from_millis(500))
                    || quiet > Duration::from_secs(3)
                {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .map_err(|error| {
            let message = format!("{error} (URL: {})", self.observed_url());
            error.context(message)
        })
    }

    pub async fn exists(&self, selector: &str, scope: Scope) -> bool {
        self.element_exists(selector, scope).await.unwrap_or(false)
    }

    pub async fn element_exists(&self, selector: &str, scope: Scope) -> Result<bool> {
        self.main_document().element_exists(selector, scope).await
    }

    pub async fn mouse_click(&self, x: f64, y: f64) -> Result<()> {
        for t in ["mouseMoved", "mousePressed", "mouseReleased"] {
            self.call(
                "Input.dispatchMouseEvent",
                json!({"type": t, "x": x, "y": y, "button": "left", "clickCount": if t == "mouseMoved" {0} else {1}}),
            )
            .await?;
        }
        Ok(())
    }

    pub async fn insert_text(&self, text: &str) -> Result<()> {
        self.call("Input.insertText", json!({"text": text})).await?;
        Ok(())
    }

    pub async fn press_key(&self, key: &str) -> Result<()> {
        let (code, vk, text) = match key {
            "Enter" => ("Enter", 13, "\r"),
            "Tab" => ("Tab", 9, ""),
            "Backspace" => ("Backspace", 8, ""),
            "Escape" => ("Escape", 27, ""),
            "ArrowDown" => ("ArrowDown", 40, ""),
            "ArrowUp" => ("ArrowUp", 38, ""),
            _ => ("", 0, ""),
        };
        let mut down =
            json!({"type": "keyDown", "key": key, "code": code, "windowsVirtualKeyCode": vk});
        if !text.is_empty() {
            down["text"] = json!(text);
        }
        self.call("Input.dispatchKeyEvent", down).await?;
        self.call(
            "Input.dispatchKeyEvent",
            json!({"type": "keyUp", "key": key, "code": code, "windowsVirtualKeyCode": vk}),
        )
        .await?;
        Ok(())
    }

    pub async fn screenshot_jpeg(&self) -> Result<Vec<u8>> {
        let r = self
            .call(
                "Page.captureScreenshot",
                json!({"format": "jpeg", "quality": 60}),
            )
            .await?;
        Ok(base64::engine::general_purpose::STANDARD.decode(r["data"].as_str().unwrap_or(""))?)
    }

    /// Load the current page again.
    pub async fn reload(&self) -> Result<()> {
        with_timeout(
            &format!("Reload/page load for {}", self.observed_url()),
            Duration::from_secs(20),
            async {
                self.call("Page.reload", json!({"ignoreCache": true}))
                    .await?;
                tokio::time::sleep(Duration::from_millis(300)).await;
                self.wait_load(Duration::from_secs(20)).await
            },
        )
        .await
    }

    /// Forget cookies, cache and the current site's stored data, then load the page again.
    pub async fn clear_site_data(&self) -> Result<()> {
        let origin = self
            .eval("location.origin")
            .await
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default();
        self.call("Network.clearBrowserCookies", json!({})).await?;
        let _ = self.call("Network.clearBrowserCache", json!({})).await;
        if origin.starts_with("http") {
            let _ = self
                .call(
                    "Storage.clearDataForOrigin",
                    json!({"origin": origin, "storageTypes": "all"}),
                )
                .await;
        }
        let _ = self
            .eval(
                "(() => { try { localStorage.clear(); sessionStorage.clear(); } catch (e) {} })()",
            )
            .await;
        self.reload().await
    }

    pub async fn print_pdf(&self) -> Result<Vec<u8>> {
        let r = self
            .call(
                "Page.printToPDF",
                json!({"printBackground": true, "preferCSSPageSize": true}),
            )
            .await?;
        Ok(base64::engine::general_purpose::STANDARD.decode(r["data"].as_str().unwrap_or(""))?)
    }

    /// The page's cookies for a URL, as a Cookie header.
    pub async fn cookie_header(&self, url: &str) -> String {
        let r = self
            .call("Network.getCookies", json!({"urls": [url]}))
            .await
            .unwrap_or(Value::Null);
        r["cookies"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|c| {
                        format!(
                            "{}={}",
                            c["name"].as_str().unwrap_or(""),
                            c["value"].as_str().unwrap_or("")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("; ")
            })
            .unwrap_or_default()
    }

    /// The body of the latest response whose URL contains `pattern`.
    pub async fn response_body(&self, pattern: &str) -> Option<String> {
        let latest = self.response_candidates(pattern).pop()?;
        self.captured_body(&latest).await
    }

    /// Responses whose URL contains (or `*`-matches) `pattern`, oldest first.
    pub fn response_candidates(&self, pattern: &str) -> Vec<CapturedResponse> {
        self.conn
            .responses
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.url.contains(pattern) || wildcard_match(pattern, &r.url))
            .cloned()
            .collect()
    }

    /// The body of a captured response, once it has finished loading.
    pub async fn captured_body(&self, response: &CapturedResponse) -> Option<String> {
        let r = self
            .conn
            .send(
                "Network.getResponseBody",
                json!({"requestId": response.request_id}),
                Some(&self.capture_session(response)),
            )
            .await
            .ok()?;
        let body = r["body"].as_str()?.to_string();
        if r["base64Encoded"] == Value::Bool(true) {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(body)
                .ok()?;
            Some(String::from_utf8_lossy(&bytes).to_string())
        } else {
            Some(body)
        }
    }

    /// The request body of a captured response, fetched when the event left it out.
    pub async fn captured_post_data(&self, response: &CapturedResponse) -> Option<String> {
        if response.post_data.is_some() || !response.has_post_data {
            return response.post_data.clone();
        }
        let r = self
            .conn
            .send(
                "Network.getRequestPostData",
                json!({"requestId": response.request_id}),
                Some(&self.capture_session(response)),
            )
            .await
            .ok()?;
        r["postData"].as_str().map(str::to_owned)
    }

    fn capture_session(&self, response: &CapturedResponse) -> String {
        if response.session.is_empty() {
            self.session()
        } else {
            response.session.clone()
        }
    }

    pub async fn close(mut self) {
        let _ = self.call_browser("Browser.close", json!({})).await;
        let _ = tokio::time::timeout(Duration::from_secs(5), self.child.wait()).await;
        let _ = self.child.kill().await;
    }
}

/// Where a step looks for its elements while it runs inside an extractAll row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// The current list row when one is set, else the page (the default).
    Row,
    /// The whole page, even inside a row (`scopeSelector: false`).
    Document,
}

impl Scope {
    /// JavaScript for the node lookups start from.
    pub fn root_expr(self) -> &'static str {
        match self {
            Scope::Row => ROOT_EXPR,
            Scope::Document => "document",
        }
    }
}

/// Element lookup limited to the current list row (`window.__irRoot`) while it is on the page.
pub const ROOT_QUERY: &str = "((window.__irRoot && window.__irRoot.isConnected) ? window.__irRoot : document).querySelector(";
/// The current list row, or the page.
pub const ROOT_EXPR: &str =
    "((window.__irRoot && window.__irRoot.isConnected) ? window.__irRoot : document)";

/// An explicit empty selector targets only a live extraction row, never the document.
fn element_expr(selector: &str, scope: Scope) -> String {
    if selector.is_empty() && scope == Scope::Row {
        "((window.__irRoot && window.__irRoot.isConnected) ? window.__irRoot : null)".into()
    } else {
        format!("document.querySelector({})", js_str(selector))
    }
}

/// A JavaScript string literal for `s`.
pub fn js_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// `*` wildcards; without any, a plain "contains".
pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    if !pattern.contains('*') {
        return text.contains(pattern);
    }
    let re = format!(
        "^{}$",
        pattern
            .split('*')
            .map(regex::escape)
            .collect::<Vec<_>>()
            .join(".*")
    );
    regex::Regex::new(&re)
        .map(|r| r.is_match(text))
        .unwrap_or(false)
}

#[cfg(unix)]
fn running_as_root() -> bool {
    std::env::var("USER").map(|u| u == "root").unwrap_or(false)
        || std::path::Path::new("/.dockerenv").exists()
}
#[cfg(not(unix))]
fn running_as_root() -> bool {
    false
}

impl Conn {
    fn active_session(&self) -> String {
        self.pages
            .lock()
            .unwrap()
            .last()
            .map(|p| p.session.clone())
            .unwrap_or_default()
    }

    /// Forget a followed tab (never the first one) and those it opened, and make the tab
    /// that opened it active again. Returns followed descendants and unclaimed children to
    /// close, or None if absent. The matched tab itself is closed by the caller or already gone.
    fn drop_page(&self, matches: impl Fn(&Page) -> bool) -> Option<Vec<String>> {
        let mut pages = self.pages.lock().unwrap();
        let index = pages.iter().skip(1).position(&matches).map(|i| i + 1)?;
        let removed: Vec<_> = pages.drain(index..).map(|p| p.target_id).collect();
        let mut navigation = self.navigation.lock().unwrap();
        if let Some(opener) = pages.last_mut() {
            navigation.main_frame = opener.main_frame.take();
            navigation.url = opener.url.clone();
        }
        drop(navigation);
        drop(pages);
        Some(
            removed
                .iter()
                .flat_map(|target| self.unclaimed_children(target))
                .chain(removed.iter().skip(1).rev().cloned())
                .collect(),
        )
    }

    /// The event reader cannot await CDP replies while it is handling an event.
    fn close_tabs(self: &Arc<Self>, targets: Vec<String>) {
        if targets.is_empty() {
            return;
        }
        let conn = self.clone();
        tokio::spawn(async move {
            for target in targets {
                let _ = conn
                    .send("Target.closeTarget", json!({"targetId": target}), None)
                    .await;
            }
        });
    }

    fn take_opened_pages(&self, marker: u64) -> Vec<String> {
        let Some(active) = self
            .pages
            .lock()
            .unwrap()
            .last()
            .map(|p| p.target_id.clone())
        else {
            return Vec::new();
        };
        let mut opened = self.opened.lock().unwrap();
        let mut taken = Vec::new();
        opened.retain(|p| {
            let mine = p.seq >= marker && p.opener_id == active;
            if mine {
                taken.push(p.target_id.clone());
            }
            !mine
        });
        taken
    }

    /// Forget the unclaimed tabs `opener` opened, returning them.
    fn unclaimed_children(&self, opener: &str) -> Vec<String> {
        let mut children = Vec::new();
        self.opened.lock().unwrap().retain(|p| {
            let child = p.opener_id == opener;
            if child {
                children.push(p.target_id.clone());
            }
            !child
        });
        children
    }

    fn detach_session(&self, detached: &str) {
        self.detached_sessions
            .lock()
            .unwrap()
            .insert(detached.to_owned());
        self.contexts
            .lock()
            .unwrap()
            .retain(|c| c.session != detached);
        // Chromium can discard commands without replying when a frame session
        // detaches. Wake their callers so read-only waits can resolve the new frame.
        let mut pending = self.pending.lock().unwrap();
        let ids: Vec<_> = pending
            .iter()
            .filter(|(_, call)| call.session.as_deref() == Some(detached))
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            if let Some(call) = pending.remove(&id) {
                let _ = call.tx.send(Err("Session with given id not found".into()));
            }
        }
    }

    async fn send(&self, method: &str, params: Value, session: Option<&str>) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let mut msg = json!({"id": id, "method": method, "params": params});
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(
            id,
            PendingCall {
                session: session.map(str::to_owned),
                tx,
            },
        );
        let _request = PendingRequest {
            pending: &self.pending,
            id,
        };
        // Check after insertion so a concurrent disconnect either fails here or drains us.
        if self.closed.load(Ordering::SeqCst) {
            bail!("The browser closed");
        }
        // Checking after insertion closes the race with a concurrent detach draining requests.
        if session.is_some_and(|s| self.detached_sessions.lock().unwrap().contains(s)) {
            bail!("{method}: Session with given id not found");
        }
        self.tx
            .send(Message::Text(msg.to_string().into()))
            .map_err(|_| anyhow!("The browser closed"))?;
        match tokio::time::timeout(Duration::from_secs(90), rx).await {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(e))) => bail!("{method}: {e}"),
            Ok(Err(_)) => bail!("The browser closed"),
            Err(_) => bail!("{method} timed out"),
        }
    }
}

/// Drop the `count` oldest pending requests (ones whose responses never arrived).
fn evict_oldest_requests(
    requests: &mut HashMap<(String, String), PendingNetworkRequest>,
    count: usize,
) {
    let mut by_age: Vec<_> = requests.iter().map(|(k, r)| (r.seq, k.clone())).collect();
    by_age.sort_unstable_by_key(|(seq, _)| *seq);
    for (_, key) in by_age.into_iter().take(count) {
        requests.remove(&key);
    }
}

fn auto_attach_params() -> Value {
    json!({"autoAttach":true, "waitForDebuggerOnStart":false, "flatten":true, "filter":[{"type":"iframe", "exclude":false}]})
}

impl<'a> Document<'a> {
    async fn context(&self) -> Result<Option<ExecutionContext>> {
        if let Some(context) = &self.pinned {
            return Ok(Some(context.clone()));
        }
        let Some(expression) = self.target.owner_expression() else {
            return Ok(None);
        };
        with_timeout(&format!("iframe {:?}", self.target), self.timeout, async {
            loop {
                let group = ObjectGroup {
                    conn: &self.browser.conn,
                    session: self.browser.session(),
                    name: format!(
                        "billcraft-frame-{}",
                        self.browser.conn.next_id.fetch_add(1, Ordering::SeqCst)
                    ),
                };
                let result = self
                    .browser
                    .call(
                        "Runtime.evaluate",
                        json!({"expression":expression, "objectGroup":group.name}),
                    )
                    .await;
                let result = match result {
                    Ok(result) => result,
                    Err(error) if context_lost(&error) => {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                if let Some(object) = result["result"]["objectId"].as_str() {
                    let node = self
                        .browser
                        .call("DOM.describeNode", json!({"objectId":object}))
                        .await;
                    let node = match node {
                        Ok(node) => node,
                        Err(error) if context_lost(&error) => {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            continue;
                        }
                        Err(error) => return Err(error),
                    };
                    if let Some(frame) = node["node"]["frameId"].as_str() {
                        let context = self
                            .browser
                            .conn
                            .contexts
                            .lock()
                            .unwrap()
                            .iter()
                            .find(|c| c.frame == frame)
                            .cloned();
                        if context.is_some() {
                            return Ok(context);
                        }
                    }
                }
                drop(group);
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
    }

    /// Pin row bookkeeping or an interaction to one document, never a later navigation.
    pub async fn pin(&self) -> Result<Document<'a>> {
        let context = match self.context().await? {
            Some(context) => context,
            None => {
                let session = self.browser.session();
                let main_frame = self
                    .browser
                    .conn
                    .navigation
                    .lock()
                    .unwrap()
                    .main_frame
                    .clone();
                self.browser
                    .conn
                    .contexts
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|c| c.session == session && Some(&c.frame) == main_frame.as_ref())
                    .cloned()
                    .ok_or_else(|| anyhow!("Main document context is unavailable"))?
            }
        };
        Ok(Document {
            browser: self.browser,
            target: self.target.clone(),
            timeout: self.timeout,
            pinned: Some(context),
        })
    }

    pub fn is_current(&self) -> bool {
        self.pinned.as_ref().is_none_or(|context| {
            self.browser
                .conn
                .contexts
                .lock()
                .unwrap()
                .iter()
                .any(|c| c.session == context.session && c.unique_id == context.unique_id)
        })
    }

    pub async fn set_row(&self, selector: &str, index: usize) -> Result<()> {
        if !self.is_current() {
            return Ok(());
        }
        let expression = format!(
            "(() => {{ window.__irRoot = document.querySelectorAll({})[{index}] || null; }})()",
            js_str(selector)
        );
        match with_timeout("extractAll row setup", self.timeout, self.eval(&expression)).await {
            Ok(_) => Ok(()),
            Err(error) if context_lost(&error) || !self.is_current() => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Navigation destroys a row's document; restoring it must not affect its replacement.
    pub async fn restore_row(&self) -> Result<()> {
        if !self.is_current() {
            return Ok(());
        }
        match with_timeout(
            "extractAll row cleanup",
            self.timeout,
            self.eval("(() => { window.__irRoot = window.__irRootStack?.pop() ?? null; })()"),
        )
        .await
        {
            Ok(_) => Ok(()),
            Err(error) if context_lost(&error) || !self.is_current() => Ok(()),
            Err(error) => Err(error),
        }
    }

    async fn call(&self, method: &str, mut params: Value) -> Result<Value> {
        if let Some(context) = self.context().await? {
            params["uniqueContextId"] = json!(context.unique_id);
            self.browser
                .conn
                .send(method, params, Some(&context.session))
                .await
        } else {
            self.browser.call(method, params).await
        }
    }

    /// The iframe content quad maps child viewport coordinates into the main viewport.
    async fn viewport_point(&self, x: f64, y: f64) -> Result<(f64, f64)> {
        let Some(context) = &self.pinned else {
            return Ok((x, y));
        };
        if context.session == self.browser.session()
            && self
                .browser
                .conn
                .navigation
                .lock()
                .unwrap()
                .main_frame
                .as_deref()
                == Some(&context.frame)
        {
            return Ok((x, y));
        }
        let owner = self
            .browser
            .call("DOM.getFrameOwner", json!({"frameId":context.frame}))
            .await?;
        let node = &owner["backendNodeId"];
        self.browser
            .call("DOM.scrollIntoViewIfNeeded", json!({"backendNodeId":node}))
            .await?;
        // A cross-process frame's input hit-test data follows compositor updates.
        // Wait for the owner's scroll to be rendered before calculating/dispatching input.
        self.browser.eval("new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))))").await?;
        let model = self
            .browser
            .call("DOM.getBoxModel", json!({"backendNodeId":node}))
            .await?;
        let quad = model["model"]["content"]
            .as_array()
            .ok_or_else(|| anyhow!("iframe has no content box"))?;
        let size = self.eval("[innerWidth, innerHeight]").await?;
        let u = x / size[0]
            .as_f64()
            .filter(|n| *n > 0.0)
            .ok_or_else(|| anyhow!("iframe has no width"))?;
        let v = y / size[1]
            .as_f64()
            .filter(|n| *n > 0.0)
            .ok_or_else(|| anyhow!("iframe has no height"))?;
        let q = |i: usize| quad[i].as_f64().unwrap_or(0.0);
        Ok((
            q(0) + u * (q(2) - q(0)) + v * (q(6) - q(0)),
            q(1) + u * (q(3) - q(1)) + v * (q(7) - q(1)),
        ))
    }

    /// Evaluate an expression in the page (promises are awaited); returns its JSON value.
    pub async fn eval(&self, expression: &str) -> Result<Value> {
        let r = self
            .call(
                "Runtime.evaluate",
                json!({"expression": expression, "awaitPromise": true, "returnByValue": true, "userGesture": true}),
            )
            .await?;
        if let Some(ex) = r.get("exceptionDetails") {
            let msg = ex["exception"]["description"]
                .as_str()
                .or_else(|| ex["text"].as_str())
                .unwrap_or("script error")
                .lines()
                .next()
                .unwrap_or("script error")
                .to_string();
            bail!("{msg}");
        }
        Ok(r["result"].get("value").cloned().unwrap_or(Value::Null))
    }

    /// Like `eval`, but with `Scope::Row` element lookups use the current list row when one is
    /// set (steps inside extractAll's forEach act on their own row).
    /// `Scope::Document` (a step's `scopeSelector: false`) uses the whole page.
    pub async fn eval_in(&self, scope: Scope, expression: &str) -> Result<Value> {
        match scope {
            Scope::Row => {
                self.eval(&expression.replace("document.querySelector(", ROOT_QUERY))
                    .await
            }
            Scope::Document => self.eval(expression).await,
        }
    }

    /// Wait until the document finished loading; expiry is a failure.
    pub async fn wait_load(&self, timeout: Duration) -> Result<()> {
        with_timeout("Page load", timeout, async {
            loop {
                match self.eval("document.readyState").await {
                    Ok(value) if value == "complete" => return Ok(()),
                    Ok(_) => {}
                    Err(error) if context_lost(&error) => {}
                    Err(error) => return Err(error),
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        })
        .await
        .map_err(|error| {
            let message = format!(
                "{error} (URL: {}, frame: {:?})",
                self.browser.observed_url(),
                self.target
            );
            error.context(message)
        })
    }

    /// Check once, preserving selector and browser errors for required operations.
    pub async fn element_exists(&self, selector: &str, scope: Scope) -> Result<bool> {
        let js = format!("!!{}", element_expr(selector, scope));
        Ok(self.eval_in(scope, &js).await? == Value::Bool(true))
    }

    pub async fn wait_selector(
        &self,
        selector: &str,
        scope: Scope,
        timeout: Duration,
    ) -> Result<()> {
        if timeout.is_zero() {
            bail!("Element {selector} timed out after 0 ms");
        }
        let mut missing_document: Option<Document<'a>> = None;
        let result = tokio::time::timeout(timeout, async {
            loop {
                // An earlier miss is not evidence that the frame remains available. Clear
                // it before resolving again, and pin each observation to its document so
                // removal during the polling sleep cannot become an auth-only element skip.
                missing_document = None;
                let lookup: Result<_> = async {
                    let document = Document {
                        browser: self.browser,
                        target: self.target.clone(),
                        timeout: self.timeout,
                        pinned: self.context().await?,
                    };
                    let exists = document.element_exists(selector, scope).await?;
                    Ok((document, exists))
                }
                .await;
                match lookup {
                    Ok((_, true)) => return Ok(()),
                    Ok((document, false)) => missing_document = Some(document),
                    Err(error) if context_lost(&error) => {}
                    Err(error) => return Err(error),
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        })
        .await;
        match result {
            Ok(result) => result,
            Err(_) if missing_document.as_ref().is_some_and(Document::is_current) => {
                Err(MissingTarget(selector.to_string()).into())
            }
            Err(_) => bail!(
                "Element {selector} in frame {:?} timed out after {} ms",
                self.target,
                timeout.as_millis()
            ),
        }
    }

    /// Wait until the element can be used: connected, visible, enabled (`Type`: writable too).
    ///
    /// `wait_selector` only proves presence; a disabled or hidden target would then be clicked
    /// while it does nothing. Expiry names the condition that was still unmet, and an element
    /// that never appeared stays `MissingTarget`, so the authentication skip is unchanged.
    pub async fn wait_actionable(
        &self,
        selector: &str,
        scope: Scope,
        timeout: Duration,
        need: Actionability,
    ) -> Result<()> {
        if timeout.is_zero() {
            bail!("Element {selector} timed out after 0 ms");
        }
        let script = actionability_script(&element_expr(selector, scope), need);
        let owner_script = self
            .target
            .owner_expression()
            .map(|owner| actionability_script(&owner, Actionability::Click));
        let mut missing_document: Option<Document<'a>> = None;
        let mut unmet: Option<&'static str> = None;
        let result = tokio::time::timeout(timeout, async {
            loop {
                // Pin each observation to its document, as wait_selector does: a frame that
                // changes during the sleep is re-resolved instead of reported as missing.
                missing_document = None;
                unmet = None;
                let lookup: Result<_> = async {
                    let document = Document {
                        browser: self.browser,
                        target: self.target.clone(),
                        timeout: self.timeout,
                        pinned: self.context().await?,
                    };
                    let mut state = document.eval_in(scope, &script).await?;
                    if state.as_str() == Some("ready") {
                        if let Some(script) = &owner_script {
                            // A child's styles and box do not reflect visibility:hidden on
                            // its iframe. Check the owner in the main page, also for OOPIFs.
                            state = self.browser.eval(script).await?;
                            if state.as_str() == Some("missing") || !document.is_current() {
                                // The owner changed during observation. Re-resolve it; this
                                // must never become an auth-only MissingTarget skip.
                                return Ok(None);
                            }
                        }
                    }
                    Ok(Some((document, state)))
                }
                .await;
                match lookup {
                    Ok(Some((_, state))) if state.as_str() == Some("ready") => return Ok(()),
                    Ok(Some((document, state))) => match unmet_condition(&state) {
                        Some(condition) => unmet = Some(condition),
                        None => missing_document = Some(document),
                    },
                    Ok(None) => {}
                    Err(error) if context_lost(&error) => {}
                    Err(error) => return Err(error),
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        })
        .await;
        match result {
            Ok(result) => result,
            Err(_) => {
                if let Some(condition) = unmet {
                    return Err(NotActionable {
                        selector: selector.to_string(),
                        condition,
                        timeout,
                    }
                    .into());
                }
                if missing_document.as_ref().is_some_and(Document::is_current) {
                    return Err(MissingTarget(selector.to_string()).into());
                }
                bail!(
                    "Element {selector} in frame {:?} timed out after {} ms",
                    self.target,
                    timeout.as_millis()
                )
            }
        }
    }

    /// Click an element: a trusted mouse click at its centre when `native`, else el.click().
    pub async fn click(&self, selector: &str, scope: Scope, native: bool) -> Result<()> {
        let pinned = self.pin().await?;
        let js = format!(
            "(() => {{ const el = {}; if (!el) return null; el.scrollIntoView({{block:'center'}}); const r = el.getBoundingClientRect(); {} return [r.x + r.width/2, r.y + r.height/2]; }})()",
            element_expr(selector, scope),
            if native { "" } else { "el.click();" }
        );
        let v = pinned.eval_in(scope, &js).await?;
        let pos = v
            .as_array()
            .ok_or_else(|| anyhow!("Element {selector} not found"))?;
        if native {
            let (x, y) = (
                pos[0].as_f64().unwrap_or(0.0),
                pos[1].as_f64().unwrap_or(0.0),
            );
            let (x, y) = pinned.viewport_point(x, y).await?;
            self.browser.mouse_click(x, y).await?;
        }
        Ok(())
    }

    /// Focus an element, clear it and type text into it like a person would.
    pub async fn type_into(&self, selector: &str, scope: Scope, text: &str) -> Result<()> {
        let pinned = self.pin().await?;
        let js = format!(
            "(() => {{ const el = document.querySelector({}); if (!el) return false; el.focus(); if ('value' in el) {{ const p = Object.getPrototypeOf(el); const d = Object.getOwnPropertyDescriptor(p, 'value'); d && d.set ? d.set.call(el, '') : (el.value=''); el.dispatchEvent(new Event('input', {{bubbles:true}})); }} return true; }})()",
            js_str(selector)
        );
        if pinned.eval_in(scope, &js).await? != Value::Bool(true) {
            bail!("Element {selector} not found");
        }
        self.browser.insert_text(text).await?;
        let _ = pinned
            .eval_in(scope, &format!(
                "(() => {{ const el = document.querySelector({}); el && el.dispatchEvent(new Event('change', {{bubbles:true}})); }})()",
                js_str(selector)
            ))
            .await;
        Ok(())
    }

    pub async fn wait_network_idle(&self, timeout: Duration) -> Result<()> {
        self.browser.wait_network_idle(timeout).await
    }
}

/// Only read-only polling may retry these transport errors. Actions are never replayed.
pub(crate) fn context_lost(error: &anyhow::Error) -> bool {
    let message = error.to_string();
    if !(message.starts_with("Runtime.evaluate:") || message.starts_with("DOM.describeNode:")) {
        return false;
    }
    [
        "Cannot find context with specified",
        "uniqueContextId not found",
        "Could not find object with given id",
        "Execution context was destroyed",
        "Session with given id not found",
        "Inspected target navigated or closed",
    ]
    .iter()
    .any(|needle| message.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn closing_a_tab_waits_for_the_target_to_disappear() -> Result<()> {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let conn = Arc::new(Conn {
            tx,
            next_id: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
            inflight: AtomicI64::new(0),
            last_network: Mutex::new(Instant::now()),
            navigation: Mutex::new(NavigationState::default()),
            pages: Mutex::new(vec![Page {
                target_id: "root".into(),
                session: "main".into(),
                main_frame: None,
                url: String::new(),
            }]),
            opened: Mutex::new(Vec::new()),
            opened_seq: AtomicU64::new(0),
            contexts: Mutex::new(Vec::new()),
            detached_sessions: Mutex::new(HashSet::new()),
            responses: Mutex::new(Vec::new()),
            requests: Mutex::new(HashMap::new()),
        });
        let mut child = tokio::process::Command::new("true").spawn()?;
        child.wait().await?;
        let browser = Browser {
            child,
            conn: conn.clone(),
            download_dir: PathBuf::new(),
        };
        let peer = tokio::spawn(async move {
            for (method, result) in [
                ("Target.closeTarget", json!({"success": true})),
                (
                    "Target.getTargets",
                    json!({"targetInfos": [{"targetId": "closing"}]}),
                ),
                ("Target.getTargets", json!({"targetInfos": []})),
            ] {
                let message = tokio::time::timeout(Duration::from_secs(1), rx.recv())
                    .await
                    .expect("tab cleanup must confirm target removal")
                    .expect("protocol connection remains open");
                let message: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
                assert_eq!(message["method"], method);
                if method == "Target.closeTarget" {
                    assert_eq!(message["params"]["targetId"], "closing");
                }
                let id = message["id"].as_u64().unwrap();
                let pending = conn.pending.lock().unwrap().remove(&id).unwrap();
                let _ = pending.tx.send(Ok(result));
            }
        });
        browser.close_tab("closing").await;
        peer.await?;
        Ok(())
    }

    #[tokio::test]
    async fn navigation_deadline_cancels_a_stalled_protocol_command() -> Result<()> {
        // A protocol peer that accepts the command but never replies. No renderer is needed.
        let (tx, mut rx) = mpsc::unbounded_channel();
        let conn = Arc::new(Conn {
            tx,
            next_id: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
            inflight: AtomicI64::new(0),
            last_network: Mutex::new(Instant::now()),
            navigation: Mutex::new(NavigationState::default()),
            pages: Mutex::new(vec![Page {
                target_id: "root".into(),
                session: "main".into(),
                main_frame: None,
                url: String::new(),
            }]),
            opened: Mutex::new(Vec::new()),
            opened_seq: AtomicU64::new(0),
            contexts: Mutex::new(Vec::new()),
            detached_sessions: Mutex::new(HashSet::new()),
            responses: Mutex::new(Vec::new()),
            requests: Mutex::new(HashMap::new()),
        });
        let mut child = tokio::process::Command::new("true").spawn()?;
        child.wait().await?;
        let browser = Browser {
            child,
            conn: conn.clone(),
            download_dir: PathBuf::new(),
        };
        let result = tokio::time::timeout(
            Duration::from_secs(12),
            browser.navigate("https://fixture.invalid/stalled"),
        )
        .await
        .expect("navigation command must not outlive its deadline");
        let error = result.expect_err("silent peer must time out");
        assert!(error.downcast_ref::<WaitTimeout>().is_some(), "{error}");
        assert!(
            error
                .to_string()
                .contains("https://fixture.invalid/stalled"),
            "{error}"
        );
        let Message::Text(request) = rx.try_recv()? else {
            panic!("expected command")
        };
        assert_eq!(
            serde_json::from_str::<Value>(&request)?["method"],
            "Page.navigate"
        );
        assert!(
            conn.pending.lock().unwrap().is_empty(),
            "cancellation must release the request"
        );
        Ok(())
    }

    #[tokio::test]
    async fn detaching_a_frame_releases_inflight_and_future_requests() -> Result<()> {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let conn = Arc::new(Conn {
            tx,
            next_id: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
            inflight: AtomicI64::new(0),
            last_network: Mutex::new(Instant::now()),
            navigation: Mutex::new(NavigationState::default()),
            pages: Mutex::new(Vec::new()),
            opened: Mutex::new(Vec::new()),
            opened_seq: AtomicU64::new(0),
            contexts: Mutex::new(Vec::new()),
            detached_sessions: Mutex::new(HashSet::new()),
            responses: Mutex::new(Vec::new()),
            requests: Mutex::new(HashMap::new()),
        });
        let sending = conn.clone();
        let request = tokio::spawn(async move {
            sending
                .send(
                    "Runtime.evaluate",
                    json!({"expression":"42"}),
                    Some("child"),
                )
                .await
        });
        // Observe the outstanding request; model a frame process disappearing without a reply.
        assert!(rx.recv().await.is_some());
        conn.detach_session("child");
        let error = tokio::time::timeout(Duration::from_millis(100), request)
            .await??
            .unwrap_err();
        assert!(context_lost(&error));
        assert!(conn.pending.lock().unwrap().is_empty());
        let error = conn
            .send("Runtime.evaluate", json!({}), Some("child"))
            .await
            .unwrap_err();
        assert!(context_lost(&error));
        assert!(conn.pending.lock().unwrap().is_empty());
        assert!(rx.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn opened_tabs_are_claimed_once_and_orphans_are_released() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let conn = Conn {
            tx,
            next_id: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
            inflight: AtomicI64::new(0),
            last_network: Mutex::new(Instant::now()),
            navigation: Mutex::new(NavigationState::default()),
            pages: Mutex::new(vec![Page {
                target_id: "root".into(),
                session: "s-root".into(),
                main_frame: None,
                url: String::new(),
            }]),
            opened: Mutex::new(Vec::new()),
            opened_seq: AtomicU64::new(0),
            contexts: Mutex::new(Vec::new()),
            detached_sessions: Mutex::new(HashSet::new()),
            responses: Mutex::new(Vec::new()),
            requests: Mutex::new(HashMap::new()),
        };
        let open = |target: &str, opener: &str| {
            let seq = conn.opened_seq.fetch_add(1, Ordering::SeqCst);
            conn.opened.lock().unwrap().push(OpenedPage {
                seq,
                target_id: target.into(),
                opener_id: opener.into(),
            });
        };
        open("early", "root");
        let marker = conn.opened_seq.load(Ordering::SeqCst);
        open("a", "root");
        open("b", "root");
        open("other", "elsewhere");
        // Oldest first, only the active page's, only since the marker, and only once.
        assert_eq!(conn.take_opened_pages(marker), ["a", "b"]);
        assert!(conn.take_opened_pages(marker).is_empty());
        assert_eq!(conn.take_opened_pages(0), ["early"]);
        assert_eq!(conn.unclaimed_children("elsewhere"), ["other"]);
        assert!(conn.opened.lock().unwrap().is_empty());

        // Detachment may arrive before target destruction. Forgetting the followed page
        // must release its unclaimed children on either event path.
        conn.pages.lock().unwrap().push(Page {
            target_id: "followed".into(),
            session: "s-followed".into(),
            main_frame: None,
            url: String::new(),
        });
        open("orphan", "followed");
        assert_eq!(
            conn.drop_page(|page| page.session == "s-followed"),
            Some(vec!["orphan".into()])
        );
        assert!(conn.opened.lock().unwrap().is_empty());
        assert_eq!(conn.drop_page(|page| page.target_id == "followed"), None);
    }

    #[test]
    fn pending_request_eviction_keeps_the_newest() {
        let mut requests = HashMap::new();
        for seq in 0..10u64 {
            requests.insert(
                (String::from("s"), seq.to_string()),
                PendingNetworkRequest {
                    seq,
                    method: "POST".into(),
                    ..Default::default()
                },
            );
        }
        evict_oldest_requests(&mut requests, 3);
        let mut kept: Vec<u64> = requests.values().map(|r| r.seq).collect();
        kept.sort_unstable();
        assert_eq!(kept, (3..10).collect::<Vec<_>>());
        assert_eq!(PendingNetworkRequest::default().method, "GET");
    }

    #[test]
    fn context_loss_retries_only_transport_failures() {
        for message in [
            "Runtime.evaluate: uniqueContextId not found",
            "DOM.describeNode: Could not find object with given id",
            "Runtime.evaluate: Execution context was destroyed",
        ] {
            assert!(context_lost(&anyhow!("{message}")));
        }
        assert!(!context_lost(&anyhow!("Error: uniqueContextId not found")));
        assert!(!context_lost(&anyhow!("SyntaxError: invalid selector")));
    }

    #[tokio::test]
    #[ignore = "requires headed Chromium; use Xvfb on Linux"]
    async fn visible_browser_preserves_native_browser_identity() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let display = std::env::var("DISPLAY").ok();
        let browser = Browser::launch(dir.path(), false, None, display.as_deref()).await?;
        let identity = browser
            .eval("({webdriver: navigator.webdriver, headless: navigator.userAgent.includes('Headless')})")
            .await?;
        browser.close().await;
        assert_eq!(identity, json!({"webdriver": false, "headless": false}));
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires Chromium; run explicitly in browser CI"]
    async fn passkey_requests_fail_without_waiting_for_native_dialogs() -> Result<()> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://localhost:{}", listener.local_addr()?.port());
        let router = axum::Router::new().route(
            "/",
            axum::routing::get(|| async {
                axum::response::Html("<h1>Sign in</h1><script>window.initialPasskeyCapability = PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable();</script>")
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let dir = tempfile::tempdir()?;
        let browser = Browser::launch(dir.path(), true, None, None).await?;
        browser.navigate(&url).await?;
        // A secure localhost origin exercises Chrome's real credential API. The page
        // races the request so an unattended native dialog is a bounded test failure.
        let request = r#"(async () => {
            const controller = new AbortController();
            try {
                return await Promise.race([
                    navigator.credentials.get({
                        publicKey: { challenge: new Uint8Array(32), timeout: 60000 },
                        signal: controller.signal
                    }).then(() => 'unexpected credential', error => error.name),
                    new Promise(resolve => setTimeout(() => resolve('still waiting for passkey'), 2000))
                ]);
            } finally { controller.abort(); }
        })()"#;
        let result = browser.eval(request).await?;
        let capabilities = browser
            .eval(
                r#"(async () => ({
            initial: await window.initialPasskeyCapability,
            conditional: await PublicKeyCredential.isConditionalMediationAvailable(),
            create: await navigator.credentials.create({publicKey: {
                challenge: new Uint8Array(32), rp: {name: 'Fixture'},
                user: {id: new Uint8Array([1]), name: 'user', displayName: 'User'},
                pubKeyCredParams: [{type: 'public-key', alg: -7}]
            }}).then(() => 'unexpected credential', error => error.name),
            password: (await navigator.credentials.create({password: {
                id: 'fixture-user', password: 'fixture-password'
            }})).type
        }))()"#,
            )
            .await?;
        // Followed tabs receive the same policy for their subsequent navigations.
        let tab = browser
            .call_browser("Target.createTarget", json!({"url": "about:blank"}))
            .await?;
        browser
            .follow_page(tab["targetId"].as_str().unwrap())
            .await?;
        browser.navigate(&url).await?;
        let tab_result = browser.eval(request).await?;
        browser.close().await;
        server.abort();
        assert_eq!(result, "NotAllowedError");
        assert_eq!(tab_result, "NotAllowedError");
        assert_eq!(
            capabilities,
            json!({
                "initial": false, "conditional": false,
                "create": "NotAllowedError", "password": "password"
            })
        );
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires Chromium; run explicitly in browser CI"]
    async fn cancelled_evaluations_release_pending_requests() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let browser = Browser::launch(dir.path(), true, None, None).await?;
        for _ in 0..3 {
            assert!(tokio::time::timeout(
                Duration::from_millis(80),
                browser.eval("new Promise(() => {})")
            )
            .await
            .is_err());
            assert!(browser.conn.pending.lock().unwrap().is_empty());
        }
        assert_eq!(browser.eval("42").await?, 42);
        browser.close().await;
        Ok(())
    }
}
