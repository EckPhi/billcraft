//! `billcraft tui`: the daily work on invoices in a terminal. It uses the same commands and the same
//! credential as the command line, so the server allows it no more than any other program.
mod app;
mod form;
mod theme;
mod view;

use crate::api_client::ApiClient;
use crate::cli_error::{fail, kind_of, ErrorKind};
use crate::cli_work::{self, Work};
use crate::secrets::WithoutSecrets;
use anyhow::{Context, Result};
use app::{Answered, App, Job, Message};
use image::DynamicImage;
use ratatui::crossterm::event::{self, Event};
use ratatui::layout::Size;
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::protocol::{iterm2::Iterm2, Protocol};
use ratatui_image::{FilterType, Resize};
use serde_json::Value;
use std::io::{Cursor, IsTerminal};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

/// How the terminal interface looks.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    /// Shapes that every font has.
    pub plain: bool,
    pub no_animations: bool,
    /// `None` follows the terminal.
    pub light: Option<bool>,
}

impl Options {
    /// The options that a person always wants stand in `BC_TUI`, such as `plain light`.
    fn with_saved(mut self, saved: &str) -> Self {
        for word in saved.split([' ', ',']) {
            match word {
                "plain" => self.plain = true,
                "no-animations" => self.no_animations = true,
                "light" => self.light = self.light.or(Some(true)),
                "dark" => self.light = self.light.or(Some(false)),
                _ => {}
            }
        }
        self
    }
}

/// The time between two frames of an animation.
const FRAME: Duration = Duration::from_millis(80);
/// The error (EIO) of a terminal that was closed.
const NO_TERMINAL: i32 = 5;
/// How long quitting waits for a change that is on its way.
const PATIENCE: Duration = Duration::from_secs(10);

fn text_of(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn amount_text(amount: f64) -> String {
    format!("{amount:.2}")
}

/// Runs until the person quits. `name` stands in the title bar.
///
/// `credential` is the variable with the credential, if the profile names one.
pub async fn run(
    client: ApiClient,
    name: String,
    credential: Option<String>,
    options: Options,
) -> Result<()> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return fail(ErrorKind::Usage, "`billcraft tui` needs a terminal");
    }
    let variable = |name: &str| std::env::var(name).ok();
    let options = options.with_saved(&variable("BC_TUI").unwrap_or_default());
    let light = options
        .light
        .unwrap_or_else(|| theme::light_background(variable("COLORFGBG").as_deref()));
    let true_color =
        variable("COLORTERM").is_some_and(|color| color == "truecolor" || color == "24bit");
    let look = view::Look {
        theme: theme::Theme::new(light, true_color),
        shapes: if options.plain {
            theme::PLAIN
        } else {
            theme::POWERLINE
        },
    };

    // This also puts the terminal back in order if BillCraft stops with an error.
    let mut terminal = ratatui::try_init().context("Could not open the terminal")?;
    let result = drive(&mut terminal, client, name, credential, &options, &look).await;
    // The window can be closed by now. `restore` and dropping the terminal would print that, which
    // panics without a terminal.
    if terminal.show_cursor().is_err() | ratatui::try_restore().is_err() {
        std::mem::forget(terminal);
    }
    result
}

async fn drive(
    terminal: &mut ratatui::DefaultTerminal,
    client: ApiClient,
    name: String,
    credential: Option<String>,
    options: &Options,
    look: &view::Look,
) -> Result<()> {
    // The answer of the terminal arrives like keys, so this comes before the keys are read.
    let picker = picker();
    let pictures = picker.protocol_type() != ProtocolType::Halfblocks;
    let mut app = App::new(name, !options.no_animations, pictures);
    let (sender, mut messages) = unbounded_channel();
    // Other people on this computer must not read the invoices.
    let files = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .context("Could not create a temporary folder")?;
    let worker = Worker {
        client: Arc::new(client),
        picker,
        sender: sender.clone(),
        folder: files.path().to_owned(),
        credential,
    };
    // Without these, the PDFs would stay behind when the window is closed.
    let mut closed = signal(SignalKind::hangup())?;
    let mut stopped = signal(SignalKind::terminate())?;
    let _keys = Keys::read(sender);
    worker.start(app.start());

    let mut frames = tokio::time::interval(FRAME);
    frames.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut changed = true;
    let mut leaving = None;
    let mut gone = false;
    loop {
        if app.quit {
            // A change that is on its way is finished first, but not for ever.
            let since = *leaving.get_or_insert_with(Instant::now);
            if app.busy == 0 || since.elapsed() > PATIENCE {
                return Ok(());
            }
        }
        worker.start(app.tick(Instant::now()));
        if changed && !gone {
            let mut room = None;
            match terminal.draw(|frame| room = view::draw(frame, &app, look)) {
                Ok(_) => app.room = room,
                // The window was closed. A change that is on its way still gets its time.
                Err(error) if error.raw_os_error() == Some(NO_TERMINAL) => {
                    gone = true;
                    app.quit = true;
                }
                Err(error) => return Err(error).context("Could not draw in the terminal"),
            }
        }
        changed = tokio::select! {
            Some(message) = messages.recv() => {
                worker.start(app.message(message));
                // Keys that were typed in the meantime need no frame of their own.
                while let Ok(message) = messages.try_recv() {
                    worker.start(app.message(message));
                }
                true
            }
            _ = closed.recv() => {
                gone = true;
                app.quit = true;
                false
            }
            _ = stopped.recv() => {
                app.quit = true;
                false
            }
            _ = frames.tick() => {
                let moving = app.moving();
                if moving {
                    app.frame = app.frame.wrapping_add(1);
                }
                // Nothing is drawn while nothing moves.
                moving && app.animations || app.waits_for(Instant::now())
            }
        };
    }
}

