//! BillCraft: collects invoices from websites and email.
//!
//! * `billcraft` on a computer: opens the desktop window; the web interface runs alongside.
//! * `billcraft serve` (or in Docker): only the server with the web interface.
//! * `billcraft --headless`: server and workers, without a desktop window.
// Without this, Windows opens a console window with the app. Tests need the console.
#![cfg_attr(
    all(windows, feature = "desktop", not(test)),
    windows_subsystem = "windows"
)]

mod api_auth;
mod api_client;
mod archive;
mod attention;
mod auto_accept;
mod cdp;
mod classification;
mod cli;
mod cli_commands;
mod cli_credentials;
mod cli_error;
mod cli_profiles;
mod cli_settings;
mod cli_work;
mod database;
#[cfg(feature = "desktop")]
mod desktop;
#[cfg(feature = "desktop")]
mod desktop_cookie;
#[cfg(all(feature = "desktop", target_os = "macos"))]
mod desktop_keys;
#[cfg(feature = "desktop")]
mod desktop_lock;
#[cfg(any(feature = "desktop", test))]
mod desktop_shell;
#[cfg(any(feature = "desktop", test))]
mod desktop_sign_in;
mod einvoice;
mod email;
mod export;
#[allow(
    dead_code,
    reason = "The invoice transfer and booking import workflows consume this host in #42 and #43"
)]
mod financial;
mod iban_check;
mod instances;
mod invoice_details;
mod invoice_search;
mod language;
mod mail_check;
mod mcp;
mod missed_mail;
mod missing_invoices;
mod missing_totals;
mod model;
mod notifications;
mod payment;
mod payment_file;
mod payment_reminder;
mod pdf_text;
mod people;
mod plugin;
mod plugin_store;
mod price_notice;
mod releases;
mod required;
mod rules;
mod runner;
mod same_invoice;
mod scan;
mod scheduled_backup;
mod secrets;
mod shares;
mod store;
mod supplier;
mod tags;
mod template;
#[cfg(feature = "desktop")]
mod terminal_command;
#[cfg(feature = "package-test")]
mod test_endpoints;
mod test_invoices;
mod totp;
#[cfg(unix)]
mod tui;
mod type_check;
mod vnc;
mod web;
#[cfg(windows)]
mod windows;

#[cfg(all(feature = "package-test", feature = "desktop"))]
compile_error!("package-test is only for headless test builds. Add --no-default-features");

use cli::default_data_dir;
use std::sync::Arc;

/// Start the web server and the background workers; returns the address it listens on.
async fn start_services(
    app: Arc<runner::App>,
    rx: tokio::sync::mpsc::UnboundedReceiver<runner::ExportJob>,
    host: &str,
    port: u16,
    schedule: bool,
) -> anyhow::Result<String> {
    let listener = match tokio::net::TcpListener::bind((host, port)).await {
        Ok(l) => l,
        Err(e) if port != 0 => {
            eprintln!("Port {port} is busy ({e}); using a free one");
            tokio::net::TcpListener::bind((host, 0)).await?
        }
        Err(e) => return Err(e.into()),
    };
    let addr = listener.local_addr()?;
    let shown_host = if addr.ip().is_unspecified() {
        "localhost".to_string()
    } else if addr.is_ipv6() {
        format!("[{}]", addr.ip())
    } else {
        addr.ip().to_string()
    };
    let url = format!("http://{}:{}", shown_host, addr.port());
    start_workers(&app, rx, schedule);
    *app.web_url.lock().unwrap() = url.clone();
    app.local_only.store(
        addr.ip().is_loopback(),
        std::sync::atomic::Ordering::Relaxed,
    );
    if let Err(error) = mcp::initialize(app.clone()).await {
        eprintln!("Plugin development MCP endpoint could not be enabled: {error:#}");
    }
    let router = web::router(app);
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, router).await {
            eprintln!("Web server stopped: {e}");
        }
    });
    Ok(url)
}

