//! Runs a JSON website plugin: check sign-in, sign in (with autofill and one-time codes),
//! then follow the "Collect Invoices" steps and save every PDF they produce.
use crate::cdp::{
    context_lost, js_str, wildcard_match, with_timeout, Actionability, Browser,
    Document as BrowserDocument, FrameTarget, MissingTarget, Scope, WaitTimeout, USER_AGENT,
};
use crate::model::*;
use crate::runner::App;
use crate::template::{parse_amount, parse_date, render, render_value, value_to_text};
use crate::type_check::TypeCheck;
use anyhow::{anyhow, bail, Context as _, Result};
use base64::Engine;
use chrono::Utc;
use futures_util::future::BoxFuture;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

pub enum Flow {
    Continue,
    Stop(String),
}

/// What a plugin run is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goal {
    /// Sign in, load missing config choices, collect invoices.
    Collect,
    /// Stop once signed in ("Test sign-in").
    SignIn,
    /// Sign in and run "getConfigOptions" ("Load choices"), without collecting.
    LoadOptions,
}

/// The most choices kept for one config value.
pub const MAX_OPTIONS: usize = 500;
/// The longest value or label of a choice, in characters.
const MAX_OPTION_TEXT: usize = 1000;
/// How long an interactive run waits for the person to choose (as for signing in).
const CHOICE_WAIT: Duration = Duration::from_secs(24 * 3600);

/// State shared by all parts of one step list, including startAuth's separately timed last step.
struct StepListState {
    followed: Vec<String>,
    tabs_from: u64,
    navigation_before: Option<u64>,
}

impl StepListState {
    fn new(browser: &Browser) -> Self {
        Self {
            followed: Vec::new(),
            tabs_from: browser.page_marker(),
            navigation_before: None,
        }
    }
}

pub struct PluginRun {
    pub app: Arc<App>,
    pub integration: Integration,
    pub plugin: Value,
    pub browser: Arc<Browser>,
    pub run_id: String,
    pub found: usize,
    pub new: usize,
    seen_downloads: HashSet<String>,
    /// Choices found by "getConfigOptions" (exposeOption steps): config key and choice.
    pub options: Vec<(String, ConfigOption)>,
    /// Config keys a promptOptionSelection step already settled during this run.
    prompted: HashSet<String>,
    /// Config keys that reached MAX_OPTIONS choices (the rest are left out, logged once).
    capped: HashSet<String>,
    /// "getConfigOptions" is running: the only place option steps act.
    in_config_options: bool,
    /// A person can answer prompts (the run was started by hand).
    interactive: bool,
    last_fill: Arc<std::sync::Mutex<Option<Instant>>>,
    /// During checkAuth/startAuth a click whose element is missing is skipped.
    click_optional: bool,
    /// A navigation already observed by a wait cannot satisfy an enclosing wait again.
    consumed_navigation: u64,
    /// Steps follow a tab their page opens. Off during startAuth, where such tabs are sign-in
    /// windows that the person signing in uses.
    follow_new_tabs: bool,
}

/// Outcome of a whole plugin run.
pub struct Outcome {
    pub status: String,
    pub message: String,
    pub found: usize,
    pub new: usize,
}

/// Selectors the autofill looks for.
const USER_SEL: &[&str] = &[
    "input[autocomplete=username]",
    "input[type=email]",
    "input[id^=user]",
    "input[name^=user i]",
    "input[id*=username i]",
    "input[placeholder*=username i]",
    "input[placeholder*=email i]",
    "input[name*=email i]",
    "input[name*=login i]",
    "input[id*=email i]",
    "input[id*=login i]",
];
const PASS_SEL: &[&str] = &[
    "input[type=password]",
    "input[name^=pass]",
    "input[id*=password i]",
    "input[placeholder*=password i]",
];
const OTP_SEL: &[&str] = &[
    "input[autocomplete=one-time-code]",
    "input[id*=mfa i]",
    "input[id*=otp i]",
    "input[name^=mfa i]",
    "input[name=one-time-code]",
    "input[name=one-time-password]",
    "input[aria-label*=code i]",
    "input[placeholder*=code i]",
    "input[name*=code i]",
    "input[id*=factor i]",
    "input[name*=factor i]",
];
const SUBMIT_SEL: &[&str] = &[
    "button[type=submit]",
    "input[type=submit]",
    "button[id*=login i]",
    "button[id*=signin i]",
    "button[id*=sign-in i]",
    "button[name*=login i]",
    "form button",
];

/// Default step time limits (`timeout` on a step overrides them).
pub const STEP_TIMEOUT_MS: u64 = 15_000; // general default
pub const WAIT_ELEMENT_MS: u64 = 10_000; // waitForElement, waitForURL, click
pub const WAIT_NAVIGATION_MS: u64 = 10_000; // waitForNavigation
pub const WAIT_NETWORK_IDLE_MS: u64 = 30_000; // waitForNetworkIdle
pub const WAIT_CONDITION_MS: u64 = 15_000; // waitForCondition
pub const CONDITION_INTERVAL_MS: u64 = 500; // waitForCondition polling interval
pub const PDF_DOWNLOAD_MS: u64 = 15_000; // waitForPdfDownload
pub const AUTOFILL_IDLE_MS: u64 = 4_000; // username/password filling stops after this long without progress
pub const AUTOFILL_CAP_MS: u64 = 12_000; // username/password filling runs at most this long
/// Start date when none is set.
pub const DEFAULT_START_DATE: &str = "2010-01-01";
/// Currency when a document gives none.
pub const DEFAULT_CURRENCY: &str = "USD";
/// Unattended server runs can't wait for a person forever.
pub const UNATTENDED_SIGN_IN_MS: u64 = 90_000;

fn timeout_of(step: &Value, default_ms: u64) -> Duration {
    Duration::from_millis(
        step.get("timeout")
            .and_then(|t| t.as_u64())
            .unwrap_or(default_ms),
    )
}

fn frame_target_of(step: &Value, ctx: &Value) -> Result<FrameTarget> {
    match step.get("iframe") {
        None | Some(Value::Bool(false)) => Ok(FrameTarget::Main),
        Some(Value::Bool(true)) => Ok(FrameTarget::First),
        Some(Value::String(pattern)) => Ok(FrameTarget::SrcContains(render(pattern, ctx))),
        _ => bail!("iframe must be a boolean or string"),
    }
}

/// Where a step's selector is looked up inside an extractAll row: the row unless the step
/// says `scopeSelector: false`.
fn scope_of(step: &Value) -> Scope {
    if step.get("scopeSelector") == Some(&Value::Bool(false)) {
        Scope::Document
    } else {
        Scope::Row
    }
}

fn steps_of(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}