/// Reads the keys on a thread of its own, because that blocks.
struct Keys(Arc<AtomicBool>);

impl Keys {
    fn read(sender: UnboundedSender<Message>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        std::thread::spawn(move || {
            while !stopped.load(Ordering::Relaxed) {
                let message = match event::poll(Duration::from_millis(100)) {
                    Ok(false) => continue,
                    Ok(true) => event::read(),
                    Err(error) => Err(error),
                };
                let sent = match message {
                    Ok(Event::Key(key)) => sender.send(Message::Key(key)),
                    Ok(Event::Resize(..)) => sender.send(Message::Resized),
                    Ok(_) => Ok(()),
                    // The terminal is gone.
                    Err(_) => {
                        let _ = sender.send(Message::Closed);
                        return;
                    }
                };
                if sent.is_err() {
                    return;
                }
            }
        });
        Self(stop)
    }
}

impl Drop for Keys {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn picker() -> Picker {
    let mut picker = Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks());
    let iterm = ["TERM_PROGRAM", "LC_TERMINAL"]
        .iter()
        .any(|name| std::env::var(name).is_ok_and(|value| value.contains("iTerm")));
    // iTerm2 also answers for other protocols, but its own one is complete in every version.
    if iterm && !picker.tmux_detected() && picker.protocol_type() != ProtocolType::Halfblocks {
        picker.set_protocol_type(ProtocolType::Iterm2);
    }
    picker
}

struct Worker {
    client: Arc<ApiClient>,
    picker: Picker,
    sender: UnboundedSender<Message>,
    /// For PDFs that another program shows. It is deleted at the end.
    folder: PathBuf,
    credential: Option<String>,
}

impl Worker {
    fn start(&self, jobs: Vec<Job>) {
        for job in jobs {
            let client = self.client.clone();
            let sender = self.sender.clone();
            let picker = self.picker.clone();
            let folder = self.folder.clone();
            let credential = self.credential.clone();
            tokio::spawn(async move {
                let message = match job {
                    Job::Open(id) => {
                        let opened = open(&client, &id, folder, credential).await;
                        Message::Opened(said(opened))
                    }
                    job => work(&client, picker, job).await,
                };
                let _ = sender.send(message);
            });
        }
    }
}

