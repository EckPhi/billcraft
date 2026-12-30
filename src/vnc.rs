//! Live browser view with noVNC: on a server (Docker) the website browser runs as a normal window on
//! a virtual screen (Xvfb), x11vnc shares that screen on 127.0.0.1 only, and the web interface shows
//! it with noVNC through `/vnc/ws`, which needs the same sign-in as the rest of the interface.
//! Turned on with BC_VNC=1 (the Docker image does).
use crate::secrets::WithoutSecrets;
use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Clone, Debug)]
pub struct Vnc {
    /// The X display the browser draws on, e.g. ":99".
    pub display: String,
    /// x11vnc's port on 127.0.0.1.
    pub port: u16,
    /// Where noVNC's web files are (Debian package `novnc`).
    pub web_dir: PathBuf,
}

pub const SCREEN: &str = "1280x900x24";

/// Start the virtual screen and the VNC server when BC_VNC=1 and the programs are installed.
pub fn start() -> Option<Vnc> {
    if std::env::var("BC_VNC").map(|v| v != "1").unwrap_or(true) {
        return None;
    }
    let found = |p: &str| {
        ["/usr/bin/", "/usr/local/bin/"]
            .iter()
            .any(|d| std::path::Path::new(&format!("{d}{p}")).exists())
    };
    if !found("Xvfb") || !found("x11vnc") {
        eprintln!("BC_VNC=1 but Xvfb or x11vnc is missing; using the picture-based live view");
        return None;
    }
    let display = std::env::var("BC_VNC_DISPLAY").unwrap_or_else(|_| ":99".into());
    let port: u16 = std::env::var("BC_VNC_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(5900);
    let web_dir =
        PathBuf::from(std::env::var("BC_NOVNC_DIR").unwrap_or_else(|_| "/usr/share/novnc".into()));
    let d = display.clone();
    tokio::spawn(async move {
        loop {
            let child = tokio::process::Command::new("Xvfb")
                .without_secrets()
                .args([
                    d.as_str(),
                    "-screen",
                    "0",
                    SCREEN,
                    "-nolisten",
                    "tcp",
                    "-ac",
                ])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true)
                .spawn();
            match child {
                Ok(mut c) => {
                    let _ = c.wait().await;
                    eprintln!("Virtual screen stopped; starting it again");
                }
                Err(e) => eprintln!("Could not start the virtual screen: {e}"),
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    let d = display.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(1)).await;
        loop {
            let child = tokio::process::Command::new("x11vnc")
                .without_secrets()
                .args([
                    "-display",
                    d.as_str(),
                    "-rfbport",
                    &port.to_string(),
                    "-localhost",
                    "-forever",
                    "-shared",
                    "-nopw",
                    "-quiet",
                    "-noxdamage",
                ])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true)
                .spawn();
            match child {
                Ok(mut c) => {
                    let _ = c.wait().await;
                }
                Err(e) => eprintln!("Could not start the VNC server: {e}"),
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    println!("Live browser view: noVNC on display {display}");
    Some(Vnc {
        display,
        port,
        web_dir,
    })
}

/// Carry one noVNC connection to the VNC server and back.
pub async fn bridge(mut ws: WebSocket, port: u16) {
    let Ok(tcp) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await else {
        let _ = ws.send(Message::Close(None)).await;
        return;
    };
    let (mut rd, mut wr) = tcp.into_split();
    let (mut sink, mut stream) = ws.split();
    let up = async {
        while let Some(Ok(msg)) = stream.next().await {
            let data = match msg {
                Message::Binary(b) => b.to_vec(),
                Message::Text(t) => t.as_bytes().to_vec(),
                Message::Close(_) => break,
                _ => continue,
            };
            if wr.write_all(&data).await.is_err() {
                break;
            }
        }
    };
    let down = async {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match rd.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if sink
                        .send(Message::Binary(buf[..n].to_vec().into()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
    };
    tokio::select! {
        _ = up => {},
        _ = down => {},
    }
}

/// A noVNC web file, refusing anything outside the noVNC folder.
pub fn read_web_file(vnc: &Vnc, path: &str) -> Option<(Vec<u8>, &'static str)> {
    let clean: PathBuf = path
        .split('/')
        .filter(|p| !p.is_empty() && *p != "." && *p != "..")
        .collect();
    let full = vnc.web_dir.join(&clean);
    if !full.starts_with(&vnc.web_dir) {
        return None;
    }
    let bytes = std::fs::read(&full).ok()?;
    let mime = match full.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "json" => "application/json",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ogg" => "audio/ogg",
        "mp3" => "audio/mpeg",
        _ => "application/octet-stream",
    };
    Some((bytes, mime))
}