impl PluginRun {
    pub async fn start(
        app: Arc<App>,
        integration: Integration,
        plugin: Value,
        run_id: String,
    ) -> Result<PluginRun> {
        let ua = match plugin.get("userAgentOverride") {
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Bool(false)) => None,
            _ => Some(USER_AGENT.to_string()),
        };
        let profile = app.store.profile_dir(&integration.id);
        if integration.fresh_session {
            // "Fresh browser for every run": no cookies or sign-in from earlier runs.
            app.store
                .remove_profile(&integration.id)
                .await
                .context("Could not remove the data of the last browser")?;
        }
        let display = app.vnc.get().map(|v| v.display.clone());
        let browser = Arc::new(
            Browser::launch(
                &profile,
                app.headless && display.is_none(),
                ua,
                display.as_deref(),
            )
            .await?,
        );
        app.live
            .lock()
            .unwrap()
            .insert(integration.id.clone(), browser.clone());
        Ok(PluginRun {
            app,
            integration,
            plugin,
            browser,
            run_id,
            found: 0,
            new: 0,
            seen_downloads: HashSet::new(),
            options: vec![],
            prompted: HashSet::new(),
            capped: HashSet::new(),
            in_config_options: false,
            interactive: false,
            last_fill: Arc::new(std::sync::Mutex::new(None)),
            click_optional: false,
            consumed_navigation: 0,
            follow_new_tabs: true,
        })
    }

    fn log(&self, msg: impl Into<String>) {
        self.app.item_log(&self.integration.id, msg.into());
    }

    fn status(&self, status: &str) {
        self.app
            .item_update(&self.integration.id, |i| i.status = status.into());
    }

    fn base_ctx(&self) -> Value {
        let mut config = Map::new();
        if let Some(schema) = self.plugin.get("configSchema").and_then(|s| s.as_object()) {
            for (k, v) in schema {
                if let Some(d) = v.get("default") {
                    config.insert(k.clone(), d.clone());
                }
            }
        }
        for (k, v) in &self.integration.config {
            config.insert(k.clone(), v.clone());
        }
        let c = &self.integration.credentials;
        let org = self.app.store.org(&self.integration.org_id);
        let start = if org.skip_before.is_empty() {
            DEFAULT_START_DATE.to_string()
        } else {
            org.skip_before.clone()
        };
        let date_obj = |d: chrono::NaiveDate| {
            use chrono::Datelike;
            json!({"iso": format!("{}T00:00:00.000Z", d.format("%Y-%m-%d")), "year": d.year(), "month": d.month(), "day": d.day()})
        };
        let start_d = chrono::NaiveDate::parse_from_str(&start, "%Y-%m-%d")
            .unwrap_or_else(|_| chrono::NaiveDate::from_ymd_opt(2010, 1, 1).unwrap());
        json!({
            "startDate": date_obj(start_d),
            "currentDate": date_obj(Utc::now().date_naive()),
            "config": config,
            "credentials": {"username": c.username, "password": c.password},
            "integration": {"id": self.integration.id, "name": self.integration.name},
        })
    }

    /// The whole run. `interactive`: wait for the person to sign in (Collect view) and to choose
    /// between config values; otherwise only autofill is tried.
    pub async fn run(mut self, interactive: bool, goal: Goal) -> Outcome {
        self.interactive = interactive;
        let res = self.run_inner(interactive, goal).await;
        self.app.live.lock().unwrap().remove(&self.integration.id);
        let (found, new) = (self.found, self.new);
        if let Ok(b) = Arc::try_unwrap(self.browser) {
            b.close().await;
        }
        match res {
            Ok(Flow::Continue) => Outcome {
                status: "success".into(),
                message: String::new(),
                found,
                new,
            },
            Ok(Flow::Stop(m)) if m == "__needs_sign_in" => Outcome {
                status: "needs_sign_in".into(),
                message: "Needs sign-in".into(),
                found,
                new,
            },
            Ok(Flow::Stop(m)) if m == "__stopped" => Outcome {
                status: "stopped".into(),
                message: "Stopped".into(),
                found,
                new,
            },
            Ok(Flow::Stop(m)) if m.starts_with("__signed_in:") => Outcome {
                status: "signed_in".into(),
                message: m.trim_start_matches("__signed_in:").to_string(),
                found,
                new,
            },
            Ok(Flow::Stop(m)) if m.starts_with("__finished:") => Outcome {
                status: "finished".into(),
                message: m.trim_start_matches("__finished:").to_string(),
                found,
                new,
            },
            Ok(Flow::Stop(m)) if m.starts_with("__needs_choice:") => Outcome {
                status: "needs_choice".into(),
                message: m.trim_start_matches("__needs_choice:").to_string(),
                found,
                new,
            },
            Ok(Flow::Stop(m)) => Outcome {
                status: "stopped".into(),
                message: m,
                found,
                new,
            },
            Err(e) => Outcome {
                status: "failed".into(),
                message: e.to_string(),
                found,
                new,
            },
        }
    }

    async fn run_inner(&mut self, interactive: bool, goal: Goal) -> Result<Flow> {
        let sign_in_only = goal == Goal::SignIn;
        let mut ctx = self.base_ctx();
        self.status("checking");
        self.log("Checking sign-in");
        let check = steps_of(&self.plugin["checkAuth"]);
        let signed_in = !check.is_empty() && self.check_auth(&check, &mut ctx, true).await;
        if !signed_in {
            let has_creds = !self.integration.credentials.password.is_empty()
                || !self.integration.credentials.username.is_empty();
            if !interactive && !has_creds {
                self.log("Not signed in and no saved password; skipped");
                return Ok(Flow::Stop("__needs_sign_in".into()));
            }
            self.status("sign_in");
            self.log("Signing in");
            let filler = self.start_autofill();
            let start = steps_of(&self.plugin["startAuth"]);
            let started = Instant::now();
            self.click_optional = true;
            self.follow_new_tabs = false;
            // All steps but the last run normally; the last one has no time limit while a person
            // can sign in.
            let (head, last) = match start.split_last() {
                Some((l, h)) => (h.to_vec(), Some(l.clone())),
                None => (vec![], None),
            };
            let mut list = StepListState::new(&self.browser);
            if let Err(e) = self
                .run_steps_in_list(&head, &mut ctx, &mut list, last.as_ref())
                .await
            {
                self.log(format!("Sign-in steps: {e}"));
            }
            if let Some(mut last) = last {
                let limit = if interactive {
                    24 * 3600 * 1000
                } else {
                    UNATTENDED_SIGN_IN_MS
                };
                if last.get("timeout").is_some()
                    || matches!(
                        last["action"].as_str(),
                        Some(
                            "waitForElement"
                                | "waitForURL"
                                | "waitForCondition"
                                | "waitForNavigation"
                                | "click"
                        )
                    )
                {
                    last["timeout"] = json!(limit);
                }
                let (app, id) = (self.app.clone(), self.integration.id.clone());
                let confirmed = async move {
                    loop {
                        tokio::time::sleep(Duration::from_millis(500)).await;
                        if app.stopping() || app.take_signed_in_hint(&id) {
                            return;
                        }
                    }
                };
                let mut lctx = ctx.clone();
                let r = tokio::select! {
                    r = self.run_steps_in_list(std::slice::from_ref(&last), &mut lctx, &mut list, None) => Some(r),
                    _ = confirmed => None,
                };
                ctx = lctx;
                match r {
                    Some(Err(e)) => self.log(format!("Sign-in steps: {e}")),
                    None => self.log("You said you are signed in"),
                    _ => {}
                }
            }
            self.click_optional = false;
            self.follow_new_tabs = true;
            // The final sign-in step can end early (the person confirmed); a tab it followed
            // must not stay in use for the checks that follow.
            self.browser.close_followed_pages().await;
            let wait = if interactive {
                Duration::from_secs(24 * 3600)
            } else {
                Duration::from_millis(UNATTENDED_SIGN_IN_MS)
            };
            let left = wait
                .saturating_sub(started.elapsed())
                .max(Duration::from_secs(20));
            let ok = self.wait_for_sign_in(&check, &mut ctx, left).await;
            filler.abort();
            if !ok? {
                self.log("Sign-in did not finish in time");
                return Ok(Flow::Stop("__needs_sign_in".into()));
            }
            self.log("Signed in");
        } else {
            self.log("Already signed in");
        }
        if sign_in_only {
            self.status("collecting");
            let msg = if signed_in {
                "Sign-in works: already signed in"
            } else {
                "Sign-in works"
            };
            self.log(msg);
            return Ok(Flow::Stop(format!("__signed_in:{msg}")));
        }
        let has_options = !steps_of(&self.plugin["getConfigOptions"]).is_empty();
        if goal == Goal::LoadOptions && !has_options {
            return Ok(Flow::Stop(
                "__finished:This plugin has no choices to load".into(),
            ));
        }
        let missing = self.missing_option_keys(&ctx);
        if goal == Goal::LoadOptions || (has_options && !missing.is_empty()) {
            if goal == Goal::Collect {
                let titles: Vec<String> = missing.iter().map(|k| self.config_title(k)).collect();
                self.log(format!(
                    "Loading choices: {} {} no value yet",
                    titles.join(", "),
                    if titles.len() == 1 { "has" } else { "have" }
                ));
            }
            match self.load_config_options(&mut ctx).await? {
                Flow::Continue => {}
                stop => return Ok(stop),
            }
            if goal == Goal::LoadOptions {
                return Ok(Flow::Stop(format!("__finished:{}", self.options_summary())));
            }
        }
        self.status("collecting");
        self.log("Collecting invoices");
        let docs = steps_of(&self.plugin["getDocuments"]);
        let flow = self.run_steps(&docs, &mut ctx).await?;
        self.log(format!("Finished: {} found, {} new", self.found, self.new));
        Ok(flow)
    }

    /// Run the "Verify Authentication" steps; with `full` false, page-changing steps are left out
    /// so a sign-in in progress isn't interrupted.
    async fn check_auth(&mut self, steps: &[Value], ctx: &mut Value, full: bool) -> bool {
        let steps: Vec<Value> = if full {
            steps.to_vec()
        } else {
            steps
                .iter()
                .filter(|s| {
                    !matches!(
                        s["action"].as_str(),
                        Some("navigate") | Some("click") | Some("type")
                    )
                })
                .cloned()
                .collect()
        };
        if steps.is_empty() {
            return false;
        }
        let before = self.click_optional;
        self.click_optional = true;
        let r = matches!(self.run_steps(&steps, ctx).await, Ok(Flow::Continue));
        self.click_optional = before;
        r
    }

    /// The config field's title, else its key.
    fn config_title(&self, key: &str) -> String {
        self.plugin["configSchema"][key]["title"]
            .as_str()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or(key)
            .to_string()
    }

    /// Config keys "getConfigOptions" offers choices for that have no value (nor default).
    fn missing_option_keys(&self, ctx: &Value) -> Vec<String> {
        option_keys(&self.plugin["getConfigOptions"])
            .into_iter()
            .filter(|k| config_text(&ctx["config"][k]).is_none())
            .collect()
    }

    fn options_for(&self, key: &str) -> Vec<ConfigOption> {
        self.options
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, o)| o.clone())
            .collect()
    }

    /// Run "getConfigOptions", keep what it found on the integration, then settle every value
    /// it offers choices for that no promptOptionSelection step settled.
    async fn load_config_options(&mut self, ctx: &mut Value) -> Result<Flow> {
        self.status("options");
        self.log("Loading choices");
        self.options.clear();
        self.prompted.clear();
        self.capped.clear();
        let steps = steps_of(&self.plugin["getConfigOptions"]);
        self.in_config_options = true;
        let flow = self.run_steps(&steps, ctx).await;
        self.in_config_options = false;
        let flow = flow?;
        // Steps after a stop (a cancelled prompt, an unattended one) never ran: what they would
        // have found is unknown, so their earlier choices stay.
        self.save_options(matches!(flow, Flow::Continue));
        if let Flow::Stop(_) = flow {
            return Ok(flow);
        }
        for key in option_keys(&self.plugin["getConfigOptions"]) {
            if self.prompted.contains(&key) {
                continue;
            }
            match self.settle_choice(&key, ctx).await? {
                Flow::Continue => {}
                stop => return Ok(stop),
            }
        }
        Ok(Flow::Continue)
    }

    /// Keep the choices found on the integration, so its settings can offer them.
    /// `complete`: all of "getConfigOptions" ran, so a key without choices has none (saved as
    /// an empty list); otherwise only keys with choices so far are updated and the rest kept.
    fn save_options(&mut self, complete: bool) {
        let mut keys = option_keys(&self.plugin["getConfigOptions"]);
        keys.extend(self.options.iter().map(|(k, _)| k.clone()));
        let mut found = if complete {
            BTreeMap::new()
        } else {
            self.integration.config_options.clone()
        };
        for k in keys {
            let options = self.options_for(&k);
            if complete || !options.is_empty() {
                found.insert(k, options);
            }
        }
        let now = Utc::now();
        self.integration.config_options = found.clone();
        self.integration.config_options_at = Some(now);
        let id = self.integration.id.clone();
        self.app.store.update(|s| {
            if let Some(i) = s.integrations.iter_mut().find(|i| i.id == id) {
                i.config_options = found;
                i.config_options_at = Some(now);
            }
        });
    }

    /// What "Load choices" found, for the run's result.
    fn options_summary(&self) -> String {
        let keys = option_keys(&self.plugin["getConfigOptions"]);
        if keys.is_empty() {
            return "No choices found".into();
        }
        let parts: Vec<String> = keys
            .iter()
            .map(|k| {
                let title = self.config_title(k);
                match self.options_for(k).len() {
                    0 => format!("{title}: none found"),
                    1 => format!("{title}: 1 choice"),
                    n => format!("{title}: {n} choices"),
                }
            })
            .collect();
        format!("Choices loaded ({})", parts.join("; "))
    }

    /// Save a config value on the integration and for the rest of this run.
    fn set_config(&mut self, key: &str, value: &str, ctx: &mut Value) {
        if !ctx["config"].is_object() {
            ctx["config"] = json!({});
        }
        ctx["config"][key] = json!(value);
        self.integration.config.insert(key.into(), json!(value));
        let (id, key, value) = (
            self.integration.id.clone(),
            key.to_string(),
            value.to_string(),
        );
        self.app.store.update(|s| {
            if let Some(i) = s.integrations.iter_mut().find(|i| i.id == id) {
                i.config.insert(key, json!(value));
            }
        });
    }

    /// Make sure `key` has one of the choices found: keep a valid value, take the only choice,
    /// or ask the person (interactive runs) / stop and ask for it in the settings (unattended).
    async fn settle_choice(&mut self, key: &str, ctx: &mut Value) -> Result<Flow> {
        let options = self.options_for(key);
        let title = self.config_title(key);
        let current = config_text(&ctx["config"][key]);
        match decide_choice(current.as_deref(), &options, self.interactive) {
            Choice::Keep => Ok(Flow::Continue),
            Choice::Select(value) => {
                self.log(format!("Selected the only {title}: {}", options[0].label));
                self.set_config(key, &value, ctx);
                Ok(Flow::Continue)
            }
            Choice::Empty => {
                if self.plugin["configSchema"][key]["required"] == Value::Bool(true) {
                    self.log(format!("No choices found for {title}"));
                    return Ok(Flow::Stop(format!(
                        "__needs_choice:No choices found for {title}; enter it in the integration's Configuration"
                    )));
                }
                self.log(format!("No choices found for {title}"));
                Ok(Flow::Continue)
            }
            Choice::Unattended => {
                self.log(format!("{} choices found for {title}", options.len()));
                Ok(Flow::Stop(format!(
                    "__needs_choice:Choose a value for {title} in the integration's Configuration"
                )))
            }
            Choice::Ask => self.ask_choice(key, title, options, ctx).await,
        }
    }

    /// Show the choices to the person and wait for their answer.
    async fn ask_choice(
        &mut self,
        key: &str,
        title: String,
        options: Vec<ConfigOption>,
        ctx: &mut Value,
    ) -> Result<Flow> {
        let prompt = OptionPrompt {
            id: new_id(),
            config: key.into(),
            title: title.clone(),
            options: options.clone(),
        };
        let mut rx = self.app.ask_choice(&self.integration.id, prompt);
        self.log(format!("Waiting for you to choose a value for {title}"));
        let deadline = Instant::now() + CHOICE_WAIT;
        let answer = loop {
            tokio::select! {
                r = &mut rx => break r.ok().flatten(),
                _ = tokio::time::sleep(Duration::from_millis(500)) => {
                    if self.app.stopping() || Instant::now() >= deadline {
                        break None;
                    }
                }
            }
        };
        self.app.end_choice(&self.integration.id);
        self.status("options");
        match answer {
            Some(value) => {
                let label = options
                    .iter()
                    .find(|o| o.value == value)
                    .map(|o| o.label.clone())
                    .unwrap_or_else(|| value.clone());
                self.log(format!("You chose {label} for {title}"));
                self.set_config(key, &value, ctx);
                Ok(Flow::Continue)
            }
            None if self.app.stopping() => Ok(Flow::Stop("__stopped".into())),
            None => Ok(Flow::Stop(format!("No value chosen for {title}"))),
        }
    }

    /// Fill saved credentials briefly, then keep watching for a second factor until sign-in ends.
    fn start_autofill(&self) -> tokio::task::JoinHandle<()> {
        let (browser, plugin, creds, app, id) = (
            self.browser.clone(),
            self.plugin.clone(),
            self.integration.credentials.clone(),
            self.app.clone(),
            self.integration.id.clone(),
        );
        let last = self.last_fill.clone();
        tokio::spawn(async move {
            if creds.username.is_empty() && creds.password.is_empty() && creds.otp_secret.is_empty()
            {
                return;
            }
            // Limit password retries, but a second-factor page may appear much later.
            // The caller aborts this task when sign-in finishes or times out.
            let otp_creds = Credentials {
                otp_secret: creds.otp_secret.clone(),
                ..Credentials::default()
            };
            let start = Instant::now();
            let mut progress = Instant::now();
            while !app.stopping() {
                tokio::time::sleep(Duration::from_millis(400)).await;
                let initial = progress.elapsed() < Duration::from_millis(AUTOFILL_IDLE_MS)
                    && start.elapsed() < Duration::from_millis(AUTOFILL_CAP_MS);
                if !initial && otp_creds.otp_secret.is_empty() {
                    break;
                }
                let active_creds = if initial { &creds } else { &otp_creds };
                if let Ok(filled) = autofill(&browser, &plugin, active_creds).await {
                    if !filled.is_empty() {
                        if initial {
                            progress = Instant::now();
                        }
                        *last.lock().unwrap() = Some(Instant::now());
                        app.item_log(&id, format!("Filled in {}", filled.join(", ")));
                    }
                }
            }
        })
    }

    async fn wait_for_sign_in(
        &mut self,
        check: &[Value],
        ctx: &mut Value,
        wait: Duration,
    ) -> Result<bool> {
        let start = Instant::now();
        let mut checked_fill: Option<Instant> = None;
        let mut last_full = Instant::now();
        while start.elapsed() < wait {
            if self.app.stopping() {
                return Ok(false);
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
            if self.check_auth(check, ctx, false).await {
                return Ok(true);
            }
            let requested = self.app.take_signed_in_hint(&self.integration.id);
            let last_fill = *self.last_fill.lock().unwrap();
            let after_submit = last_fill
                .map(|t| t.elapsed() > Duration::from_secs(6) && checked_fill != Some(t))
                .unwrap_or(false);
            if after_submit {
                checked_fill = last_fill;
            }
            if requested
                || after_submit
                || (!self.app.has_viewer(&self.integration.id)
                    && last_full.elapsed() > Duration::from_secs(30))
            {
                last_full = Instant::now();
                if self.check_auth(check, ctx, true).await {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    pub fn run_steps<'a>(
        &'a mut self,
        steps: &'a [Value],
        ctx: &'a mut Value,
    ) -> BoxFuture<'a, Result<Flow>> {
        Box::pin(async move {
            let mut list = StepListState::new(&self.browser);
            let result = self.run_steps_in_list(steps, ctx, &mut list, None).await;
            for tab in list.followed.iter().rev() {
                self.browser.close_page(tab).await;
            }
            if !list.followed.is_empty() {
                self.log("Done with the new tab; back on the page that opened it");
            }
            result
        })
    }

    /// Run part of a list without ending its tab ownership. `next` arms a navigation wait
    /// across startAuth's head/last split; nested lists still own and close their own tabs.
    fn run_steps_in_list<'a>(
        &'a mut self,
        steps: &'a [Value],
        ctx: &'a mut Value,
        list: &'a mut StepListState,
        next: Option<&'a Value>,
    ) -> BoxFuture<'a, Result<Flow>> {
        Box::pin(async move {
            for (index, step) in steps.iter().enumerate() {
                if self.app.stopping() {
                    return Ok(Flow::Stop("__stopped".into()));
                }
                // Arm the following wait before its trigger can navigate, including during
                // a click's settling delay. Nested lists cannot consume this marker.
                let next_navigation_before = if step["action"] != "waitForNavigation"
                    && steps
                        .get(index + 1)
                        .or(next)
                        .is_some_and(|next| next["action"] == "waitForNavigation")
                {
                    Some(self.browser.navigation_marker())
                } else {
                    None
                };
                match self
                    .run_step(step, ctx, list.navigation_before.take())
                    .await?
                {
                    Flow::Continue => {}
                    stop => return Ok(stop),
                }
                if let Some(tab) = self.follow_new_tab(step, list.tabs_from).await {
                    list.followed.push(tab);
                }
                list.navigation_before = next_navigation_before;
            }
            Ok(Flow::Continue)
        })
    }

    /// After a step: when it opened a tab, the following steps act on that tab (the newest,
    /// if it opened several). Returns the tab followed.
    async fn follow_new_tab(&mut self, step: &Value, tabs_from: u64) -> Option<String> {
        // Claimed even when not followed, so an enclosing list never follows them later.
        let mut tabs = self.browser.take_opened_pages(tabs_from);
        let tab = tabs.pop()?;
        if step["newTab"] == "ignore" {
            return None;
        }
        if !self.follow_new_tabs && step["newTab"] != "follow" {
            self.log("The step opened a new tab; it is left to the person signing in");
            return None;
        }
        // Only the newest is used; the others could never be reached, so they are closed.
        for extra in &tabs {
            self.browser.close_tab(extra).await;
        }
        if !tabs.is_empty() {
            self.log(format!(
                "The step opened {} tabs; the newest is used and the others are closed",
                tabs.len() + 1
            ));
        }
        match self.browser.follow_page(&tab).await {
            Ok(()) => {
                self.log("The step opened a new tab; the next steps use it");
                Some(tab)
            }
            Err(e) => {
                self.log(format!("Could not use the new tab: {e}"));
                None
            }
        }
    }

    async fn run_step(
        &mut self,
        step: &Value,
        ctx: &mut Value,
        navigation_before: Option<u64>,
    ) -> Result<Flow> {
        let action = step["action"].as_str().unwrap_or("");
        // Composite steps time their own evaluations; their child workflows have separate budgets.
        let default = match action {
            "waitForElement" | "waitForURL" => Some(WAIT_ELEMENT_MS),
            "waitForNavigation" => Some(WAIT_NAVIGATION_MS),
            "waitForNetworkIdle" => Some(WAIT_NETWORK_IDLE_MS),
            "waitForCondition" => Some(WAIT_CONDITION_MS),
            "runJs" | "dropdownSelect" | "extract" | "extractNetworkResponse" | "downloadPdf" => {
                Some(STEP_TIMEOUT_MS)
            }
            "waitForPdfDownload" => Some(PDF_DOWNLOAD_MS),
            _ => None,
        };
        let label = if matches!(
            step.get("iframe"),
            Some(Value::Bool(true) | Value::String(_))
        ) {
            format!("{action} in iframe {}", step["iframe"])
        } else {
            action.to_owned()
        };
        let result = match default {
            Some(default) => {
                with_timeout(
                    &label,
                    timeout_of(step, default),
                    self.run_step_inner(step, ctx, navigation_before),
                )
                .await
            }
            None => self.run_step_inner(step, ctx, navigation_before).await,
        };
        let result = result.map_err(|error| {
            if matches!(action, "waitForNavigation" | "waitForNetworkIdle") {
                let message = format!(
                    "{error} (URL: {}; waiting for {})",
                    self.browser.observed_url(),
                    if action == "waitForNavigation" {
                        "navigation and page load"
                    } else {
                        "network idle"
                    }
                );
                error.context(message)
            } else if label != action {
                // Composite steps have their own deadlines, which may expire before
                // frame lookup does. Preserve the target regardless of which timer wins.
                let message = format!("{label}: {error}");
                error.context(message)
            } else {
                error
            }
        });
        let optional = step["optional"] == Value::Bool(true)
            && matches!(
                step["action"].as_str(),
                Some(
                    "runJs"
                        | "click"
                        | "type"
                        | "waitForElement"
                        | "waitForNavigation"
                        | "waitForNetworkIdle"
                )
            );
        match result {
            Err(error) if optional => {
                self.log(format!(
                    "Optional {} failed; skipped: {error}",
                    step["action"].as_str().unwrap_or("step")
                ));
                Ok(Flow::Continue)
            }
            other => other,
        }
    }

    async fn run_step_inner(
        &mut self,
        step: &Value,
        ctx: &mut Value,
        navigation_before: Option<u64>,
    ) -> Result<Flow> {
        let action = step["action"].as_str().unwrap_or("");
        let b = self.browser.clone();
        let s = |k: &str| {
            step.get(k)
                .map(|v| render(&value_to_text(v), ctx))
                .unwrap_or_default()
        };
        let scope = scope_of(step);
        let frame = b.document(
            frame_target_of(step, ctx)?,
            timeout_of(
                step,
                if matches!(action, "click" | "waitForElement") {
                    WAIT_ELEMENT_MS
                } else {
                    STEP_TIMEOUT_MS
                },
            ),
        );
        match action {
            "navigate" => {
                let url = s("url");
                check_address(&url)?;
                b.navigate(&url).await?;
                // Waits for the network to go quiet unless waitForNetworkIdle is false.
                if step["waitForNetworkIdle"] != Value::Bool(false) {
                    self.settle_network_idle(
                        &b.main_document(),
                        Duration::from_millis(WAIT_NETWORK_IDLE_MS),
                    )
                    .await?;
                }
            }
            "waitForElement" => {
                frame
                    .wait_selector(&s("selector"), scope, timeout_of(step, WAIT_ELEMENT_MS))
                    .await?
            }
            "checkElementExists" => {
                // A single look, no waiting.
                if !b.exists(&s("selector"), scope).await {
                    bail!("Element {} not found", s("selector"));
                }
            }
            "checkURL" => {
                let want = s("url");
                let cur = b.url().await;
                if !url_matches(&want, &cur) {
                    bail!("Page is {cur}, not {want}");
                }
            }
            "waitForURL" => {
                let want = s("url");
                let t = timeout_of(step, WAIT_ELEMENT_MS);
                let start = Instant::now();
                while !url_matches(&want, &b.url().await) {
                    if start.elapsed() > t {
                        bail!("The page did not reach {want}");
                    }
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
            }
            "click" => {
                let sel = s("selector");
                let started = Instant::now();
                let budget = timeout_of(step, WAIT_ELEMENT_MS);
                // A target that exists but stays disabled or hidden would be clicked while it
                // does nothing, so wait until it can be clicked. `force` keeps the old
                // existence wait for a target a plugin knows to be clickable while hidden.
                let ready = if step["force"] == Value::Bool(true) {
                    frame.wait_selector(&sel, scope, budget).await
                } else {
                    frame
                        .wait_actionable(&sel, scope, budget, Actionability::Click)
                        .await
                };
                if let Err(e) = ready {
                    if self.click_optional
                        && step.get("optional").is_none()
                        && e.is::<MissingTarget>()
                    {
                        self.log(format!("Click target {sel} not there; skipped"));
                        return Ok(Flow::Continue);
                    }
                    return Err(e);
                }
                with_timeout("click", budget.saturating_sub(started.elapsed()), async {
                    frame
                        .click(&sel, scope, step["native"] == Value::Bool(true))
                        .await?;
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    Ok(())
                })
                .await?;
            }
            "type" => {
                let sel = s("selector");
                let started = Instant::now();
                let budget = timeout_of(step, STEP_TIMEOUT_MS);
                // The wait has its own deadline. A second one around the step could expire
                // first and hide which condition was not met.
                if step["force"] == Value::Bool(true) {
                    frame.wait_selector(&sel, scope, budget).await?;
                } else {
                    frame
                        .wait_actionable(&sel, scope, budget, Actionability::Type)
                        .await?;
                }
                tokio::time::timeout(
                    budget.saturating_sub(started.elapsed()),
                    frame.type_into(&sel, scope, &s("value")),
                )
                .await
                .map_err(|_| anyhow!("type timed out after {} ms", budget.as_millis()))??;
            }
            "dropdownSelect" => {
                let sel = s("selector");
                frame
                    .wait_selector(&sel, scope, timeout_of(step, STEP_TIMEOUT_MS))
                    .await?;
                let js = format!(
                    "(() => {{ const el = document.querySelector({}); const v = {}; const o = [...el.options].find(o => o.value === v || o.text.trim() === v); if (!o) return false; el.value = o.value; el.dispatchEvent(new Event('input', {{bubbles:true}})); el.dispatchEvent(new Event('change', {{bubbles:true}})); return true; }})()",
                    js_str(&sel),
                    js_str(&s("value"))
                );
                if frame.eval_in(scope, &js).await? != Value::Bool(true) {
                    bail!("Option {} not found in {sel}", s("value"));
                }
            }
            "runJs" => {
                eval_document_script(&frame, &s("script"), None).await?;
            }
            "sleep" => {
                let ms = step
                    .get("duration")
                    .and_then(|d| d.as_u64())
                    .unwrap_or(1000);
                tokio::time::sleep(Duration::from_millis(ms)).await;
            }
            "waitForNavigation" => {
                let before = navigation_before
                    .unwrap_or_else(|| b.navigation_marker())
                    .max(self.consumed_navigation);
                while b.navigation_marker() == before {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                self.consumed_navigation = b.navigation_marker();
                // The enclosing step deadline covers both navigation and loading.
                b.wait_load(timeout_of(step, WAIT_NAVIGATION_MS)).await?;
            }
            "waitForNetworkIdle" => {
                b.wait_network_idle(timeout_of(step, WAIT_NETWORK_IDLE_MS))
                    .await?
            }
            "waitForCondition" => {
                let script = s("script");
                let t = timeout_of(step, WAIT_CONDITION_MS);
                let interval = step
                    .get("interval")
                    .and_then(|d| d.as_u64())
                    .unwrap_or(CONDITION_INTERVAL_MS);
                let start = Instant::now();
                loop {
                    if truthy(&eval_script(&b, &script, None).await.unwrap_or(Value::Null)) {
                        break;
                    }
                    if start.elapsed() > t {
                        bail!("Condition was not met in time");
                    }
                    tokio::time::sleep(Duration::from_millis(interval)).await;
                }
            }
            "stop" => return Ok(Flow::Stop(s("message"))),
            "if" => {
                let cond = with_timeout("if", timeout_of(step, STEP_TIMEOUT_MS), async {
                    if let Some(sel) = step.get("selector") {
                        b.element_exists(&render(&value_to_text(sel), ctx), scope)
                            .await
                    } else {
                        Ok(truthy(&eval_script(&b, &s("script"), None).await?))
                    }
                })
                .await?;
                let branch = if cond {
                    steps_of(&step["then"])
                } else {
                    steps_of(&step["else"])
                };
                return self.run_steps(&branch, ctx).await;
            }
            "extract" => {
                let var = step
                    .get("variable")
                    .and_then(|v| v.as_str())
                    .unwrap_or("item")
                    .to_string();
                let value = self.extract_one(step, ctx).await?;
                ctx[var] = value;
            }
            "extractAll" => return self.extract_all(step, ctx).await,
            "extractNetworkResponse" => {
                let var = step
                    .get("variable")
                    .and_then(|v| v.as_str())
                    .unwrap_or("item")
                    .to_string();
                let pattern = s("url");
                let find = step
                    .get("findResponse")
                    .and_then(Value::as_str)
                    .map(|f| render(f, ctx));
                let t = timeout_of(step, STEP_TIMEOUT_MS);
                // Give up just before the step's own timeout so this error, which names the URL
                // and selector, is the one reported.
                let deadline = Instant::now() + t.saturating_sub(NETWORK_POLL_MARGIN);
                let mut search = ResponseSearch::default();
                let body = loop {
                    let found = match &find {
                        None => b.response_body(&pattern).await,
                        Some(find) => search.find(&b, &pattern, find).await?,
                    };
                    if let Some(body) = found {
                        break body;
                    }
                    let now = Instant::now();
                    if now >= deadline {
                        match &find {
                            None => bail!("No response from {pattern}"),
                            Some(find) => {
                                bail!("No response from {pattern} matched findResponse {find}")
                            }
                        }
                    }
                    tokio::time::sleep(NETWORK_POLL.min(deadline - now)).await;
                };
                let mut v: Value = serde_json::from_str(&body).unwrap_or(Value::String(body));
                if let Some(tr) = step.get("transform").and_then(|t| t.as_str()) {
                    v = b.eval(&format!("({})({})", render(tr, ctx), v)).await?;
                }
                ctx[var] = v;
            }
            "downloadPdf" => {
                let Some(info) = self.doc_info(step, ctx)? else {
                    return Ok(Flow::Continue);
                };
                let url = s("url");
                let headers =
                    render_value(&step.get("headers").cloned().unwrap_or(Value::Null), ctx);
                let pdf = self.download(&url, &headers).await?;
                self.save(info, pdf, ctx);
            }
            "downloadBase64Pdf" => {
                let Some(info) = self.doc_info(step, ctx)? else {
                    return Ok(Flow::Continue);
                };
                let raw = s("base64");
                let raw = raw.split(',').next_back().unwrap_or("").trim().to_string();
                let pdf = base64::engine::general_purpose::STANDARD.decode(raw)?;
                self.save(info, pdf, ctx);
            }
            "printPdf" => {
                let Some(info) = self.doc_info(step, ctx)? else {
                    return Ok(Flow::Continue);
                };
                b.wait_load(Duration::from_secs(15)).await?;
                let pdf = b.print_pdf().await?;
                self.save(info, pdf, ctx);
            }
            "waitForPdfDownload" => {
                let Some(info) = self.doc_info(step, ctx)? else {
                    return Ok(Flow::Continue);
                };
                let pdf = self
                    .wait_download(timeout_of(step, PDF_DOWNLOAD_MS))
                    .await?;
                self.save(info, pdf, ctx);
            }
            "runSnippet" => {
                let name = step["snippet"].as_str().unwrap_or_default();
                let steps = step
                    .get("steps")
                    .or_else(|| SNIPPETS.get(name))
                    .and_then(Value::as_array)
                    .ok_or_else(|| anyhow!("Unknown snippet \"{name}\""))?;
                let mut snippet_ctx = ctx.clone();
                snippet_ctx["args"] = render_value(&step["args"], ctx);
                if name == "getInvoiceFromStripeUrl" && step.get("steps").is_none() {
                    if let Some(mut url) = snippet_ctx["args"]["url"]
                        .as_str()
                        .and_then(|url| reqwest::Url::parse(url).ok())
                    {
                        if url.host_str() == Some("pay.stripe.com")
                            && url.path().starts_with("/invoice/")
                        {
                            if let Some(path) = url.path().strip_suffix("/pdf").map(str::to_owned) {
                                url.set_path(&path);
                                snippet_ctx["args"]["url"] = json!(url.as_str());
                            }
                        }
                    }
                }
                return self.run_steps(steps, &mut snippet_ctx).await;
            }
            "exposeOption" | "promptOptionSelection" if !self.in_config_options => {
                // A stored plugin from before validation required getConfigOptions.
                self.log(format!("{action} only works in getConfigOptions; skipped"));
            }
            "exposeOption" => {
                let key = s("config");
                let option = render_value(&step.get("option").cloned().unwrap_or(Value::Null), ctx);
                match normalize_option(&option) {
                    Ok(option) => {
                        if self
                            .options
                            .iter()
                            .any(|(k, o)| *k == key && o.value == option.value)
                        {
                            // The same choice twice: keep the first.
                        } else if self.options.iter().filter(|(k, _)| *k == key).count()
                            >= MAX_OPTIONS
                        {
                            if self.capped.insert(key.clone()) {
                                self.log(format!(
                                    "Only the first {MAX_OPTIONS} choices for \"{key}\" are kept"
                                ));
                            }
                        } else {
                            self.options.push((key, option));
                        }
                    }
                    Err(e) => self.log(format!("A choice for \"{key}\" was left out: {e}")),
                }
            }
            "promptOptionSelection" => {
                let key = s("config");
                self.prompted.insert(key.clone());
                self.save_options(false);
                return self.settle_choice(&key, ctx).await;
            }
            "" => bail!("A step has no action"),
            other => bail!("Unknown step \"{other}\""),
        }
        Ok(Flow::Continue)
    }

    /// One value from the page: a script's result, an element's text/attribute, or several fields.
    async fn extract_one(&self, step: &Value, ctx: &Value) -> Result<Value> {
        let b = self.browser.document(
            frame_target_of(step, ctx)?,
            timeout_of(step, STEP_TIMEOUT_MS),
        );
        let root = scope_of(step).root_expr();
        if let Some(script) = step.get("script").and_then(|s| s.as_str()) {
            let mut v = eval_document_script(&b, &render(script, ctx), None).await?;
            if let Some(tr) = step.get("transform").and_then(|t| t.as_str()) {
                v = b.eval(&format!("({})({})", render(tr, ctx), v)).await?;
            }
            return Ok(v);
        }
        if let Some(fields) = step.get("fields") {
            let fields = render_value(fields, ctx);
            let js = format!(
                "(() => {{ {} return __fields({root}); }})()",
                fields_js(&fields)
            );
            return b.eval(&js).await;
        }
        let sel = render(
            step.get("selector").and_then(|s| s.as_str()).unwrap_or(""),
            ctx,
        );
        let spec = json!({"value": {"selector": sel, "attribute": step.get("attribute"), "transform": step.get("transform")}});
        let js = format!(
            "(() => {{ {} return __fields({root}).value; }})()",
            fields_js(&spec)
        );
        b.eval(&js).await
    }

    async fn extract_all(&mut self, step: &Value, ctx: &mut Value) -> Result<Flow> {
        let browser = self.browser.clone();
        let b = browser.document(
            frame_target_of(step, ctx)?,
            timeout_of(step, STEP_TIMEOUT_MS),
        );
        let mut items: Vec<Value> = Vec::new();
        let mut row_selector: Option<String> = None;
        let mut pages = 0;
        let transform = step
            .get("transform")
            .and_then(|t| t.as_str())
            .map(|t| render(t, ctx));
        let pagination = step.get("pagination").cloned().unwrap_or(Value::Null);
        let deferred = pagination["behavior"] == "paginateThenProcess";
        let mut total = 0;
        if let Some(script) = step.get("script").and_then(|s| s.as_str()) {
            let script = render(script, ctx);
            let mut prev = Value::Null;
            for _page in 0..100 {
                let (data, page_items) =
                    with_timeout("extractAll", timeout_of(step, STEP_TIMEOUT_MS), async {
                        let data = eval_document_script(&b, &script, Some(&prev)).await?;
                        let page_items = match &transform {
                            Some(t) => b.eval(&format!("({t})({data})")).await?,
                            None => data.clone(),
                        };
                        Ok((data, page_items))
                    })
                    .await?;
                let page_items = match page_items {
                    Value::Array(a) => a,
                    Value::Null => Vec::new(),
                    other => vec![other],
                };
                total += page_items.len();
                items.extend(page_items);
                if !deferred {
                    match self
                        .process_extracted_items(&b, step, std::mem::take(&mut items), None, ctx)
                        .await?
                    {
                        Flow::Continue => {}
                        stop => return Ok(stop),
                    }
                }
                let more = match pagination.get("script").and_then(|s| s.as_str()) {
                    Some(p) => truthy(
                        &with_timeout(
                            "extractAll pagination",
                            timeout_of(step, STEP_TIMEOUT_MS),
                            b.eval(&format!("({})({})", render(p, ctx), data)),
                        )
                        .await?,
                    ),
                    None => false,
                };
                if !more {
                    break;
                }
                Self::wait_pagination_selector(&b, step, &pagination, ctx).await?;
                prev = data;
            }
        } else {
            let sel = render(
                step.get("selector").and_then(|s| s.as_str()).unwrap_or(""),
                ctx,
            );
            if sel.is_empty() {
                bail!("extractAll needs a selector or a script");
            }
            let fields = render_value(&step.get("fields").cloned().unwrap_or(Value::Null), ctx);
            let mut last_page: Option<Value> = None;
            row_selector = Some(sel.clone());
            for _page in 0..50 {
                pages += 1;
                let js = format!(
                    "(() => {{ {} return [...document.querySelectorAll({})].map(el => {}); }})()",
                    fields_js(if fields.is_object() {
                        &fields
                    } else {
                        &Value::Null
                    }),
                    js_str(&sel),
                    if fields.is_object() {
                        "__fields(el)"
                    } else {
                        "(el.innerText || el.textContent || '').trim()"
                    }
                );
                let (page, page_items) =
                    with_timeout("extractAll", timeout_of(step, STEP_TIMEOUT_MS), async {
                        let page = b.eval(&js).await?;
                        let page_items = match &transform {
                            Some(t) => b.eval(&format!("({t})({page})")).await?,
                            None => page.clone(),
                        };
                        Ok((page, page_items))
                    })
                    .await?;
                if last_page.as_ref() == Some(&page) {
                    break;
                }
                if let Value::Array(a) = page_items {
                    total += a.len();
                    if deferred {
                        items.extend(a);
                    } else {
                        let scoped = if transform.is_none() {
                            Some(sel.as_str())
                        } else {
                            None
                        };
                        match self
                            .process_extracted_items(&b, step, a, scoped, ctx)
                            .await?
                        {
                            Flow::Continue => {}
                            stop => return Ok(stop),
                        }
                    }
                }
                last_page = Some(page);
                let next = pagination
                    .get("selector")
                    .and_then(|s| s.as_str())
                    .map(|s| render(s, ctx));
                let Some(next) = next else { break };
                // Lookup, clicking, and settling share the page's explicit budget.
                // A failed lookup is not evidence that pagination has finished.
                let advanced = with_timeout("extractAll pagination", timeout_of(step, STEP_TIMEOUT_MS), async {
                    let can = b.eval(&format!(
                        "(() => {{ const el = document.querySelector({}); return !!el && !el.disabled && el.getAttribute('aria-disabled') !== 'true' && el.offsetParent !== null; }})()",
                        js_str(&next)
                    )).await?;
                    if can != Value::Bool(true) {
                        return Ok(false);
                    }
                    // Same root as the lookup above: the whole page, even inside an outer row.
                    b.click(&next, Scope::Document, false).await?;
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    Ok(true)
                }).await?;
                if !advanced {
                    break;
                }
                Self::wait_pagination_selector(&b, step, &pagination, ctx).await?;
                if let Some(cond) = pagination.get("waitForCondition").and_then(|s| s.as_str()) {
                    with_timeout(
                        "extractAll pagination condition",
                        timeout_of(step, WAIT_ELEMENT_MS),
                        async {
                            loop {
                                if truthy(
                                    &eval_document_script(&b, &render(cond, ctx), None).await?,
                                ) {
                                    return Ok(());
                                }
                                tokio::time::sleep(Duration::from_millis(300)).await;
                            }
                        },
                    )
                    .await?;
                } else if pagination
                    .get("waitForSelector")
                    .and_then(Value::as_str)
                    .is_none()
                {
                    b.wait_load(Duration::from_secs(15)).await?;
                    self.settle_network_idle(&b, Duration::from_secs(10))
                        .await?;
                }
            }
        }
        self.log(format!("Found {total} item(s)"));
        // Steps inside forEach act on their own row element when the
        // rows are all on the current page and weren't reshaped by a transform.
        let scoped = row_selector.filter(|_| pages == 1 && transform.is_none());
        if deferred {
            self.process_extracted_items(&b, step, items, scoped.as_deref(), ctx)
                .await
        } else {
            Ok(Flow::Continue)
        }
    }

    /// Implicit idle settling is a compatibility heuristic, not a required readiness check.
    async fn settle_network_idle(
        &self,
        document: &BrowserDocument<'_>,
        timeout: Duration,
    ) -> Result<()> {
        match document.wait_network_idle(timeout).await {
            Err(error) if error.downcast_ref::<WaitTimeout>().is_some() => {
                self.log(format!(
                    "Warning: {error}; continuing after automatic network-idle wait"
                ));
                Ok(())
            }
            result => result,
        }
    }

    /// Wait only after advancing; a terminal next control must never start a readiness wait.
    async fn wait_pagination_selector(
        b: &BrowserDocument<'_>,
        step: &Value,
        pagination: &Value,
        ctx: &Value,
    ) -> Result<()> {
        if let Some(selector) = pagination.get("waitForSelector").and_then(Value::as_str) {
            b.wait_selector(
                &render(selector, ctx),
                Scope::Document,
                timeout_of(step, WAIT_ELEMENT_MS),
            )
            .await
            .map_err(|error| anyhow!("extractAll pagination selector: {error}"))?;
        }
        Ok(())
    }

    /// Process one live page or a deferred collection, restoring the enclosing loop on every exit.
    async fn process_extracted_items(
        &mut self,
        b: &BrowserDocument<'_>,
        step: &Value,
        items: Vec<Value>,
        scoped: Option<&str>,
        ctx: &mut Value,
    ) -> Result<Flow> {
        let var = step
            .get("variable")
            .and_then(Value::as_str)
            .unwrap_or("item");
        let for_each = steps_of(&step["forEach"]);
        let previous_item = ctx.get(var).cloned();
        let row_document = if scoped.is_some() {
            Some(
                with_timeout(
                    "extractAll row setup",
                    timeout_of(step, STEP_TIMEOUT_MS),
                    b.pin(),
                )
                .await?,
            )
        } else {
            None
        };
        if let Some(row) = &row_document {
            with_timeout(
                "extractAll row setup",
                timeout_of(step, STEP_TIMEOUT_MS),
                row.eval("(window.__irRootStack ||= []).push(window.__irRoot)"),
            )
            .await?;
        }
        let result: Result<Flow> = async {
            for (n, item) in items.into_iter().enumerate() {
                if self.app.stopping() {
                    return Ok(Flow::Stop("__stopped".into()));
                }
                if let (Some(sel), Some(row)) = (&scoped, &row_document) {
                    row.set_row(sel, n).await?;
                }
                ctx[var] = item;
                match self.run_steps(&for_each, ctx).await? {
                    Flow::Continue => {}
                    stop => return Ok(stop),
                }
            }
            Ok(Flow::Continue)
        }
        .await;
        // Restore the enclosing row and variable even when a child fails or stops.
        let cleanup = if let Some(row) = &row_document {
            row.restore_row().await
        } else {
            Ok(())
        };
        if let Some(value) = previous_item {
            ctx[var] = value;
        } else if let Some(m) = ctx.as_object_mut() {
            m.remove(var);
        }
        let flow = result?;
        cleanup?;
        Ok(flow)
    }

    /// What a document step says about the document. None when it was collected before
    /// or is older than the "skip before" date.
    fn doc_info(&mut self, step: &Value, ctx: &Value) -> Result<Option<DocInfo>> {
        let raw = render_value(&step.get("document").cloned().unwrap_or(Value::Null), ctx);
        let mut d = match raw {
            Value::Object(m) => m,
            _ => {
                // Older plugins put the fields on the step itself.
                let mut m = Map::new();
                for k in [
                    "id",
                    "invoiceId",
                    "date",
                    "total",
                    "type",
                    "currency",
                    "metadata",
                ] {
                    if let Some(v) = step.get(k) {
                        m.insert(k.into(), render_value(v, ctx));
                    }
                }
                m
            }
        };
        if let Some(meta) = step.get("metadata") {
            d.entry("metadata").or_insert(render_value(meta, ctx));
        }
        let id = d
            .get("invoiceId")
            .or_else(|| d.get("id"))
            .map(value_to_text)
            .unwrap_or_default()
            .trim()
            .to_string();
        if id.is_empty() {
            bail!("The document has no id");
        }
        self.found += 1;
        self.app.item_update(&self.integration.id, |i| i.found += 1);
        if self.app.store.knows(&self.integration.id, &id) {
            return Ok(None);
        }
        let date = d
            .get("date")
            .map(value_to_text)
            .and_then(|t| parse_date(&t))
            .unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
        let skip_before = self.app.store.org(&self.integration.org_id).skip_before;
        if !skip_before.is_empty() && date < skip_before {
            return Ok(None);
        }
        let (amount, currency) = total_of(&d);
        let doc_type = d.get("type").map(value_to_text).unwrap_or_default();
        let (doc_type, type_check) = type_of(&doc_type, amount);
        let metadata = d
            .get("metadata")
            .and_then(|m| m.as_object())
            .cloned()
            .unwrap_or_default();
        Ok(Some(DocInfo {
            id,
            date,
            amount,
            currency,
            doc_type,
            type_check,
            metadata,
        }))
    }

    fn save(&mut self, info: DocInfo, pdf: Vec<u8>, _ctx: &Value) {
        if !pdf.starts_with(b"%PDF") {
            self.log(format!("{}: the download was not a PDF", info.id));
            return;
        }
        let vendor_name = self.plugin["name"]
            .as_str()
            .unwrap_or(&self.integration.name)
            .to_string();
        let domain = self.plugin["homepage"].as_str().and_then(domain_of);
        let vendor =
            self.app
                .store
                .vendor_for(&self.integration.org_id, &vendor_name, domain.as_deref());
        let mut metadata: std::collections::BTreeMap<_, _> = info.metadata.into_iter().collect();
        if vendor.is_none() {
            metadata.insert("vendor_match_ambiguous".into(), true.into());
        }
        let doc = Document {
            id: new_id(),
            org_id: self.integration.org_id.clone(),
            doc_type: info.doc_type,
            date: info.date,
            vendor: vendor
                .as_ref()
                .map(|vendor| vendor.name.clone())
                .unwrap_or(vendor_name),
            vendor_id: vendor.as_ref().map(|vendor| vendor.id.clone()),
            invoice_id: info.id.clone(),
            amount: info.amount.map(|a| a.abs()),
            currency: info.currency,
            note: String::new(),
            provider: self.integration.plugin_id.clone(),
            integration_id: Some(self.integration.id.clone()),
            status: if vendor.is_some() {
                DocStatus::Accepted
            } else {
                DocStatus::Pending
            },
            created_at: Utc::now(),
            deleted_at: None,
            exported_at: None,
            pdf_file: String::new(),
            pdf_sha256: String::new(),
            invoice_details: Default::default(),
            payment_review: None,
            email: None,
            metadata,
            exports: Default::default(),
            run_id: Some(self.run_id.clone()),
            tags: Default::default(),
            type_check: info.type_check,
            same_invoice: None,
            accepted_by_person: false,
            auto_accepted: false,
        };
        match self.app.store.store_document(doc, &pdf) {
            Ok(saved) => {
                self.new += 1;
                self.app.item_update(&self.integration.id, |i| i.new += 1);
                self.log(format!("Saved invoice {}", info.id));
                if saved.status == DocStatus::Accepted {
                    self.app.auto_export(saved.id);
                }
            }
            Err(crate::store::IntakeError::Duplicate { id, .. }) => {
                let line = self.app.store.read(|state| {
                    let prior = state.documents.iter().find(|doc| doc.id == id);
                    prior.map(|prior| crate::email::skipped(&format!("invoice {}", info.id), prior))
                });
                if let Some(line) = line {
                    self.log(line);
                }
            }
            Err(crate::store::IntakeError::Storage(error)) => {
                self.log(format!("Could not save invoice {}: {error}", info.id));
            }
        }
    }

    /// Download a PDF with the page's cookies; if that doesn't give a PDF, fetch it from inside the page.
    async fn download(&self, url: &str, headers: &Value) -> Result<Vec<u8>> {
        let b = &self.browser;
        let base = b.url().await;
        let abs = reqwest::Url::parse(&base)
            .and_then(|u| u.join(url))
            .map(|u| u.to_string())
            .unwrap_or_else(|_| url.to_string());
        if abs.starts_with("data:") {
            let raw = abs.split(',').next_back().unwrap_or("");
            return Ok(base64::engine::general_purpose::STANDARD.decode(raw)?);
        }
        let cookies = b.cookie_header(&abs).await;
        // The downloadPdf step deadline covers this request and the fallback together.
        let client = reqwest::Client::new();
        let mut req = client
            .get(&abs)
            .header("User-Agent", USER_AGENT)
            .header("Referer", &base)
            .header("Accept", "application/pdf,*/*");
        if !cookies.is_empty() {
            req = req.header("Cookie", cookies);
        }
        if let Some(h) = headers.as_object() {
            for (k, v) in h {
                req = req.header(k.as_str(), value_to_text(v));
            }
        }
        if let Ok(resp) = req.send().await {
            if let Ok(bytes) = resp.bytes().await {
                if bytes.starts_with(b"%PDF") {
                    return Ok(bytes.to_vec());
                }
            }
        }
        let js = format!(
            "(async () => {{ const r = await fetch({}, {{credentials: 'include', headers: {}}}); const buf = new Uint8Array(await r.arrayBuffer()); let s = ''; for (let i = 0; i < buf.length; i += 32768) s += String.fromCharCode.apply(null, buf.subarray(i, i + 32768)); return btoa(s); }})()",
            js_str(&abs),
            if headers.is_object() { headers.to_string() } else { "{}".into() }
        );
        let v = b.eval(&js).await?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(v.as_str().unwrap_or(""))?;
        if !bytes.starts_with(b"%PDF") {
            bail!("{abs} did not return a PDF");
        }
        Ok(bytes)
    }

    async fn wait_download(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        let dir = self.browser.download_dir.clone();
        let start = Instant::now();
        loop {
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for e in rd.flatten() {
                    let name = e.file_name().to_string_lossy().to_string();
                    if name.ends_with(".crdownload") || self.seen_downloads.contains(&name) {
                        continue;
                    }
                    let size1 = e.metadata().map(|m| m.len()).unwrap_or(0);
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    let size2 = std::fs::metadata(e.path()).map(|m| m.len()).unwrap_or(0);
                    if size1 == size2 && size1 > 0 {
                        self.seen_downloads.insert(name);
                        return Ok(std::fs::read(e.path())?);
                    }
                }
            }
            if start.elapsed() > timeout {
                return Err(anyhow!("No PDF download finished in time"));
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }
}

/// Fill visible, empty username / password / one-time-code fields and submit.
pub async fn autofill(browser: &Browser, plugin: &Value, c: &Credentials) -> Result<Vec<String>> {
    let cfg = plugin.get("autofill").cloned().unwrap_or(Value::Bool(true));
    if cfg == Value::Bool(false) {
        return Ok(vec![]);
    }
    let field = |name: &str, defaults: &[&str]| -> (Value, Vec<String>) {
        let mut sels: Vec<String> = defaults.iter().map(|s| s.to_string()).collect();
        let mut value = Value::Null;
        match cfg.get(name) {
            Some(Value::Bool(false)) => return (Value::Bool(false), vec![]),
            Some(Value::String(s)) => value = json!(s),
            Some(Value::Object(o)) => {
                if let Some(s) = o.get("selector").and_then(|s| s.as_str()) {
                    sels.insert(0, s.to_string());
                }
            }
            _ => {}
        }
        (value, sels)
    };
    let (uv, us) = field("username", USER_SEL);
    let (pv, ps) = field("password", PASS_SEL);
    let (ov, os) = field("otp", OTP_SEL);
    let (sv, ss) = field("submit", SUBMIT_SEL);
    let username = if uv.is_string() {
        value_to_text(&uv)
    } else if uv == Value::Bool(false) {
        String::new()
    } else {
        c.username.clone()
    };
    let password = if pv.is_string() {
        value_to_text(&pv)
    } else if pv == Value::Bool(false) {
        String::new()
    } else {
        c.password.clone()
    };
    let otp = if ov == Value::Bool(false) || c.otp_secret.trim().is_empty() {
        String::new()
    } else {
        crate::totp::now_code(&c.otp_secret).unwrap_or_default()
    };
    let cfg_js = json!({
        "username": username, "password": password, "otp": otp, "submit": sv != Value::Bool(false),
        "userSel": us, "passSel": ps, "otpSel": os, "submitSel": ss,
    });
    let js = format!(
        r#"((c) => {{
  const vis = el => el && el.offsetParent !== null && !el.disabled && el.type !== 'hidden' && !el.readOnly;
  const pick = list => {{ for (const s of list) {{ try {{ for (const el of document.querySelectorAll(s)) if (vis(el)) return el; }} catch (e) {{}} }} return null; }};
  const set = (el, v) => {{ el.focus(); const d = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), 'value'); d && d.set ? d.set.call(el, v) : (el.value = v); el.dispatchEvent(new Event('input', {{bubbles:true}})); el.dispatchEvent(new Event('change', {{bubbles:true}})); }};
  const filled = [];
  const p = c.password ? pick(c.passSel) : null;
  const o = c.otp ? pick(c.otpSel) : null;
  let u = c.username ? pick(c.userSel) : null;
  if (u && (u === p || u === o)) u = null;
  if (u && !u.value) {{ set(u, c.username); filled.push('username'); }}
  if (p && !p.value) {{ set(p, c.password); filled.push('password'); }}
  if (o && !o.value) {{ set(o, c.otp); filled.push('one-time code'); }}
  if (filled.length && c.submit) {{
const b = pick(c.submitSel);
setTimeout(() => {{ if (b) b.click(); else {{ const f = (p || o || u).form; f && (f.requestSubmit ? f.requestSubmit() : f.submit()); }} }}, 400);
  }}
  return filled;
}})({cfg})"#,
        cfg = cfg_js
    );
    let v = browser.eval(&js).await?;
    Ok(v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default())
}