async fn work(client: &ApiClient, picker: Picker, job: Job) -> Message {
    match job {
        Job::Load => Message::Loaded(said(load(client).await)),
        Job::Show(id) => {
            let shown = command(client, Work::Show(id.clone())).await;
            Message::Shown(id, shown)
        }
        Job::Text(id) => {
            let text = command(client, Work::Text(id.clone())).await;
            Message::Text(id, text)
        }
        Job::Page(id, number) => {
            let page = page(client, &id, number).await;
            Message::Page(id, number, said(page))
        }
        Job::Marks(id, number) => {
            let path = format!("/api/documents/{id}/payment/pages/{number}/boxes");
            let boxes = client.explained(reqwest::Method::GET, &path, None).await;
            // They only help to find the values, so an error is not worth a message.
            let boxes = boxes
                .ok()
                .and_then(|mut boxes| match boxes["boxes"].take() {
                    Value::Array(boxes) => Some(boxes),
                    _ => None,
                });
            Message::Marks(id, number, boxes.unwrap_or_default())
        }
        Job::Draw(key, image, marks) => {
            let size = key.size;
            let drawn =
                tokio::task::spawn_blocking(move || picture(&picker, &image, size, &marks)).await;
            Message::Drawn(key, said(drawn.map_err(Into::into).flatten()))
        }
        Job::Vendors => {
            let vendors = command(client, Work::Vendors).await.unwrap_or_default();
            let vendors = vendors["vendors"].as_array().into_iter().flatten();
            let names = vendors.flat_map(|vendor| {
                let others = vendor["other_names"].as_array().into_iter().flatten();
                others.chain([&vendor["name"]]).map(text_of)
            });
            Message::Vendors(names.collect())
        }
        Job::Save(id, change) => {
            let work = Work::Set {
                id: id.clone(),
                change,
            };
            Message::Saved(id, command(client, work).await)
        }
        Job::Accept(id, incomplete) => {
            let work = Work::Accept {
                ids: vec![id.clone()],
                incomplete,
            };
            Message::Accepted(id, command(client, work).await)
        }
        Job::Status(id, status) => {
            let work = Work::Status {
                ids: vec![id.clone()],
                status,
            };
            Message::Status(id, status, command(client, work).await)
        }
        Job::Answer(id, answer, what) => {
            let answer = command(client, Work::Answer { id, answer }).await;
            Message::Answered(what, answer.map(|_| ()))
        }
        Job::Compare(id) => {
            let path = format!("/api/documents/{id}/same-invoice");
            let found = client.explained(reqwest::Method::GET, &path, None).await;
            Message::Compared(id, said(found))
        }
        Job::Transfer(id, wait) => {
            tokio::time::sleep(wait).await;
            let states = cli_work::run(client, Work::ErpStatus(vec![id.clone()])).await;
            let state = match states {
                Ok(mut states) => Ok(Some(states.value["invoices"][0].take())),
                // A credential without the erp scope cannot see it.
                Err(error) if kind_of(&error) == ErrorKind::Auth => Ok(None),
                Err(error) => Err(error.to_string()),
            };
            Message::Transfer(id, state)
        }
        Job::Open(_) => unreachable!("the worker opens files itself"),
    }
}

fn said<T>(result: Result<T>) -> Answered<T> {
    result.map_err(|error| error.to_string())
}

async fn command(client: &ApiClient, work: Work) -> Answered<Value> {
    said(cli_work::run(client, work).await.map(|output| output.value))
}

/// All documents, and the open questions.
async fn load(client: &ApiClient) -> Result<(Vec<Value>, Vec<Value>)> {
    let list = |output: crate::cli_commands::Output, key: &str| match output.value[key].clone() {
        Value::Array(list) => list,
        _ => Vec::new(),
    };
    let all = Work::Invoices {
        status: "all".into(),
        search: None,
    };
    let (docs, issues) = tokio::join!(
        cli_work::run(client, all),
        cli_work::run(client, Work::Questions { all: false })
    );
    let issues = match issues {
        Ok(issues) => list(issues, "questions"),
        // A credential that only reads sees no questions.
        Err(error) if kind_of(&error) == ErrorKind::Auth => Vec::new(),
        Err(error) => return Err(error),
    };
    let mut docs = list(docs?, "invoices");
    // IDs become part of addresses and file names.
    let plain = |id: &Value| {
        id.as_str()
            .is_some_and(|id| id.bytes().all(cli_work::plain))
    };
    docs.retain(|doc| plain(&doc["id"]));
    let issues = issues.into_iter();
    let issues = issues.filter(|issue| issue["document"].is_null() || plain(&issue["document"]));
    Ok((docs, issues.collect()))
}

async fn page(client: &ApiClient, id: &str, number: u32) -> Result<(Arc<DynamicImage>, u32)> {
    let mut tries = 0;
    let (bytes, pages) = loop {
        match client.page(id, number).await {
            // Two pages are drawn at once, and somebody else may be looking at theirs. The
            // connection can also be lost for a moment.
            Err(error)
                if tries < 10
                    && (error.to_string().contains("HTTP 429")
                        || kind_of(&error) == ErrorKind::Network) =>
            {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
            other => break other?,
        }
    };
    let image = tokio::task::spawn_blocking(move || image::load_from_memory(&bytes)).await??;
    Ok((Arc::new(image), pages))
}

/// The page with its marks, ready for the terminal. `size` is the place for it in characters.
fn picture(
    picker: &Picker,
    image: &DynamicImage,
    size: Size,
    marks: &[[f64; 4]],
) -> Result<Protocol> {
    let iterm = picker.protocol_type() == ProtocolType::Iterm2 && !picker.tmux_detected();
    let font = picker.font_size();
    // iTerm2 counts in points, and a Retina display has two pixels for each of them.
    let sharp = if iterm { 2 } else { 1 };
    let cell = (
        u32::from(font.width) * sharp,
        u32::from(font.height) * sharp,
    );
    let room = (
        u32::from(size.width) * cell.0,
        u32::from(size.height) * cell.1,
    );
    let small = image.resize(room.0.max(1), room.1.max(1), FilterType::Triangle);
    let mut small = small.into_rgb8();
    for mark in marks {
        draw_mark(&mut small, mark, sharp);
    }
    let cells = Size::new(
        small.width().div_ceil(cell.0).min(size.width.into()) as u16,
        small.height().div_ceil(cell.1).min(size.height.into()) as u16,
    );
    let small = DynamicImage::ImageRgb8(small);
    if !iterm {
        return Ok(picker.new_protocol(small, cells, Resize::Fit(None))?);
    }
    Ok(Protocol::ITerm2(Iterm2 {
        data: iterm_picture(&small, cells)?,
        size: cells,
        is_tmux: false,
    }))
}

/// The size is in characters, so that the picture can have more pixels than the terminal counts.
fn iterm_picture(image: &DynamicImage, cells: Size) -> Result<String> {
    use base64::Engine;
    use std::fmt::Write;
    let mut png = Vec::new();
    image.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)?;
    let Size { width, height } = cells;
    let mut text = String::new();
    // The characters below the picture would shine through.
    for _ in 0..height {
        write!(text, "\x1b[{width}X\x1b[1B")?;
    }
    write!(
        text,
        "\x1b[{height}A\x1b]1337;File=inline=1;size={};width={width};height={height};\
         preserveAspectRatio=1;doNotMoveCursor=1:{}\x07",
        png.len(),
        base64::engine::general_purpose::STANDARD.encode(&png)
    )?;
    Ok(text)
}