fn start_workers(
    app: &Arc<runner::App>,
    rx: tokio::sync::mpsc::UnboundedReceiver<runner::ExportJob>,
    schedule: bool,
) {
    tokio::spawn(runner::export_worker(app.clone(), rx));
    // An exporter can be installed again right before BillCraft stops.
    web::requeue_unblocked(app);
    tokio::spawn(financial::transfer::run(app.store.clone()));
    tokio::spawn(financial::live::run(app.store.clone()));
    tokio::spawn(financial::expiry::run(app.store.clone()));
    tokio::spawn(pdf_text::worker(app.store.clone()));
    tokio::spawn(payment::worker::worker(app.store.clone()));
    tokio::spawn(rules::worker(app.clone()));
    if schedule {
        tokio::spawn(runner::scheduler(app.clone()));
        tokio::spawn(export::booking::schedule::worker(app.store.clone()));
        tokio::spawn(notifications::worker(app.store.clone()));
        tokio::spawn(attention::worker(app.store.clone()));
        tokio::spawn(scheduled_backup::worker(app.store.clone()));
    }
}

fn main() -> anyhow::Result<()> {
    #[cfg(all(feature = "desktop", windows))]
    windows::use_terminal();
    if cli_commands::run_cli()? {
        return Ok(());
    }
    if archive::run_cli()? {
        return Ok(());
    }
    let opts = cli::parse_args()?;
    #[cfg(feature = "package-test")]
    test_endpoints::check()?;
    #[cfg(all(feature = "desktop", windows))]
    if !opts.serve_only {
        windows::leave_terminal();
        return run(opts).inspect_err(windows::show_error);
    }
    run(opts)
}

fn run(opts: cli::Options) -> anyhow::Result<()> {
    let store = Arc::new(store::Store::open_with(
        &opts.data_dir,
        secrets::Keys::Environment {
            window: !opts.serve_only,
        },
    )?);
    let headless = std::env::var("BC_SHOW_BROWSER").as_deref() != Ok("1");

    if opts.serve_only {
        plugin_store::seed(&store);
        let (app, rx) = runner::App::new(store.clone(), headless);
        let rt = tokio::runtime::Runtime::new()?;
        return rt.block_on(async move {
            if let Some(v) = vnc::start() {
                let _ = app.vnc.set(v);
            }
            let url = start_services(app.clone(), rx, &opts.host, opts.port, true).await?;
            tokio::spawn(releases::worker(store.clone(), false, || {}));
            println!("BillCraft is running. Web interface: {url}  (listening on {}:{})", opts.host, url.rsplit(':').next().unwrap_or(""));
            println!("Data folder: {}", opts.data_dir.display());
            if web::password_from_env().is_none() && !app.store.has_people()? {
                println!("Warning: web password protection is off, so anyone who can reach this port can use the web interface.");
            }
            if let Some(problem) = app.store.read(|state| state.secrets.vault.problem().map(str::to_owned)) {
                println!("Warning: saved credentials cannot be encrypted or decrypted. {problem}");
            }
            if cdp::find_chrome().is_none() {
                println!("Warning: no Chromium found; website integrations need it (set CHROME_PATH).");
            }
            if !pdf_text::Tools::from_env().complete() {
                println!("Warning: Poppler or Tesseract is missing; tagging rules can't read all invoice PDFs (set BC_PDF_TOOLS_DIR).");
            }
            tokio::signal::ctrl_c().await.ok();
            println!("Stopping.");
            Ok(())
        });
    }

    #[cfg(feature = "desktop")]
    {
        let rt = tokio::runtime::Runtime::new()?;
        let handle = rt.handle().clone();
        let local_store = store.clone();
        desktop::run(store, handle, opts.instance, move || {
            plugin_store::seed(&local_store);
            let (app, rx) = runner::App::new(local_store.clone(), headless);
            rt.block_on(async {
                let url = start_services(app.clone(), rx, &opts.host, opts.port, true).await?;
                if let Some(v) = vnc::start() {
                    let _ = app.vnc.set(v);
                }
                println!("Web interface: {url}");
                Ok(url)
            })
        })
    }
    #[cfg(not(feature = "desktop"))]
    {
        anyhow::bail!("This build has no desktop window; run `billcraft --headless`")
    }
}
