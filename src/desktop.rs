//! A small native shell around the same web interface used by headless servers.
use crate::desktop_lock::{self, Answer};
use crate::desktop_shell::Profiles;
use crate::desktop_sign_in::{self, Credentials, Outcome};
use crate::instances::{instance_url, internal_url};
use crate::language::{translate, CODES};
use crate::secrets::WithoutSecrets;
use crate::store::Store;
use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
#[cfg(not(target_os = "linux"))]
use tao::dpi::LogicalPosition;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::window::{Icon, Window, WindowBuilder};
#[cfg(not(target_os = "linux"))]
use wry::Rect;
use wry::{WebContext, WebView, WebViewBuilder};

#[derive(Debug)]
enum DesktopEvent {
    Command(String),
    Connected {
        generation: u64,
        id: String,
        url: String,
        result: std::result::Result<(), String>,
        fallback: bool,
    },
    Navigate(String),
    /// Where the file is, if the download worked.
    Download(Option<std::path::PathBuf>),
    NewerRelease,
    /// What the popup in the bar gets to know.
    Setup(Value),
    SignedIn {
        attempt: u64,
        url: String,
        cookie: String,
    },
    /// The page of the instance has nobody signed in.
    SignInNeeded,
    /// What the popup gets to know about that instance, if it is still open.
    SignInAgain {
        generation: u64,
        again: Value,
    },
    /// Someone answered the question of the computer, or closed it.
    Asked(Purpose, Answer),
    /// The command for the terminal was added or removed, or why not.
    #[cfg(unix)]
    TerminalCommand(std::result::Result<(), String>),
    Stop,
}

/// What happens once the computer knows who is there.
#[derive(Clone, Debug)]
enum Purpose {
    Unlock,
    Lock(bool),
    Finish(Finish),
}

/// The end of the popup.
#[derive(Clone, Debug, Deserialize)]
struct Finish {
    attempt: u64,
    /// None for a new server and for Local.
    id: Option<String>,
    name: String,
    url: String,
    /// The attempt that signed the person in. None if they use the page of the server.
    sign_in: Option<u64>,
    /// The answer if the popup asked for it.
    lock: Option<bool>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Command {
    Ready,
    Select {
        id: Option<String>,
    },
    Save {
        id: Option<String>,
        name: String,
        url: String,
    },
    Remove {
        id: String,
    },
    Default {
        id: Option<String>,
    },
    Manage {
        open: bool,
    },
    /// The popup covers the page.
    Setup {
        open: bool,
    },
    /// The popup numbers its requests, so that it can tell late answers.
    CheckServer {
        attempt: u64,
        url: String,
    },
    SignIn {
        attempt: u64,
        url: String,
        #[serde(flatten)]
        credentials: Credentials,
    },
    Finish(Finish),
    Lock {
        on: bool,
    },
    Unlock,
    Reload,
    DownloadRelease,
    OpenRelease,
    /// Adds or removes the command for the terminal. Windows opens its own window instead.
    ChangePath {
        add: bool,
    },
    TerminalHelp,
}

const TERMINAL_HELP: &str =
    "https://github.com/EckPhi/billcraft/blob/main/docs/setup.md#billcraft-in-the-terminal";

const TOOLBAR_HEIGHT: f64 = 48.0;
/// Where a page of the instance goes when nobody is signed in. The app then asks in its popup.
const SIGN_IN_ADDRESS: &str = "billcraft-app:sign-in";

/// How much of the window the bar covers.
#[derive(Clone, Copy, PartialEq)]
enum Cover {
    Bar,
    Panel,
    Everything,
}

#[cfg(not(target_os = "linux"))]
fn bounds(y: f64, width: f64, height: f64) -> Rect {
    Rect {
        position: LogicalPosition::new(0.0, y).into(),
        size: LogicalSize::new(width, height.max(1.0)).into(),
    }
}

fn open_external(url: &str) {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return;
    };
    if !matches!(parsed.scheme(), "http" | "https" | "mailto") {
        return;
    }
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open")
        .without_secrets()
        .arg(url)
        .spawn();
    #[cfg(target_os = "linux")]
    let result = std::process::Command::new("xdg-open")
        .without_secrets()
        .arg(url)
        .spawn();
    #[cfg(target_os = "windows")]
    let result = std::process::Command::new("rundll32.exe")
        .without_secrets()
        .args(["url.dll,FileProtocolHandler", url])
        .spawn();
    if let Err(error) = result {
        eprintln!("Could not open link: {error}");
    }
}

