use std::path::PathBuf;

pub(crate) fn default_data_dir(serve_only: bool) -> PathBuf {
    if let Ok(d) = std::env::var("BC_DATA_DIR") {
        return d.into();
    }
    if serve_only && std::path::Path::new("/data").is_dir() {
        return "/data".into();
    }
    user_data_dir()
}

/// The usual folder of the signed-in user, whichever data folder is open.
pub(crate) fn user_data_dir() -> PathBuf {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".into());
    if cfg!(target_os = "macos") {
        PathBuf::from(home).join("Library/Application Support/BillCraft")
    } else if cfg!(windows) {
        std::env::var("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(&home))
            .join("BillCraft")
    } else {
        std::env::var("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(&home).join(".local/share"))
            .join("billcraft")
    }
}

/// This app, also if it was started through the link. macOS names the link then.
pub(crate) fn program() -> std::io::Result<PathBuf> {
    let program = std::env::current_exe()?;
    // Windows has no link, and would answer with a path that people cannot use.
    if cfg!(windows) {
        return Ok(program);
    }
    // An update can have replaced the file while it runs.
    Ok(program.canonicalize().unwrap_or(program))
}

pub struct Options {
    pub serve_only: bool,
    pub data_dir: PathBuf,
    pub host: String,
    pub port: u16,
    #[cfg(feature = "desktop")]
    pub instance: Option<String>,
}

pub fn parse_args() -> anyhow::Result<Options> {
    let mut args = std::env::args().skip(1);
    let mut serve_only =
        !cfg!(feature = "desktop") || std::env::var("BC_SERVE_ONLY").as_deref() == Ok("1");
    let mut instance = std::env::var("BC_INSTANCE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let mut data_dir = None;
    let mut host = None;
    let mut port = None;
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .filter(|v| !v.starts_with("--"))
                .ok_or_else(|| anyhow::anyhow!("{arg} requires a value"))
        };
        match arg.as_str() {
            "serve" | "--headless" | "--serve" | "--no-window" | "--server" => serve_only = true,
            "--data" | "--data-dir" => data_dir = Some(PathBuf::from(value()?)),
            "--host" => host = Some(value()?),
            "--port" => port = Some(value()?.parse::<u16>().map_err(|_| anyhow::anyhow!("--port must be a number from 0 to 65535"))?),
            "--instance" => instance = Some(value()?),
            "--no-local-web" => anyhow::bail!("--no-local-web is no longer supported: the desktop window now displays the web interface. Use --instance <url> to connect without a local server."),
            "--screenshot" => anyhow::bail!("--screenshot was specific to the old native UI. Capture the web interface with browser screenshot tools instead."),
            "--version" | "-V" => {
                println!("billcraft {}", env!("BILLCRAFT_VERSION"));
                std::process::exit(0);
            }
            "--help" | "-h" => {
                println!("BillCraft\n\n  billcraft                 start the local server and open its desktop window\n  billcraft --headless      run only the server and background jobs\n  billcraft serve           alias for --headless (Docker / VPS)\n  billcraft --instance <url> open a remote server without starting local services\n  billcraft migrate --help  import existing local storage\n  billcraft backup --help   create a portable archive\n  billcraft restore --help  restore into a new data folder\n\nOptions:\n  --port <n>        server port (BC_PORT; 8080 headless, 8787 desktop; 0 chooses a free port)\n  --host <addr>     listen address (BC_HOST; 0.0.0.0 headless, 127.0.0.1 desktop)\n  --data <dir>      data folder (BC_DATA_DIR)\n  --instance <url>  remote server (BC_INSTANCE_URL); requires a desktop build\n  --headless       do not create or open a window\n  --version        show the build version\n\nEnvironment: BC_PASSWORD protects the web interface, BC_PASSWORD_RESCUE=1 helps if no administrator can sign in, CHROME_PATH points to Chromium.");
                println!("\n{}", crate::cli_commands::help());
                std::process::exit(0);
            }
            _ => anyhow::bail!("Unknown argument {arg:?}; use --help"),
        }
    }
    if instance.is_some() && serve_only {
        anyhow::bail!(
            "--instance requires desktop mode and cannot be combined with --headless or serve"
        );
    }
    if std::env::var("BC_NO_LOCAL_WEB").as_deref() == Ok("1") {
        anyhow::bail!(
            "BC_NO_LOCAL_WEB is no longer supported; use --instance <url> for a remote-only window"
        );
    }
    if let Some(url) = instance.as_mut() {
        *url = crate::instances::instance_url(url)?;
    }
    let host = host
        .or_else(|| std::env::var("BC_HOST").ok())
        .unwrap_or_else(|| if serve_only { "0.0.0.0" } else { "127.0.0.1" }.into());
    let port = port
        .or_else(|| std::env::var("BC_PORT").ok().and_then(|p| p.parse().ok()))
        .unwrap_or(if serve_only { 8080 } else { 8787 });
    let data_dir = data_dir.unwrap_or_else(|| default_data_dir(serve_only));
    Ok(Options {
        serve_only,
        data_dir,
        host,
        port,
        #[cfg(feature = "desktop")]
        instance,
    })
}
