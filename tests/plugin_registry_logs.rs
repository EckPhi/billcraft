mod common;

use common::{command, Server, PASSWORD};
use serde_json::{json, Value};
use std::process::Stdio;

#[tokio::test]
async fn container_logs_report_registry_success_and_git_startup_failure() -> anyhow::Result<()> {
    let logs = tempfile::NamedTempFile::new()?;
    let no_git = tempfile::tempdir()?;
    let mut cmd = command();
    cmd.env("PATH", no_git.path())
        .stderr(Stdio::from(logs.reopen()?));
    let server = Server::start_with_command("serve", "127.0.0.1", 0, cmd);
    let client = reqwest::Client::new();
    let login = client
        .post(format!("{}/api/login", server.url))
        .json(&json!({"password": PASSWORD}))
        .send()
        .await?;
    let cookie = login.headers()[reqwest::header::SET_COOKIE]
        .to_str()?
        .split(';')
        .next()
        .unwrap();

    let response = client
        .get(format!(
            "{}/api/plugins/catalog?source=official",
            server.url
        ))
        .header(reqwest::header::COOKIE, cookie)
        .send()
        .await?;
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);

    let folder = tempfile::tempdir()?;
    std::fs::write(folder.path().join("invalid.json"), "{}")?;
    let source: Value = client
        .post(format!("{}/api/plugin-sources", server.url))
        .header(reqwest::header::COOKIE, cookie)
        .json(&json!({"name": "Test registry", "source_type": "local", "location": folder.path()}))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let response = client
        .get(format!(
            "{}/api/plugins/catalog?source={}",
            server.url,
            source["id"].as_str().unwrap()
        ))
        .header(reqwest::header::COOKIE, cookie)
        .send()
        .await?;
    assert!(response.status().is_success());

    let text = std::fs::read_to_string(logs.path())?;
    let records: Vec<Value> = text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let failure = records
        .iter()
        .find(|r| r["event"] == "plugin_catalog_failed")
        .expect("a failed registry fetch must be visible in container stderr");
    assert_eq!(failure["source_id"], "official");
    assert_eq!(
        failure["location"],
        "https://github.com/invoiceradar/plugins.git"
    );
    assert!(failure["error"]
        .as_str()
        .unwrap()
        .contains("Could not run Git"));
    assert!(failure["elapsed_ms"].is_number());
    assert!(failure["timestamp"].as_str().is_some());
    assert!(records
        .iter()
        .any(|r| r["event"] == "plugin_catalog_started" && r["source_id"] == "official"));
    let success = records
        .iter()
        .find(|r| r["event"] == "plugin_catalog_completed")
        .expect("a successful registry fetch must report its result");
    assert_eq!(success["source_id"], source["id"]);
    assert_eq!(success["plugins"], 1);
    assert_eq!(success["incompatible"], 1);
    assert!(!text.contains(PASSWORD));
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn container_logs_include_git_exit_status_and_individual_file_failures() -> anyhow::Result<()>
{
    use std::os::unix::fs::PermissionsExt;
    for operation in ["clone", "show"] {
        let logs = tempfile::NamedTempFile::new()?;
        let bin = tempfile::tempdir()?;
        let git = bin.path().join("git");
        let script = if operation == "clone" {
            "#!/bin/sh\necho 'fatal: Could not resolve host: example.com' >&2\nexit 128\n"
        } else {
            "#!/bin/sh\ncase \"$1\" in clone) exit 0;; esac\ncase \"$3\" in\nls-tree) printf '100644 blob deadbeef\\t%s\\000' plugins/broken.json plugins-v2/broken.json;;\nshow) echo 'fatal: cannot read plugin blob' >&2; exit 128;;\nesac\n"
        };
        std::fs::write(&git, script)?;
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755))?;
        let mut cmd = command();
        cmd.env("PATH", bin.path())
            .stderr(Stdio::from(logs.reopen()?));
        let server = Server::start_with_command("serve", "127.0.0.1", 0, cmd);
        let client = reqwest::Client::new();
        let login = client
            .post(format!("{}/api/login", server.url))
            .json(&json!({"password": PASSWORD}))
            .send()
            .await?;
        let cookie = login.headers()[reqwest::header::SET_COOKIE]
            .to_str()?
            .split(';')
            .next()
            .unwrap();
        let response = client
            .get(format!(
                "{}/api/plugins/catalog?source=official",
                server.url
            ))
            .header(reqwest::header::COOKIE, cookie)
            .send()
            .await?;
        assert_eq!(response.status().is_success(), operation == "show");
        let text = std::fs::read_to_string(logs.path())?;
        let records: Vec<Value> = text
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        let event = if operation == "clone" {
            "plugin_catalog_failed"
        } else {
            "plugin_catalog_file_failed"
        };
        let failure = records
            .iter()
            .find(|r| r["event"] == event)
            .unwrap_or_else(|| panic!("missing {event} in {text}"));
        let error = failure["error"].as_str().unwrap();
        assert!(error.contains(&format!("Git {operation} failed")));
        assert!(error.contains("128"));
        assert!(error.contains("fatal:"));
        if operation == "show" {
            for file in ["broken.json", "plugins-v2/broken.json"] {
                assert!(records
                    .iter()
                    .any(|r| r["event"] == event && r["file"] == file));
            }
        }
    }
    Ok(())
}