/// Whether a page is one that BillCraft gave to the web view as text. Windows loads it from a data
/// address. The browser engine itself stops websites from opening such an address.
fn is_built_in(url: &str) -> bool {
    url == "about:blank" || (cfg!(windows) && url.starts_with("data:text/html"))
}

/// The path itself, or with a number if there already is such a file.
fn free_path(path: &std::path::Path) -> std::path::PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let part =
        |part: Option<&std::ffi::OsStr>| part.unwrap_or_default().to_string_lossy().into_owned();
    let (stem, extension) = (part(path.file_stem()), part(path.extension()));
    let dot = if extension.is_empty() { "" } else { "." };
    (1..)
        .map(|n| path.with_file_name(format!("{stem} ({n}){dot}{extension}")))
        .find(|path| !path.exists())
        .expect("Some number is free")
}

fn within_instance(base: &str, url: &str) -> bool {
    if let Some(inner) = url.strip_prefix("blob:") {
        return reqwest::Url::parse(base)
            .ok()
            .zip(reqwest::Url::parse(inner).ok())
            .is_some_and(|(a, b)| a.origin() == b.origin());
    }
    internal_url(base, url)
}

/// The language of the system, if BillCraft has it.
fn system_language() -> &'static str {
    let system = sys_locale::get_locale().unwrap_or_default();
    let code = system.split(['-', '_']).next().unwrap_or_default();
    CODES
        .into_iter()
        .find(|known| known.eq_ignore_ascii_case(code))
        .unwrap_or("en")
}

/// A page with one sentence, for when no instance is open.
fn notice(language: &str, text: &str) -> String {
    let text = translate(language, text);
    format!(
        "<!doctype html><meta charset=utf-8><p style='font:14px system-ui;padding:24px'>{text}</p>"
    )
}

fn update_toolbar(toolbar: &WebView, profiles: &Profiles) {
    if let Ok(state) = profiles.state() {
        if let Err(error) = toolbar.evaluate_script(&format!("window.updateState({state})")) {
            eprintln!("Could not update instance toolbar: {error}");
        }
    }
}

/// Looks again whether the terminal has the command.
fn show_terminal_command(profiles: &mut Profiles, problem: Option<String>) {
    match crate::terminal_command::status() {
        Ok(status) => {
            profiles.terminal_command = Some(crate::terminal_command::Status { problem, ..status });
        }
        Err(error) => profiles.message = error.to_string(),
    }
}

fn answer_setup(toolbar: &WebView, language: &str, mut reply: Value) -> Result<()> {
    if let Some(error) = reply["error"].as_str() {
        reply["error"] = translate(language, error).into();
    }
    Ok(toolbar.evaluate_script(&format!("window.setup({reply})"))?)
}

/// Asks who is there, in the window of the system.
fn ask(window: &Window, language: &str, proxy: &EventLoopProxy<DesktopEvent>, purpose: Purpose) {
    // macOS continues the sentence "BillCraft is trying to".
    let reason = match (cfg!(target_os = "macos"), language) {
        (true, "de") => "BillCraft entsperren",
        (true, _) => "unlock BillCraft",
        (false, "de") => "BillCraft möchte wissen, ob Sie es sind.",
        (false, _) => "BillCraft wants to know that it is you.",
    };
    let proxy = proxy.clone();
    desktop_lock::ask(window, reason, move |answer| {
        let _ = proxy.send_event(DesktopEvent::Asked(purpose.clone(), answer));
    });
}

