//! Puts a sign-in of the desktop app into its web view.
use anyhow::{Context, Result};
use wry::cookie::Cookie;
use wry::WebView;

/// Keeps the cookie that the server at this address sent, as if the web view had got it.
pub fn keep(webview: &WebView, url: &str, cookie: &str) -> Result<()> {
    let host = url.split("://").nth(1).unwrap_or_default();
    let host = host.split('/').next().unwrap_or_default();
    // An address in brackets contains colons itself.
    let host = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next(),
        None => host.split(':').next(),
    };
    let host = host.filter(|host| !host.is_empty());
    let host = host.context("The server has no address")?;
    let mut cookie = Cookie::parse(cookie.to_owned())?;
    cookie.set_domain(host.to_owned());
    webview.set_cookie(&cookie)?;
    Ok(())
}
