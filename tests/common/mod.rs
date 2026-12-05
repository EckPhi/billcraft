//! A real `billcraft` server process with a disposable data folder, shared by integration tests.
// Each test crate uses a different subset of these helpers.
#![allow(dead_code)]
use std::process::{Command, Stdio};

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
            url: String::new(),
        };
        server.url = receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("server startup timed out");
        server
    }
}