/// The type to save for what a plugin says, and whether that contradicts the total. Without a known
/// type, the sign of the total decides.
pub fn type_of(doc_type: &str, total: Option<f64>) -> (String, Option<TypeCheck>) {
    let negative = total.filter(|total| *total < 0.0);
    let doc_type = match doc_type {
        known if DOC_TYPES.contains(&known) => known,
        _ if negative.is_some() => "refund",
        _ => "invoice",
    };
    let check = negative.filter(|_| doc_type == "invoice");
    (doc_type.into(), check.map(crate::type_check::contradiction))
}

/// What the website says about the total of a document, and its currency.
fn total_of(document: &Map<String, Value>) -> (Option<f64>, Option<String>) {
    let (amount, mut currency) = match document.get("total") {
        Some(Value::Number(n)) => (n.as_f64(), None),
        Some(v) => parse_amount(&value_to_text(v))
            .map(|(a, c)| (Some(a), c))
            .unwrap_or((None, None)),
        None => (None, None),
    };
    if let Some(c) = document
        .get("currency")
        .map(value_to_text)
        .filter(|c| !c.trim().is_empty())
    {
        currency = parse_amount(&format!("{c} 1"))
            .and_then(|x| x.1)
            .or(Some(c.trim().to_uppercase()));
    }
    // An amount falls back to "USD" when its currency is not known. Without an amount, the currency
    // would only be a guess, and the PDF can show another one.
    let currency = currency.or_else(|| amount.map(|_| DEFAULT_CURRENCY.to_string()));
    (amount, currency)
}

