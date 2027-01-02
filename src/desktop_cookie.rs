//! Puts a sign-in of the desktop app into its web view.
use anyhow::{Context, Result};
use wry::cookie::Cookie;
use wry::WebView;

/// Keeps the cookie that the server at this address sent, as if the web view had got it.
pub fn keep(webview: &WebView, url: &str, cookie: &str) -> Result<()> {
    // The parser gives the host as the web view knows it, for example without capitals and umlauts.
    let url = reqwest::Url::parse(url)?;
    let host = url.host_str().context("The server has no address")?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let mut cookie = Cookie::parse(cookie.to_owned())?;
    cookie.set_domain(host.to_owned());
    webview.set_cookie(&cookie)?;
    Ok(())
}