fn connect(
    rt: &tokio::runtime::Handle,
    proxy: EventLoopProxy<DesktopEvent>,
    generation: u64,
    id: String,
    url: String,
    fallback: bool,
) {
    rt.spawn(async move {
        let result = async {
            let url = instance_url(&url)?;
            let client = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(5))
                .build()?;
            #[derive(Deserialize)]
            struct Auth {
                required: bool,
                #[serde(rename = "signedIn")]
                signed_in: bool,
            }
            let response = client
                .get(format!("{url}/api/auth"))
                .send()
                .await?
                .error_for_status()?;
            let auth = response.json::<Auth>().await?;
            let _ = (auth.required, auth.signed_in);
            Ok::<_, anyhow::Error>(())
        }
        .await
        .map_err(|error| error.to_string());
        let _ = proxy.send_event(DesktopEvent::Connected {
            generation,
            id,
            url,
            result,
            fallback,
        });
    });
}

#[cfg(target_os = "macos")]
fn app_menu(language: &str) -> Result<muda::Menu> {
    use muda::{Menu, PredefinedMenuItem as Item, Submenu};
    // Without a text, each item has its English one.
    let german = language == "de";
    let text = |text: &'static str| german.then_some(text);
    let menu = Menu::new();
    menu.append(&Submenu::with_items(
        "BillCraft",
        true,
        &[
            &Item::hide(text("BillCraft ausblenden")),
            &Item::hide_others(text("Andere ausblenden")),
            &Item::show_all(text("Alle einblenden")),
            &Item::separator(),
            &Item::quit(text("BillCraft beenden")),
        ],
    )?)?;
    menu.append(&Submenu::with_items(
        text("Bearbeiten").unwrap_or("Edit"),
        true,
        &[
            &Item::undo(text("Widerrufen")),
            &Item::redo(text("Wiederholen")),
            &Item::separator(),
            &Item::cut(text("Ausschneiden")),
            &Item::copy(text("Kopieren")),
            &Item::paste(text("Einsetzen")),
            &Item::select_all(text("Alles auswählen")),
        ],
    )?)?;
    menu.append(&Submenu::with_items(
        text("Fenster").unwrap_or("Window"),
        true,
        &[
            &Item::minimize(text("Im Dock ablegen")),
            &Item::close_window(text("Fenster schließen")),
        ],
    )?)?;
    menu.init_for_nsapp();
    Ok(menu)
}