struct DocInfo {
    id: String,
    date: String,
    amount: Option<f64>,
    currency: Option<String>,
    doc_type: String,
    type_check: Option<TypeCheck>,
    metadata: Map<String, Value>,
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// Make a plugin script runnable: an expression or a function (called with `arg`), or,
/// with `statements`, a block of statements.
fn script_expr(script: &str, arg: Option<&Value>, statements: bool) -> String {
    let arg = arg
        .map(|a| a.to_string())
        .unwrap_or_else(|| "undefined".into());
    let t = script.trim().trim_end_matches(';');
    if statements {
        format!("(async () => {{ {t} }})()")
    } else {
        format!("(async () => {{ const __s = ({t}\n); return typeof __s === 'function' ? await __s({arg}) : await __s; }})()")
    }
}

/// Run a plugin script: first as an expression, then (if that isn't valid JavaScript) as statements.
async fn eval_script(b: &Browser, script: &str, arg: Option<&Value>) -> Result<Value> {
    eval_document_script(&b.main_document(), script, arg).await
}

async fn eval_document_script(
    b: &BrowserDocument<'_>,
    script: &str,
    arg: Option<&Value>,
) -> Result<Value> {
    match b.eval(&script_expr(script, arg, false)).await {
        Err(e) if e.to_string().contains("SyntaxError") => {
            b.eval(&script_expr(script, arg, true)).await
        }
        other => other,
    }
}

/// JavaScript that defines `__fields(root)`, reading each field (a selector, or
/// {selector, attribute, transform}) relative to `root`.
fn fields_js(fields: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(m) = fields.as_object() {
        for (name, spec) in m {
            let (sel, attr, transform) = match spec {
                Value::String(s) => (s.clone(), None, None),
                Value::Object(o) => (
                    o.get("selector")
                        .and_then(|s| s.as_str())
                        .unwrap_or("")
                        .to_string(),
                    o.get("attribute")
                        .and_then(|s| s.as_str())
                        .map(String::from),
                    o.get("transform")
                        .and_then(|s| s.as_str())
                        .map(String::from),
                ),
                other => {
                    parts.push(format!("out[{}] = {};", js_str(name), other));
                    continue;
                }
            };
            let getter = match &attr {
                Some(a) if a == "href" || a == "src" => {
                    format!("(el[{a}] || el.getAttribute({a}))", a = js_str(a))
                }
                Some(a) => format!("el.getAttribute({})", js_str(a)),
                None => "(el.innerText || el.textContent || '').trim()".to_string(),
            };
            let tr = transform
                .map(|t| format!("try {{ v = ({t})(v); }} catch (e) {{}}"))
                .unwrap_or_default();
            parts.push(format!(
                "{{ let el = null; try {{ el = {sel} ? root.querySelector({sel}) : root; }} catch (e) {{}} let v = el ? {getter} : null; {tr} out[{name}] = v; }}",
                sel = js_str(&sel),
                getter = getter,
                tr = tr,
                name = js_str(name)
            ));
        }
    }
    format!(
        "const __fields = (root) => {{ const out = {{}}; {} return out; }};",
        parts.join(" ")
    )
}

/// A page address against a plugin pattern: `*`/`**` wildcards, and a pattern starting with `/`
/// is compared with the path (and query) only.
pub fn url_matches(pattern: &str, url: &str) -> bool {
    let target = if pattern.starts_with('/') {
        reqwest::Url::parse(url)
            .map(|u| match u.query() {
                Some(q) => format!("{}?{}", u.path(), q),
                None => u.path().to_string(),
            })
            .unwrap_or_default()
    } else {
        url.to_string()
    };
    if pattern.contains('*') {
        wildcard_match(pattern, &target)
            || wildcard_match(pattern, target.split('?').next().unwrap_or(""))
    } else {
        target == pattern
            || target.trim_end_matches('/') == pattern.trim_end_matches('/')
            || target.starts_with(pattern)
    }
}

pub fn domain_of(url: &str) -> Option<String> {
    reqwest::Url::parse(url)
        .ok()?
        .host_str()
        .map(|h| h.trim_start_matches("www.").to_lowercase())
}

static SNIPPETS: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("plugin_snippets.json")).expect("valid built-in snippets")
});

