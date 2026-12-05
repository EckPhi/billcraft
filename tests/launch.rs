mod common;
use common::{command, Server};
use std::process::{Command, Output, Stdio};

fn output(mut command: Command) -> Output {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() >= deadline {
            child.kill().unwrap();
            let _ = child.wait();
            panic!("command did not exit; unexpected server or window startup");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    child.wait_with_output().unwrap()
}

#[test]
fn headless_is_documented() {
    let mut cmd = command();
    cmd.arg("--help");
    let output = output(cmd);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("--headless"));
}

#[test]
fn invalid_launch_options_fail_before_opening_storage() {
    for args in [
        vec!["--headless", "--instance", "https://example.com"],
        vec!["--headless", "--port", "invalid"],
        vec!["--headless", "--host"],
        vec!["--no-local-web"],
        vec!["--screenshot", "test.png"],
        vec!["--unknown-option"],
    ] {
        let data = tempfile::tempdir().unwrap();
        let mut cmd = command();
        cmd.args(&args).env("BC_DATA_DIR", data.path());
        let output = output(cmd);
        assert!(!output.status.success(), "{args:?} unexpectedly succeeded");
        assert!(std::fs::read_dir(data.path()).unwrap().next().is_none());
    }
}

#[tokio::test]
async fn headless_and_serve_start_authenticated_web_interface_without_a_window() {
    for mode in ["--headless", "serve"] {
        let server = Server::start(mode, "127.0.0.1", 0);
        assert!(server.url.starts_with("http://127.0.0.1:"));
        assert!(!server.url.ends_with(":0"));
        let client = reqwest::Client::new();
        let auth: serde_json::Value = client
            .get(format!("{}/api/auth", server.url))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            auth,
            serde_json::json!({"required": true, "signedIn": false})
        );
        let state = client
            .get(format!("{}/api/state", server.url))
            .send()
            .await
            .unwrap();
        assert_eq!(state.status(), reqwest::StatusCode::UNAUTHORIZED);
        let page = client
            .get(&server.url)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(page.contains("app.js"));
        assert!(client
            .get(format!("{}/paths.js", server.url))
            .send()
            .await
            .unwrap()
            .status()
            .is_success());
        let login = client
            .post(format!("{}/api/login", server.url))
            .json(&serde_json::json!({"password": "launch-test-password"}))
            .send()
            .await
            .unwrap();
        assert!(login.status().is_success());
        let cookie = login.headers()[reqwest::header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        assert!(client
            .get(format!("{}/api/state", server.url))
            .header(reqwest::header::COOKIE, cookie)
            .send()
            .await
            .unwrap()
            .status()
            .is_success());
    }
}

#[tokio::test]
async fn empty_web_password_disables_protection_and_unset_uses_the_password_file() {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), "file-password\n").unwrap();
    for (password, use_file, required) in [
        (Some(""), false, false),
        (Some(""), true, false),
        (None, true, true),
        (Some("explicit-password"), true, true),
        (None, false, false),
    ] {
        let mut cmd = command();
        match password {
            Some(value) => {
                cmd.env("BC_PASSWORD", value);
            }
            None => {
                cmd.env_remove("BC_PASSWORD");
            }
        }
        if use_file {
            cmd.env("BC_PASSWORD_FILE", file.path());
        }
        let server = Server::start_with_command("--headless", "127.0.0.1", 0, cmd);
        let client = reqwest::Client::new();
        let auth: serde_json::Value = client
            .get(format!("{}/api/auth", server.url))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            auth["required"], required,
            "password={password:?}, file={use_file}"
        );
        let state = client
            .get(format!("{}/api/state", server.url))
            .send()
            .await
            .unwrap();
        assert_eq!(
            state.status(),
            if required {
                reqwest::StatusCode::UNAUTHORIZED
            } else {
                reqwest::StatusCode::OK
            }
        );
    }
}

#[tokio::test]
async fn busy_port_reports_and_serves_the_actual_fallback_address() {
    let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = occupied.local_addr().unwrap().port();
    let server = Server::start("--headless", "127.0.0.1", port);
    assert_ne!(server.url, format!("http://127.0.0.1:{port}"));
    assert!(reqwest::get(format!("{}/api/auth", server.url))
        .await
        .unwrap()
        .status()
        .is_success());
}

#[tokio::test]
async fn ipv6_listener_reports_a_usable_url() {
    if std::net::TcpListener::bind("[::1]:0").is_err() {
        return;
    }
    let server = Server::start("--headless", "::1", 0);
    assert!(server.url.starts_with("http://[::1]:"));
    assert!(reqwest::get(format!("{}/api/auth", server.url))
        .await
        .unwrap()
        .status()
        .is_success());
}