pub fn run(
    store: Arc<Store>,
    rt: tokio::runtime::Handle,
    startup_url: Option<String>,
    mut start_local: impl FnMut() -> Result<String>,
) -> Result<()> {
    let fallback = startup_url.is_none();
    let mut profiles = Profiles::new(store.clone());
    let language = system_language();
    profiles.language = language;
    let startup = profiles.startup(startup_url)?;
    match desktop_lock::available() {
        Ok(lock) => {
            profiles.lock = lock;
            profiles.locked = lock.is_some() && profiles.lock_on == Some(true);
            if lock.is_none() && profiles.lock_on == Some(true) {
                profiles.lock_notice =
                    "BillCraft is not locked, because this computer has nothing to ask for.".into();
            }
        }
        // It can work again later, so this opens nothing.
        Err(error) => {
            eprintln!("Could not find out how to lock BillCraft: {error:#}");
            profiles.locked = profiles.lock_on == Some(true);
        }
    }
    let mut local_url = None;
    let initial_url = if startup.is_none() && !profiles.locked {
        let url = start_local()?;
        local_url = Some(url.clone());
        Some(url)
    } else {
        None
    };
    let mut event_loop = EventLoopBuilder::<DesktopEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let image = image::load_from_memory(include_bytes!("../assets/icons/green.png"))?.into_rgba8();
    let (width, height) = image.dimensions();
    let icon = Icon::from_rgba(image.into_raw(), width, height)?;
    let window = WindowBuilder::new();
    #[cfg(windows)]
    let window = {
        use tao::platform::windows::WindowBuilderExtWindows;
        window.with_taskbar_icon(Some(icon.clone()))
    };
    let window = window
        .with_title("BillCraft")
        .with_inner_size(LogicalSize::new(1280.0, 860.0))
        .with_min_inner_size(LogicalSize::new(760.0, 520.0))
        .with_window_icon(Some(icon))
        .build(&event_loop)?;
    #[cfg(target_os = "macos")]
    let _menu = app_menu(language)?;

    let active_url = Rc::new(RefCell::new(initial_url.clone().unwrap_or_default()));
    let navigation_base = active_url.clone();
    let popup_base = active_url.clone();
    let popup_proxy = proxy.clone();
    let sign_in_proxy = proxy.clone();
    let download_proxy = proxy.clone();
    let context_dir = store.dir.join("desktop-webview");
    std::fs::create_dir_all(&context_dir)?;
    // Without a folder, Windows would keep the data of the bar beside the program.
    #[cfg(windows)]
    let mut toolbar_context = WebContext::new(Some(context_dir.clone()));
    let mut context = WebContext::new(Some(context_dir));
    let content_builder = WebViewBuilder::new_with_web_context(&mut context)
        // The sign-in page then offers to stay signed in, and the list of devices names the app.
        .with_initialization_script("window.billcraftDesktopApp = true")
        .with_navigation_handler(move |url| {
            if url == SIGN_IN_ADDRESS {
                let _ = sign_in_proxy.send_event(DesktopEvent::SignInNeeded);
                false
            } else if is_built_in(&url) || within_instance(&navigation_base.borrow(), &url) {
                true
            } else {
                open_external(&url);
                false
            }
        })
        .with_new_window_req_handler(move |url, _| {
            if within_instance(&popup_base.borrow(), &url) {
                let _ = popup_proxy.send_event(DesktopEvent::Navigate(url));
            } else {
                open_external(&url);
            }
            wry::NewWindowResponse::Deny
        })
        .with_download_started_handler(|_, destination| {
            // Windows can hang when a dialog opens here, so the file goes to the Downloads folder.
            if cfg!(windows) {
                *destination = free_path(destination);
                return true;
            }
            let name = destination
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("billcraft-download");
            match rfd::FileDialog::new().set_file_name(name).save_file() {
                Some(path) => {
                    *destination = path;
                    true
                }
                None => false,
            }
        })
        .with_download_completed_handler(move |_, path, success| {
            let path = success.then(|| path.unwrap_or_default());
            let _ = download_proxy.send_event(DesktopEvent::Download(path));
        });
    let content_builder = if let Some(url) = &initial_url {
        content_builder.with_url(format!("{url}/"))
    } else {
        let text = match profiles.locked {
            true => "BillCraft is locked.",
            false => "Connecting to BillCraft…",
        };
        content_builder.with_html(notice(language, text))
    };

    // Only this bundled toolbar has IPC. Instance pages cannot read local preferences or invoke native commands.
    let shell_proxy = proxy.clone();
    #[cfg(windows)]
    let toolbar_builder = WebViewBuilder::new_with_web_context(&mut toolbar_context);
    #[cfg(not(windows))]
    let toolbar_builder = WebViewBuilder::new();
    let toolbar_builder = toolbar_builder
        .with_html(include_str!("../web/desktop.html").replacen(
            "lang=\"en\"",
            &format!("lang=\"{language}\""),
            1,
        ))
        .with_navigation_handler(|url| is_built_in(&url))
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
        .with_ipc_handler(move |request| {
            let _ = shell_proxy.send_event(DesktopEvent::Command(request.body().clone()));
        });

    #[cfg(not(target_os = "linux"))]
    let (toolbar, content) = {
        let size = window.inner_size().to_logical::<f64>(window.scale_factor());
        let toolbar = toolbar_builder
            .with_bounds(bounds(0.0, size.width, TOOLBAR_HEIGHT))
            .build_as_child(&window)?;
        let content = content_builder
            .with_bounds(bounds(
                TOOLBAR_HEIGHT,
                size.width,
                size.height - TOOLBAR_HEIGHT,
            ))
            .build_as_child(&window)?;
        (toolbar, content)
    };
    #[cfg(target_os = "macos")]
    let key_stops = [&toolbar, &content].map(crate::desktop_keys::KeyStop::new);
    #[cfg(target_os = "linux")]
    let (toolbar, content, boxes) = {
        use gtk::prelude::*;
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let container = window
            .default_vbox()
            .context("Desktop GTK container is missing")?;
        let toolbar_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        toolbar_box.set_size_request(-1, TOOLBAR_HEIGHT as i32);
        let content_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        container.pack_start(&toolbar_box, false, true, 0);
        container.pack_start(&content_box, true, true, 0);
        let toolbar = toolbar_builder.build_gtk(&toolbar_box)?;
        let content = content_builder.build_gtk(&content_box)?;
        container.show_all();
        (toolbar, content, [toolbar_box, content_box])
    };
    let release_proxy = proxy.clone();
    rt.spawn(crate::releases::worker(store.clone(), true, move || {
        let _ = release_proxy.send_event(DesktopEvent::NewerRelease);
    }));
    let arrange = |cover: Cover| -> Result<()> {
        #[cfg(target_os = "linux")]
        {
            use gtk::prelude::*;
            let height = match cover {
                Cover::Panel => PANEL_HEIGHT,
                _ => TOOLBAR_HEIGHT,
            };
            boxes[0].set_size_request(-1, height as i32);
            boxes[0].set_vexpand(cover == Cover::Everything);
            boxes[1].set_visible(cover != Cover::Everything);
        }
        resize(&window, &toolbar, &content, cover)
    };
    let mut cover = Cover::Bar;
    // A sign-in that the popup has not finished yet.
    let mut signed_in: Option<(u64, String, String)> = None;
    // Here the person chose the sign-in page of the server, so the popup stays away.
    let mut own_page: Option<String> = None;
    let mut asking = false;
    if profiles.locked {
        cover = Cover::Everything;
        arrange(cover)?;
    }
    #[cfg(unix)]
    let mut changing_command = false;
    let mut generation: u64 = 0;
    if let Some(id) = startup.clone().filter(|_| !profiles.locked) {
        let profile = profiles.find(&id)?.clone();
        profiles.message = format!("Connecting to {}…", profile.name);
        connect(&rt, proxy.clone(), generation, id, profile.url, fallback);
    }
    let stop_proxy = proxy.clone();
    rt.spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            let _ = stop_proxy.send_event(DesktopEvent::Stop);
        }
    });
    event_loop.run_return(|event, _, flow| {
        *flow = ControlFlow::Wait;
        let result = (|| -> Result<()> {
            match event {
                Event::WindowEvent { event: WindowEvent::CloseRequested, .. } | Event::UserEvent(DesktopEvent::Stop) => *flow = ControlFlow::Exit,
                Event::WindowEvent { event: WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. }, .. } => {
                    resize(&window, &toolbar, &content, cover)?;
                }
                Event::UserEvent(DesktopEvent::Command(body)) => {
                    let command: Command = serde_json::from_str(&body).context("Invalid desktop command")?;
                    if profiles.locked {
                        if matches!(command, Command::Ready | Command::Unlock) && !asking {
                            asking = true;
                            ask(&window, language, &proxy, Purpose::Unlock);
                        }
                        update_toolbar(&toolbar, &profiles);
                        return Ok(());
                    }
                    match command {
                        Command::Ready => {},
                        Command::Select { id } => {
                            profiles.message.clear();
                            generation += 1;
                            if let Some(id) = id {
                                let profile = profiles.find(&id)?.clone();
                                profiles.message = format!("Connecting to {}…", profile.name);
                                connect(&rt, proxy.clone(), generation, id, profile.url, false);
                            } else {
                                if local_url.is_none() { local_url = Some(start_local()?); }
                                *active_url.borrow_mut() = local_url.clone().unwrap();
                                content.load_url(&format!("{}/", active_url.borrow()))?;
                                profiles.active = None;
                            }
                        }
                        Command::Save { id, name, url } => { profiles.save(id, &name, &url)?; }
                        Command::Remove { id } => profiles.remove(&id)?,
                        Command::Default { id } => profiles.set_default(id)?,
                        Command::Manage { open } => {
                            cover = if open { Cover::Panel } else { Cover::Bar };
                            if open { show_terminal_command(&mut profiles, None); }
                            arrange(cover)?;
                        }
                        Command::Setup { open } => {
                            signed_in = None;
                            cover = if open { Cover::Everything } else { Cover::Bar };
                            arrange(cover)?;
                            if open { &toolbar } else { &content }.focus()?;
                        }
                        Command::CheckServer { attempt, url } => {
                            let proxy = proxy.clone();
                            rt.spawn(async move {
                                let reply = match desktop_sign_in::check(&url).await {
                                    Ok(server) => json!({"attempt": attempt, "server": server}),
                                    Err(error) => json!({"attempt": attempt, "error": desktop_sign_in::explain(&error)}),
                                };
                                let _ = proxy.send_event(DesktopEvent::Setup(reply));
                            });
                        }
                        Command::SignIn { attempt, url, credentials } => {
                            let proxy = proxy.clone();
                            rt.spawn(async move {
                                let reply = match desktop_sign_in::sign_in(&url, &credentials).await {
                                    Ok(Outcome::SignedIn(cookie)) => {
                                        let _ = proxy.send_event(DesktopEvent::SignedIn { attempt, url, cookie });
                                        return;
                                    }
                                    Ok(Outcome::NeedsCode) => json!({"attempt": attempt, "needs_code": true}),
                                    Ok(Outcome::Refused(error)) => json!({"attempt": attempt, "error": error}),
                                    Err(error) => json!({"attempt": attempt, "error": desktop_sign_in::explain(&error)}),
                                };
                                let _ = proxy.send_event(DesktopEvent::Setup(reply));
                            });
                        }
                        Command::Finish(finish) => {
                            if asking {
                                let problem = "Answer the open question of your computer first";
                                answer_setup(&toolbar, language, json!({"attempt": finish.attempt, "error": problem}))?;
                            } else if finish.lock == Some(true) {
                                // Turning it on needs the answer that it asks for later.
                                asking = true;
                                ask(&window, language, &proxy, Purpose::Finish(finish));
                            } else {
                                let _ = proxy.send_event(DesktopEvent::Asked(Purpose::Finish(finish), Answer::Yes));
                            }
                        }
                        Command::Lock { on } => if !asking {
                            asking = true;
                            ask(&window, language, &proxy, Purpose::Lock(on));
                        },
                        Command::Unlock => {}
                        // The page only names the action. The address comes from the app.
                        Command::DownloadRelease => {
                            if let Some(url) = profiles.newer_release.as_ref().and_then(|r| r.download.as_ref()) { open_external(url); }
                        }
                        Command::OpenRelease => {
                            if let Some(release) = &profiles.newer_release { open_external(&release.page); }
                        }
                        // The password question of macOS can stay open for long, so the window goes on.
                        #[cfg(unix)]
                        Command::ChangePath { add } if !changing_command => {
                            changing_command = true;
                            let proxy = proxy.clone();
                            // A task of the runtime would keep a closed app running until the answer.
                            std::thread::spawn(move || {
                                let result = crate::terminal_command::change(add, language).map_err(|error| error.to_string());
                                let _ = proxy.send_event(DesktopEvent::TerminalCommand(result));
                            });
                        }
                        #[cfg(unix)]
                        Command::ChangePath { .. } => {}
                        #[cfg(windows)]
                        Command::ChangePath { .. } => crate::terminal_command::open_environment_variables()?,
                        Command::TerminalHelp => open_external(TERMINAL_HELP),
                        Command::Reload => {
                            if let Some(id) = profiles.active.clone() {
                                let profile = profiles.find(&id)?.clone();
                                generation += 1;
                                profiles.message = format!("Connecting to {}…", profile.name);
                                connect(&rt, proxy.clone(), generation, id, profile.url, false);
                            } else { content.reload()?; }
                        }
                    }
                }
                Event::UserEvent(DesktopEvent::Connected { generation: reply, id, url, result, fallback }) if reply == generation && profiles.accepts_connection(&id, &url) => {
                    match result {
                        Ok(()) => {
                            *active_url.borrow_mut() = url;
                            content.load_url(&format!("{}/", active_url.borrow()))?;
                            profiles.active = Some(id);
                            profiles.message.clear();
                        }
                        Err(error) => {
                            let name = &profiles.find(&id)?.name;
                            profiles.message = format!("{name} is unavailable: {error}. {}", if active_url.borrow().is_empty() { "Use Reload to retry, or choose Local." } else { "Select it again to retry." });
                            if fallback {
                                if local_url.is_none() { local_url = Some(start_local()?); }
                                *active_url.borrow_mut() = local_url.clone().unwrap();
                                content.load_url(&format!("{}/", active_url.borrow()))?;
                                profiles.active = None;
                                profiles.message.push_str(" Opened Local instead.");
                            } else if active_url.borrow().is_empty() {
                                content.load_html(&notice(language, "The server is unavailable. Use Reload to retry, or choose Local."))?;
                            }
                        }
                    }
                }
                Event::UserEvent(DesktopEvent::Setup(reply)) => answer_setup(&toolbar, language, reply)?,
                Event::UserEvent(DesktopEvent::SignedIn { attempt, url, cookie }) => {
                    // The popup was closed in the meantime.
                    if cover != Cover::Everything { return Ok(()); }
                    // A slow answer to an older attempt must not replace a newer one.
                    if signed_in.as_ref().is_some_and(|(newer, ..)| *newer > attempt) { return Ok(()); }
                    signed_in = Some((attempt, url, cookie));
                    answer_setup(&toolbar, language, json!({"attempt": attempt, "signed_in": true}))?;
                }
                Event::UserEvent(DesktopEvent::SignInNeeded) => {
                    if cover == Cover::Everything || own_page.as_ref() == Some(&*active_url.borrow()) { return Ok(()); }
                    let id = profiles.active.clone();
                    let name = match &id {
                        Some(id) => profiles.find(id)?.name.clone(),
                        None => String::new(),
                    };
                    let (url, proxy) = (active_url.borrow().clone(), proxy.clone());
                    rt.spawn(async move {
                        // Without an answer, the page of the instance has its own sign-in.
                        if let Ok(server) = desktop_sign_in::check(&url).await {
                            let again = json!({"id": id, "name": name, "server": server});
                            let _ = proxy.send_event(DesktopEvent::SignInAgain { generation, again });
                        }
                    });
                }
                Event::UserEvent(DesktopEvent::SignInAgain { generation: asked, again }) => {
                    // The person may have opened another instance in the meantime.
                    if asked != generation || again["id"].as_str() != profiles.active.as_deref() { return Ok(()); }
                    answer_setup(&toolbar, language, json!({"again": again}))?;
                }
                Event::UserEvent(DesktopEvent::Asked(purpose, answer)) => {
                    asking = false;
                    let problem = match answer {
                        Answer::Yes => None,
                        Answer::Cancelled => Some(String::new()),
                        Answer::Failed(problem) => Some(problem),
                    };
                    match (purpose, problem) {
                        (Purpose::Unlock, None) => {
                            profiles.locked = false;
                            profiles.lock_problem.clear();
                            cover = Cover::Bar;
                            arrange(cover)?;
                            content.focus()?;
                            generation += 1;
                            if let Some(id) = startup.clone() {
                                let profile = profiles.find(&id)?.clone();
                                profiles.message = format!("Connecting to {}…", profile.name);
                                connect(&rt, proxy.clone(), generation, id, profile.url, fallback);
                            } else {
                                if local_url.is_none() { local_url = Some(start_local()?); }
                                *active_url.borrow_mut() = local_url.clone().unwrap();
                                content.load_url(&format!("{}/", active_url.borrow()))?;
                            }
                        }
                        (Purpose::Unlock, Some(problem)) => profiles.lock_problem = problem,
                        (Purpose::Lock(on), None) => profiles.set_lock(on),
                        (Purpose::Lock(_), Some(problem)) => profiles.message = problem,
                        (Purpose::Finish(finish), Some(problem)) => {
                            answer_setup(&toolbar, language, json!({"attempt": finish.attempt, "error": problem}))?;
                        }
                        (Purpose::Finish(finish), None) => {
                            // The popup was closed in the meantime.
                            if cover != Cover::Everything { return Ok(()); }
                            let refuse = |problem: &str| answer_setup(&toolbar, language, json!({"attempt": finish.attempt, "error": problem}));
                            if let Some(attempt) = finish.sign_in {
                                let kept = signed_in
                                    .as_ref()
                                    .filter(|(known, url, _)| *known == attempt && *url == finish.url)
                                    .context("No sign-in from this attempt")
                                    .and_then(|(_, url, cookie)| crate::desktop_cookie::keep(&content, url, cookie));
                                if let Err(error) = kept {
                                    eprintln!("Could not keep a sign-in: {error:#}");
                                    return refuse("The app could not keep the sign-in. Close this and try again");
                                }
                            }
                            let local = local_url.as_deref() == Some(&finish.url);
                            profiles.active = match &finish.id {
                                Some(id) => Some(id.clone()).filter(|id| profiles.accepts_connection(id, &finish.url)),
                                None if local => None,
                                None => match profiles.save(None, &finish.name, &finish.url) {
                                    Ok(id) => Some(id),
                                    Err(error) => return refuse(&error.to_string()),
                                },
                            };
                            // Turning an active lock off needs an answer, which this popup does not ask for.
                            if let Some(on) = finish.lock.filter(|on| *on || profiles.lock_on.is_none()) { profiles.set_lock(on); }
                            signed_in = None;
                            own_page = finish.sign_in.is_none().then(|| finish.url.clone());
                            generation += 1;
                            profiles.message.clear();
                            *active_url.borrow_mut() = finish.url;
                            cover = Cover::Bar;
                            arrange(cover)?;
                            answer_setup(&toolbar, language, json!({"attempt": finish.attempt, "finished": true}))?;
                            content.load_url(&format!("{}/", active_url.borrow()))?;
                            content.focus()?;
                        }
                    }
                }
                Event::UserEvent(DesktopEvent::Navigate(url)) => { content.load_url(&url)?; }
                Event::UserEvent(DesktopEvent::Download(path)) => {
                    profiles.message = match path {
                        Some(path) if cfg!(windows) => format!("Saved as {}.", path.display()),
                        Some(_) => "Download saved.".into(),
                        None => "Download failed or was cancelled.".into(),
                    };
                }
                // Windows gives the focus to the window, not to the page in it.
                #[cfg(windows)]
                Event::WindowEvent { event: WindowEvent::Focused(true), .. } => {
                    if cover != Cover::Bar { &toolbar } else { &content }.focus()?;
                    return Ok(());
                }
                Event::UserEvent(DesktopEvent::NewerRelease) => { profiles.newer_release = store.newer_release.get(&store); }
                #[cfg(unix)]
                Event::UserEvent(DesktopEvent::TerminalCommand(result)) => {
                    changing_command = false;
                    show_terminal_command(&mut profiles, result.err());
                }
                Event::LoopDestroyed => {},
                _ => return Ok(()),
            }
            update_toolbar(&toolbar, &profiles);
            Ok(())
        })();
        if let Err(error) = result {
            profiles.message = error.to_string();
            update_toolbar(&toolbar, &profiles);
            eprintln!("Desktop: {error:#}");
        }
    });
    #[cfg(target_os = "macos")]
    drop(key_stops);
    drop(content);
    drop(toolbar);
    Ok(())
}