/// Every step action a plugin may use. `validate_step` rejects anything else, and a test
/// checks this list against compat/plugin-capabilities.json, so adding an action here
/// requires mapping it there (and vice versa).
pub(crate) const STEP_ACTIONS: &[&str] = &[
    "navigate",
    "checkURL",
    "waitForURL",
    "waitForElement",
    "checkElementExists",
    "click",
    "type",
    "dropdownSelect",
    "runJs",
    "sleep",
    "waitForNavigation",
    "waitForNetworkIdle",
    "waitForCondition",
    "stop",
    "if",
    "extract",
    "extractAll",
    "extractNetworkResponse",
    "downloadPdf",
    "downloadBase64Pdf",
    "printPdf",
    "waitForPdfDownload",
    "runSnippet",
    "exposeOption",
    "promptOptionSelection",
];

fn validate_steps(value: &Value, path: &str) -> Result<()> {
    validate_steps_in(value, path, false)
}

/// `config_options`: the steps belong to "getConfigOptions", where exposeOption and
/// promptOptionSelection may be used.
fn validate_steps_in(value: &Value, path: &str, config_options: bool) -> Result<()> {
    validate_steps_scoped(value, path, config_options, false)
}

fn validate_steps_scoped(
    value: &Value,
    path: &str,
    config_options: bool,
    in_row: bool,
) -> Result<()> {
    let steps = value
        .as_array()
        .ok_or_else(|| anyhow!("{path} must be an array of steps"))?;
    for (index, step) in steps.iter().enumerate() {
        let path = format!("{path}[{index}]");
        validate_step(step, &path, config_options, in_row)?;
    }
    Ok(())
}

