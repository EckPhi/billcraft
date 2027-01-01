//! Exercise the shipped binary and prove remote commands never open the local data folder.
use serde_json::{json, Value};
use std::{
    path::Path,
    process::{Command, Output},
};

fn command(config: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_billcraft"));
    command
        .env("BC_CLI_CONFIG", config)
        .env_remove("BC_API_TOKEN")
        .env_remove("BC_API_TOKEN_FILE")
        .env("BC_DATA_DIR", config.join("not-a-data-folder"))
        .env_remove("BC_SERVE_ONLY");
    command
}
fn success(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}
#[test]
fn profiles_defaults_overrides_and_invalid_credentials_have_safe_process_output() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("profiles.json");
    success(
        command(&config)
            .args([
                "profile",
                "add",
                "one",
                "--url",
                "https://one.example",
                "--org",
                "one-org",
                "--json",
            ])
            .output()
            .unwrap(),
    );
    success(
        command(&config)
            .args(["profile", "default", "one", "--json"])
            .output()
            .unwrap(),
    );
    assert_eq!(
        success(
            command(&config)
                .args(["profile", "list", "--json"])
                .output()
                .unwrap()
        )["default"],
        "one"
    );
    let output = command(&config)
        .env("BC_API_TOKEN", "sentinel-secret")
        .args(["--profile", "unknown", "status", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    let error = serde_json::from_slice::<Value>(&output.stdout).unwrap();
    assert_eq!(error["ok"], false);
    assert_eq!(error["error"]["code"], "config");
    assert!(error["error"]["message"].is_string());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Unknown profile"));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("sentinel-secret"));
    let output = command(&config)
        .args([
            "--profile",
            "one",
            "status",
            "--token=sentinel-secret",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!String::from_utf8_lossy(&output.stdout).contains("sentinel-secret"));
    assert!(!config.join("not-a-data-folder").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn profile_override_reaches_the_selected_server_and_organization() {
    use axum::{routing::get, Router};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route(
                "/api/run",
                get(|headers: axum::http::HeaderMap| async move {
                    assert_eq!(headers["x-org"], "selected-org");
                    assert_eq!(headers["authorization"], "Bearer sentinel-secret");
                    axum::Json(json!({"run": null, "running": false}))
                }),
            ),
        )
        .await
        .unwrap();
    });
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("profiles.json");
    success(
        command(&config)
            .args([
                "profile",
                "add",
                "unreachable",
                "--url",
                "http://127.0.0.1:1",
                "--org",
                "wrong-org",
                "--json",
            ])
            .output()
            .unwrap(),
    );
    success(
        command(&config)
            .args(["profile", "default", "unreachable", "--json"])
            .output()
            .unwrap(),
    );
    success(
        command(&config)
            .args([
                "profile",
                "add",
                "selected",
                "--url",
                &url,
                "--org",
                "selected-org",
                "--json",
            ])
            .output()
            .unwrap(),
    );
    let output = command(&config)
        .env("BC_API_TOKEN", "sentinel-secret")
        .args(["--profile", "selected", "status", "--json"])
        .output()
        .unwrap();
    assert_eq!(
        success(output),
        json!({"ok": true, "run": null, "running": false,
            "target": {"profile": "selected", "url": url, "org": "selected-org"}})
    );
    assert!(!config.join("not-a-data-folder").exists());
    server.abort();
}

#[test]
fn malformed_automation_flags_never_fall_through_to_local_startup() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("profiles.json");
    for (args, reason) in [
        (vec!["--profile=one", "status"], "Unknown profile"),
        (vec!["--profil=one", "--profile", "one"], "Unknown option"),
        (vec!["--token", "sentinel-secret"], "Unknown option"),
        (vec!["--token=sentinel-secret", "status"], "Unknown option"),
    ] {
        let output = command(&config).args(args).output().unwrap();
        assert!(!output.status.success());
        let text = String::from_utf8_lossy(&output.stderr);
        assert!(
            text.contains(reason),
            "Unexpected local startup or error: {text}"
        );
        assert!(!text.contains("sentinel-secret"));
        assert!(!config.join("not-a-data-folder").exists());
    }
}

