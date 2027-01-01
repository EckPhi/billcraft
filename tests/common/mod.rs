//! A real `billcraft` server process with a disposable data folder, shared by integration tests.
// Each test crate uses a different subset of these helpers.
#![allow(dead_code)]
use serde_json::{json, Value};
use std::process::{Command, Stdio};

#[path = "../../src/totp.rs"]
mod totp;

pub const PASSWORD: &str = "launch-test-password";

/// The shipped binary with no inherited instance, mode, or credential settings.
pub fn command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_billcraft"));
    for key in [
        "BC_INSTANCE_URL",
        "BC_SERVE_ONLY",
        "BC_NO_LOCAL_WEB",
        "BC_API_TOKEN",
        "BC_API_TOKEN_FILE",
        "BC_UPLOAD_TOKEN",
        "BC_PASSWORD_RESCUE",
    ] {
        command.env_remove(key);
    }
    command
        .env("BC_PASSWORD", PASSWORD)
        .env_remove("BC_PASSWORD_FILE");
    command
}

pub struct Server {
    child: std::process::Child,
    _data: tempfile::TempDir,
    administrator: std::sync::OnceLock<String>,
    pub url: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    pub fn start(mode: &str, host: &str, port: u16) -> Self {
        Self::start_with_command(mode, host, port, command())
    }

    pub fn start_with_command(mode: &str, host: &str, port: u16, mut cmd: Command) -> Self {
        use std::io::BufRead;
        let data = tempfile::tempdir().unwrap();
        let mut child = cmd
            .args([mode, "--host", host, "--port", &port.to_string()])
            .env("BC_DATA_DIR", data.path())
            .env("BC_VNC", "0")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout)
                .lines()
                .map_while(Result::ok)
            {
                if let Some((_, rest)) = line.split_once("Web interface: ") {
                    let _ = sender.send(rest.split_whitespace().next().unwrap().to_string());
                    // Keep draining stdout: closing this pipe can terminate the server on its next log line.
                }
            }
        });
        let mut server = Self {
            child,
            _data: data,
            administrator: Default::default(),
            url: String::new(),
        };
        server.url = receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("server startup timed out");
        server
    }

    /// The cookie of an administrator with codes. The server password creates them the first time.
    pub async fn sign_in(&self, client: &reqwest::Client) -> String {
        if let Some(cookie) = self.administrator.get() {
            return cookie.clone();
        }
        let send = async |cookie: &str, path: &str, body: Value| {
            let url = format!("{}{path}", self.url);
            let request = client.post(url).header("cookie", cookie).json(&body);
            let response = request.send().await.unwrap();
            assert!(response.status().is_success(), "{path}");
            response
        };
        let login = send("", "/api/login", json!({"password": PASSWORD})).await;
        let cookie = login.headers()["set-cookie"].to_str().unwrap();
        let cookie = cookie.split(';').next().unwrap();
        let person = json!({"name": "Administrator", "password": PASSWORD});
        send(cookie, "/api/administrator", person).await;
        let codes = send(cookie, "/api/account/codes/start", json!({})).await;
        let codes: Value = codes.json().await.unwrap();
        let secret = codes["secret"].as_str().unwrap();
        let code = totp::now_code(secret).unwrap();
        let codes = json!({"password": PASSWORD, "secret": secret, "code": code});
        send(cookie, "/api/account/codes", codes).await;
        self.administrator.get_or_init(|| cookie.into()).clone()
    }
}
