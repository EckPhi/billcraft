use super::*;

#[test]
fn empty_click_selector_requires_a_row_scope() {
    let mut def = super::example_plugin();
    for selector in [json!(""), json!(null), json!(42), json!(" ")] {
        for scoped in [true, false] {
            let click = json!({"action":"click", "selector":selector, "scopeSelector":scoped});
            def["getDocuments"] =
                json!([{"action":"extractAll", "selector":".row", "forEach":[click.clone()]}]);
            assert_eq!(super::validate(&def).is_ok(), selector == "" && scoped);
            def["getDocuments"] = json!([click]);
            assert!(super::validate(&def).is_err());
        }
    }
    def["getDocuments"] = json!([{"action":"extractAll", "selector":".row", "forEach":[
        {"action":"if", "script":"true", "then":[{"action":"click", "selector":""}]}
    ]}]);
    super::validate(&def).unwrap();
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn empty_click_selector_clicks_the_row_itself() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.run.browser.eval(r#"document.body.innerHTML = '<button class="row" onclick="window.hits.push(1)">One</button><button class="row" onclick="window.hits.push(2)">Two</button>'; window.hits = []"#).await?;
    let mut ctx = json!({});
    for extra in [json!({}), json!({"force":true}), json!({"native":true})] {
        let mut click =
            json!({"action":"click", "selector":"", "scopeSelector":true, "timeout":10000});
        click
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let steps = [json!({"action":"extractAll", "selector":".row", "forEach":[click]})];
        assert!(matches!(
            f.run.run_steps(&steps, &mut ctx).await?,
            Flow::Continue
        ));
    }
    assert_eq!(
        f.run.browser.eval("window.hits").await?,
        json!([1, 2, 1, 2, 1, 2])
    );
    f.run
        .browser
        .eval("document.querySelector('.row').disabled = true")
        .await?;
    let steps = [json!({"action":"extractAll", "selector":".row", "forEach":[
        {"action":"click", "selector":"", "timeout":100}
    ]})];
    assert!(f
        .run
        .run_steps(&steps, &mut ctx)
        .await
        .err()
        .unwrap()
        .to_string()
        .contains("disabled"));
    // Outside an active row, never fall back to clicking the document.
    assert!(f
        .run
        .browser
        .document(crate::cdp::FrameTarget::Main, Duration::from_millis(100))
        .click("", Scope::Row, false)
        .await
        .is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn autofill_handles_a_delayed_second_factor_without_retrying_passwords() -> Result<()> {
    delayed_second_factor(13).await
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn autofill_otp_does_not_restart_password_retries_after_idle() -> Result<()> {
    delayed_second_factor(5).await
}

async fn delayed_second_factor(delay_secs: u64) -> Result<()> {
    let mut f = Fixture::new().await?;
    f.run.integration.credentials = Credentials {
        username: "fixture-user".into(),
        password: "fixture-password".into(),
        otp_secret: "JBSWY3DPEHPK3PXP".into(),
    };
    f.run.browser.eval(r#"document.body.innerHTML = '<form onsubmit="event.preventDefault(); window.passwordSubmitted = true; document.body.innerHTML = \'<p>Loading second factor</p>\';"><input autocomplete="username"><input type="password"><button type="submit">Sign in</button></form>'; true"#).await?;
    let filler = f.run.start_autofill();
    let result = async {
        tokio::time::timeout(Duration::from_secs(5), async {
            while f.run.browser.eval("window.passwordSubmitted === true").await? != json!(true) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Ok::<_, anyhow::Error>(())
        }).await??;
        tokio::time::sleep(Duration::from_secs(delay_secs)).await;
        f.run.browser.eval(r#"document.body.innerHTML = '<form onsubmit="event.preventDefault(); window.otpSubmitted = document.querySelector(\'[autocomplete=one-time-code]\').value;"><input autocomplete="username"><input type="password"><input autocomplete="one-time-code"><button type="submit">Verify</button></form>'; true"#).await?;
        tokio::time::timeout(Duration::from_secs(4), async {
            loop {
                let code = f.run.browser.eval("window.otpSubmitted || ''").await?;
                if code.as_str().is_some_and(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_digit())) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Ok::<_, anyhow::Error>(())
        }).await.map_err(|_| anyhow!("delayed second-factor field was not filled and submitted"))??;
        // Successful OTP filling must not reopen the password retry window.
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(f.run.browser.eval("[...document.querySelectorAll('input')].slice(0, 2).map(el => el.value)").await?, json!(["", ""]));
        Ok(())
    }.await;
    filler.abort();
    result
}

#[test]
fn reports_nested_plugin_errors_at_the_failing_step() {
    use serde_json::json;

    let mut def = super::example_plugin();
    def["getDocuments"] = json!([{
        "action": "if",
        "selector": "#invoices",
        "then": [{
            "action": "extractAll",
            "selector": "tr",
            "forEach": [{"action": "downloadPdf", "urll": "{{ item.url }}"}]
        }]
    }]);
    let error = super::validate(&def).unwrap_err().to_string();
    assert_eq!(
        error,
        "getDocuments[0].then[0].forEach[0].url must be a non-empty string for downloadPdf"
    );

    def["getDocuments"][0]["then"][0]["forEach"][0] = json!({"action": "downloadPDF"});
    let error = super::validate(&def).unwrap_err().to_string();
    assert!(error.contains("getDocuments[0].then[0].forEach[0].action"));
    assert!(error.contains("unknown action"));

    def["getDocuments"][0]["then"][0]["forEach"] = json!({});
    let error = super::validate(&def).unwrap_err().to_string();
    assert_eq!(
        error,
        "getDocuments[0].then[0].forEach must be an array of steps"
    );
}

#[test]
fn find_response_must_be_a_non_empty_string() {
    use serde_json::json;

    let mut def = super::example_plugin();
    let step = json!({"action": "extractNetworkResponse", "url": "/api", "variable": "v"});
    for (find, ok) in [
        (json!(null), true),
        (json!("(list) => list[0]"), true),
        (json!(""), false),
        (json!(42), false),
    ] {
        let mut step = step.clone();
        step["findResponse"] = find.clone();
        def["getDocuments"] = json!([step]);
        let result = super::validate(&def);
        assert_eq!(result.is_ok(), ok, "{find}: {result:?}");
        if !ok {
            assert_eq!(
                result.unwrap_err().to_string(),
                "getDocuments[0].findResponse must be a non-empty string"
            );
        }
    }
}

#[test]
fn force_is_a_boolean_click_and_type_extension() {
    use serde_json::json;

    let mut def = super::example_plugin();
    for action in ["click", "type"] {
        let mut step = json!({"action": action, "selector": "#a", "value": "v"});
        step["force"] = json!(true);
        def["getDocuments"] = json!([step]);
        super::validate(&def).unwrap();
        def["getDocuments"][0]["force"] = json!("yes");
        let error = super::validate(&def).unwrap_err().to_string();
        assert_eq!(error, "getDocuments[0].force must be a boolean");
    }
}

#[test]
fn validates_snippets_and_nested_inline_steps() {
    use serde_json::json;

    for (name, steps) in super::SNIPPETS.as_object().unwrap() {
        super::validate_steps(steps, name).unwrap();
    }
    let mut def = super::example_plugin();
    def["getDocuments"] = json!([{
        "action": "extractAll", "script": "[]", "forEach": [{
            "action": "runSnippet", "snippet": "getInvoiceFromStripeUrl",
            "args": {"url": "{{item.url}}"}
        }]
    }]);
    super::validate(&def).unwrap();
    let step = &mut def["getDocuments"][0]["forEach"][0];
    step["steps"] = json!([{"action": "navigate", "url": "{{args.url}}"}]);
    super::validate(&def).unwrap();
    def["getDocuments"][0]["forEach"][0]["steps"][0]["url"] = json!("");
    let error = super::validate(&def).unwrap_err().to_string();
    assert!(error.contains("getDocuments[0].forEach[0].steps[0].url"));
}

#[test]
fn capability_map_examples_are_valid_steps() {
    // compat/plugin-capabilities.json records which upstream schema surface BillCraft
    // supports. The Python check compares it with the upstream schema; every action's
    // example step has to pass our own validator, so the map cannot drift from the runner.
    let caps: serde_json::Value =
        serde_json::from_str(include_str!("../../compat/plugin-capabilities.json"))
            .expect("the capability map is valid JSON");
    let actions = caps["actions"].as_object().expect("the map has actions");
    assert!(!actions.is_empty());
    let steps: Vec<serde_json::Value> = actions
        .iter()
        .map(|(action, entry)| {
            let example = entry
                .get("example")
                .unwrap_or_else(|| panic!("{action} needs an example step"));
            assert_eq!(example["action"], serde_json::json!(action), "{action}");
            example.clone()
        })
        .collect();
    // exposeOption and promptOptionSelection belong to getConfigOptions only.
    let is_option = |step: &serde_json::Value| {
        matches!(
            step["action"].as_str(),
            Some("exposeOption" | "promptOptionSelection")
        )
    };
    let (option_steps, steps): (Vec<_>, Vec<_>) = steps.into_iter().partition(is_option);
    let mut def = super::example_plugin();
    def["checkAuth"] = serde_json::json!(steps);
    def["startAuth"] = serde_json::json!(steps);
    def["getDocuments"] = serde_json::json!(steps);
    def["getConfigOptions"] = serde_json::json!(option_steps);
    for key in super::option_keys(&def["getConfigOptions"]) {
        def["configSchema"][key] = serde_json::json!({"type": "string"});
    }
    super::validate(&def).expect("every capability example must validate");

    // And the other way round: every action the validator accepts is mapped.
    let mapped: std::collections::BTreeSet<&str> = actions.keys().map(String::as_str).collect();
    let accepted: std::collections::BTreeSet<&str> = super::STEP_ACTIONS.iter().copied().collect();
    assert_eq!(
        accepted, mapped,
        "STEP_ACTIONS and compat/plugin-capabilities.json must list the same actions"
    );
    for action in super::STEP_ACTIONS {
        let example = &actions[*action]["example"];
        let section = if is_option(example) {
            "getConfigOptions"
        } else {
            "getDocuments"
        };
        let mut def = def.clone();
        def[section] = serde_json::json!([example]);
        super::validate(&def).unwrap_or_else(|e| panic!("{action}: {e}"));
    }
}

/// The getConfigOptions shapes of upstream's airbyte and digital-ocean plugins.
fn plugin_with_config_options() -> serde_json::Value {
    let mut def = super::example_plugin();
    def["configSchema"] = serde_json::json!({
        "workspaceId": {"type": "string", "title": "Workspace"},
        "teamId": {"type": "string", "title": "Team ID", "required": true}
    });
    def["getConfigOptions"] = serde_json::json!([
        {"action": "navigate", "url": "https://example.com/workspaces", "waitForNetworkIdle": true},
        {"action": "extractAll", "script": "[]", "forEach": [
            {"action": "exposeOption", "config": "workspaceId",
             "option": {"label": "{{item.name}}", "value": "{{item.workspaceId}}"}}
        ]},
        {"action": "extractAll", "script": "[]", "variable": "option", "forEach": [
            {"action": "exposeOption", "config": "teamId", "option": "{{option}}"}
        ]},
        {"action": "promptOptionSelection", "config": "teamId"}
    ]);
    def
}

#[test]
fn validates_get_config_options() {
    use serde_json::json;

    let def = plugin_with_config_options();
    super::validate(&def).unwrap();
    assert_eq!(
        super::option_keys(&def["getConfigOptions"]),
        ["teamId", "workspaceId"].map(String::from).into()
    );

    let mut bad = def.clone();
    bad["getConfigOptions"] = json!({});
    assert_eq!(
        super::validate(&bad).unwrap_err().to_string(),
        "getConfigOptions must be an array of steps"
    );

    let mut bad = def.clone();
    bad["getConfigOptions"][1]["forEach"][0]
        .as_object_mut()
        .unwrap()
        .remove("config");
    assert_eq!(
        super::validate(&bad).unwrap_err().to_string(),
        "getConfigOptions[1].forEach[0].config must be a non-empty string for exposeOption"
    );

    let mut bad = def.clone();
    bad["getConfigOptions"][1]["forEach"][0]
        .as_object_mut()
        .unwrap()
        .remove("option");
    assert_eq!(
        super::validate(&bad).unwrap_err().to_string(),
        "getConfigOptions[1].forEach[0].option must be a string or an object for exposeOption"
    );

    let mut bad = def.clone();
    bad["getConfigOptions"][3]["config"] = json!("accountId");
    assert_eq!(
        super::validate(&bad).unwrap_err().to_string(),
        "getConfigOptions offers choices for \"accountId\", which configSchema does not define"
    );

    let mut bad = def.clone();
    bad["getDocuments"] = json!([{"action": "exposeOption", "config": "teamId", "option": "x"}]);
    assert_eq!(
        super::validate(&bad).unwrap_err().to_string(),
        "getDocuments[0].action: exposeOption can only be used in getConfigOptions"
    );

    let mut none = def;
    none["getConfigOptions"] = serde_json::Value::Null;
    super::validate(&none).unwrap();
}

#[test]
fn normalizes_exposed_choices() {
    use crate::model::ConfigOption;
    use serde_json::json;

    let opt = |value: &str, label: &str| ConfigOption {
        value: value.into(),
        label: label.into(),
    };
    let n = |v| super::normalize_option(&v);
    assert_eq!(n(json!("team-1")).unwrap(), opt("team-1", "team-1"));
    assert_eq!(n(json!(42)).unwrap(), opt("42", "42"));
    assert_eq!(
        n(json!({"label": " Main ", "value": "ws_1"})).unwrap(),
        opt("ws_1", "Main")
    );
    assert_eq!(n(json!({"value": 7})).unwrap(), opt("7", "7"));
    assert_eq!(
        n(json!({"value": "a", "label": ""})).unwrap(),
        opt("a", "a")
    );
    for bad in [
        json!(null),
        json!(true),
        json!([]),
        json!(""),
        json!({"label": "No value"}),
        json!({"value": ""}),
        json!({"value": {"id": 1}}),
        json!({"value": "a", "label": ["x"]}),
        json!("x".repeat(1001)),
    ] {
        assert!(n(bad.clone()).is_err(), "{bad}");
    }
}

#[test]
fn decides_between_exposed_choices() {
    use super::{decide_choice, Choice};
    use crate::model::ConfigOption;

    let opts: Vec<ConfigOption> = ["a", "b"]
        .iter()
        .map(|v| ConfigOption {
            value: v.to_string(),
            label: v.to_uppercase(),
        })
        .collect();
    // Empty results: keep a value typed by hand, else report that nothing was found.
    assert_eq!(decide_choice(Some("x"), &[], true), Choice::Keep);
    assert_eq!(decide_choice(None, &[], true), Choice::Empty);
    // One account: take it, even unattended; a valid value is kept.
    assert_eq!(
        decide_choice(None, &opts[..1], false),
        Choice::Select("a".into())
    );
    assert_eq!(
        decide_choice(Some("gone"), &opts[..1], false),
        Choice::Select("a".into())
    );
    // Several accounts: keep a valid value, else ask (or stop when nobody can answer).
    assert_eq!(decide_choice(Some("b"), &opts, false), Choice::Keep);
    assert_eq!(decide_choice(None, &opts, true), Choice::Ask);
    assert_eq!(decide_choice(Some("gone"), &opts, true), Choice::Ask);
    assert_eq!(decide_choice(None, &opts, false), Choice::Unattended);
    // A saved value with stray spaces still matches its choice.
    let current = super::config_text(&serde_json::json!(" b "));
    assert_eq!(current.as_deref(), Some("b"));
    assert_eq!(
        decide_choice(current.as_deref(), &opts, false),
        Choice::Keep
    );
    assert_eq!(super::config_text(&serde_json::json!("  ")), None);
}

/// Pages whose click target is unusable for `delay` ms, or forever: the #9 scenarios and variants.
fn actionable_page(kind: &str, delay: u64) -> String {
    let hit = "window.hits=(window.hits||0)+1";
    // Applied to the page's `#target` once the document is parsed.
    let later = |script: String| {
        format!("<script>const t=document.querySelector('#target');{script}</script>")
    };
    let body = match kind {
        "disabled" => format!(
            "<button id='target' disabled onclick=\"{hit}\">Go</button>{}",
            later(format!("setTimeout(()=>t.disabled=false,{delay})"))
        ),
        "hidden" => format!(
            "<button id='target' style='display:none' onclick=\"{hit}\">Go</button>{}",
            later(format!("setTimeout(()=>t.style.display='',{delay})"))
        ),
        "visibility" => format!(
            "<button id='target' style='visibility:hidden' onclick=\"{hit}\">Go</button>{}",
            later(format!("setTimeout(()=>t.style.visibility='visible',{delay})"))
        ),
        "zero-box" => format!(
            "<button id='target' style='width:0;height:0;padding:0;border:0;overflow:hidden' onclick=\"{hit}\">Go</button>{}",
            later(format!(
                "setTimeout(()=>{{t.style.width='80px';t.style.height='24px'}},{delay})"
            ))
        ),
        "fixed" => format!(
            "<button id='target' style='position:fixed;top:10px;left:10px' onclick=\"{hit}\">Go</button>"
        ),
        "aria" => format!(
            "<button id='target' aria-disabled='true' onclick=\"{hit}\">Go</button>{}",
            later(format!(
                "setTimeout(()=>t.removeAttribute('aria-disabled'),{delay})"
            ))
        ),
        "fieldset" => format!(
            "<fieldset disabled><button id='target' onclick=\"{hit}\">Go</button></fieldset>{}",
            later(format!(
                "setTimeout(()=>t.closest('fieldset').disabled=false,{delay})"
            ))
        ),
        "disabled-forever" => {
            format!("<button id='target' disabled onclick=\"{hit}\">Go</button>")
        }
        "hidden-forever" => format!(
            "<button id='target' style='display:none' onclick=\"{hit}\">Go</button>"
        ),
        "input-disabled" => format!(
            "<input id='target' disabled>{}",
            later(format!("setTimeout(()=>t.disabled=false,{delay})"))
        ),
        "input-readonly" => "<input id='target' readonly>".to_string(),
        // The #9 shape: the button that starts the collection enables late.
        "collect" => format!(
            "<button id='target' disabled onclick=\"location.href='/actionable-ready'\">Collect</button>{}",
            later(format!("setTimeout(()=>t.disabled=false,{delay})"))
        ),
        other => panic!("unknown fixture page {other}"),
    };
    format!(
        "<!doctype html><meta charset='utf-8'><title>Actionable {kind}</title><body>{body}</body>"
    )
}

struct Fixture {
    run: PluginRun,
    url: String,
    server: tokio::task::JoinHandle<()>,
    _dir: tempfile::TempDir,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
        self.run
            .app
            .live
            .lock()
            .unwrap()
            .remove(&self.run.integration.id);
    }
}

impl Fixture {
    async fn new() -> Result<Self> {
        use axum::{routing::get, Router};
        let router = Router::new()
            .route("/", get(|| async { axum::response::Html("<button id='button'>Go</button><input id='input'><div class='row'>one</div><div class='row'>two</div>") }))
            .route("/frame", get(|| async { axum::response::Html(FRAME_HTML) }))
            .route("/frame-churn", get(|| async { axum::response::Html(r#"<!doctype html><iframe></iframe><script>
                const round = Number(sessionStorage.frameRound || 0);
                sessionStorage.frameRound = round + 1;
                const frame = document.querySelector('iframe');
                if (round < 6) frame.onload = () => setTimeout(() => location.reload(), 5);
                frame.src = round < 6 ? '/frame?loading' : '/frame?navigated';
            </script>"#) }))
            .route("/tick", get(|| async { "ok" }))
            .route("/api-churn", get(|| async { axum::response::Html(r#"<!doctype html><script>
                const round = Number(sessionStorage.apiRound || 0);
                sessionStorage.apiRound = round + 1;
                fetch('/api/items', {method: 'POST', body: String(100 + round)})
                    .then((r) => r.text())
                    .then(() => { if (round < 12) setTimeout(() => location.reload(), 30); });
            </script>"#) }))
            .route("/api/items", axum::routing::post(|page: String| async move {
                ([("content-type", "application/json")], format!(r#"{{"page":{page}}}"#))
            }))
            .route("/slow", get(|| async {
                tokio::time::sleep(Duration::from_secs(3)).await;
                "%PDF-1.4\nfixture"
            }))
            .route("/pdf", get(|| async { "%PDF-1.4\ndirect" }))
            .route("/delayed-pdf", get(|| async {
                tokio::time::sleep(Duration::from_millis(150)).await;
                "%PDF-1.4\ndelayed"
            }))
            .route("/fallback-budget", get(|headers: axum::http::HeaderMap| async move {
                tokio::time::sleep(Duration::from_millis(60)).await;
                if headers.contains_key("sec-fetch-mode") { "%PDF-1.4\nbudget" } else { "not a PDF" }
            }))
            .route("/body", get(|| async {
                let chunks = futures_util::stream::once(async {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    Ok::<_, std::io::Error>("%PDF-1.4\nfixture")
                });
                axum::body::Body::from_stream(chunks)
            }))
            .route("/fallback", get(|headers: axum::http::HeaderMap| async move {
                if headers.contains_key("sec-fetch-mode") {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    "%PDF-1.4\nfixture"
                } else { "not a PDF" }
            }))
            .route("/fallback-ok", get(|headers: axum::http::HeaderMap| async move {
                if headers.contains_key("sec-fetch-mode") { "%PDF-1.4\nfallback" } else { "not a PDF" }
            }))
            .route("/actionable", get(|axum::extract::Query(params): axum::extract::Query<
                std::collections::HashMap<String, String>,
            >| async move {
                axum::response::Html(actionable_page(
                    params.get("kind").map(String::as_str).unwrap_or("disabled"),
                    params
                        .get("delay")
                        .and_then(|d| d.parse().ok())
                        .unwrap_or_default(),
                ))
            }))
            .route("/actionable-ready", get(|| async {
                axum::response::Html("<h1 id='invoice-ready'>ready</h1>")
            }))
            .route("/hang", get(|| async {
                std::future::pending::<&'static str>().await
            }))
            .route("/never-ready", get(|| async { axum::response::Html("<img src='/hang'>") }))
            .route("/loading", get(|| async { axum::response::Html("<img src='/slow'>") }))
            .route("/opener", get(|| async { axum::response::Html(OPENER_HTML) }))
            .route("/tab", get(|axum::extract::RawQuery(query): axum::extract::RawQuery| async move {
                let slow = query.as_deref().is_some_and(|q| q.starts_with("slow"));
                tokio::time::sleep(Duration::from_millis(if slow { 1500 } else { 150 })).await;
                axum::response::Html(format!(
                    "<!doctype html><title>Invoice</title><h1 id='invoice-ready'>Invoice {}</h1>",
                    query.unwrap_or_default()
                ))
            }))
            .route("/closing", get(|| async { axum::response::Html(
                "<!doctype html><p id='closing'>closing</p><script>setTimeout(() => window.close(), 100)</script>"
            ) }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let dir = tempfile::tempdir()?;
        let store = Arc::new(crate::store::Store::open(dir.path())?);
        let org = store.org("").id;
        let (app, _) = App::new(store, true);
        let integration = serde_json::from_value(json!({"id":"fixture", "org_id":org,
            "name":"Fixture", "kind":"plugin", "created_at":"2026-12-03T00:00:00Z"}))?;
        let run = match PluginRun::start(
            app,
            integration,
            json!({"name":"Fixture"}),
            "fixture".into(),
        )
        .await
        {
            Ok(run) => run,
            Err(e) => {
                server.abort();
                return Err(e);
            }
        };
        let fixture = Self {
            run,
            url,
            server,
            _dir: dir,
        };
        // Chrome has just started. On a busy Windows computer, its first page can take too long.
        let browser = &fixture.run.browser;
        if browser.navigate(&fixture.url).await.is_err() {
            browser.navigate(&fixture.url).await?;
        }
        Ok(fixture)
    }

    async fn execute(&mut self, step: Value) -> (Result<Flow>, Value) {
        let mut ctx = json!({});
        let steps = [
            step,
            json!({"action":"extract", "script":"true", "variable":"sentinel"}),
        ];
        let result =
            tokio::time::timeout(Duration::from_secs(2), self.run.run_steps(&steps, &mut ctx))
                .await
                .unwrap_or_else(|_| Err(anyhow!("test watchdog expired")));
        (result, ctx)
    }

    async fn paired(&mut self, step: Value) {
        for optional in [None, Some(false), Some(true)] {
            let mut step = step.clone();
            if let Some(optional) = optional {
                step["optional"] = json!(optional);
            }
            let (result, ctx) = self.execute(step.clone()).await;
            if optional == Some(true) {
                assert!(
                    matches!(result, Ok(Flow::Continue)),
                    "{step}: {}",
                    result.err().unwrap()
                );
                assert_eq!(ctx["sentinel"], true, "{step}");
            } else {
                let error = result
                    .err()
                    .unwrap_or_else(|| panic!("required step succeeded: {step}"))
                    .to_string();
                assert!(!error.contains("watchdog"), "{step}: {error}");
                assert!(ctx.get("sentinel").is_none(), "{step}");
            }
        }
    }
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn optional_and_required_failures_share_the_same_fixture() -> Result<()> {
    let mut f = Fixture::new().await?;
    for step in [
        json!({"action":"runJs", "script":"() => { throw new Error('fixture failure') }"}),
        json!({"action":"runJs", "script":"Promise.reject(new Error('fixture rejection'))"}),
        json!({"action":"waitForElement", "selector":"#missing", "timeout":80}),
        json!({"action":"click", "selector":"#missing", "timeout":80}),
        json!({"action":"type", "selector":"#missing", "value":"text", "timeout":80}),
    ] {
        f.paired(step).await;
    }
    f.run.browser.eval("document.querySelector('#button').scrollIntoView = () => { throw new Error('click execution failed') }; document.querySelector('#input').focus = () => { throw new Error('type execution failed') }").await?;
    f.paired(json!({"action":"click", "selector":"#button", "timeout":500}))
        .await;
    f.paired(json!({"action":"type", "selector":"#input", "value":"text", "timeout":500}))
        .await;
    let (result, _) = f
        .execute(json!({"action":"checkElementExists", "selector":"#missing", "optional":true}))
        .await;
    assert!(result.is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn nested_required_errors_propagate_and_rows_are_cleaned_up() -> Result<()> {
    let mut f = Fixture::new().await?;
    let failing = json!({"action":"runJs", "script":"() => { throw new Error('nested failure') }"});
    for step in [
        json!({"action":"if", "script":"true", "then":[failing.clone()]}),
        json!({"action":"runSnippet", "snippet":"fixture", "steps":[failing.clone()]}),
        json!({"action":"extractAll", "selector":".row", "forEach":[failing.clone()]}),
    ] {
        let (result, ctx) = f.execute(step).await;
        assert!(result.is_err());
        assert!(ctx.get("item").is_none());
        assert!(ctx.get("sentinel").is_none());
        assert_eq!(f.run.browser.eval("window.__irRoot == null").await?, true);
    }
    let mut optional = failing;
    optional["optional"] = json!(true);
    let (result, ctx) = f
        .execute(json!({"action":"extractAll", "selector":".row", "forEach":[optional]}))
        .await;
    assert!(result.is_ok());
    assert_eq!(ctx["sentinel"], true);
    let (result, ctx) = f.execute(json!({"action":"extractAll", "selector":".row", "forEach":[{"action":"stop", "message":"done"}]})).await;
    assert!(matches!(result, Ok(Flow::Stop(s)) if s == "done"));
    assert!(ctx.get("item").is_none());
    assert_eq!(f.run.browser.eval("window.__irRoot == null").await?, true);
    f.run.browser.eval("window.rowsVisited = 0").await?;
    let mut ctx = json!({"item":"enclosing"});
    let steps = [json!({"action":"extractAll", "selector":".row", "forEach":[
        {"action":"runJs", "script":"window.rowsVisited++"},
        {"action":"runJs", "script":"() => { throw new Error('row failure') }"}
    ]})];
    assert!(f.run.run_steps(&steps, &mut ctx).await.is_err());
    assert_eq!(ctx["item"], "enclosing");
    assert_eq!(f.run.browser.eval("window.rowsVisited").await?, 1);
    f.run.click_optional = true;
    assert!(f
        .execute(json!({"action":"click", "selector":"#missing", "timeout":80}))
        .await
        .0
        .is_ok());
    assert!(f
        .execute(json!({"action":"click", "selector":"#missing", "optional":false, "timeout":80}))
        .await
        .0
        .is_err());
    f.run.browser.eval("document.querySelector('#button').scrollIntoView = () => { throw new Error('auth click failure') }").await?;
    assert!(f
        .execute(json!({"action":"click", "selector":"#button", "timeout":500}))
        .await
        .0
        .is_err());
    let (result, ctx) = f
        .execute(json!({"action":"stop", "message":"done", "optional":true}))
        .await;
    assert!(matches!(result, Ok(Flow::Stop(s)) if s == "done"));
    assert!(ctx.get("sentinel").is_none());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn waits_and_scripts_obey_deadlines() -> Result<()> {
    let mut f = Fixture::new().await?;
    for step in [
        json!({"action":"waitForNavigation", "timeout":80}),
        json!({"action":"runJs", "script":"new Promise(() => {})", "timeout":80}),
    ] {
        f.paired(step).await;
    }
    for step in [
        json!({"action":"extract", "script":"new Promise(() => {})", "variable":"value", "timeout":80}),
        json!({"action":"extract", "script":"1", "transform":"() => new Promise(() => {})", "timeout":80}),
        json!({"action":"extractAll", "script":"new Promise(() => {})", "forEach":[], "timeout":80}),
        json!({"action":"extractAll", "script":"[]", "transform":"() => new Promise(() => {})", "forEach":[], "timeout":80}),
        json!({"action":"extractAll", "selector":".row", "transform":"() => new Promise(() => {})", "forEach":[], "timeout":80}),
        json!({"action":"extractAll", "script":"[]", "pagination":{"script":"() => new Promise(() => {})"}, "forEach":[], "timeout":80}),
        json!({"action":"if", "script":"new Promise(() => {})", "then":[], "timeout":80}),
        json!({"action":"if", "script":"() => { throw new Error('bad condition') }", "then":[], "timeout":80}),
    ] {
        let action = step["action"].as_str().unwrap().to_string();
        let start = Instant::now();
        let (result, ctx) = f.execute(step).await;
        let error = result.err().expect("required script must fail").to_string();
        assert!(error.contains(&action), "{error}");
        assert!(!error.contains("watchdog"), "{error}");
        assert!(start.elapsed() < Duration::from_secs(1), "{error}");
        assert!(ctx.get("sentinel").is_none());
    }
    // Frequent completed requests prevent both idle heuristics from succeeding.
    f.run
        .browser
        .eval("(async () => { window.traffic = setInterval(() => fetch('/tick'), 30); await fetch('/tick'); })()")
        .await?;
    f.paired(json!({"action":"waitForNetworkIdle", "timeout":120}))
        .await;
    f.run.browser.eval("clearInterval(window.traffic)").await?;
    let start = Instant::now();
    let (result, _) = f
        .execute(json!({"action":"waitForNetworkIdle", "timeout":1500}))
        .await;
    assert!(result.is_ok());
    assert!(start.elapsed() >= Duration::from_millis(300));
    // The URL changes, but a pending image keeps document.readyState at interactive.
    f.run
        .browser
        .eval("setTimeout(() => { location.href='/loading' }, 100)")
        .await?;
    let (result, _) = f
        .execute(json!({"action":"waitForNavigation", "timeout":600}))
        .await;
    let error = result.err().expect("load must time out").to_string();
    assert!(error.contains("waitForNavigation"), "{error}");
    assert!(!error.contains("watchdog"), "{error}");
    f.run.browser.navigate(&f.url).await?;
    f.run
        .browser
        .eval("setTimeout(() => { location.href='/#next' }, 100)")
        .await?;
    assert!(f
        .execute(json!({"action":"waitForNavigation", "timeout":1200}))
        .await
        .0
        .is_ok());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn script_budgets_leave_nested_steps_their_own_time() -> Result<()> {
    let mut f = Fixture::new().await?;
    for step in [
        json!({"action":"runJs", "script":"window.fixtureStatements = true; const x = 1;", "timeout":500}),
        json!({"action":"if", "script":"false", "then":[{"action":"checkElementExists", "selector":"#missing"}], "timeout":500}),
        json!({"action":"if", "script":"true", "then":[{"action":"sleep", "duration":150}], "timeout":80}),
        json!({"action":"extractAll", "script":"[1, 2]", "forEach":[{"action":"sleep", "duration":100}], "timeout":80}),
        json!({"action":"extract", "script":"Promise.resolve(42)", "variable":"value", "timeout":500}),
    ] {
        let (result, ctx) = f.execute(step.clone()).await;
        assert!(result.is_ok(), "{step}: {}", result.err().unwrap());
        assert_eq!(ctx["sentinel"], true);
        if step["action"] == "extract" {
            assert_eq!(ctx["value"], 42);
        }
    }
    let (result, _) = f
        .execute(json!({"action":"runJs", "script":"true", "timeout":0}))
        .await;
    assert!(result.is_err(), "zero budget must expire immediately");
    Ok(())
}

#[test]
fn timeout_defaults_and_explicit_zero_are_preserved() {
    assert_eq!(
        timeout_of(&json!({}), STEP_TIMEOUT_MS),
        Duration::from_secs(15)
    );
    assert_eq!(
        timeout_of(&json!({"timeout":0}), STEP_TIMEOUT_MS),
        Duration::ZERO
    );
    assert_eq!(
        timeout_of(&json!({"timeout":42}), STEP_TIMEOUT_MS),
        Duration::from_millis(42)
    );
    assert_eq!(WAIT_NAVIGATION_MS, 10_000);
    assert_eq!(WAIT_NETWORK_IDLE_MS, 30_000);
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn pdf_downloads_share_one_budget_and_never_save_after_expiry() -> Result<()> {
    let mut f = Fixture::new().await?;
    for (n, path) in ["/slow", "/body", "/fallback", "/fallback-budget"]
        .into_iter()
        .enumerate()
    {
        let id = format!("timeout-{n}");
        let start = Instant::now();
        let (result, ctx) = f
            .execute(json!({"action":"downloadPdf", "url":path, "timeout":100,
            "optional":true, "document":{"id":id, "date":"2026-12-03"}}))
            .await;
        let error = result.err().expect("PDF timeout must fail").to_string();
        assert!(
            error.contains("downloadPdf") && error.contains("timed out"),
            "{error}"
        );
        assert!(start.elapsed() < Duration::from_secs(1), "{error}");
        assert!(ctx.get("sentinel").is_none());
        assert!(!f.run.app.store.knows(&f.run.integration.id, &id));
    }
    let dir = &f.run.browser.download_dir;
    std::fs::write(dir.join("partial.crdownload"), b"%PDF-1.4\npartial")?;
    for complete in [false, true] {
        if complete {
            std::fs::write(
                f.run.browser.download_dir.join("unstable.pdf"),
                b"%PDF-1.4\nfixture",
            )?;
        }
        let (result, _) = f
            .execute(json!({"action":"waitForPdfDownload", "timeout":80,
            "document":{"id":"wait-timeout", "date":"2026-12-03"}}))
            .await;
        let error = result.err().expect("PDF wait must fail").to_string();
        assert!(error.contains("waitForPdfDownload"), "{error}");
        assert!(!f.run.app.store.knows(&f.run.integration.id, "wait-timeout"));
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn successful_pdf_paths_save_documents() -> Result<()> {
    let mut f = Fixture::new().await?;
    for (n, path) in [
        "/pdf",
        "/fallback-ok",
        "/delayed-pdf",
        "data:application/pdf;base64,JVBERi0xLjQKZml4dHVyZQ==",
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("saved-{n}");
        let (result, ctx) = f
            .execute(json!({"action":"downloadPdf", "url":path, "timeout":1500,
            "document":{"id":id, "date":"2026-12-03"}}))
            .await;
        assert!(result.is_ok(), "{path}: {}", result.err().unwrap());
        assert_eq!(ctx["sentinel"], true);
        assert!(f.run.app.store.knows(&f.run.integration.id, &id));
    }
    std::fs::write(
        f.run.browser.download_dir.join("finished.pdf"),
        b"%PDF-1.4\nfinished",
    )?;
    let (result, _) = f
        .execute(json!({"action":"waitForPdfDownload", "timeout":1500,
        "document":{"id":"finished", "date":"2026-12-03"}}))
        .await;
    assert!(result.is_ok());
    assert!(f.run.app.store.knows(&f.run.integration.id, "finished"));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn the_log_names_the_document_that_has_the_same_pdf() -> Result<()> {
    let mut f = Fixture::new().await?;
    *f.run.app.current.lock().unwrap() = Some(serde_json::from_value(json!({
        "id":"fixture", "org_id":"", "started_at":Utc::now(), "finished_at":null,
        "mode":"all", "trigger":"test", "new_documents":0,
        "items":[{"integration_id":"fixture", "name":"Fixture", "status":"collecting", "found":0, "new":0}]
    }))?);
    for id in ["first", "second"] {
        let (result, _) = f
            .execute(json!({"action":"downloadPdf", "url":"/pdf", "timeout":1500,
            "document":{"id":id, "date":"2026-12-03"}}))
            .await;
        assert!(result.is_ok());
    }
    assert!(!f.run.app.store.knows(&f.run.integration.id, "second"));
    let current = f.run.app.current.lock().unwrap();
    let item = &current.as_ref().unwrap().items[0];
    assert_eq!((item.found, item.new), (2, 1));
    let line = "Skipped invoice second: the same file is already saved as first";
    assert!(
        item.log.iter().any(|entry| entry.contains(line)),
        "{:?}",
        item.log
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn selector_errors_do_not_become_false_conditions_or_auth_skips() -> Result<()> {
    let mut f = Fixture::new().await?;
    let (result, ctx) = f
        .execute(json!({"action":"if", "selector":"[", "then":[], "else":[]}))
        .await;
    assert!(result.is_err(), "invalid selector must fail the condition");
    assert!(ctx.get("sentinel").is_none());
    f.run.click_optional = true;
    let (result, ctx) = f
        .execute(json!({"action":"click", "selector":"[", "timeout":80}))
        .await;
    assert!(
        result.is_err(),
        "auth default must not skip invalid selectors"
    );
    assert!(ctx.get("sentinel").is_none());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn row_cleanup_survives_child_navigation() -> Result<()> {
    let mut f = Fixture::new().await?;
    for stop in [false, true] {
        f.run.browser.navigate(&f.url).await?;
        let mut children =
            vec![json!({"action":"navigate", "url":f.url, "waitForNetworkIdle":false})];
        if stop {
            children.push(json!({"action":"stop", "message":"done"}));
        }
        let (result, ctx) = f
            .execute(json!({"action":"extractAll", "selector":".row", "forEach":children}))
            .await;
        if stop {
            assert!(matches!(result, Ok(Flow::Stop(s)) if s == "done"));
        } else {
            assert!(result.is_ok(), "{}", result.err().unwrap());
        }
        assert!(ctx.get("item").is_none());
        assert_eq!(f.run.browser.eval("window.__irRoot == null").await?, true);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn pagination_conditions_fail_on_error_and_timeout() -> Result<()> {
    let mut f = Fixture::new().await?;
    for condition in [
        "() => new Promise(() => {})",
        "() => false",
        "() => { throw new Error('bad pagination') }",
    ] {
        let start = Instant::now();
        let (result, ctx) = f
            .execute(
                json!({"action":"extractAll", "selector":".row", "timeout":700,
            "pagination":{"selector":"#button", "waitForCondition":condition}, "forEach":[]}),
            )
            .await;
        let error = result.err().expect("pagination wait must fail").to_string();
        assert!(error.contains("extractAll pagination condition"), "{error}");
        assert!(!error.contains("watchdog"), "{error}");
        assert!(start.elapsed() < Duration::from_secs(2), "{error}");
        assert!(ctx.get("sentinel").is_none());
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn click_budget_includes_settling_delay() -> Result<()> {
    let mut f = Fixture::new().await?;
    let start = Instant::now();
    let (result, ctx) = f
        .execute(json!({"action":"click", "selector":"#button", "timeout":80}))
        .await;
    let error = result
        .err()
        .expect("settling exceeds click budget")
        .to_string();
    assert!(
        error.contains("click") && error.contains("timed out"),
        "{error}"
    );
    assert!(ctx.get("sentinel").is_none());
    assert!(start.elapsed() < Duration::from_millis(250));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn auth_click_does_not_skip_selector_execution_errors() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.run.click_optional = true;
    let (result, ctx) = f
        .execute(json!({"action":"click", "selector":"[", "timeout":80}))
        .await;
    assert!(
        result.is_err(),
        "invalid selector is not a missing auth target"
    );
    assert!(ctx.get("sentinel").is_none());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn click_waits_until_the_target_is_clickable() -> Result<()> {
    let mut f = Fixture::new().await?;
    for kind in [
        "disabled",
        "hidden",
        "visibility",
        "zero-box",
        "aria",
        "fieldset",
    ] {
        f.run
            .browser
            .navigate(&format!("{}/actionable?kind={kind}&delay=1200", f.url))
            .await?;
        let started = Instant::now();
        let (result, ctx) = f
            .execute(json!({"action":"click", "selector":"#target", "timeout":3000}))
            .await;
        result.unwrap_or_else(|error| panic!("{kind}: {error}"));
        assert_eq!(ctx["sentinel"], true, "{kind}");
        assert_eq!(f.run.browser.eval("window.hits").await?, 1, "{kind}");
        assert!(
            started.elapsed() >= Duration::from_millis(1000),
            "{kind}: the click did not wait for the target"
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn click_does_not_mistake_fixed_controls_for_hidden_ones() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.run
        .browser
        .navigate(&format!("{}/actionable?kind=fixed", f.url))
        .await?;
    let started = Instant::now();
    let (result, ctx) = f
        .execute(json!({"action":"click", "selector":"#target", "timeout":3000}))
        .await;
    result.expect("a position:fixed control is visible");
    assert_eq!(ctx["sentinel"], true);
    assert_eq!(f.run.browser.eval("window.hits").await?, 1);
    assert!(
        started.elapsed() < Duration::from_millis(1000),
        "a visible control is clicked without waiting"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn click_reports_whether_the_target_stayed_hidden_or_disabled() -> Result<()> {
    let mut f = Fixture::new().await?;
    for (kind, reason) in [
        ("disabled-forever", "disabled"),
        ("hidden-forever", "hidden"),
    ] {
        f.run
            .browser
            .navigate(&format!("{}/actionable?kind={kind}", f.url))
            .await?;
        let (result, ctx) = f
            .execute(json!({"action":"click", "selector":"#target", "timeout":300}))
            .await;
        let error = result
            .err()
            .unwrap_or_else(|| panic!("{kind}: a target that never becomes clickable fails"))
            .to_string();
        assert!(
            error.contains("#target") && error.contains(reason),
            "{kind}: {error}"
        );
        assert!(ctx.get("sentinel").is_none(), "{kind}");
        let (result, ctx) = f
            .execute(
                json!({"action":"click", "selector":"#target", "optional":true, "timeout":300}),
            )
            .await;
        assert!(
            matches!(result, Ok(Flow::Continue)),
            "{kind}: optional click skipped"
        );
        assert_eq!(ctx["sentinel"], true, "{kind}");
    }
    // A target that never appears keeps its missing-target wording.
    let (result, _) = f
        .execute(json!({"action":"click", "selector":"#missing", "timeout":300}))
        .await;
    assert!(
        result
            .err()
            .unwrap_or_else(|| panic!("a missing target is still a missing target"))
            .to_string()
            .contains("did not appear"),
        "a missing target is still a missing target"
    );
    // `force` restores existence-only waiting for a target the plugin knows is clickable.
    f.run
        .browser
        .navigate(&format!("{}/actionable?kind=hidden-forever", f.url))
        .await?;
    let (result, ctx) = f
        .execute(json!({"action":"click", "selector":"#target", "force":true, "timeout":2000}))
        .await;
    result.expect("force skips the actionability wait");
    assert_eq!(ctx["sentinel"], true);
    assert_eq!(f.run.browser.eval("window.hits").await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn type_waits_until_the_field_accepts_text() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.run
        .browser
        .navigate(&format!(
            "{}/actionable?kind=input-disabled&delay=1200",
            f.url
        ))
        .await?;
    let (result, ctx) = f
        .execute(json!({"action":"type", "selector":"#target", "value":"typed", "timeout":3000}))
        .await;
    result.expect("typing waits for the field to be enabled");
    assert_eq!(ctx["sentinel"], true);
    assert_eq!(
        f.run
            .browser
            .eval("document.querySelector('#target').value")
            .await?,
        "typed"
    );
    f.run
        .browser
        .navigate(&format!("{}/actionable?kind=input-readonly", f.url))
        .await?;
    let (result, _) = f
        .execute(json!({"action":"type", "selector":"#target", "value":"typed", "timeout":300}))
        .await;
    let error = result
        .err()
        .unwrap_or_else(|| panic!("a read-only field cannot be typed into"))
        .to_string();
    assert!(error.contains("read only"), "{error}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn collector_sequence_survives_a_button_that_enables_late() -> Result<()> {
    let mut f = Fixture::new().await?;
    // The #9 fixture's delays: every one of them used to break the second step at 600 ms.
    for delay in [0, 200, 600, 1200] {
        f.run
            .browser
            .navigate(&format!("{}/actionable?kind=collect&delay={delay}", f.url))
            .await?;
        let steps = json!([
            {"action":"click", "selector":"#target", "timeout":3000},
            {"action":"waitForElement", "selector":"#invoice-ready", "timeout":3000},
        ]);
        let mut ctx = json!({});
        tokio::time::timeout(
            Duration::from_secs(10),
            f.run.run_steps(steps.as_array().unwrap(), &mut ctx),
        )
        .await
        .map_err(|_| anyhow!("test watchdog expired at delay {delay}"))?
        .unwrap_or_else(|error| panic!("delay {delay}: {error}"));
        assert_eq!(
            f.run
                .browser
                .eval("document.querySelector('#invoice-ready').id")
                .await?,
            "invoice-ready",
            "delay {delay}"
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn navigation_wait_observes_preceding_click_or_script_once() -> Result<()> {
    let mut f = Fixture::new().await?;
    for trigger in ["click", "runJs"] {
        f.run.browser.navigate(&f.url).await?;
        f.run
            .browser
            .eval("document.querySelector('#button').onclick = () => { location.href='/tick'; }")
            .await?;
        let step = if trigger == "click" {
            json!({"action":"click", "selector":"#button", "timeout":1200})
        } else {
            json!({"action":"runJs", "script":"() => { location.href='/tick'; }", "timeout":1200})
        };
        let steps = [
            step,
            json!({"action":"waitForNavigation", "timeout":1200}),
            json!({"action":"extract", "script":"location.pathname", "variable":"path"}),
        ];
        let mut ctx = json!({});
        let result = f.run.run_steps(&steps, &mut ctx).await;
        assert!(
            result.is_ok(),
            "{trigger} navigation failed: {}",
            result.err().unwrap()
        );
        assert_eq!(ctx["path"], "/tick");
        // Neither the consumed event nor an old fixture navigation can satisfy a new wait.
        let (result, ctx) = f
            .execute(json!({"action":"waitForNavigation", "timeout":100}))
            .await;
        let error = result
            .err()
            .expect("second wait must need a new navigation")
            .to_string();
        assert!(
            error.contains("waitForNavigation") && error.contains("timed out"),
            "{error}"
        );
        assert!(ctx.get("sentinel").is_none());
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn consecutive_navigation_waits_require_distinct_events() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.run
        .browser
        .eval("setTimeout(() => { location.href='/tick' }, 100)")
        .await?;
    let mut ctx = json!({});
    let steps = [
        json!({"action":"waitForNavigation", "timeout":1200}),
        json!({"action":"waitForNavigation", "timeout":100}),
    ];
    let started = Instant::now();
    let result = f.run.run_steps(&steps, &mut ctx).await;
    let error = result
        .err()
        .expect("second wait must not reuse the first navigation")
        .to_string();
    assert!(error.contains("timed out after 100 ms"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(1));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn navigation_wait_ignores_iframes_and_detects_same_url_reload() -> Result<()> {
    let mut f = Fixture::new().await?;
    let mut ctx = json!({});
    let steps = [
        json!({"action":"runJs", "script":"() => { const frame = document.createElement('iframe'); frame.src = '/tick'; frame.onload = () => { window.subframeLoaded = true }; document.body.append(frame); }"}),
        json!({"action":"waitForNavigation", "timeout":400}),
    ];
    let result = f.run.run_steps(&steps, &mut ctx).await;
    assert!(
        result.is_err(),
        "iframe navigation must not satisfy the main-frame wait"
    );
    assert_eq!(f.run.browser.eval("window.subframeLoaded").await?, true);
    f.run
        .browser
        .eval("document.querySelector('#button').onclick = () => { location.reload() }")
        .await?;
    let steps = [
        json!({"action":"click", "selector":"#button", "timeout":1200}),
        json!({"action":"waitForNavigation", "timeout":1200}),
    ];
    let result = f.run.run_steps(&steps, &mut ctx).await;
    assert!(result.is_ok(), "reload failed: {}", result.err().unwrap());
    assert_eq!(f.run.browser.url().await, format!("{}/", f.url));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn enclosing_navigation_wait_cannot_reuse_a_nested_waits_event() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.run
        .browser
        .eval("document.querySelector('#button').onclick = () => { location.href='/tick' }")
        .await?;
    let steps = [
        json!({"action":"if", "script":"true", "then":[
            {"action":"click", "selector":"#button", "timeout":1200},
            {"action":"waitForNavigation", "timeout":1200}
        ]}),
        json!({"action":"waitForNavigation", "timeout":100}),
    ];
    let mut ctx = json!({});
    let result = f.run.run_steps(&steps, &mut ctx).await;
    let error = result
        .err()
        .expect("outer wait must need an event not consumed by its child")
        .to_string();
    assert!(error.contains("timed out after 100 ms"), "{error}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn pagination_lookup_and_click_errors_fail_required_extraction() -> Result<()> {
    let mut f = Fixture::new().await?;
    for selector in ["[", "#button"] {
        f.run.browser.eval("document.querySelector('#button').scrollIntoView = () => { throw new Error('pagination click failed') }").await?;
        let (result, ctx) = f
            .execute(
                json!({"action":"extractAll", "selector":".row", "timeout":800,
            "pagination":{"selector":selector}, "forEach":[]}),
            )
            .await;
        let error = result
            .err()
            .expect("pagination execution errors must fail extraction")
            .to_string();
        assert!(error.contains("extractAll pagination"), "{error}");
        assert!(!error.contains("watchdog"), "{error}");
        assert!(ctx.get("sentinel").is_none());
    }
    Ok(())
}

async fn pagination_timeout_case(setup: &str) -> Result<()> {
    let mut f = Fixture::new().await?;
    f.run.browser.eval(setup).await?;
    let started = Instant::now();
    let (result, ctx) = f
        .execute(
            json!({"action":"extractAll", "selector":".row", "timeout":80,
        "pagination":{"selector":"#button", "waitForCondition":"true"}, "forEach":[]}),
        )
        .await;
    let error = result
        .err()
        .expect("pagination must honor extraction timeout")
        .to_string();
    assert!(
        error.contains("extractAll pagination") && error.contains("timed out"),
        "{error}"
    );
    assert!(started.elapsed() < Duration::from_secs(1), "{error}");
    assert!(ctx.get("sentinel").is_none());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn pagination_lookup_obeys_extraction_timeout() -> Result<()> {
    pagination_timeout_case("Object.defineProperty(document.querySelector('#button'), 'disabled', { get() { const end = Date.now() + 500; while (Date.now() < end) {} return false; } })").await
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn pagination_click_obeys_extraction_timeout() -> Result<()> {
    pagination_timeout_case("document.querySelector('#button').scrollIntoView = () => { const end = Date.now() + 500; while (Date.now() < end) {} }").await
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn bounded_pagination_preserves_foreach_child_budgets() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.run.browser.eval("window.processed = 0; document.querySelector('#button').onclick = () => { document.querySelectorAll('.row').forEach((row, i) => { row.textContent = 'next-' + i }); document.querySelector('#button').disabled = true; }").await?;
    let steps = [
        json!({"action":"extractAll", "selector":".row", "timeout":1500,
        "pagination":{"selector":"#button", "waitForCondition":"true"}, "forEach":[
            {"action":"sleep", "duration":450}, {"action":"runJs", "script":"window.processed++"}
        ]}),
    ];
    let mut ctx = json!({});
    let result =
        tokio::time::timeout(Duration::from_secs(8), f.run.run_steps(&steps, &mut ctx)).await?;
    assert!(result.is_ok(), "{}", result.err().unwrap());
    assert_eq!(f.run.browser.eval("window.processed").await?, 4);
    assert!(ctx.get("item").is_none());
    Ok(())
}

#[test]
fn scope_selector_false_is_the_only_document_override() {
    assert_eq!(super::scope_of(&json!({"action":"click"})), Scope::Row);
    assert_eq!(super::scope_of(&json!({"scopeSelector": null})), Scope::Row);
    assert_eq!(super::scope_of(&json!({"scopeSelector": true})), Scope::Row);
    assert_eq!(
        super::scope_of(&json!({"scopeSelector": false})),
        Scope::Document
    );

    let mut def = super::example_plugin();
    for value in [json!(true), json!(false), Value::Null] {
        def["getDocuments"] = json!([{"action":"click", "selector":"#a", "scopeSelector": value}]);
        super::validate(&def).unwrap();
    }
    def["getDocuments"] = json!([{"action":"click", "selector":"#a", "scopeSelector":"false"}]);
    let error = super::validate(&def).unwrap_err().to_string();
    assert_eq!(
        error,
        "getDocuments[0].scopeSelector must be true, false or null"
    );
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn scope_selector_false_reaches_the_page_from_a_row() -> Result<()> {
    let mut f = Fixture::new().await?;
    let part = |label: &str, extra: &str| {
        format!("<span class='cell'>{label}</span><input class='field'><select class='pick'><option>a</option><option>b</option><option>c</option></select><button class='hit' onclick='this.dataset.hits = (+this.dataset.hits || 0) + 1'>{label}</button>{extra}")
    };
    let html = format!(
        "<div id='scope-page'>{}</div><div class='srow'>{}</div><div class='srow'>{}</div>",
        part("page", "<span id='page-only'>only</span>"),
        part("r1", ""),
        part("r2", "")
    );
    f.run
        .browser
        .eval(&format!(
            "document.body.insertAdjacentHTML('beforeend', {}); window.seen = []",
            js_str(&html)
        ))
        .await?;
    let record = |label: &str, var: &str| json!({"action":"runJs", "script": format!("window.seen.push('{label}={{{{{var}}}}}')")});
    let page = json!({"scopeSelector": false});
    let with_page = |mut step: Value| {
        step.as_object_mut()
            .unwrap()
            .extend(page.as_object().unwrap().clone());
        step
    };
    let for_each = json!([
        {"action":"extract", "selector":".cell", "variable":"a"},
        record("default", "a"),
        with_page(json!({"action":"extract", "selector":".cell", "variable":"a"})),
        record("page", "a"),
        // The next step uses its own (row) scope again.
        {"action":"extract", "fields":{"c":".cell"}, "variable":"f"},
        record("fields", "f.c"),
        with_page(json!({"action":"extract", "fields":{"c":".cell"}, "variable":"f"})),
        record("pageFields", "f.c"),
        {"action":"click", "selector":".hit"},
        with_page(json!({"action":"click", "selector":".hit"})),
        {"action":"type", "selector":".field", "value":"row"},
        with_page(json!({"action":"type", "selector":".field", "value":"page"})),
        {"action":"dropdownSelect", "selector":".pick", "value":"b"},
        with_page(json!({"action":"dropdownSelect", "selector":".pick", "value":"c"})),
        {"action":"if", "selector":"#page-only",
            "then":[{"action":"runJs", "script":"window.seen.push('if=then')"}],
            "else":[{"action":"runJs", "script":"window.seen.push('if=else')"}]},
        with_page(json!({"action":"if", "selector":"#page-only",
            "then":[
                {"action":"runJs", "script":"window.seen.push('pageIf=then')"},
                // Children of a page-scoped if still default to the row.
                {"action":"extract", "selector":".cell", "variable":"a"},
                record("inThen", "a")
            ],
            "else":[{"action":"runJs", "script":"window.seen.push('pageIf=else')"}]})),
        with_page(json!({"action":"waitForElement", "selector":"#page-only", "timeout":500})),
        with_page(json!({"action":"checkElementExists", "selector":"#page-only"}))
    ]);
    let mut ctx = json!({});
    let steps = [json!({"action":"extractAll", "selector":".srow", "forEach":for_each})];
    let result = tokio::time::timeout(Duration::from_secs(20), f.run.run_steps(&steps, &mut ctx))
        .await
        .unwrap_or_else(|_| Err(anyhow!("test watchdog expired")));
    assert!(
        matches!(result, Ok(Flow::Continue)),
        "{}",
        result.err().unwrap()
    );

    let seen = f.run.browser.eval("window.seen").await?;
    let row = |r: &str| {
        vec![
            format!("default={r}"),
            "page=page".into(),
            format!("fields={r}"),
            "pageFields=page".into(),
            "if=else".into(),
            "pageIf=then".into(),
            format!("inThen={r}"),
        ]
    };
    let mut want = row("r1");
    want.extend(row("r2"));
    assert_eq!(seen, json!(want));

    let state = f.run.browser.eval(
        "[...document.querySelectorAll('#scope-page, .srow')].map(el => [el.querySelector('.hit').dataset.hits, el.querySelector('.field').value, el.querySelector('.pick').value])",
    ).await?;
    assert_eq!(
        state,
        json!([["2", "page", "c"], ["1", "row", "b"], ["1", "row", "b"]])
    );

    // Without the override a page-only target is missing inside a row.
    let steps = [
        json!({"action":"extractAll", "selector":".srow", "forEach":[
            {"action":"click", "selector":"#page-only", "timeout":200}
        ]}),
    ];
    let result = tokio::time::timeout(Duration::from_secs(5), f.run.run_steps(&steps, &mut ctx))
        .await
        .unwrap_or_else(|_| Err(anyhow!("test watchdog expired")));
    let error = result
        .err()
        .expect("row-scoped click must miss a page-only target");
    assert!(error.is::<MissingTarget>(), "{error}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn nested_pagination_clicks_the_page_button_it_found() -> Result<()> {
    let mut f = Fixture::new().await?;
    // The next button is outside the outer loop's rows, like most list pagers.
    f.run.browser.eval(r#"
        document.body.insertAdjacentHTML('beforeend', "<div id='pager'><span class='pitem'>p1</span></div><button id='next'>next</button>");
        document.querySelector('#next').onclick = (e) => {
            document.querySelector('#pager').innerHTML = "<span class='pitem'>p2</span>";
            e.target.disabled = true;
        };
        window.innerSeen = [];
    "#).await?;
    let steps = [json!({"action":"extractAll", "selector":".row", "forEach":[
        {"action":"extractAll", "selector":".pitem", "variable":"p", "timeout":2000,
            "pagination":{"selector":"#next", "waitForCondition":"true"},
            "forEach":[{"action":"runJs", "script":"window.innerSeen.push('{{p}}')"}]},
        {"action":"stop", "message":"first row done"}
    ]})];
    let mut ctx = json!({});
    let result = tokio::time::timeout(Duration::from_secs(10), f.run.run_steps(&steps, &mut ctx))
        .await
        .unwrap_or_else(|_| Err(anyhow!("test watchdog expired")));
    assert!(
        matches!(&result, Ok(Flow::Stop(s)) if s == "first row done"),
        "{}",
        result.err().map(|e| e.to_string()).unwrap_or_default()
    );
    assert_eq!(
        f.run.browser.eval("window.innerSeen").await?,
        json!(["p1", "p2"])
    );
    Ok(())
}

const FRAME_HTML: &str = r#"<!doctype html><body style="margin:20px;height:1200px">
<script>window.frameGlobal = 'frame'; window.hits = 0; if (location.search === '?navigated') document.body.id = 'navigated';</script>
<button id="button" onclick="window.hits++; window.trusted = event.isTrusted">Go</button>
<input id="input"><select id="pick"><option>a</option><option>b</option></select>
<div class="row"><span class="cell">one</span><button class="hit" onclick="this.dataset.hit='yes'">hit</button></div>
<div class="row"><span class="cell">two</span><button class="hit" onclick="this.dataset.hit='yes'">hit</button></div>
<button id="next" onclick="document.querySelector('.row .cell').textContent='next';this.disabled=true">next</button>
</body>"#;

impl Fixture {
    async fn frames(&self) -> Result<()> {
        let second = format!(
            "{}/frame?second",
            self.url.replace("127.0.0.1", "localhost")
        );
        self.run.browser.eval(&format!(r#"Promise.all(['/frame?first', {}].map(src => new Promise(resolve => {{
            const el = document.createElement('iframe'); el.src = src;
            el.style = 'display:block;margin:80px 0 0 100px;border:7px solid black;width:600px;height:350px';
            el.onload = resolve; document.body.append(el);
        }}))).then(() => true)"#, js_str(&second))).await?;
        Ok(())
    }
}

#[test]
fn iframe_validation_rejects_non_boolean_non_string_targets() {
    for value in [Value::Null, json!(42), json!([]), json!({})] {
        let step = json!({"action":"runJs", "script":"true", "iframe":value});
        let error = validate_steps(&json!([step]), "getDocuments")
            .unwrap_err()
            .to_string();
        assert_eq!(error, "getDocuments[0].iframe must be a boolean or string");
    }
    for value in [
        json!(false),
        json!(true),
        json!(""),
        json!("{{config.frame}}*"),
    ] {
        validate_steps(
            &json!([{"action":"runJs", "script":"true", "iframe":value}]),
            "steps",
        )
        .unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn iframe_actions_target_first_and_cross_site_source_match() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.frames().await?;
    for target in [json!(true), json!("second")] {
        let mut ctx = json!({});
        let steps = json!([
            {"action":"runJs", "iframe":target, "script":"window.frameGlobal = 'changed'; const extra = 1;"},
            {"action":"waitForElement", "iframe":target, "selector":"#input"},
            {"action":"click", "iframe":target, "selector":"#button", "native":true},
            {"action":"type", "iframe":target, "selector":"#input", "value":"typed"},
            {"action":"dropdownSelect", "iframe":target, "selector":"#pick", "value":"b"},
            {"action":"extract", "iframe":target, "script":"[frameGlobal, hits, trusted, document.querySelector('#input').value, document.querySelector('#pick').value]", "variable":"state"},
            {"action":"extract", "iframe":target, "fields":{"text":".cell"}, "variable":"fields"},
            {"action":"extract", "iframe":target, "selector":".cell", "transform":"v => frameGlobal + ':' + v", "variable":"text"},
            {"action":"runJs", "iframe":false, "script":"window.mainTouched = true"},
            {"action":"extract", "script":"[window.mainTouched, window.frameGlobal, document.querySelector('#input').value]", "variable":"main"}
        ]);
        f.run.run_steps(steps.as_array().unwrap(), &mut ctx).await?;
        assert_eq!(ctx["state"], json!(["changed", 1, true, "typed", "b"]));
        assert_eq!(ctx["fields"], json!({"text":"one"}));
        assert_eq!(ctx["text"], "changed:one");
        assert_eq!(ctx["main"], json!([true, null, ""]));
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn iframe_click_and_type_wait_for_the_owner_to_be_visible() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.frames().await?;
    for (index, target) in [(0, json!(true)), (1, json!("second"))] {
        for action in ["click", "type"] {
            let steps = json!([
                {"action":"runJs", "iframe":target, "script":"window.hits=0; document.querySelector('#input').value=''"},
                {"action":"runJs", "script":format!("const owner=document.querySelectorAll('iframe')[{index}]; owner.style.visibility='hidden'; setTimeout(()=>owner.style.visibility='visible',800)")},
                {"action":action, "iframe":target, "selector":if action == "click" { "#button" } else { "#input" }, "native":true, "value":"typed", "timeout":3000},
                {"action":"extract", "iframe":target, "script":"[hits, window.trusted, document.querySelector('#input').value]", "variable":"state"}
            ]);
            let mut ctx = json!({});
            f.run.run_steps(steps.as_array().unwrap(), &mut ctx).await?;
            if action == "click" {
                assert_eq!(
                    ctx["state"],
                    json!([1, true, ""]),
                    "{target}: native click must reach the visible frame"
                );
            } else {
                assert_eq!(
                    ctx["state"][2], "typed",
                    "{target}: text must reach the visible frame"
                );
            }
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn iframe_hidden_owner_fails_required_steps_and_skips_optional_ones() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.frames().await?;
    f.run
        .browser
        .eval("document.querySelectorAll('iframe').forEach(el => el.style.visibility='hidden')")
        .await?;
    f.run.click_optional = true;
    for target in [json!(true), json!("second")] {
        for action in ["click", "type"] {
            for optional in [false, true] {
                let (result, ctx) = f.execute(json!({"action":action, "iframe":target, "selector":"#input", "value":"typed", "timeout":300, "optional":optional})).await;
                if optional {
                    result?;
                    assert_eq!(ctx["sentinel"], true);
                } else {
                    let error = result
                        .err()
                        .expect("a hidden frame cannot be used")
                        .to_string();
                    assert!(error.contains("hidden"), "{error}");
                    assert!(ctx.get("sentinel").is_none());
                }
            }
        }
        let (result, _) = f
            .execute(
                json!({"action":"click", "iframe":target, "selector":"#button", "timeout":300}),
            )
            .await;
        assert!(
            result.is_err(),
            "auth must not skip an existing target in a hidden frame"
        );
        let (result, _) = f.execute(json!({"action":"click", "iframe":target, "selector":"#button", "force":true, "timeout":1000})).await;
        result?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn iframe_missing_and_delayed_frames_obey_step_deadlines() -> Result<()> {
    let mut f = Fixture::new().await?;
    for action in [
        "runJs",
        "waitForElement",
        "click",
        "type",
        "dropdownSelect",
        "extract",
        "extractAll",
    ] {
        let (result, ctx) = f.execute(json!({"action":action, "iframe":"absent", "selector":"#button", "script":"true", "value":"a", "timeout":80, "forEach":[]})).await;
        let error = result.err().expect("missing frame must fail").to_string();
        assert!(!error.contains("watchdog"), "{error}");
        assert!(error.contains("frame"), "{error}");
        assert!(ctx.get("sentinel").is_none());
    }
    for action in ["runJs", "waitForElement", "click", "type"] {
        let (result, ctx) = f.execute(json!({"action":action, "iframe":true, "selector":"#button", "script":"true", "optional":true, "timeout":80})).await;
        assert!(result.is_ok());
        assert_eq!(ctx["sentinel"], true);
    }
    f.run.click_optional = true;
    assert!(f
        .execute(json!({"action":"click", "iframe":true, "selector":"#button", "timeout":80}))
        .await
        .0
        .is_err());
    f.run.browser.eval("setTimeout(() => { const el = document.createElement('iframe'); el.src='/frame?delayed'; document.body.append(el) }, 100)").await?;
    let (result, _) = f.execute(json!({"action":"waitForElement", "iframe":"delayed", "selector":"#input", "timeout":1200})).await;
    result?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn iframe_extract_all_timeout_reports_the_target_frame() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.frames().await?;
    for extraction in [
        json!({"script":"new Promise(() => {})"}),
        json!({"selector":".cell", "transform":"() => new Promise(() => {})"}),
    ] {
        let mut step = extraction;
        step["action"] = json!("extractAll");
        step["iframe"] = json!("second");
        step["timeout"] = json!(80);
        step["forEach"] = json!([]);
        let (result, ctx) = f.execute(step).await;
        let error = result.err().expect("extraction must time out").to_string();
        assert!(error.contains("timed out"), "{error}");
        assert!(
            error.contains("iframe") && error.contains("second"),
            "{error}"
        );
        assert!(ctx.get("sentinel").is_none());
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn iframe_extract_all_keeps_rows_and_pagination_in_owning_document() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.frames().await?;
    let mut ctx = json!({"item":"enclosing"});
    let steps = json!([
        {"action":"runJs", "script":"window.seen=[]"},
        {"action":"extractAll", "iframe":"second", "selector":".row", "fields":{"text":".cell"}, "forEach":[
            {"action":"extract", "iframe":"second", "selector":".cell", "variable":"cell"},
            {"action":"click", "iframe":"second", "selector":".hit"},
            {"action":"extract", "iframe":"second", "scopeSelector":false, "selector":".cell", "variable":"first"},
            {"action":"runJs", "script":"window.seen.push(['{{cell}}','{{first}}','{{item.text}}'])"}
        ]},
        {"action":"extract", "script":"window.seen", "variable":"seen"},
        {"action":"extract", "iframe":"second", "script":"[...document.querySelectorAll('.hit')].map(el => el.dataset.hit)", "variable":"hits"},
        {"action":"extractAll", "iframe":true, "selector":".cell", "pagination":{"selector":"#next", "waitForCondition":"true"}, "forEach":[
            {"action":"runJs", "script":"window.seen.push('{{item}}')"}
        ]},
        {"action":"extractAll", "iframe":"second", "script":"['value']", "transform":"v => v.map(x => frameGlobal + ':' + x)", "forEach":[
            {"action":"runJs", "script":"window.scriptItem='{{item}}'"}
        ]}
    ]);
    f.run.run_steps(steps.as_array().unwrap(), &mut ctx).await?;
    assert_eq!(
        ctx["seen"],
        json!([["one", "one", "one"], ["two", "one", "two"]])
    );
    assert_eq!(ctx["hits"], json!(["yes", "yes"]));
    assert_eq!(ctx["item"], "enclosing");
    assert_eq!(
        f.run.browser.eval("window.seen.slice(2)").await?,
        json!(["one", "two", "next", "two"])
    );
    assert_eq!(
        f.run.browser.eval("window.scriptItem").await?,
        "frame:value"
    );
    for child in [
        json!({"action":"stop", "message":"done"}),
        json!({"action":"runJs", "iframe":"second", "script":"() => { throw Error('row failure') }"}),
    ] {
        let steps = json!([{"action":"extractAll", "iframe":"second", "selector":".row", "forEach":[child]}]);
        let _ = f.run.run_steps(steps.as_array().unwrap(), &mut ctx).await;
        assert_eq!(ctx["item"], "enclosing");
        let steps = json!([{"action":"extract", "iframe":"second", "script":"window.__irRoot == null", "variable":"clean"}]);
        f.run.run_steps(steps.as_array().unwrap(), &mut ctx).await?;
        assert_eq!(ctx["clean"], true);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn iframe_navigation_replaces_context_without_changing_src_match() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.frames().await?;
    let destination = format!("{}/frame?navigated", f.url);
    let steps = json!([
        {"action":"runJs", "iframe":"second", "script":format!("location.href = {}", js_str(&destination))},
        {"action":"waitForElement", "iframe":"second", "selector":"#navigated", "timeout":4000},
        {"action":"extract", "iframe":"second", "script":"location.search", "variable":"search"}
    ]);
    let mut ctx = json!({});
    f.run.run_steps(steps.as_array().unwrap(), &mut ctx).await?;
    assert_eq!(ctx["search"], "?navigated");
    let destination = format!(
        "{}/frame?navigated",
        f.url.replace("127.0.0.1", "localhost")
    );
    let steps = json!([
        {"action":"runJs", "iframe":true, "script":format!("location.href = {}", js_str(&destination))},
        {"action":"waitForElement", "iframe":true, "selector":"#navigated", "timeout":4000},
        {"action":"extract", "iframe":true, "script":"location.hostname", "variable":"host"}
    ]);
    f.run.run_steps(steps.as_array().unwrap(), &mut ctx).await?;
    assert_eq!(ctx["host"], "localhost");
    Ok(())
}

#[test]
fn iframe_source_patterns_render_without_wildcard_interpretation() {
    assert!(matches!(
        frame_target_of(&json!({}), &json!({})).unwrap(),
        FrameTarget::Main
    ));
    assert!(matches!(
        frame_target_of(&json!({"iframe":false}), &json!({})).unwrap(),
        FrameTarget::Main
    ));
    assert!(matches!(
        frame_target_of(&json!({"iframe":true}), &json!({})).unwrap(),
        FrameTarget::First
    ));
    let FrameTarget::SrcContains(pattern) = frame_target_of(
        &json!({"iframe":"{{config.frame}}*'"}),
        &json!({"config":{"frame":"billing"}}),
    )
    .unwrap() else {
        panic!("expected source pattern")
    };
    assert_eq!(pattern, "billing*'");
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn iframe_nested_rows_restore_roots_and_tolerate_frame_removal() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.frames().await?;
    let mut ctx = json!({"item":"enclosing"});
    let steps = json!([
        {"action":"runJs", "script":"window.seen=[]"},
        {"action":"extractAll", "iframe":"second", "selector":".row", "forEach":[
            {"action":"extractAll", "iframe":true, "selector":".row", "forEach":[
                {"action":"extract", "iframe":true, "selector":".cell", "variable":"inner"},
                {"action":"extract", "iframe":"second", "selector":".cell", "variable":"outer"},
                {"action":"runJs", "script":"seen.push(['{{outer}}','{{inner}}'])"}
            ]},
            {"action":"extractAll", "iframe":"second", "selector":".row", "forEach":[]},
            {"action":"extract", "iframe":"second", "selector":".cell", "variable":"restored"},
            {"action":"runJs", "script":"seen.push('{{restored}}')"}
        ]}
    ]);
    f.run.run_steps(steps.as_array().unwrap(), &mut ctx).await?;
    assert_eq!(
        f.run.browser.eval("seen").await?,
        json!([
            ["one", "one"],
            ["one", "two"],
            "one",
            ["two", "one"],
            ["two", "two"],
            "two"
        ])
    );
    let steps = json!([{"action":"extractAll", "iframe":"second", "selector":".row", "forEach":[
        {"action":"runJs", "script":"document.querySelectorAll('iframe')[1].remove()"},
        {"action":"stop", "message":"removed"}
    ]}]);
    assert!(
        matches!(f.run.run_steps(steps.as_array().unwrap(), &mut ctx).await?, Flow::Stop(s) if s == "removed")
    );
    assert_eq!(ctx["item"], "enclosing");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn iframe_source_matching_is_literal_ordered_and_survives_replacement() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.frames().await?;
    let mut ctx = json!({"config":{"target":"frame?"}});
    let steps = json!([
        {"action":"extract", "iframe":"{{config.target}}", "script":"location.search", "variable":"first"},
        {"action":"extract", "iframe":"", "script":"location.search", "variable":"empty"}
    ]);
    f.run.run_steps(steps.as_array().unwrap(), &mut ctx).await?;
    assert_eq!(ctx["first"], "?first");
    assert_eq!(ctx["empty"], "?first");
    for pattern in ["*", "FRAME", "'unmatched"] {
        let step = json!({"action":"runJs", "iframe":pattern, "script":"window.wrongFrame=true", "timeout":80});
        assert!(f
            .run
            .run_steps(&[step], &mut ctx)
            .await
            .err()
            .expect("literal pattern should not match")
            .to_string()
            .contains("iframe"));
    }
    f.run.browser.eval("new Promise(resolve => { const replacement = document.createElement('iframe'); replacement.src='/frame?replacement'; replacement.onload=resolve; document.querySelector('iframe').replaceWith(replacement) }).then(() => true)").await?;
    let steps = json!([
        {"action":"extract", "iframe":true, "script":"location.search", "variable":"replacement"},
        {"action":"extract", "iframe":true, "script":"window.wrongFrame || false", "variable":"wrong"}
    ]);
    f.run.run_steps(steps.as_array().unwrap(), &mut ctx).await?;
    assert_eq!(ctx["replacement"], "?replacement");
    assert_eq!(ctx["wrong"], false);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn iframe_lookup_survives_main_document_navigation_during_resolution() -> Result<()> {
    let mut f = Fixture::new().await?;
    // Bypass navigate's settling delay so resolution runs while documents are being replaced.
    f.run
        .browser
        .call(
            "Page.navigate",
            json!({"url":format!("{}/frame-churn", f.url)}),
        )
        .await?;
    let steps = json!([
        {"action":"waitForElement", "iframe":true, "selector":"#navigated", "timeout":6000},
        {"action":"extract", "iframe":true, "script":"location.search", "variable":"search"}
    ]);
    let mut ctx = json!({});
    f.run.run_steps(steps.as_array().unwrap(), &mut ctx).await?;
    assert_eq!(ctx["search"], "?navigated");
    assert_eq!(
        f.run
            .browser
            .eval("Number(sessionStorage.frameRound)")
            .await?,
        7
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn iframe_removed_after_selector_miss_is_not_an_auth_skip() -> Result<()> {
    // 120 ms expires during the polling sleep; 600 ms expires while reacquiring the frame.
    for timeout in [120, 600] {
        for optional in [None, Some(false), Some(true)] {
            let mut f = Fixture::new().await?;
            f.frames().await?;
            f.run.click_optional = true;
            if optional.is_none() {
                // The auth default still skips a missing element while its frame exists.
                let (result, ctx) = f.execute(json!({"action":"click", "iframe":"first", "selector":"#missing", "timeout":timeout})).await;
                assert!(result.is_ok());
                assert_eq!(ctx["sentinel"], true);
            }
            // Arm removal from the first lookup itself, so a missing element is definitely
            // observed before its frame disappears, without racing a test-side timer.
            f.run
                .browser
                .eval(
                    r#"(() => {
                const frame = document.querySelector('iframe');
                const doc = frame.contentDocument;
                const query = doc.querySelector.bind(doc);
                doc.querySelector = selector => {
                    const result = query(selector);
                    if (selector === '#missing') setTimeout(() => frame.remove(), 10);
                    return result;
                };
            })()"#,
                )
                .await?;
            let mut step = json!({"action":"click", "iframe":"first", "selector":"#missing", "timeout":timeout});
            if let Some(optional) = optional {
                step["optional"] = json!(optional);
            }
            let (result, ctx) = f.execute(step).await;
            if optional == Some(true) {
                assert!(result.is_ok());
                assert_eq!(ctx["sentinel"], true);
            } else {
                let error = result
                    .err()
                    .expect("disappeared frame must fail, including auth defaults");
                assert!(!error.is::<MissingTarget>(), "{error}");
                assert!(error.to_string().contains("frame"), "{error}");
                assert!(ctx.get("sentinel").is_none());
            }
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn find_response_selects_among_responses_sharing_a_url() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.run
        .browser
        .eval(
            "(async () => { for (const page of ['1', '2', '3']) \
             await (await fetch('/api/items', {method: 'POST', body: page})).text(); })()",
        )
        .await?;
    let extract = |extra: Value| {
        let mut step = json!({"action":"extractNetworkResponse", "url":"/api/items", "variable":"v", "timeout":1000});
        step.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        step
    };

    // Without a selector the newest match still wins.
    let (result, ctx) = f.execute(extract(json!({}))).await;
    result?;
    assert_eq!(ctx["v"], json!({"page": 3}));

    // A list function chooses an older response by its request body.
    let (result, ctx) = f
        .execute(extract(json!({
            "findResponse": "(list) => list.find((r) => r.method === 'POST' && r.postData === '1')"
        })))
        .await;
    result?;
    assert_eq!(ctx["v"], json!({"page": 1}));

    // A predicate on each entry can look at the parsed body; transform runs on the chosen one.
    let (result, ctx) = f
        .execute(extract(json!({
            "findResponse": "(r) => r.status === 200 && r.body.page === 2",
            "transform": "(v) => v.page * 10"
        })))
        .await;
    result?;
    assert_eq!(ctx["v"], json!(20));

    // A filtered list gives its last entry.
    let (result, ctx) = f
        .execute(extract(json!({
            "findResponse": "(list) => list.filter((r) => r.body.page < 3)"
        })))
        .await;
    result?;
    assert_eq!(ctx["v"], json!({"page": 2}));

    // Nothing chosen: the step fails within its own timeout, naming the selector.
    for find in [
        "(list) => list.find((r) => r.body.page === 9)",
        "(r) => r.body.page === 9",
    ] {
        let started = Instant::now();
        let (result, ctx) = f
            .execute(extract(json!({"findResponse": find, "timeout": 300})))
            .await;
        let error = result
            .err()
            .expect("unmatched findResponse must fail")
            .to_string();
        assert!(error.contains("matched findResponse"), "{find}: {error}");
        assert!(error.contains("/api/items"), "{find}: {error}");
        assert!(ctx.get("v").is_none(), "{find}");
        assert!(started.elapsed() < Duration::from_millis(900), "{find}");
    }

    // Returning something that is not an entry is a selector bug, reported at once.
    let started = Instant::now();
    let (result, _) = f
        .execute(extract(
            json!({"findResponse": "(list) => list.find((r) => r.body.page === 2)?.body"}),
        ))
        .await;
    let error = result
        .err()
        .expect("non-entry findResponse must fail")
        .to_string();
    assert!(error.contains("must return an entry"), "{error}");
    assert!(started.elapsed() < Duration::from_millis(900));

    // Broken selectors fail at once instead of waiting out the timeout.
    let started = Instant::now();
    let (result, _) = f
        .execute(extract(
            json!({"findResponse": "(list) => { throw new Error('bad selector') }"}),
        ))
        .await;
    assert!(result
        .err()
        .expect("throwing findResponse must fail")
        .to_string()
        .contains("bad selector"));
    assert!(started.elapsed() < Duration::from_millis(900));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn pagination_processing_order_and_current_rows() -> Result<()> {
    for behavior in [
        None,
        Some("processThenPaginate"),
        Some("paginateThenProcess"),
    ] {
        let mut f = Fixture::new().await?;
        f.run.browser.eval(r#"
            window.events = [];
            const rows = page => Array.from({length: 2}, (_, i) =>
                `<div class="invoice"><span>${page}-${i}</span><button class="hit" onclick="window.events.push('hit:${page}-${i}')">hit</button></div>`).join('');
            document.body.innerHTML = rows(1) + '<button id="next">next</button>';
            document.querySelector('#next').onclick = e => {
                window.events.push('next');
                document.querySelectorAll('.invoice').forEach(el => el.remove());
                document.body.insertAdjacentHTML('afterbegin', rows(2));
                e.target.disabled = true;
            };
        "#).await?;
        let deferred = behavior == Some("paginateThenProcess");
        let mut step = json!({"action":"extractAll", "selector":".invoice",
            "fields":{"name":"span"}, "pagination":{"selector":"#next", "waitForCondition":"true"},
            "forEach":[{"action":"runJs", "script":"window.events.push('item:{{item.name}}')"}]});
        if let Some(behavior) = behavior {
            step["pagination"]["behavior"] = json!(behavior);
        }
        if !deferred {
            step["forEach"]
                .as_array_mut()
                .unwrap()
                .push(json!({"action":"click", "selector":".hit"}));
        }
        let mut ctx = json!({"item":"outer"});
        let flow = f.run.run_steps(&[step], &mut ctx).await?;
        assert!(matches!(flow, Flow::Continue));
        assert_eq!(ctx["item"], "outer");
        let want = if deferred {
            json!(["next", "item:1-0", "item:1-1", "item:2-0", "item:2-1"])
        } else {
            json!([
                "item:1-0", "hit:1-0", "item:1-1", "hit:1-1", "next", "item:2-0", "hit:2-0",
                "item:2-1", "hit:2-1"
            ])
        };
        assert_eq!(
            f.run.browser.eval("window.events").await?,
            want,
            "{behavior:?}"
        );
        assert_eq!(f.run.browser.eval("window.__irRoot == null").await?, true);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn find_response_polling_survives_page_reloads() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.run.browser.eval("sessionStorage.clear()").await?;
    f.run
        .browser
        .navigate(&format!("{}/api-churn", f.url))
        .await?;
    // The page reloads after each response, so matching responses come from many documents and
    // polls overlap navigations. This checks selection across reloads; it does not reliably hit
    // the brief window where an evaluation loses its context (that retry rests on `context_lost`).
    let (result, ctx) = f
        .execute(json!({
            "action": "extractNetworkResponse", "url": "/api/items", "variable": "v",
            "timeout": 1800,
            "findResponse": "(r) => r.postData === '112'"
        }))
        .await;
    result?;
    assert_eq!(ctx["v"], json!({"page": 112}));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn pagination_script_processing_order_preserves_raw_previous_data() -> Result<()> {
    for behavior in ["processThenPaginate", "paginateThenProcess"] {
        let mut f = Fixture::new().await?;
        f.run.browser.eval("window.events = []").await?;
        let step = json!({"action":"extractAll",
            "script":"prev => { const page = (prev?.page || 0) + 1; window.events.push('extract:' + page); return {page, items:[page]}; }",
            "transform":"data => data.items", "pagination":{"behavior":behavior, "script":"data => data.page < 2"},
            "forEach":[{"action":"runJs", "script":"window.events.push('item:{{item}}')"}]});
        f.run.run_steps(&[step], &mut json!({})).await?;
        let want = if behavior == "processThenPaginate" {
            json!(["extract:1", "item:1", "extract:2", "item:2"])
        } else {
            json!(["extract:1", "extract:2", "item:1", "item:2"])
        };
        assert_eq!(f.run.browser.eval("window.events").await?, want);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn pagination_waits_for_delayed_next_page_selector() -> Result<()> {
    for behavior in ["processThenPaginate", "paginateThenProcess"] {
        let mut f = Fixture::new().await?;
        f.run.browser.eval(r#"
            window.seen = [];
            document.querySelector('#button').onclick = e => {
                document.querySelectorAll('.row').forEach(el => el.remove());
                e.target.disabled = true;
                setTimeout(() => document.body.insertAdjacentHTML('beforeend', '<div id="ready" class="row">three</div>'), 1000);
            };
        "#).await?;
        let step = json!({"action":"extractAll", "selector":".row", "timeout":2500,
            "pagination":{"behavior":behavior, "selector":"#button", "waitForSelector":"{{readySelector}}"},
            "forEach":[{"action":"runJs", "script":"window.seen.push('{{item}}')"}]});
        f.run
            .run_steps(&[step], &mut json!({"readySelector":"#ready"}))
            .await?;
        assert_eq!(
            f.run.browser.eval("window.seen").await?,
            json!(["one", "two", "three"])
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn pagination_selector_wait_errors_fail_extraction() -> Result<()> {
    for selector in ["#never", "["] {
        let mut f = Fixture::new().await?;
        let step = json!({"action":"extractAll", "selector":".row", "timeout":800,
            "pagination":{"selector":"#button", "waitForSelector":selector}, "forEach":[]});
        let error = f
            .run
            .run_steps(&[step], &mut json!({}))
            .await
            .err()
            .expect("wait must fail");
        assert!(
            error.to_string().contains("extractAll pagination selector"),
            "{error}"
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn pagination_child_stop_or_error_prevents_advance_and_restores_context() -> Result<()> {
    for child in [
        json!({"action":"stop", "message":"done"}),
        json!({"action":"runJs", "script":"throw new Error('row failed')"}),
    ] {
        let mut f = Fixture::new().await?;
        f.run.browser.eval("window.advanced = false; window.__irRoot = document.querySelector('#input'); document.querySelector('#button').onclick = () => { window.advanced = true; document.querySelector('#button').disabled = true; }").await?;
        let mut ctx = json!({"item":"outer"});
        let step = json!({"action":"extractAll", "selector":".row", "pagination":{"selector":"#button", "waitForCondition":"true"}, "forEach":[child.clone()]});
        let result = f.run.run_steps(&[step], &mut ctx).await;
        if child["action"] == "stop" {
            assert!(matches!(result, Ok(Flow::Stop(_))));
        } else {
            assert!(result.is_err());
        }
        assert_eq!(ctx["item"], "outer");
        assert_eq!(
            f.run
                .browser
                .eval("window.__irRoot === document.querySelector('#input')")
                .await?,
            true
        );
        assert_eq!(f.run.browser.eval("window.advanced").await?, false);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn pagination_terminal_controls_do_not_click_or_wait() -> Result<()> {
    for setup in [
        "el.disabled = true",
        "el.setAttribute('aria-disabled', 'true')",
        "el.style.display = 'none'",
        "el.remove()",
    ] {
        let mut f = Fixture::new().await?;
        f.run.browser.eval(&format!("window.hits = 0; window.seen = []; const el = document.querySelector('#button'); el.onclick = () => window.hits++; {setup}")).await?;
        let step = json!({"action":"extractAll", "selector":".row", "timeout":800,
            "pagination":{"selector":"#button", "waitForSelector":"#never"},
            "forEach":[{"action":"runJs", "script":"window.seen.push('{{item}}')"}]});
        f.run.run_steps(&[step], &mut json!({})).await?;
        assert_eq!(
            f.run.browser.eval("[window.hits, window.seen]").await?,
            json!([0, ["one", "two"]])
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn pagination_selector_wait_is_document_scoped_inside_a_row() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.run.browser.eval(r#"
        window.seen = [];
        document.body.insertAdjacentHTML('beforeend', '<div class="inner">first</div>');
        document.querySelector('#button').onclick = e => {
            document.querySelector('.inner').remove();
            e.target.disabled = true;
            setTimeout(() => document.body.insertAdjacentHTML('beforeend', '<div id="ready" class="inner">second</div>'), 1000);
        };
    "#).await?;
    let step = json!({"action":"extractAll", "selector":".row", "forEach":[
        {"action":"extractAll", "selector":".inner", "timeout":2500,
            "pagination":{"selector":"#button", "waitForSelector":"#ready"},
            "forEach":[{"action":"runJs", "script":"window.seen.push('{{item}}')"}]},
        {"action":"extract", "selector":"", "script":"window.__irRoot.textContent", "variable":"restored"},
        {"action":"stop", "message":"done"}
    ]});
    let mut ctx = json!({"item":"outside"});
    assert!(matches!(
        f.run.run_steps(&[step], &mut ctx).await?,
        Flow::Stop(_)
    ));
    assert_eq!(ctx["item"], "outside");
    assert_eq!(ctx["restored"], "one");
    assert_eq!(
        f.run.browser.eval("window.seen").await?,
        json!(["first", "second"])
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn pagination_script_waits_only_when_continuing() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.run.browser.eval("window.seen = []").await?;
    let step = json!({"action":"extractAll", "timeout":1200,
        "script":"prev => { if (!prev) return [1]; if (!document.querySelector('#ready')) throw new Error('page not ready'); return [2]; }",
        "pagination":{"script":"data => { if (data[0] === 2) { document.querySelector('#ready').remove(); return false; } setTimeout(() => document.body.insertAdjacentHTML('beforeend', '<div id=ready></div>'), 300); return true; }", "waitForSelector":"#ready"},
        "forEach":[{"action":"runJs", "script":"window.seen.push({{item}})"}]});
    f.run.run_steps(&[step], &mut json!({})).await?;
    assert_eq!(f.run.browser.eval("window.seen").await?, json!([1, 2]));
    Ok(())
}

#[test]
fn stripe_portal_collects_links_before_children_navigate() {
    let steps = SNIPPETS["getInvoicesFromStripeBillingPortal"]
        .as_array()
        .unwrap();
    let extract = steps
        .iter()
        .find(|step| step["action"] == "extractAll")
        .unwrap();
    assert_eq!(extract["pagination"]["behavior"], "paginateThenProcess");
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn pagination_requires_both_selector_and_condition() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.run.browser.eval(r#"
        window.seen = [];
        document.querySelector('#button').onclick = e => {
            e.target.disabled = true;
            document.querySelectorAll('.row').forEach(el => el.remove());
            document.body.insertAdjacentHTML('beforeend', '<div id="ready" class="row">loading</div>');
            setTimeout(() => { document.querySelector('#ready').textContent = 'complete'; window.complete = true; }, 1200);
        };
    "#).await?;
    let step = json!({"action":"extractAll", "selector":".row", "timeout":2500,
        "pagination":{"selector":"#button", "waitForSelector":"#ready", "waitForCondition":"window.complete === true"},
        "forEach":[{"action":"runJs", "script":"window.seen.push('{{item}}')"}]});
    f.run.run_steps(&[step], &mut json!({})).await?;
    assert_eq!(
        f.run.browser.eval("window.seen").await?,
        json!(["one", "two", "complete"])
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn iframe_pagination_waits_and_processes_current_rows() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.frames().await?;
    // A matching top-level marker must not satisfy the iframe's readiness wait.
    f.run
        .browser
        .eval("document.body.insertAdjacentHTML('beforeend', '<div id=ready></div>')")
        .await?;
    let setup = r#"
        window.events = [];
        const rows = page => Array.from({length: 2}, (_, i) =>
            `<div class="invoice"><span class="cell">${page}-${i}</span><button class="hit" onclick="window.events.push('hit:${page}-${i}')">hit</button></div>`).join('');
        document.body.innerHTML = rows(1) + '<button id="pager">next</button>';
        document.querySelector('#pager').onclick = e => {
            window.events.push('next');
            document.querySelectorAll('.invoice').forEach(el => el.remove());
            e.target.disabled = true;
            setTimeout(() => document.body.insertAdjacentHTML('afterbegin', '<div id="ready"></div>' + rows(2)), 1200);
        };
    "#;
    for behavior in ["processThenPaginate", "paginateThenProcess"] {
        let mut ctx = json!({"item":"enclosing"});
        let mut children = vec![
            json!({"action":"runJs", "iframe":"second", "script":"window.events.push('item:{{item.text}}')"}),
        ];
        if behavior == "processThenPaginate" {
            children.push(
                json!({"action":"click", "iframe":"second", "selector":".hit", "timeout":800}),
            );
        }
        let steps = json!([
            {"action":"runJs", "iframe":"second", "script":setup},
            {"action":"extractAll", "iframe":"second", "selector":".invoice", "fields":{"text":".cell"}, "timeout":2500,
                "pagination":{"behavior":behavior, "selector":"#pager", "waitForSelector":"#ready"}, "forEach":children},
            {"action":"extract", "iframe":"second", "script":"window.events", "variable":"events"},
            {"action":"extract", "iframe":"second", "script":"window.__irRoot == null", "variable":"clean"}
        ]);
        f.run.run_steps(steps.as_array().unwrap(), &mut ctx).await?;
        let want = if behavior == "processThenPaginate" {
            json!([
                "item:1-0", "hit:1-0", "item:1-1", "hit:1-1", "next", "item:2-0", "hit:2-0",
                "item:2-1", "hit:2-1"
            ])
        } else {
            json!(["next", "item:1-0", "item:1-1", "item:2-0", "item:2-1"])
        };
        assert_eq!(ctx["events"], want, "{behavior}");
        assert_eq!(ctx["item"], "enclosing");
        assert_eq!(ctx["clean"], true);
        assert_eq!(f.run.browser.eval("window.__irRoot == null").await?, true);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn config_options_are_loaded_saved_and_chosen() -> Result<()> {
    let mut f = Fixture::new().await?;
    let app = f.run.app.clone();
    let integration = f.run.integration.clone();
    app.store.update(|s| s.integrations.push(integration));
    *app.current.lock().unwrap() = Some(serde_json::from_value(json!({
        "id": "fixture", "started_at": "2026-12-03T00:00:00Z", "finished_at": null,
        "mode": "options", "trigger": "manual", "new_documents": 0,
        "items": [{"integration_id": "fixture", "name": "Fixture", "status": "options",
                   "found": 0, "new": 0}]
    }))?);
    let saved = |app: &App| {
        app.store
            .read(|s| s.integrations.iter().find(|i| i.id == "fixture").cloned())
            .unwrap()
    };
    let accounts =
        "[{name:'Main',id:'t1'},{name:'Side',id:'t2'},{name:'Main again',id:'t1'},{name:'Broken'}]";
    f.run.plugin = json!({"name": "Fixture",
    "configSchema": {"teamId": {"type": "string", "title": "Team"}, "region": {"type": "string"}},
    "getConfigOptions": [
        {"action": "extractAll", "script": accounts, "forEach": [
            {"action": "exposeOption", "config": "teamId",
             "option": {"label": "{{item.name}}", "value": "{{item.id}}"}}]},
        {"action": "exposeOption", "config": "region", "option": "eu"}
    ]});

    // Outside getConfigOptions (an old stored plugin) the option steps are only logged.
    for step in [
        json!({"action": "exposeOption", "config": "teamId", "option": "t9"}),
        json!({"action": "promptOptionSelection", "config": "teamId"}),
    ] {
        let (result, ctx) = f.execute(step).await;
        assert!(matches!(result, Ok(Flow::Continue)));
        assert_eq!(ctx["sentinel"], true);
    }
    assert!(f.run.options.is_empty());

    // Unattended: the single region is taken; several teams need a choice in the settings.
    f.run.interactive = false;
    let mut ctx = json!({"config": {}});
    let flow = f.run.load_config_options(&mut ctx).await?;
    assert!(
        matches!(&flow, Flow::Stop(m) if m == "__needs_choice:Choose a value for Team in the integration's Configuration")
    );
    assert_eq!(ctx["config"]["region"], "eu");
    let i = saved(&app);
    assert_eq!(i.config.get("region"), Some(&json!("eu")));
    assert_eq!(i.config.get("teamId"), None);
    let teams: Vec<_> = i.config_options["teamId"]
        .iter()
        .map(|o| (o.value.as_str(), o.label.as_str()))
        .collect();
    assert_eq!(teams, [("t1", "Main"), ("t2", "Side")]);
    assert!(i.config_options_at.is_some());

    // Interactive: the person chooses, the value is saved and used by the rest of the run.
    f.run.interactive = true;
    let answer = |value: Option<&'static str>| {
        let app = app.clone();
        tokio::spawn(async move {
            loop {
                let prompt = app
                    .current
                    .lock()
                    .unwrap()
                    .as_ref()
                    .and_then(|r| r.items[0].prompt.clone());
                if let Some(p) = prompt {
                    app.answer_choice("fixture", &p.id, value.map(String::from))
                        .unwrap();
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
    };
    let chooser = answer(Some("t2"));
    let mut ctx = json!({"config": {}});
    assert!(matches!(
        f.run.load_config_options(&mut ctx).await?,
        Flow::Continue
    ));
    chooser.await?;
    assert_eq!(ctx["config"]["teamId"], "t2");
    assert_eq!(saved(&app).config.get("teamId"), Some(&json!("t2")));
    // A valid saved value is kept without asking again.
    assert!(matches!(
        f.run.load_config_options(&mut ctx).await?,
        Flow::Continue
    ));

    // Cancelling saves nothing and stops the run.
    app.store.update(|s| s.integrations[0].config.clear());
    f.run.integration.config.clear();
    let canceller = answer(None);
    let mut ctx = json!({"config": {}});
    let flow = f.run.load_config_options(&mut ctx).await?;
    canceller.await?;
    assert!(matches!(&flow, Flow::Stop(m) if m == "No value chosen for Team"));
    assert_eq!(saved(&app).config.get("teamId"), None);
    assert_eq!(
        app.current.lock().unwrap().as_ref().unwrap().items[0].prompt,
        None
    );

    // No accounts found: an optional value is left empty; a required one stops the run and
    // asks for the value in the settings, like several choices with nobody to ask.
    f.run.plugin["getConfigOptions"][0]["script"] = json!("[]");
    f.run.plugin["getConfigOptions"]
        .as_array_mut()
        .unwrap()
        .truncate(1);
    let mut ctx = json!({"config": {}});
    assert!(matches!(
        f.run.load_config_options(&mut ctx).await?,
        Flow::Continue
    ));
    assert_eq!(saved(&app).config_options["teamId"], vec![]);
    f.run.plugin["configSchema"]["teamId"]["required"] = json!(true);
    let flow = f.run.load_config_options(&mut ctx).await?;
    assert!(
        matches!(&flow, Flow::Stop(m) if m == "__needs_choice:No choices found for Team; enter it in the integration's Configuration")
    );

    // A prompt between two fields (workspace, then team): when the run stops at the prompt,
    // the team choices saved earlier stay instead of becoming "none found".
    let before = vec![crate::model::ConfigOption {
        value: "old".into(),
        label: "Old team".into(),
    }];
    app.store.update(|s| {
        s.integrations[0].config_options = [("teamId".to_string(), before.clone())].into()
    });
    f.run.integration.config_options = saved(&app).config_options;
    f.run.interactive = false;
    f.run.plugin = json!({"name": "Fixture",
    "configSchema": {"workspaceId": {"type": "string", "title": "Workspace"},
                     "teamId": {"type": "string", "title": "Team"}},
    "getConfigOptions": [
        {"action": "exposeOption", "config": "workspaceId", "option": "w1"},
        {"action": "exposeOption", "config": "workspaceId", "option": "w2"},
        {"action": "promptOptionSelection", "config": "workspaceId"},
        {"action": "exposeOption", "config": "teamId", "option": "{{config.workspaceId}}-team"}
    ]});
    let mut ctx = json!({"config": {}});
    let flow = f.run.load_config_options(&mut ctx).await?;
    assert!(
        matches!(&flow, Flow::Stop(m) if m.starts_with("__needs_choice:Choose a value for Workspace"))
    );
    let i = saved(&app);
    assert_eq!(i.config_options["workspaceId"].len(), 2);
    assert_eq!(i.config_options["teamId"], before);

    // Once a workspace is set the whole script runs and the team list is replaced.
    let mut ctx = json!({"config": {"workspaceId": "w2"}});
    assert!(matches!(
        f.run.load_config_options(&mut ctx).await?,
        Flow::Continue
    ));
    assert_eq!(ctx["config"]["teamId"], "w2-team");
    assert_eq!(saved(&app).config_options["teamId"][0].value, "w2-team");
    Ok(())
}

const OPENER_HTML: &str = r#"<!doctype html><title>Opener</title>
<button id='open' onclick="window.open('/tab?single', '_blank')">Open</button>
<button id='open-closing' onclick="window.open('/closing', '_blank')">Open and close</button>
<a id='link' href='/tab?link' target='_blank'>Link</a>
<div class='inv'><button onclick="window.open('/tab?row-1')">1</button></div>
<div class='inv'><button onclick="window.open('/tab?row-2')">2</button></div>
<div class='inv'><button onclick="window.open('/tab?row-3')">3</button></div>"#;

impl Fixture {
    async fn open_page(&self, path: &str) -> Result<()> {
        self.run
            .browser
            .navigate(&format!("{}{path}", self.url))
            .await
    }

    async fn run_list(&mut self, steps: Value) -> Result<Flow> {
        let steps = steps.as_array().cloned().unwrap_or_default();
        tokio::time::timeout(
            Duration::from_secs(10),
            self.run.run_steps(&steps, &mut json!({})),
        )
        .await
        .unwrap_or_else(|_| Err(anyhow!("test watchdog expired")))
    }

    /// Open page tabs in the browser.
    async fn page_count(&self) -> Result<usize> {
        let targets = self
            .run
            .browser
            .call_browser("Target.getTargets", json!({}))
            .await?;
        Ok(targets["targetInfos"]
            .as_array()
            .map(|a| a.iter().filter(|t| t["type"] == "page").count())
            .unwrap_or(0))
    }

    /// The parent page is active and still answers.
    async fn on_opener(&self) -> Result<bool> {
        Ok(self.run.browser.url().await.ends_with("/opener")
            && self.run.browser.exists("#open", Scope::Document).await)
    }
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn steps_follow_a_new_tab_and_return_to_the_page_that_opened_it() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.open_page("/opener").await?;
    let flow = f
        .run_list(json!([
            {"action":"click", "selector":"#open"},
            {"action":"waitForElement", "selector":"#invoice-ready", "timeout":3000},
            {"action":"checkURL", "url":"/tab?single"},
            {"action":"printPdf", "document":{"id":"tab-invoice", "date":"2026-12-03"}},
        ]))
        .await?;
    assert!(matches!(flow, Flow::Continue));
    assert!(f.run.app.store.knows(&f.run.integration.id, "tab-invoice"));
    let docs = f.run.app.store.read(|s| s.documents.clone());
    let pdf = f.run.app.store.read_pdf(&docs[0])?;
    assert!(pdf.starts_with(b"%PDF"));
    assert!(f.on_opener().await?, "the opener is active again");
    assert_eq!(f.page_count().await?, 1, "the followed tab is closed");
    // The parent stays usable: it can open and follow another tab.
    let flow = f
        .run_list(json!([
            {"action":"click", "selector":"#link"},
            {"action":"waitForNavigation"},
            {"action":"checkURL", "url":"/tab?link"},
        ]))
        .await?;
    assert!(matches!(flow, Flow::Continue));
    assert!(f.on_opener().await?);
    assert_eq!(f.page_count().await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn each_row_follows_and_closes_its_own_tab() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.open_page("/opener").await?;
    let flow = f
        .run_list(json!([{
            "action":"extractAll", "selector":".inv",
            "forEach":[
                {"action":"click", "selector":"button"},
                {"action":"waitForElement", "selector":"#invoice-ready", "timeout":3000},
                {"action":"checkURL", "url":"/tab?row-{{ item }}"},
                {"action":"printPdf", "document":{"id":"row-{{ item }}", "date":"2026-12-03"}},
            ]
        }]))
        .await?;
    assert!(matches!(flow, Flow::Continue));
    for n in 1..=3 {
        assert!(f
            .run
            .app
            .store
            .knows(&f.run.integration.id, &format!("row-{n}")));
    }
    assert!(f.on_opener().await?);
    assert_eq!(f.page_count().await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn a_failing_list_still_closes_its_tab() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.open_page("/opener").await?;
    let result = f
        .run_list(json!([
            {"action":"click", "selector":"#open"},
            {"action":"waitForElement", "selector":"#absent", "timeout":300},
        ]))
        .await;
    assert!(result.is_err());
    assert!(f.on_opener().await?);
    assert_eq!(f.page_count().await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn a_tab_that_closes_itself_returns_to_the_opener() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.open_page("/opener").await?;
    let flow = f
        .run_list(json!([
            {"action":"click", "selector":"#open-closing"},
            {"action":"sleep", "duration":800},
            {"action":"checkElementExists", "selector":"#open"},
        ]))
        .await?;
    assert!(matches!(flow, Flow::Continue));
    assert!(f.on_opener().await?);
    assert_eq!(f.page_count().await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn ignored_tabs_and_sign_in_windows_are_not_followed() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.open_page("/opener").await?;
    let flow = f
        .run_list(json!([
            {"action":"click", "selector":"#open", "newTab":"ignore"},
            {"action":"checkElementExists", "selector":"#open"},
        ]))
        .await?;
    assert!(matches!(flow, Flow::Continue));
    assert!(f.on_opener().await?);
    assert_eq!(f.page_count().await?, 2, "an ignored tab is left alone");
    // An enclosing list does not pick up the tab a nested step ignored.
    let flow = f
        .run_list(json!([
            {"action":"if", "selector":"#open",
             "then":[{"action":"click", "selector":"#open", "newTab":"ignore"}]},
            {"action":"checkElementExists", "selector":"#open"},
        ]))
        .await?;
    assert!(matches!(flow, Flow::Continue));
    assert!(f.on_opener().await?);
    // startAuth leaves sign-in windows to the person signing in.
    f.run.follow_new_tabs = false;
    let flow = f
        .run_list(json!([
            {"action":"click", "selector":"#open"},
            {"action":"checkElementExists", "selector":"#open"},
        ]))
        .await?;
    f.run.follow_new_tabs = true;
    assert!(matches!(flow, Flow::Continue));
    assert!(f.on_opener().await?);
    Ok(())
}

#[test]
fn new_tab_accepts_follow_or_ignore() {
    let mut def = super::example_plugin();
    for value in [json!("follow"), json!("ignore"), Value::Null] {
        def["getDocuments"] = json!([{"action":"click", "selector":"#x", "newTab":value}]);
        assert!(super::validate(&def).is_ok(), "{value}");
    }
    def["getDocuments"] = json!([{"action":"click", "selector":"#x", "newTab":"open"}]);
    let error = super::validate(&def).unwrap_err().to_string();
    assert!(error.contains("getDocuments[0].newTab"), "{error}");
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn a_tab_opened_without_a_settling_delay_is_used_once_it_shows_its_page() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.open_page("/opener").await?;
    let mut ctx = json!({});
    let steps = [
        json!({"action":"runJs", "script":"void window.open('/tab?slow-js')"}),
        json!({"action":"extract", "variable":"url", "script":"location.pathname + location.search"}),
        json!({"action":"extract", "variable":"title",
               "script":"document.querySelector('#invoice-ready')?.textContent ?? null"}),
    ];
    let flow =
        tokio::time::timeout(Duration::from_secs(10), f.run.run_steps(&steps, &mut ctx)).await??;
    assert!(matches!(flow, Flow::Continue));
    assert_eq!(ctx["url"], "/tab?slow-js", "not the blank tab");
    assert_eq!(ctx["title"], "Invoice slow-js");
    assert!(f.on_opener().await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn the_opener_still_works_after_it_navigated_while_its_tab_was_used() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.open_page("/opener").await?;
    // Another site, so the opener's document moves to a new renderer process.
    let moved = f.url.replace("127.0.0.1", "localhost") + "/opener?moved";
    let flow = f
        .run_list(json!([
            {"action":"if", "selector":"#open", "then":[
                {"action":"click", "selector":"#open"},
                {"action":"waitForElement", "selector":"#invoice-ready", "timeout":3000},
                // The opener moves on (a portal refresh or redirect) while the tab is in use.
                {"action":"runJs", "script":format!("void setTimeout(() => opener.location.href = {moved:?}, 1200)")},
                // Keep using the tab until its opener commits the cross-site navigation.
                // Access to its document is then blocked by the same-origin policy.
                {"action":"waitForCondition", "timeout":5000, "interval":50,
                 "script":"() => { try { void opener.document; return false; } catch (error) { return error.name === 'SecurityError'; } }"},
            ]},
            {"action":"checkURL", "url":moved},
            {"action":"click", "selector":"#open"},
            {"action":"waitForElement", "selector":"#invoice-ready", "timeout":3000},
        ]))
        .await?;
    assert!(matches!(flow, Flow::Continue));
    assert_eq!(f.page_count().await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn an_explicit_follow_uses_a_sign_in_tab() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.open_page("/opener").await?;
    f.run.follow_new_tabs = false;
    let flow = f
        .run_list(json!([
            {"action":"click", "selector":"#open", "newTab":"follow"},
            {"action":"waitForElement", "selector":"#invoice-ready", "timeout":3000},
            {"action":"checkURL", "url":"/tab?single"},
        ]))
        .await;
    f.run.follow_new_tabs = true;
    assert!(matches!(flow?, Flow::Continue));
    assert!(f.on_opener().await?);
    assert_eq!(f.page_count().await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn closing_an_intermediate_tab_also_closes_its_followed_descendants() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.open_page("/opener").await?;
    let marker = f.run.browser.page_marker();
    f.run
        .browser
        .eval("void window.open('/tab?parent')")
        .await?;
    tokio::time::sleep(Duration::from_millis(250)).await;
    let parent = f
        .run
        .follow_new_tab(&json!({"action":"runJs"}), marker)
        .await
        .expect("follow parent");
    let marker = f.run.browser.page_marker();
    f.run.browser.eval("void window.open('/tab?child')").await?;
    tokio::time::sleep(Duration::from_millis(250)).await;
    let child = f
        .run
        .follow_new_tab(&json!({"action":"runJs"}), marker)
        .await
        .expect("follow child");
    assert_eq!(f.page_count().await?, 3);
    f.run
        .browser
        .call_browser("Target.closeTarget", json!({"targetId":parent}))
        .await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    // run_steps' eventual reverse cleanup sees the child in its followed list.
    f.run.browser.close_page(&child).await;
    assert_eq!(
        f.page_count().await?,
        1,
        "followed descendant must not be stranded"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn start_auth_keeps_its_popup_for_the_final_step() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.open_page("/opener").await?;
    f.run.plugin = json!({
        "name":"Fixture",
        "checkAuth":[{"action":"runJs", "script":"if (!localStorage.getItem('signedIn')) throw Error('not signed in')"}],
        "startAuth":[
            {"action":"click", "selector":"#open", "newTab":"follow"},
            {"action":"runJs", "script":"localStorage.setItem('lastAuthURL', location.pathname); if (!document.querySelector('#invoice-ready')) throw Error('popup closed before final step'); localStorage.setItem('signedIn','yes')"}
        ]
    });
    let result = tokio::time::timeout(
        Duration::from_secs(6),
        f.run.run_inner(true, super::Goal::SignIn),
    )
    .await;
    let last_url = f
        .run
        .browser
        .eval("localStorage.getItem('lastAuthURL')")
        .await?;
    assert_eq!(
        last_url,
        json!("/tab"),
        "last startAuth step must run in the popup"
    );
    assert!(matches!(result??, Flow::Stop(message) if message.starts_with("__signed_in:")));
    assert!(f.on_opener().await?);
    assert_eq!(f.page_count().await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn start_auth_navigation_wait_observes_its_opening_click() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.open_page("/opener").await?;
    f.run.browser.eval("document.querySelector('#open').onclick = () => { localStorage.setItem('signedIn', 'yes'); window.open('/tab?auth'); }").await?;
    f.run.plugin = json!({
        "name":"Fixture",
        "checkAuth":[{"action":"runJs", "script":"if (!localStorage.getItem('signedIn')) throw Error('not signed in')"}],
        "startAuth":[
            {"action":"click", "selector":"#open", "newTab":"follow"},
            {"action":"waitForNavigation"}
        ]
    });
    let result = tokio::time::timeout(
        Duration::from_secs(6),
        f.run.run_inner(true, super::Goal::SignIn),
    )
    .await??;
    assert!(matches!(result, Flow::Stop(message) if message.starts_with("__signed_in:")));
    assert!(f.on_opener().await?);
    assert_eq!(f.page_count().await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn a_blank_tab_waits_for_its_delayed_navigation() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.open_page("/opener").await?;
    let mut ctx = json!({});
    let steps = [
        json!({"action":"runJs", "script":"const tab = window.open(); setTimeout(() => { tab.location.href = '/tab?blank-first'; }, 500);"}),
        json!({"action":"waitForNavigation"}),
        json!({"action":"extract", "variable":"url", "script":"location.pathname + location.search"}),
        json!({"action":"extract", "variable":"title", "script":"document.querySelector('#invoice-ready')?.textContent ?? null"}),
        json!({"action":"printPdf", "document":{"id":"blank-first", "date":"2026-12-03"}}),
    ];
    f.run.run_steps(&steps, &mut ctx).await?;
    assert_eq!(ctx["url"], "/tab?blank-first");
    assert_eq!(ctx["title"], "Invoice blank-first");
    assert!(f.run.app.store.knows(&f.run.integration.id, "blank-first"));
    assert!(f.on_opener().await?);
    assert_eq!(f.page_count().await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn a_blank_tab_waits_for_its_delayed_document_write() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.open_page("/opener").await?;
    let mut ctx = json!({});
    let steps = [
        json!({"action":"runJs", "script":"const tab = window.open(); setTimeout(() => { tab.document.write(\"<!doctype html><h1 id='invoice-ready'>Invoice written</h1>\"); tab.document.close(); }, 500);"}),
        json!({"action":"waitForNavigation"}),
        json!({"action":"extract", "variable":"title", "script":"document.querySelector('#invoice-ready')?.textContent ?? null"}),
    ];
    f.run.run_steps(&steps, &mut ctx).await?;
    assert_eq!(ctx["title"], "Invoice written");
    assert!(f.on_opener().await?);
    assert_eq!(f.page_count().await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn an_intentionally_blank_tab_can_be_populated_by_following_steps() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.open_page("/opener").await?;
    let mut ctx = json!({});
    let steps = [
        json!({"action":"runJs", "script":"void window.open()"}),
        json!({"action":"runJs", "script":"document.body.innerHTML = '<h1>Invoice populated by plugin</h1>'"}),
        json!({"action":"extract", "variable":"title", "script":"document.querySelector('h1')?.textContent"}),
    ];
    tokio::time::timeout(Duration::from_secs(5), f.run.run_steps(&steps, &mut ctx)).await??;
    assert_eq!(ctx["title"], "Invoice populated by plugin");
    assert!(f.on_opener().await?);
    assert_eq!(f.page_count().await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn never_ready_navigation_fails_before_watchdog_without_saving() -> Result<()> {
    let mut f = Fixture::new().await?;
    let url = format!("{}/never-ready", f.url);
    let steps = [
        json!({"action":"navigate", "url":url, "waitForNetworkIdle":false}),
        json!({"action":"downloadPdf", "url":format!("{}/pdf", f.url),
            "document":{"id":"never-ready", "date":"2026-12-03"}}),
    ];
    let result = tokio::time::timeout(
        Duration::from_secs(15),
        f.run.run_steps(&steps, &mut json!({})),
    )
    .await
    .expect("collector must fail before the outer watchdog");
    let error = result.err().expect("unfinished load must fail").to_string();
    assert!(error.contains("timed out"), "{error}");
    assert!(error.contains("load"), "{error}");
    assert!(error.contains(&url), "{error}");
    assert!(!f.run.app.store.knows(&f.run.integration.id, "never-ready"));
    assert_eq!(f.run.new, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn navigation_timeout_reports_current_url() -> Result<()> {
    let mut f = Fixture::new().await?;
    let (result, _) = f
        .execute(json!({"action":"waitForNavigation", "timeout":80}))
        .await;
    let error = result
        .err()
        .expect("no navigation must time out")
        .to_string();
    assert!(error.contains(&f.url), "{error}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn automatic_idle_timeout_warns_but_explicit_idle_remains_required() -> Result<()> {
    let mut f = Fixture::new().await?;
    *f.run.app.current.lock().unwrap() = Some(serde_json::from_value(json!({
        "id":"fixture", "org_id":"", "started_at":Utc::now(), "finished_at":null,
        "mode":"all", "trigger":"test", "new_documents":0,
        "items":[{"integration_id":"fixture", "name":"Fixture", "status":"collecting", "found":0, "new":0}]
    }))?);
    f.run.browser.eval("(async () => { window.traffic = setInterval(() => fetch('/tick'), 30); await fetch('/tick'); })()").await?;
    let b = f.run.browser.clone();
    f.run
        .settle_network_idle(&b.main_document(), Duration::from_millis(120))
        .await?;
    let log = &f.run.app.current.lock().unwrap().as_ref().unwrap().items[0]
        .log
        .clone();
    assert!(
        log.iter().any(|line| line.contains("Warning:")
            && line.contains("Network idle")
            && line.contains(&f.url)),
        "{log:?}"
    );
    f.paired(json!({"action":"waitForNetworkIdle", "timeout":120}))
        .await;
    f.run.browser.eval("clearInterval(window.traffic)").await?;
    // An outstanding long poll stays compatible with the 3s quiet-period heuristic.
    f.run.browser.eval("fetch('/hang'); true").await?;
    f.run
        .browser
        .wait_network_idle(Duration::from_secs(5))
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn automatic_idle_does_not_suppress_browser_disconnect() -> Result<()> {
    let f = Fixture::new().await?;
    let _ = f.run.browser.call_browser("Browser.close", json!({})).await;
    // A round trip after closing ensures the CDP reader has observed disconnection.
    assert!(f.run.browser.eval("true").await.is_err());
    let b = f.run.browser.clone();
    let error = f
        .run
        .settle_network_idle(&b.main_document(), Duration::from_secs(1))
        .await
        .expect_err("browser disconnection is not best-effort");
    assert!(error.to_string().contains("browser closed"), "{error}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Chromium; run explicitly in browser CI"]
async fn observed_url_tracks_followed_tabs_and_background_opener_navigation() -> Result<()> {
    let mut f = Fixture::new().await?;
    f.open_page("/opener").await?;
    let marker = f.run.browser.page_marker();
    f.run
        .browser
        .eval("void window.open('/tab?observed')")
        .await?;
    tokio::time::sleep(Duration::from_millis(250)).await;
    let tab = f
        .run
        .follow_new_tab(&json!({"action":"runJs"}), marker)
        .await
        .expect("follow invoice");
    assert_eq!(
        f.run.browser.observed_url(),
        format!("{}/tab?observed", f.url)
    );
    let moved = format!("{}/opener?moved", f.url);
    f.run
        .browser
        .eval(&format!("opener.location.href = {}", js_str(&moved)))
        .await?;
    tokio::time::sleep(Duration::from_millis(800)).await;
    f.run.browser.close_page(&tab).await;
    assert_eq!(f.run.browser.observed_url(), moved);
    assert_eq!(f.run.browser.url().await, moved);
    Ok(())
}

#[test]
fn a_currency_is_only_assumed_for_a_known_total() {
    for (document, amount, currency) in [
        (json!({"total": 12.5}), Some(12.5), Some("USD")),
        (json!({"total": "12,50 €"}), Some(12.5), Some("EUR")),
        (json!({"total": ""}), None, None),
        (json!({"total": null}), None, None),
        (json!({}), None, None),
        (json!({"currency": "eur"}), None, Some("EUR")),
    ] {
        let found = total_of(document.as_object().unwrap());
        assert_eq!(found, (amount, currency.map(str::to_owned)), "{document}");
    }
}

#[test]
fn a_step_opens_web_addresses_only() {
    for url in [
        "https://example.com",
        "http://localhost:8080/a",
        "about:blank",
    ] {
        assert!(super::check_address(url).is_ok(), "{url}");
    }
    for url in ["file:///etc/passwd", "FILE:///etc", "chrome://settings"] {
        assert!(super::check_address(url).is_err(), "{url}");
    }
}