/// A frame around a value, a little outside of it.
fn draw_mark(image: &mut image::RgbImage, region: &[f64; 4], scale: u32) {
    let (width, height) = image.dimensions();
    let gap = 3.0 * f64::from(scale);
    let place = |share: f64, length: u32, by: f64| {
        let last = f64::from(length.saturating_sub(1));
        (share * f64::from(length) + by).clamp(0.0, last) as u32
    };
    let [left, top, right, bottom] = *region;
    let (left, right) = (place(left, width, -gap), place(right, width, gap));
    let (top, bottom) = (place(top, height, -gap), place(bottom, height, gap));
    let line = scale + 1;
    for y in top..=bottom {
        for x in left..=right {
            let inside =
                x >= left + line && x + line <= right && y >= top + line && y + line <= bottom;
            if !inside {
                image.put_pixel(x, y, image::Rgb([0x34, 0xa8, 0x6e]));
            }
        }
    }
}

/// Shows the PDF in the program that the computer uses for PDFs.
async fn open(
    client: &ApiClient,
    id: &str,
    folder: PathBuf,
    credential: Option<String>,
) -> Result<()> {
    let path = folder.join(format!("{id}.pdf"));
    if !path.exists() {
        let bytes = client.download(&format!("/api/documents/{id}/pdf")).await?;
        // Nobody can open a file that is only half there.
        let part = tempfile::NamedTempFile::new_in(&folder)?;
        tokio::fs::write(part.path(), bytes).await?;
        part.persist(&path)?;
    }
    let program = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let mut command = tokio::process::Command::new(program);
    command.without_secrets();
    if let Some(credential) = credential {
        command.env_remove(credential);
    }
    let status = command
        .arg(&path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await;
    if !status.is_ok_and(|status| status.success()) {
        return fail(
            ErrorKind::Internal,
            "This computer has no program that can show the PDF",
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_options_give_way_to_those_of_the_command() {
        let dark = Options {
            light: Some(false),
            ..Options::default()
        };
        let options = dark.with_saved("plain light no-animations unknown");
        assert!(options.plain && options.no_animations);
        assert_eq!(options.light, Some(false));
        let saved = Options::default().with_saved("light");
        assert_eq!(saved.light, Some(true));
    }

    #[test]
    fn iterm_gets_a_sharp_picture_with_its_size_in_characters() {
        use base64::Engine;
        let mut picker = Picker::halfblocks();
        picker.set_protocol_type(ProtocolType::Iterm2);
        let font = picker.font_size();
        let page = DynamicImage::new_rgb8(1700, 2400);
        let size = Size::new(40, 30);
        let marks = [[0.5, 0.5, 0.6, 0.6], [-1.0, 0.0, 2.0, 1.0]];
        let Protocol::ITerm2(picture) = picture(&picker, &page, size, &marks).unwrap() else {
            panic!("another protocol");
        };
        assert!(picture.size.width <= 40 && picture.size.height <= 30);
        let cells = format!(
            "width={};height={};",
            picture.size.width, picture.size.height
        );
        assert!(picture.data.contains(&cells));
        let data = picture.data.trim_end_matches('\x07');
        let (_, data) = data.rsplit_once(':').unwrap();
        let png = base64::engine::general_purpose::STANDARD
            .decode(data)
            .unwrap();
        let image = image::load_from_memory(&png).unwrap();
        // Twice the pixels that the terminal counts.
        assert_eq!(image.width(), 40 * u32::from(font.width) * 2);
    }
}