fn validate_step(step: &Value, path: &str, config_options: bool, in_row: bool) -> Result<()> {
    let step = step
        .as_object()
        .ok_or_else(|| anyhow!("{path} must be a step object"))?;
    let nonempty_text = |field: &str| {
        step.get(field)
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
    };
    let action = nonempty_text("action")
        .ok_or_else(|| anyhow!("{path}.action must be a non-empty string"))?;
    if !STEP_ACTIONS.contains(&action) {
        bail!("{path}.action: unknown action \"{action}\"");
    }
    if step
        .get("scopeSelector")
        .is_some_and(|v| !v.is_boolean() && !v.is_null())
    {
        bail!("{path}.scopeSelector must be true, false or null");
    }
    if step
        .get("iframe")
        .is_some_and(|v| !v.is_boolean() && !v.is_string())
    {
        bail!("{path}.iframe must be a boolean or string");
    }
    if step
        .get("newTab")
        .is_some_and(|v| !v.is_null() && v != "follow" && v != "ignore")
    {
        bail!("{path}.newTab must be \"follow\" or \"ignore\"");
    }
    if matches!(action, "click" | "type") && step.get("force").is_some_and(|v| !v.is_boolean()) {
        bail!("{path}.force must be a boolean");
    }
    if action == "extractNetworkResponse"
        && step
            .get("findResponse")
            .is_some_and(|v| !v.is_null() && v.as_str().is_none_or(|f| f.trim().is_empty()))
    {
        bail!("{path}.findResponse must be a non-empty string");
    }
    let required_text = match action {
        "navigate" | "checkURL" | "waitForURL" | "extractNetworkResponse" | "downloadPdf" => {
            Some("url")
        }
        "click"
            if in_row
                && step.get("scopeSelector") != Some(&Value::Bool(false))
                && step.get("selector").and_then(Value::as_str) == Some("") =>
        {
            None
        }
        "waitForElement" | "checkElementExists" | "click" | "type" | "dropdownSelect" => {
            Some("selector")
        }
        "runJs" | "waitForCondition" => Some("script"),
        "downloadBase64Pdf" => Some("base64"),
        "if" => {
            let condition = if step.contains_key("selector") {
                "selector"
            } else {
                "script"
            };
            if nonempty_text(condition).is_none() {
                bail!("{path} (if) needs a non-empty selector or script");
            }
            None
        }
        "extractAll" => {
            let source = if step.get("script").and_then(Value::as_str).is_some() {
                "script"
            } else {
                "selector"
            };
            if nonempty_text(source).is_none() {
                bail!("{path} (extractAll) needs a non-empty selector or script");
            }
            None
        }
        "sleep" | "waitForNavigation" | "waitForNetworkIdle" | "stop" | "extract" | "printPdf"
        | "waitForPdfDownload" => None,
        "exposeOption" | "promptOptionSelection" => {
            if !config_options {
                bail!("{path}.action: {action} can only be used in getConfigOptions");
            }
            if action == "exposeOption"
                && !step
                    .get("option")
                    .is_some_and(|o| o.is_string() || o.is_object())
            {
                bail!("{path}.option must be a string or an object for exposeOption");
            }
            Some("config")
        }
        "runSnippet" => {
            let name = nonempty_text("snippet").ok_or_else(|| {
                anyhow!("{path}.snippet must be a non-empty string for runSnippet")
            })?;
            if let Some(args) = step.get("args") {
                if !args.is_object() {
                    bail!("{path}.args must be an object for runSnippet");
                }
            }
            if !step.contains_key("steps") {
                if SNIPPETS.get(name).is_none() {
                    bail!("{path}.snippet: unknown snippet \"{name}\"");
                }
                if step["args"]["url"]
                    .as_str()
                    .is_none_or(|url| url.trim().is_empty())
                {
                    bail!("{path}.args.url must be a non-empty string for {name}");
                }
            }
            None
        }
        _ => bail!("{path}.action: \"{action}\" is listed in STEP_ACTIONS but not validated"),
    };
    if let Some(field) = required_text {
        if nonempty_text(field).is_none() {
            bail!("{path}.{field} must be a non-empty string for {action}");
        }
    }
    let nested: &[&str] = match action {
        "if" => &["then", "else"],
        "extractAll" => &["forEach"],
        "runSnippet" => &["steps"],
        _ => &[],
    };
    for field in nested {
        if let Some(steps) = step.get(*field) {
            validate_steps_scoped(
                steps,
                &format!("{path}.{field}"),
                config_options,
                in_row || *field == "forEach",
            )?;
        }
    }
    Ok(())
}