const PANEL_HEIGHT: f64 = 360.0;

fn resize(window: &Window, toolbar: &WebView, content: &WebView, cover: Cover) -> Result<()> {
    #[cfg(not(target_os = "linux"))]
    {
        let size = window.inner_size().to_logical::<f64>(window.scale_factor());
        let top = match cover {
            Cover::Bar => TOOLBAR_HEIGHT,
            Cover::Panel => PANEL_HEIGHT,
            Cover::Everything => size.height,
        };
        content.set_visible(cover != Cover::Everything)?;
        toolbar.set_bounds(bounds(0.0, size.width, top))?;
        content.set_bounds(bounds(top, size.width, size.height - top))?;
    }
    #[cfg(target_os = "linux")]
    let _ = (window, toolbar, content, cover);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::free_path;

    #[test]
    fn a_download_never_replaces_a_file() {
        let dir = tempfile::tempdir().unwrap();
        for (name, next) in [
            ("a.pdf", "a (1).pdf"),
            ("a.pdf", "a (2).pdf"),
            ("list", "list (1)"),
        ] {
            let path = dir.path().join(name);
            if !path.exists() {
                assert_eq!(free_path(&path), path);
                std::fs::write(&path, "x").unwrap();
            }
            assert_eq!(free_path(&path), dir.path().join(next));
            std::fs::write(dir.path().join(next), "x").unwrap();
        }
    }
}