#[cfg(unix)]
#[test]
fn invalid_unicode_environment_credentials_do_not_fall_back_to_profile_credentials() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("profiles.json");
    success(
        command(&config)
            .args([
                "profile",
                "add",
                "one",
                "--url",
                "http://127.0.0.1:1",
                "--org",
                "org",
                "--credential-env",
                "PROFILE_TOKEN",
                "--json",
            ])
            .output()
            .unwrap(),
    );
    let output = command(&config)
        .env("BC_API_TOKEN", OsString::from_vec(vec![0xff]))
        .env("PROFILE_TOKEN", "sentinel-secret")
        .args(["--profile", "one", "status", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    let error = serde_json::from_slice::<Value>(&output.stdout).unwrap();
    assert_eq!(
        error["error"]["message"],
        "Credential environment variables must contain valid UTF-8"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loopback_profiles_bypass_environment_proxies_before_sending_credentials() {
    use axum::{routing::get, Router};
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    let target = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target_url = format!("http://{}", target.local_addr().unwrap());
    let target_task = tokio::spawn(async move {
        axum::serve(
            target,
            Router::new().route(
                "/api/run",
                get(|| async { axum::Json(json!({"run": null, "running": false})) }),
            ),
        )
        .await
        .unwrap();
    });
    let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
    let proxy_hit = Arc::new(AtomicBool::new(false));
    let hit = proxy_hit.clone();
    let proxy_task = tokio::spawn(async move {
        axum::serve(
            proxy,
            Router::new().fallback(move || {
                let hit = hit.clone();
                async move {
                    hit.store(true, Ordering::SeqCst);
                    axum::Json(json!({"proxy_received_credential": true}))
                }
            }),
        )
        .await
        .unwrap();
    });
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("profiles.json");
    success(
        command(&config)
            .args([
                "profile",
                "add",
                "local",
                "--url",
                &target_url,
                "--org",
                "org",
                "--json",
            ])
            .output()
            .unwrap(),
    );
    let output = command(&config)
        .env("BC_API_TOKEN", "sentinel-secret")
        .env("HTTP_PROXY", &proxy_url)
        .env("http_proxy", &proxy_url)
        .env("ALL_PROXY", &proxy_url)
        .env("all_proxy", &proxy_url)
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .args(["--profile", "local", "status", "--json"])
        .output()
        .unwrap();
    let value = success(output);
    assert_eq!(value["running"], false);
    assert!(value["run"].is_null());
    assert!(!proxy_hit.load(Ordering::SeqCst));
    target_task.abort();
    proxy_task.abort();
}

#[test]
fn concurrent_profile_jobs_preserve_all_additions() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("profiles.json");
    let mut children = Vec::new();
    for i in 0..8 {
        children.push(
            command(&config)
                .args([
                    "profile",
                    "add",
                    &format!("profile-{i}"),
                    "--url",
                    "https://server.example",
                    "--org",
                    "org",
                    "--json",
                ])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap(),
        );
    }
    for child in children {
        success(child.wait_with_output().unwrap());
    }
    assert_eq!(
        success(
            command(&config)
                .args(["profile", "list", "--json"])
                .output()
                .unwrap()
        )["profiles"]
            .as_object()
            .unwrap()
            .len(),
        8
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invoices_list_follows_every_page() {
    use axum::{extract::Query, routing::get, Router};
    use std::collections::HashMap;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route(
                "/api/invoices",
                get(|Query(query): Query<HashMap<String, String>>| async move {
                    // Mirror the server: 100 per page, offsets past the end clamp to the last page.
                    let total = 150usize;
                    let offset = query
                        .get("offset")
                        .and_then(|o| o.parse().ok())
                        .unwrap_or(0usize)
                        .min(100);
                    let docs: Vec<_> = (offset..total.min(offset + 100))
                        .map(|i| json!({"id": format!("doc-{i}")}))
                        .collect();
                    axum::Json(
                        json!({"docs": docs, "total": total, "offset": offset, "limit": 100}),
                    )
                }),
            ),
        )
        .await
        .unwrap();
    });
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("profiles.json");
    success(
        command(&config)
            .args([
                "profile", "add", "local", "--url", &url, "--org", "org", "--json",
            ])
            .output()
            .unwrap(),
    );
    let output = command(&config)
        .env("BC_API_TOKEN", "sentinel-secret")
        .args(["--profile", "local", "invoices", "list", "--json"])
        .output()
        .unwrap();
    let value = success(output);
    assert_eq!(value["total"], 150);
    let docs = value["invoices"].as_array().unwrap();
    assert_eq!(docs.len(), 150);
    assert_eq!(docs[149]["id"], "doc-149");
    server.abort();
}

#[test]
fn json_routes_by_command_word_without_capturing_local_startup() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("profiles.json");
    // `--json` before the command word still reaches automation.
    let output = command(&config)
        .args(["--json", "status"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error = serde_json::from_slice::<Value>(&output.stdout).unwrap();
    assert!(error["error"]["message"]
        .as_str()
        .unwrap()
        .contains("profile"));
    // `--json` on a local invocation gets the local parser's error, not automation's.
    let output = command(&config)
        .args(["--headless", "--json"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Unknown argument"));
    assert!(!config.join("not-a-data-folder").exists());
}

#[test]
fn profile_usage_errors_and_help_keep_the_json_contract() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("profiles.json");
    // Argument mistakes are usage errors (exit 2), even inside profile commands.
    for args in [
        vec!["profile", "add", "x", "--json"],
        vec!["profile", "list", "--replace", "--json"],
    ] {
        let output = command(&config).args(&args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        let error: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(error["error"]["code"], "usage", "{args:?}");
    }
    // Help is one JSON document too when --json is given.
    let output = command(&config)
        .args(["status", "--help", "--json"])
        .output()
        .unwrap();
    let help = success(output);
    assert!(help["help"].as_str().unwrap().contains("invoices upload"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn erp_transfers_need_a_code_from_a_preview_and_name_one_erp() {
    use axum::{
        extract::{Path, RawQuery},
        routing::{get, post},
        Json, Router,
    };
    let transfers = get(
        |Path(_): Path<String>, RawQuery(query): RawQuery| async move {
            // Only the ERP with copies has a transfer that waits.
            let waits = query.as_deref() == Some("connection=c2");
            Json(json!({"id": "t2", "phase": "draft", "can_retry": waits, "can_cancel": false}))
        },
    )
    .post(
        |RawQuery(query): RawQuery, Json(body): Json<Value>| async move {
            assert_eq!(query.as_deref(), Some("connection=c2"));
            assert_eq!(body, json!({"transfer": "t2", "action": "retry"}));
            Json(json!({"id": "t2", "phase": "draft"}))
        },
    );
    let router = Router::new()
        .route(
            "/api/erp-connections",
            get(|| async {
                Json(json!([
                    {"id": "c1", "erp": "ERPNext", "company": "A", "copies": false},
                    {"id": "c2", "erp": "Odoo", "company": "1", "copies": true},
                ]))
            }),
        )
        .route(
            "/api/erp-mappings",
            get(|RawQuery(query): RawQuery| async move {
                assert_eq!(query.as_deref(), Some("connection=c1"));
                Json(json!({"revision": "r1", "vendors": [], "tags": []}))
            }),
        )
        .route(
            "/api/erp-preview",
            post(|Json(body): Json<Value>| async move {
                assert_eq!(body["revision"], "r1");
                let rows = body["ids"].as_array().unwrap().iter().map(|id| {
                    json!({"id": id, "status": "ready", "findings": [], "transfer_token": format!("code-{}", id.as_str().unwrap())})
                });
                let rows: Vec<_> = rows.collect();
                assert!(rows.len() <= 20);
                Json(json!({ "invoices": rows }))
            }),
        )
        .route(
            "/api/erp-transfers",
            post(|Json(body): Json<Value>| async move {
                let tokens = body["tokens"].as_array().unwrap().clone();
                if tokens[0] == "expired" {
                    let error = json!({"error": "An ERP preview expired."});
                    return Err((axum::http::StatusCode::CONFLICT, Json(error)));
                }
                Ok(Json(json!(tokens)))
            }),
        )
        .route("/api/erp-transfers/{id}", transfers);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("profiles.json");
    let run = |args: &[&str]| {
        command(&config)
            .env("BC_API_TOKEN", "sentinel-secret")
            .args(args)
            .arg("--json")
            .output()
            .unwrap()
    };
    success(run(&["profile", "add", "x", "--url", &url, "--org", "o"]));
    success(run(&["profile", "default", "x"]));

    let ids: Vec<String> = (0..25).map(|n| format!("i{n}")).collect();
    let mut args = vec!["erp", "preview"];
    args.extend(ids.iter().map(String::as_str));
    let preview = success(run(&args));
    assert_eq!(preview["erp"], "ERPNext");
    assert_eq!(preview["invoices"][24]["code"], "code-i24");
    assert!(preview["invoices"][0].get("transfer_token").is_none());
    let sent = success(run(&["erp", "send", "code-i0", "code-i1"]));
    assert_eq!(sent["transfers"], json!(["code-i0", "code-i1"]));
    let expired = run(&["erp", "send", "expired"]);
    assert_eq!(expired.status.code(), Some(6));
    assert!(String::from_utf8_lossy(&expired.stdout).contains("An ERP preview expired."));
    success(run(&["erp", "retry", "i1"]));
    assert_eq!(run(&["erp", "cancel", "i1"]).status.code(), Some(2));
    let unknown = run(&["erp", "preview", "i1", "--erp", "SAP"]);
    assert_eq!(unknown.status.code(), Some(5));
    server.abort();
}