/// How often extractNetworkResponse looks for its response again.
const NETWORK_POLL: Duration = Duration::from_millis(400);
/// How long before the step's timeout extractNetworkResponse stops polling and reports why.
const NETWORK_POLL_MARGIN: Duration = Duration::from_millis(100);

/// A captured response with its request and loaded body, as `findResponse` sees it.
struct LoadedResponse {
    entry: Value,
    body: String,
}

/// State kept across the polls of one extractNetworkResponse step with `findResponse`.
#[derive(Default)]
struct ResponseSearch {
    loaded: HashMap<String, LoadedResponse>,
    /// The candidates the selector last rejected; the same list is not offered again.
    rejected: Option<Vec<String>>,
}

impl ResponseSearch {
    /// Run a plugin's `findResponse` over the loaded responses matching `pattern` and give the
    /// chosen one's body. `None` while nothing is chosen yet; script errors fail the step, but a
    /// page navigating away mid-evaluation is retried on the next poll.
    async fn find(&mut self, b: &Browser, pattern: &str, find: &str) -> Result<Option<String>> {
        let mut ids = Vec::new();
        for candidate in b.response_candidates(pattern) {
            if !self.loaded.contains_key(&candidate.request_id) {
                // Bodies that are not available yet are retried on the next poll.
                let Some(body) = b.captured_body(&candidate).await else {
                    continue;
                };
                let post_data = b.captured_post_data(&candidate).await;
                let entry = json!({
                    "requestId": candidate.request_id,
                    "url": candidate.url,
                    "method": candidate.method,
                    "postData": post_data,
                    "requestHeaders": candidate.request_headers,
                    "status": candidate.status,
                    "mimeType": candidate.mime_type,
                    "responseHeaders": candidate.response_headers,
                    "body": serde_json::from_str::<Value>(&body)
                        .unwrap_or_else(|_| Value::String(body.clone())),
                });
                self.loaded
                    .insert(candidate.request_id.clone(), LoadedResponse { entry, body });
            }
            ids.push(candidate.request_id);
        }
        if ids.is_empty() || self.rejected.as_ref() == Some(&ids) {
            return Ok(None);
        }
        let list: Vec<&Value> = ids.iter().map(|id| &self.loaded[id].entry).collect();
        let index = match b
            .eval(&find_response_script(&serde_json::to_string(&list)?, find))
            .await
        {
            Ok(index) => index,
            Err(error) if context_lost(&error) => return Ok(None),
            Err(error) => bail!("findResponse failed: {error}"),
        };
        let chosen = index
            .as_u64()
            .and_then(|i| ids.get(i as usize))
            .map(|id| self.loaded[id].body.clone());
        if chosen.is_none() {
            self.rejected = Some(ids);
        }
        Ok(chosen)
    }
}

/// JavaScript giving the index in `list` of the response `find` chooses, or -1.
///
/// `find` is called with the list and may return an entry, or an array (its last entry is taken).
/// When it returns something else, or throws, it is used as a predicate on each entry instead.
fn find_response_script(list: &str, find: &str) -> String {
    format!(
        r#"(() => {{
  const list = {list};
  const find = ({find});
  const chosen = (v) => Array.isArray(v) || (v !== null && typeof v === "object");
  let result, error, called = false;
  try {{ result = find(list); called = true; }} catch (e) {{ error = e; }}
  if (!(called && (chosen(result) || result === null))) {{
    try {{
      result = list.filter((entry, i) => find(entry, i, list));
    }} catch (e) {{
      if (called && result === undefined) return -1;
      throw error || e;
    }}
  }}
  const pick = Array.isArray(result) ? result[result.length - 1] : result;
  if (!chosen(pick)) return -1;
  let at = list.indexOf(pick);
  if (at < 0) at = list.findIndex((entry) => entry.requestId === pick.requestId);
  if (at < 0) throw new Error("findResponse must return an entry from the list (or an array of them)");
  return at;
}})()"#
    )
}

/// A config value as text; `None` when it is unset or empty.
fn config_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// An address can come from a setting of the integration, and its page is shown in the live
/// browser, so it must not open files of the server.
fn check_address(url: &str) -> Result<()> {
    if let Ok(parsed) = reqwest::Url::parse(url) {
        if !["http", "https", "about", "data", "blob"].contains(&parsed.scheme()) {
            bail!("Only web addresses can be opened");
        }
    }
    Ok(())
}

/// The config keys that exposeOption / promptOptionSelection steps name, at any depth.
pub(crate) fn option_keys(steps: &Value) -> BTreeSet<String> {
    fn walk(v: &Value, out: &mut BTreeSet<String>) {
        match v {
            Value::Array(items) => items.iter().for_each(|x| walk(x, out)),
            Value::Object(map) => {
                if matches!(
                    map.get("action").and_then(Value::as_str),
                    Some("exposeOption" | "promptOptionSelection")
                ) {
                    if let Some(key) = map
                        .get("config")
                        .and_then(Value::as_str)
                        .filter(|k| !k.trim().is_empty())
                    {
                        out.insert(key.to_string());
                    }
                }
                map.values().for_each(|x| walk(x, out));
            }
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    walk(steps, &mut out);
    out
}

/// Check an exposed choice: text (value and label alike) or `{value, label}`.
pub(crate) fn normalize_option(v: &Value) -> Result<ConfigOption> {
    let text = |v: &Value, what: &str| -> Result<String> {
        let t = match v {
            Value::String(s) => s.trim().to_string(),
            Value::Number(n) => n.to_string(),
            _ => bail!("its {what} must be text or a number"),
        };
        if t.chars().count() > MAX_OPTION_TEXT {
            bail!("its {what} is longer than {MAX_OPTION_TEXT} characters");
        }
        Ok(t)
    };
    let (value, label) = match v {
        Value::String(_) | Value::Number(_) => {
            let t = text(v, "value")?;
            (t.clone(), t)
        }
        Value::Object(map) => {
            let value = text(map.get("value").unwrap_or(&Value::Null), "value")?;
            let label = match map.get("label") {
                None | Some(Value::Null) => String::new(),
                Some(l) => text(l, "label")?,
            };
            (value, label)
        }
        _ => bail!("a choice must be text or an object with a value"),
    };
    if value.is_empty() {
        bail!("its value is empty");
    }
    let label = if label.is_empty() {
        value.clone()
    } else {
        label
    };
    Ok(ConfigOption { value, label })
}

/// What to do with a config value once its choices are known.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Choice {
    /// The value is one of the choices (or nothing was found, but a value is set).
    Keep,
    /// Exactly one choice: take it.
    Select(String),
    /// No choices and no value.
    Empty,
    /// Several choices: ask the person now.
    Ask,
    /// Several choices and nobody to ask: stop and ask for it in the settings.
    Unattended,
}

pub(crate) fn decide_choice(
    current: Option<&str>,
    options: &[ConfigOption],
    interactive: bool,
) -> Choice {
    if options.is_empty() {
        return if current.is_some() {
            Choice::Keep
        } else {
            Choice::Empty
        };
    }
    if current.is_some_and(|c| options.iter().any(|o| o.value == c)) {
        return Choice::Keep;
    }
    if let [only] = options {
        return Choice::Select(only.value.clone());
    }
    if interactive {
        Choice::Ask
    } else {
        Choice::Unattended
    }
}

/// Check a plugin definition and give its id and name.
pub fn validate(def: &Value) -> Result<(String, String)> {
    let id = def["id"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| anyhow!("The plugin needs an \"id\""))?;
    let name = def["name"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| anyhow!("The plugin needs a \"name\""))?;
    for key in ["checkAuth", "startAuth", "getDocuments"] {
        validate_steps(&def[key], key)?;
    }
    if let Some(steps) = def.get("getConfigOptions").filter(|v| !v.is_null()) {
        validate_steps_in(steps, "getConfigOptions", true)?;
        for key in option_keys(steps) {
            if !def["configSchema"].get(&key).is_some_and(Value::is_object) {
                bail!("getConfigOptions offers choices for \"{key}\", which configSchema does not define");
            }
        }
    }
    Ok((id.to_string(), name.to_string()))
}

/// A small example plugin, shown when adding a new one.
pub fn example_plugin() -> Value {
    json!({
        "id": "example-portal",
        "name": "Example Portal",
        "description": "Downloads invoices from the billing page of an example portal",
        "homepage": "https://example.com",
        "autofill": true,
        "configSchema": {},
        "checkAuth": [
            {"action": "navigate", "url": "https://example.com/account"},
            {"action": "checkElementExists", "selector": "#logout"}
        ],
        "startAuth": [
            {"action": "navigate", "url": "https://example.com/login"},
            {"action": "waitForElement", "selector": "#logout", "timeout": 120000}
        ],
        "getDocuments": [
            {"action": "navigate", "url": "https://example.com/billing"},
            {"action": "extractAll", "selector": "table.invoices tbody tr", "variable": "invoice",
             "fields": {
                "id": "td.number",
                "date": "td.date",
                "total": "td.total",
                "url": {"selector": "a.download", "attribute": "href"}
             },
             "forEach": [
                {"action": "downloadPdf", "url": "{{invoice.url}}", "document": "{{invoice}}"}
             ]}
        ]
    })
}

#[cfg(test)]
mod tests;
