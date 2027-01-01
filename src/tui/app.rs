//! What the terminal interface knows and how it reacts. It does no input or output itself: keys and
//! answers of the server go in, and work for the background comes out.
use super::form::{Form, Input};
use super::{amount_text, text_of};
use crate::cli_work::{Answer, Change};
use image::DynamicImage;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::Size;
use ratatui_image::protocol::Protocol;
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Work for the background. Each one ends with a `Message`.
#[derive(Debug)]
pub enum Job {
    Load,
    Show(String),
    Text(String),
    Page(String, u32),
    Marks(String, u32),
    Draw(PictureKey, Arc<DynamicImage>, Vec<[f64; 4]>),
    Vendors,
    Save(String, Change),
    Accept(String, bool),
    Status(String, &'static str),
    /// The ID of the question, the answer, and what to say about it.
    Answer(String, Answer, &'static str),
    Compare(String),
    /// Ask after this time where the invoice is in the ERPs.
    Transfer(String, Duration),
    Open(String),
}

pub type Answered<T> = Result<T, String>;

pub enum Message {
    Key(KeyEvent),
    Resized,
    /// The terminal is gone.
    Closed,
    Loaded(Answered<(Vec<Value>, Vec<Value>)>),
    Shown(String, Answered<Value>),
    Text(String, Answered<Value>),
    Page(String, u32, Answered<(Arc<DynamicImage>, u32)>),
    /// The boxes around the values of a page.
    Marks(String, u32, Vec<Value>),
    Drawn(PictureKey, Answered<Protocol>),
    /// The names of all vendors.
    Vendors(Vec<String>),
    Saved(String, Answered<Value>),
    Accepted(String, Answered<Value>),
    Status(String, &'static str, Answered<Value>),
    Answered(&'static str, Answered<()>),
    Compared(String, Answered<Value>),
    /// Nothing, if the credential may not see it.
    Transfer(String, Answered<Option<Value>>),
    Opened(Answered<()>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tab {
    Inbox,
    Questions,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PictureKey {
    pub id: String,
    pub page: u32,
    pub size: Size,
    /// The marked places, as text, because shares of a page are not comparable.
    pub marks: String,
}

pub struct Page {
    pub id: String,
    pub number: u32,
    pub of: u32,
    pub image: Arc<DynamicImage>,
    /// The boxes around its values, once they are known.
    pub boxes: Vec<Value>,
}

pub enum Dialog {
    Help,
    Edit(Form),
    Accept {
        id: String,
        missing: Vec<String>,
        warnings: Vec<String>,
        /// BillCraft read values that nobody saved yet.
        unsaved: bool,
    },
    /// How far this accepted document is.
    Transfer(String),
    Type(String),
    Same {
        id: String,
        /// The documents to compare, once they are loaded.
        found: Option<Value>,
        /// Which of the other documents.
        at: usize,
    },
    Issue {
        issue: Value,
        reason: Option<Input>,
    },
}

/// How far an accepted invoice got.
pub struct Transfer {
    pub id: String,
    pub name: String,
    pub accepted: bool,
    pub erps: Vec<(String, Step)>,
    pub asked: usize,
    pub done: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Running,
    Done(&'static str),
    /// Nothing is sent automatically.
    Skipped,
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tone {
    Good,
    Bad,
    Plain,
}

/// Seconds between the looks into the ERPs.
const LOOKS: [u64; 7] = [1, 1, 2, 4, 8, 15, 30];
/// Nothing was sent after so many looks, so automatic sending is off.
const PATIENCE: usize = 3;
const PAGES: usize = 4;
/// The selection rests for so long before its details are loaded.
const REST: Duration = Duration::from_millis(120);
const REFRESH: Duration = Duration::from_secs(30);

pub struct App {
    pub org: String,
    pub animations: bool,
    /// The terminal can show pictures.
    pub pictures: bool,
    pub docs: Vec<Value>,
    pub issues: Vec<Value>,
    pub loaded: bool,
    pub offline: Option<String>,
    pub tab: Tab,
    selected: [Option<String>; 2],
    pub filter: Input,
    pub filtering: bool,
    pub shown: HashMap<String, Value>,
    pub texts: HashMap<String, Answered<Value>>,
    pub pages: VecDeque<Page>,
    /// Why the picture of a page is missing. The text is shown instead.
    pub no_page: HashMap<String, String>,
    pub page: u32,
    pub picture: Option<(PictureKey, Answered<Protocol>)>,
    drawing: Option<PictureKey>,
    /// The place for the picture in the last frame.
    pub room: Option<Size>,
    pub as_text: bool,
    pub large: bool,
    pub scroll: u16,
    pub vendors: Option<Vec<String>>,
    pub dialog: Option<Dialog>,
    /// The documents that were accepted lately.
    pub transfers: Vec<Transfer>,
    pub notice: Option<(String, Tone, Instant)>,
    /// The last ignored document, which `u` brings back.
    ignored: Option<String>,
    /// Changes that are on their way.
    pub busy: usize,
    /// Files that are on their way to another program. Quitting does not wait for them.
    pub opening: usize,
    pub loading: bool,
    pub frame: usize,
    pub quit: bool,
    /// Another load is needed, because something changed while one was running.
    again: bool,
    /// The document that `page` and `scroll` belong to.
    page_of: Option<String>,
    /// Documents whose text BillCraft did not read yet.
    unread: HashSet<String>,
    /// Documents whose failures were tried again since the last load.
    tried: HashSet<String>,
    due: Option<Instant>,
    refreshed: Instant,
}

impl App {
    pub fn new(org: String, animations: bool, pictures: bool) -> Self {
        Self {
            org,
            animations,
            pictures,
            docs: Vec::new(),
            issues: Vec::new(),
            loaded: false,
            offline: None,
            tab: Tab::Inbox,
            selected: [None, None],
            filter: Input::default(),
            filtering: false,
            shown: HashMap::new(),
            texts: HashMap::new(),
            pages: VecDeque::new(),
            no_page: HashMap::new(),
            page: 1,
            picture: None,
            drawing: None,
            room: None,
            as_text: !pictures,
            large: false,
            scroll: 0,
            vendors: None,
            dialog: None,
            transfers: Vec::new(),
            notice: None,
            ignored: None,
            busy: 0,
            opening: 0,
            loading: true,
            frame: 0,
            quit: false,
            again: false,
            page_of: None,
            unread: HashSet::new(),
            tried: HashSet::new(),
            due: None,
            refreshed: Instant::now(),
        }
    }

    pub fn start(&self) -> Vec<Job> {
        vec![Job::Load]
    }

    // ---------- what is shown ----------

    pub fn pending(&self) -> impl Iterator<Item = &Value> {
        self.docs.iter().filter(|doc| doc["status"] == "pending")
    }

    /// The rows of the open tab.
    pub fn rows(&self) -> Vec<&Value> {
        let wanted = self.filter.text.trim().to_lowercase();
        let fits = |row: &&Value| {
            wanted.is_empty()
                || row["waits_for"]
                    .to_string()
                    .to_lowercase()
                    .contains(&wanted)
                || [
                    "vendor",
                    "invoice_id",
                    "invoice_number",
                    "note",
                    "date",
                    "detail",
                ]
                .iter()
                .any(|key| text_of(&row[key]).to_lowercase().contains(&wanted))
        };
        match self.tab {
            Tab::Inbox => self.pending().filter(fits).collect(),
            Tab::Questions => self.issues.iter().filter(fits).collect(),
        }
    }

    pub fn position(&self) -> Option<usize> {
        let rows = self.rows();
        let selected = self.selected[self.tab as usize].as_deref();
        let found = rows.iter().position(|row| row["id"].as_str() == selected);
        found.or((!rows.is_empty()).then_some(0))
    }

    pub fn row(&self) -> Option<&Value> {
        let at = self.position()?;
        self.rows().get(at).copied()
    }

    /// The document of the selected row. A question need not have one.
    pub fn document(&self) -> Option<String> {
        let row = self.row()?;
        let id = match self.tab {
            Tab::Inbox => &row["id"],
            Tab::Questions => &row["document"],
        };
        id.as_str().map(str::to_owned)
    }

    pub fn doc(&self, id: &str) -> Option<&Value> {
        self.docs.iter().find(|doc| doc["id"] == id)
    }

    pub fn current_page(&self) -> Option<&Page> {
        let id = self.document()?;
        let mut pages = self.pages.iter();
        pages.find(|page| page.id == id && page.number == self.page)
    }

    /// How many pages the document has, as far as one of them was loaded.
    pub fn page_count(&self) -> u32 {
        let id = self.document();
        let mut pages = self.pages.iter();
        let page = pages.find(|page| Some(&page.id) == id.as_ref());
        page.map_or(self.page, |page| page.of)
    }

    /// Whether the PDF appears as text, because the person wants it or there is no picture.
    pub fn text_view(&self) -> bool {
        let missing = |id: String| self.no_page.contains_key(&id);
        self.as_text || self.document().is_some_and(missing)
    }

    /// Totals of earlier invoices of the same vendor, the oldest first.
    pub fn history(&self, doc: &Value) -> Vec<f64> {
        let earlier = self.docs.iter().filter(|other| {
            other["id"] != doc["id"]
                && !doc["vendor_id"].is_null()
                && other["vendor_id"] == doc["vendor_id"]
                && other["currency"] == doc["currency"]
                && other["status"] == "accepted"
                && other["type"] == "invoice"
                && text_of(&other["date"]) <= text_of(&doc["date"])
        });
        let mut list: Vec<_> = earlier
            .filter_map(|other| Some((text_of(&other["date"]), other["amount"].as_f64()?)))
            .collect();
        list.sort_by(|a, b| a.0.cmp(&b.0));
        let skip = list.len().saturating_sub(11);
        list.into_iter()
            .skip(skip)
            .map(|(_, total)| total)
            .collect()
    }

    pub fn transfer(&self, id: &str) -> Option<&Transfer> {
        self.transfers.iter().find(|transfer| transfer.id == id)
    }

    fn name(&self, id: &str) -> String {
        let vendor = self.doc(id).map(|doc| text_of(&doc["vendor"]));
        match vendor {
            Some(vendor) if !vendor.is_empty() => vendor,
            _ => "The document".into(),
        }
    }

    /// Whether something moves, so that the screen needs the next frame.
    pub fn moving(&self) -> bool {
        let id = self.document();
        let waits = id.is_some_and(|id| {
            !self.shown.contains_key(&id)
                || match self.text_view() {
                    true => !self.texts.contains_key(&id),
                    // A narrow terminal has no place for it.
                    false => self.room.is_some() && self.picture_for(&id).is_none(),
                }
        });
        let compares = matches!(self.dialog, Some(Dialog::Same { found: None, .. }));
        self.loading
            || self.busy > 0
            || self.opening > 0
            || waits
            || compares
            || self.transfers.iter().any(|transfer| !transfer.done)
    }

    /// The finished picture of the open page, also in an earlier size until the next one is ready.
    pub fn picture_for(&self, id: &str) -> Option<&Answered<Protocol>> {
        let (key, picture) = self.picture.as_ref()?;
        (key.id == id && key.page == self.page && Some(key.size) == self.room).then_some(picture)
    }

    // ---------- time ----------

    pub fn tick(&mut self, now: Instant) -> Vec<Job> {
        let mut jobs = Vec::new();
        self.follow();
        if self.due.is_some_and(|due| now >= due) {
            self.due = None;
            jobs.extend(self.details());
        }
        if self
            .notice
            .as_ref()
            .is_some_and(|(_, _, until)| now >= *until)
        {
            self.notice = None;
        }
        if !self.loading && now.duration_since(self.refreshed) >= REFRESH {
            jobs.extend(self.reload());
        }
        jobs.extend(self.draw());
        jobs
    }

    /// Whether `tick` would change something.
    pub fn waits_for(&self, now: Instant) -> bool {
        self.due.is_some_and(|due| now >= due)
            || self
                .notice
                .as_ref()
                .is_some_and(|(_, _, until)| now >= *until)
    }

    fn reload(&mut self) -> Option<Job> {
        self.refreshed = Instant::now();
        let free = !self.loading;
        self.loading = true;
        // The answer that is on its way may not know the change yet.
        self.again = !free;
        free.then_some(Job::Load)
    }

    fn say(&mut self, text: impl Into<String>, tone: Tone) {
        let seconds = if tone == Tone::Bad { 10 } else { 4 };
        self.notice = Some((
            text.into(),
            tone,
            Instant::now() + Duration::from_secs(seconds),
        ));
    }

    /// Another document starts with its first page.
    fn follow(&mut self) {
        let id = self.document();
        if id != self.page_of {
            self.page_of = id;
            self.page = 1;
            self.scroll = 0;
            self.due = Some(Instant::now() + REST);
        }
    }

    /// What is missing of the selected document.
    fn details(&mut self) -> Vec<Job> {
        let Some(id) = self.document() else {
            return Vec::new();
        };
        let again = self.tried.insert(id.clone());
        let mut jobs = Vec::new();
        let shown = self.shown.get(&id);
        if shown.is_none_or(|shown| again && !shown["error"].is_null()) {
            jobs.push(Job::Show(id.clone()));
        }
        if self.text_view() {
            let text = self.texts.get(&id);
            if text.is_none_or(|text| again && !is_read(text)) {
                jobs.push(Job::Text(id.clone()));
            }
            // Some files have no pages at all, but everything else can pass.
            let error = self.no_page.get(&id);
            if again && error.is_some_and(|error| !error.contains("Unknown source page")) {
                jobs.push(Job::Page(id, 1));
            }
        } else if self.current_page().is_none() {
            jobs.push(Job::Page(id, self.page));
        }
        jobs
    }

    /// The picture for the place that the last frame had for it.
    fn draw(&mut self) -> Option<Job> {
        let size = self.room?;
        if self.text_view() {
            return None;
        }
        let page = self.current_page()?;
        let marks = self.found_at(&page.id, &page.boxes);
        let key = PictureKey {
            id: page.id.clone(),
            page: page.number,
            size,
            marks: format!("{marks:?}"),
        };
        let image = page.image.clone();
        let done = self.picture.as_ref().is_some_and(|(done, _)| *done == key);
        if done || self.drawing.as_ref() == Some(&key) {
            return None;
        }
        self.drawing = Some(key.clone());
        Some(Job::Draw(key, image, marks))
    }

    fn select(&mut self, at: usize) {
        let id = self.rows().get(at).map(|row| text_of(&row["id"]));
        self.selected[self.tab as usize] = id;
        self.due = Some(Instant::now() + REST);
    }

    fn step(&mut self, by: isize) {
        let last = self.rows().len().saturating_sub(1);
        let at = self.position().unwrap_or(0);
        self.select(at.saturating_add_signed(by).min(last));
    }

    /// Takes a document out of the Inbox and selects the next one.
    fn leave(&mut self, id: &str, status: &str) {
        let at = self.position().unwrap_or(0);
        let here = self.document().as_deref() == Some(id);
        if let Some(doc) = self.docs.iter_mut().find(|doc| doc["id"] == id) {
            doc["status"] = status.into();
        }
        self.shown.remove(id);
        if here {
            self.selected[self.tab as usize] = None;
            self.step_to(at);
        }
    }

    fn step_to(&mut self, at: usize) {
        let last = self.rows().len().saturating_sub(1);
        self.select(at.min(last));
    }

    fn turn(&mut self, by: i32) {
        let of = self.page_count();
        let page = self.page.saturating_add_signed(by).clamp(1, of.max(1));
        if page != self.page {
            self.page = page;
            self.due = Some(Instant::now() + REST);
        }
    }

    // ---------- answers ----------

    pub fn message(&mut self, message: Message) -> Vec<Job> {
        let jobs = self.react(message);
        self.follow();
        jobs
    }

    fn react(&mut self, message: Message) -> Vec<Job> {
        match message {
            Message::Key(key) => {
                return if key.kind == KeyEventKind::Release {
                    Vec::new()
                } else {
                    self.key(key)
                }
            }
            Message::Resized => {}
            Message::Closed => self.quit = true,
            Message::Loaded(_) if self.again => {
                self.again = false;
                return vec![Job::Load];
            }
            Message::Loaded(Ok((docs, issues))) => {
                let at = self.position();
                self.loading = false;
                self.loaded = true;
                self.offline = None;
                // What failed gets another try, and stays on the screen until then.
                self.tried.clear();
                // A document that changed elsewhere is loaded again.
                for doc in &docs {
                    let id = text_of(&doc["id"]);
                    if self.doc(&id).is_some_and(|old| old != doc) {
                        self.shown.remove(&id);
                    }
                }
                let before = self.row().map(|row| text_of(&row["id"]));
                self.docs = docs;
                self.issues = issues;
                let still = before
                    .as_deref()
                    .is_some_and(|before| self.rows().iter().any(|row| row["id"] == before));
                if still {
                    self.selected[self.tab as usize] = before;
                    self.due = Some(Instant::now());
                } else {
                    self.step_to(at.unwrap_or(0));
                }
            }
            Message::Loaded(Err(error)) => {
                self.loading = false;
                self.offline = Some(error);
            }
            Message::Shown(id, Ok(shown)) => {
                self.shown.insert(id, shown);
            }
            Message::Shown(id, Err(error)) => {
                let shown = serde_json::json!({ "error": error });
                self.shown.insert(id, shown);
            }
            Message::Text(id, text) => {
                let read = is_read(&text);
                if !read {
                    self.unread.insert(id.clone());
                } else if self.unread.remove(&id) {
                    // Only a document that was read has pages to show.
                    self.no_page.remove(&id);
                    self.due = Some(Instant::now());
                }
                self.texts.insert(id, text);
            }
            Message::Page(id, number, Ok((image, of))) => {
                let marks = Job::Marks(id.clone(), number);
                if self.no_page.remove(&id).is_some() {
                    // Another page can be open by now.
                    self.due = Some(Instant::now());
                }
                self.pages
                    .retain(|page| page.id != id || page.number != number);
                self.pages.push_back(Page {
                    id,
                    number,
                    of,
                    image,
                    boxes: Vec::new(),
                });
                while self.pages.len() > PAGES {
                    self.pages.pop_front();
                }
                return vec![marks];
            }
            Message::Page(id, number, Err(error)) => {
                if number == 1 {
                    self.tried.insert(id.clone());
                    self.no_page.insert(id, error);
                    self.due = Some(Instant::now());
                } else if self.document() == Some(id) && self.page == number {
                    self.page = number - 1;
                    self.due = Some(Instant::now());
                    self.say(error, Tone::Bad);
                }
            }
            Message::Marks(id, number, boxes) => {
                let mut pages = self.pages.iter_mut();
                if let Some(page) = pages.find(|page| page.id == id && page.number == number) {
                    page.boxes = boxes;
                }
            }
            Message::Drawn(key, picture) => {
                if self.drawing.as_ref() == Some(&key) {
                    self.drawing = None;
                    self.picture = Some((key, picture));
                }
            }
            Message::Vendors(names) => self.vendors = Some(names),
            Message::Saved(id, result) => {
                self.busy = self.busy.saturating_sub(1);
                match result {
                    Ok(shown) => {
                        self.say("Saved", Tone::Good);
                        self.shown.insert(id, shown);
                        self.vendors = None;
                        self.dialog = None;
                        return self.reload().into_iter().collect();
                    }
                    Err(error) => match &mut self.dialog {
                        Some(Dialog::Edit(form)) if form.id == id => {
                            form.saving = false;
                            form.error = Some(error);
                        }
                        _ => self.say(error, Tone::Bad),
                    },
                }
            }
            Message::Accepted(id, result) => return self.accepted(id, result),
            Message::Status(id, status, result) => {
                self.busy = self.busy.saturating_sub(1);
                let name = self.name(&id);
                match result {
                    Ok(answer) if answer["changed"] == 0 => {
                        self.say(format!("{name} could not be changed"), Tone::Bad);
                    }
                    Ok(_) if status == "ignored" => {
                        self.leave(&id, status);
                        self.ignored = Some(id);
                        self.say(format!("{name} is ignored. Press u to undo"), Tone::Plain);
                    }
                    Ok(_) => {
                        self.ignored = None;
                        if let Some(doc) = self.docs.iter_mut().find(|doc| doc["id"] == *id) {
                            doc["status"] = status.into();
                        }
                        self.tab = Tab::Inbox;
                        self.selected[0] = Some(id);
                        self.say(format!("{name} is back in the Inbox"), Tone::Good);
                    }
                    Err(error) => self.say(error, Tone::Bad),
                }
                return self.reload().into_iter().collect();
            }
            Message::Answered(what, result) => {
                self.busy = self.busy.saturating_sub(1);
                match result {
                    Ok(()) => self.say(what, Tone::Good),
                    Err(error) => self.say(error, Tone::Bad),
                }
                self.shown.clear();
                return self.reload().into_iter().collect();
            }
            Message::Compared(id, result) => {
                let Some(Dialog::Same {
                    id: open, found, ..
                }) = &mut self.dialog
                else {
                    return Vec::new();
                };
                if *open != id {
                    return Vec::new();
                }
                match result {
                    Ok(list)
                        if list["others"]
                            .as_array()
                            .is_some_and(|list| !list.is_empty()) =>
                    {
                        *found = Some(list);
                    }
                    Ok(_) => {
                        self.dialog = None;
                        self.say("This question is already answered", Tone::Plain);
                        return self.reload().into_iter().collect();
                    }
                    Err(error) => {
                        self.dialog = None;
                        self.say(error, Tone::Bad);
                    }
                }
            }
            Message::Transfer(id, state) => return self.moved(&id, state),
            Message::Opened(Ok(())) => {
                self.opening = self.opening.saturating_sub(1);
            }
            Message::Opened(Err(error)) => {
                self.opening = self.opening.saturating_sub(1);
                self.say(error, Tone::Bad);
            }
        }
        Vec::new()
    }

    /// Where the page shows the values of the invoice.
    fn found_at(&self, id: &str, boxes: &[Value]) -> Vec<[f64; 4]> {
        let shown = self.shown.get(id);
        let doc = shown.map(|shown| &shown["invoice"]).or(self.doc(id));
        let Some(doc) = doc else {
            return Vec::new();
        };
        let read = |key: &str| shown.map(|shown| text_of(&shown["suggestions"][key]["value"]));
        let total = doc["amount"].as_f64().map(amount_text);
        let total = total.or(read("amount")).unwrap_or_default();
        let mut number = text_of(&doc["invoice_id"]);
        if number.is_empty() {
            number = read("invoice_id").unwrap_or_default();
        }
        let same = |a: &str| a.parse::<f64>().ok().zip(total.parse::<f64>().ok());
        // The total is usually the last place with this amount.
        let amount = boxes.iter().rev().find(|found| {
            let pair = found["values"]["amount"].as_str().and_then(same);
            pair.is_some_and(|(a, b)| (a - b).abs() < 0.005)
        });
        let named = |found: &&Value| {
            let text = text_of(&found["text"]);
            number.len() > 2 && text.split_whitespace().any(|word| word == number)
        };
        let places = amount.into_iter().chain(boxes.iter().find(named));
        places
            .filter_map(|found| serde_json::from_value(found["region"].clone()).ok())
            .collect()
    }

    fn accepted(&mut self, id: String, result: Answered<Value>) -> Vec<Job> {
        self.busy = self.busy.saturating_sub(1);
        let name = self.name(&id);
        let refused = match &result {
            Err(error) => Some(error.clone()),
            Ok(answer) if answer["changed"] == 0 => {
                let twice = answer["same_invoice"].as_array();
                Some(if twice.is_some_and(|list| !list.is_empty()) {
                    "It stays in the Inbox, because another document may be the same invoice. Press ? to answer".into()
                } else {
                    "It was not accepted".into()
                })
            }
            Ok(_) => None,
        };
        if let Some(text) = refused {
            self.transfers.retain(|transfer| transfer.id != id);
            if matches!(&self.dialog, Some(Dialog::Transfer(open)) if *open == id) {
                self.dialog = None;
            }
            self.say(format!("{name}: {text}"), Tone::Bad);
            // It can be accepted even so, if only the answer got lost.
            return self.reload().into_iter().collect();
        }
        self.leave(&id, "accepted");
        if let Some(transfer) = self.transfers.iter_mut().find(|now| now.id == id) {
            transfer.accepted = true;
        }
        let mut jobs = vec![Job::Transfer(id, Duration::from_secs(LOOKS[0]))];
        jobs.extend(self.reload());
        jobs
    }

    fn moved(&mut self, id: &str, state: Answered<Option<Value>>) -> Vec<Job> {
        let Some(transfer) = self.transfers.iter_mut().find(|now| now.id == id) else {
            return Vec::new();
        };
        transfer.asked += 1;
        let running = match state {
            // The connection can come back.
            Err(_) => true,
            Ok(state) => {
                let erps = state.as_ref().and_then(|state| state["erps"].as_array());
                let patient = transfer.asked < PATIENCE;
                transfer.erps = erps
                    .into_iter()
                    .flatten()
                    .map(|erp| (text_of(&erp["erp"]), step(erp, patient)))
                    .collect();
                let mut steps = transfer.erps.iter();
                steps.any(|(_, step)| *step == Step::Running)
            }
        };
        if running && transfer.asked < LOOKS.len() {
            let wait = Duration::from_secs(LOOKS[transfer.asked]);
            return vec![Job::Transfer(id.into(), wait)];
        }
        transfer.done = true;
        // With the dialog closed, only the result counts.
        if !matches!(&self.dialog, Some(Dialog::Transfer(open)) if open == id) {
            let failed = transfer.erps.iter().find_map(|(erp, step)| match step {
                Step::Failed(error) => Some(format!("{}, {erp}: {error}", transfer.name)),
                _ => None,
            });
            let sent = transfer.erps.iter();
            let sent = sent.filter(|(_, step)| matches!(step, Step::Done(_)));
            let sent: Vec<_> = sent.map(|(erp, _)| erp.as_str()).collect();
            let said = match failed {
                Some(failed) => Some((failed, Tone::Bad)),
                None if sent.is_empty() => None,
                None => {
                    let text = format!("{} is in {}", transfer.name, sent.join(" and "));
                    Some((text, Tone::Good))
                }
            };
            if let Some((text, tone)) = said {
                self.say(text, tone);
            }
        }
        Vec::new()
    }

    // ---------- keys ----------

    fn key(&mut self, key: KeyEvent) -> Vec<Job> {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        if control && key.code == KeyCode::Char('c') {
            // The second time, it does not wait for anything.
            self.busy = if self.quit { 0 } else { self.busy };
            self.quit = true;
            return Vec::new();
        }
        if let Some(dialog) = self.dialog.take() {
            return self.dialog_key(dialog, key);
        }
        if self.filtering {
            match key.code {
                KeyCode::Enter | KeyCode::Down | KeyCode::Up => self.filtering = false,
                KeyCode::Esc => {
                    self.filtering = false;
                    self.filter.clear();
                }
                _ => write(&mut self.filter, key),
            }
            self.step_to(self.position().unwrap_or(0));
            return Vec::new();
        }
        if control {
            match key.code {
                KeyCode::Char('d') => self.scroll = self.scroll.saturating_add(15),
                KeyCode::Char('u') => self.scroll = self.scroll.saturating_sub(15),
                _ => {}
            }
            return Vec::new();
        }
        match key.code {
            KeyCode::Char('q') => {
                self.quit = true;
                if self.busy > 0 {
                    self.say("Finishing the last change. Ctrl+C quits now", Tone::Plain);
                }
            }
            KeyCode::Down | KeyCode::Char('j') => self.step(1),
            KeyCode::Up | KeyCode::Char('k') => self.step(-1),
            KeyCode::Home | KeyCode::Char('g') => self.select(0),
            KeyCode::End | KeyCode::Char('G') => self.step(isize::MAX / 2),
            KeyCode::Left | KeyCode::Char('[') => self.turn(-1),
            KeyCode::Right | KeyCode::Char(']') => self.turn(1),
            KeyCode::PageDown => self.scroll = self.scroll.saturating_add(15),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(15),
            KeyCode::Tab | KeyCode::BackTab => {
                self.tab = match self.tab {
                    Tab::Inbox => Tab::Questions,
                    Tab::Questions => Tab::Inbox,
                };
                self.step_to(self.position().unwrap_or(0));
            }
            KeyCode::Char('/') => self.filtering = true,
            KeyCode::Char('h') => self.dialog = Some(Dialog::Help),
            KeyCode::Char('r') => {
                self.shown.clear();
                self.texts.clear();
                self.no_page.clear();
                return self.reload().into_iter().collect();
            }
            KeyCode::Char('p') => self.large = !self.large,
            KeyCode::Char('t') if self.pictures => {
                self.as_text = !self.as_text;
                self.due = Some(Instant::now());
            }
            KeyCode::Char('u') => {
                if let Some(id) = self.ignored.take() {
                    self.busy += 1;
                    return vec![Job::Status(id, "pending")];
                }
            }
            KeyCode::Esc if self.large => self.large = false,
            KeyCode::Esc if !self.filter.text.is_empty() => {
                self.filter.clear();
                self.step_to(self.position().unwrap_or(0));
            }
            KeyCode::Char('o') => {
                if let Some(id) = self.document() {
                    self.opening += 1;
                    return vec![Job::Open(id)];
                }
            }
            KeyCode::Enter if self.tab == Tab::Questions => return self.ask(),
            KeyCode::Char('?') => return self.ask(),
            KeyCode::Char('e') | KeyCode::Enter => return self.edit(self.document()),
            KeyCode::Char('a') if self.tab == Tab::Inbox => self.confirm(),
            KeyCode::Char('i') if self.tab == Tab::Inbox => {
                if let Some(id) = self.document() {
                    self.busy += 1;
                    return vec![Job::Status(id, "ignored")];
                }
            }
            _ => {}
        }
        Vec::new()
    }

    /// The document with its details, or nothing with a notice.
    fn ready(&mut self, id: Option<String>) -> Option<(String, Value)> {
        let id = id?;
        match self.shown.get(&id) {
            Some(shown) if shown["error"].is_null() => return Some((id, shown.clone())),
            Some(shown) => self.say(text_of(&shown["error"]), Tone::Bad),
            None => self.say("Still loading", Tone::Plain),
        }
        None
    }

    fn edit(&mut self, id: Option<String>) -> Vec<Job> {
        let Some((id, shown)) = self.ready(id) else {
            return Vec::new();
        };
        self.dialog = Some(Dialog::Edit(Form::new(&id, &shown)));
        if self.vendors.is_none() {
            return vec![Job::Vendors];
        }
        Vec::new()
    }

    fn confirm(&mut self) {
        let Some((id, shown)) = self.ready(self.document()) else {
            return;
        };
        let doc = &shown["invoice"];
        let mut warnings = Vec::new();
        if doc["other_iban"] == true {
            warnings.push(
                "It shows another IBAN than the one saved for the vendor. Only the web interface can accept it"
                    .into(),
            );
        }
        if doc["not_invoice"] == true {
            warnings.push("It is probably not an invoice".into());
        }
        if let Some(percent) = doc["price_notice"]["percent"].as_f64() {
            warnings.push(format!("The total is {percent} % higher than usual"));
        }
        if doc["type_question"] == true {
            warnings.push("It may be a credit note. Press ? to answer first".into());
        }
        let missing = shown["missing"].as_array().into_iter().flatten();
        let missing: Vec<_> = match doc["type"] == "other" {
            true => Vec::new(),
            false => missing.map(text_of).collect(),
        };
        let unsaved = !missing.is_empty()
            && Form::new(&id, &shown)
                .fields
                .iter()
                .any(|field| field.found);
        self.dialog = Some(Dialog::Accept {
            id,
            missing,
            warnings,
            unsaved,
        });
    }

    fn ask(&mut self) -> Vec<Job> {
        let Some(row) = self.row().cloned() else {
            return Vec::new();
        };
        let doc = match self.tab {
            Tab::Inbox => text_of(&row["id"]),
            Tab::Questions => text_of(&row["document"]),
        };
        let same = row["same_invoice"].as_array();
        let same = same.is_some_and(|list| !list.is_empty()) || row["kind"] == "same_invoice";
        if row["type_question"] == true || row["kind"] == "type_question" {
            self.dialog = Some(Dialog::Type(doc));
        } else if same {
            self.dialog = Some(Dialog::Same {
                id: doc.clone(),
                found: None,
                at: 0,
            });
            return vec![Job::Compare(doc)];
        } else if self.tab == Tab::Questions {
            self.dialog = Some(Dialog::Issue {
                issue: row,
                reason: None,
            });
        } else {
            self.say("There is no question about this document", Tone::Plain);
        }
        Vec::new()
    }

    fn answer(&mut self, id: String, answer: Answer, what: &'static str) -> Vec<Job> {
        self.busy += 1;
        vec![Job::Answer(id, answer, what)]
    }

    /// The dialog is closed unless this puts it back.
    fn dialog_key(&mut self, dialog: Dialog, key: KeyEvent) -> Vec<Job> {
        let cancel = key.code == KeyCode::Esc;
        match dialog {
            // Any key goes on with the work, while the transfer runs.
            Dialog::Help | Dialog::Transfer(_) => {}
            Dialog::Edit(mut form) => {
                if form.saving {
                    self.dialog = Some(Dialog::Edit(form));
                    return Vec::new();
                }
                if cancel {
                    return Vec::new();
                }
                let jobs = self.edit_key(&mut form, key);
                // Nothing changed, so there is nothing to save.
                let done = key.code == KeyCode::Enter && jobs.is_empty() && form.error.is_none();
                if !done {
                    self.dialog = Some(Dialog::Edit(form));
                }
                return jobs;
            }
            Dialog::Accept {
                id,
                missing,
                warnings,
                unsaved,
            } => match key.code {
                KeyCode::Char('y') | KeyCode::Enter if missing.is_empty() => {
                    return self.accept(id, false);
                }
                // Enter alone must not accept an incomplete invoice.
                KeyCode::Char('y') => return self.accept(id, true),
                KeyCode::Char('e') => return self.edit(Some(id)),
                KeyCode::Char('n') | KeyCode::Esc => {}
                _ => {
                    self.dialog = Some(Dialog::Accept {
                        id,
                        missing,
                        warnings,
                        unsaved,
                    });
                }
            },
            Dialog::Type(id) => {
                let chosen = match key.code {
                    KeyCode::Char('1') => ("invoice", "It stays an invoice"),
                    KeyCode::Char('2') => ("refund", "Saved as a credit note"),
                    KeyCode::Char('3') => ("other", "Saved as another document"),
                    _ => {
                        if !cancel {
                            self.dialog = Some(Dialog::Type(id));
                        }
                        return Vec::new();
                    }
                };
                return self.answer(id, Answer::Type(chosen.0.into()), chosen.1);
            }
            Dialog::Same { id, found, mut at } => {
                let others = found.as_ref().and_then(|found| found["others"].as_array());
                let count = others.map_or(0, Vec::len);
                let other = others.and_then(|list| Some(text_of(&list.get(at)?["id"])));
                let chosen = match key.code {
                    KeyCode::Char('1') => Some(("keep_this", "The other document is in the trash")),
                    KeyCode::Char('2') => Some(("keep_other", "This document is in the trash")),
                    KeyCode::Char('3') => Some(("different", "Both invoices are kept")),
                    _ => None,
                };
                if let (Some((answer, what)), Some(other)) = (chosen, other) {
                    let answer = Answer::Same {
                        other,
                        answer: answer.into(),
                    };
                    return self.answer(id, answer, what);
                }
                match key.code {
                    KeyCode::Right | KeyCode::Down => at = (at + 1).min(count.saturating_sub(1)),
                    KeyCode::Left | KeyCode::Up => at = at.saturating_sub(1),
                    _ => {}
                }
                if !cancel {
                    self.dialog = Some(Dialog::Same { id, found, at });
                }
            }
            Dialog::Issue { issue, mut reason } => {
                let id = text_of(&issue["id"]);
                if let Some(input) = &mut reason {
                    match key.code {
                        KeyCode::Esc => reason = None,
                        KeyCode::Enter if !input.text.trim().is_empty() => {
                            let answer = Answer::Decision {
                                action: "ignored",
                                reason: input.text.trim().into(),
                            };
                            return self.answer(id, answer, "Ignored");
                        }
                        _ => write(input, key),
                    }
                    self.dialog = Some(Dialog::Issue { issue, reason });
                    return Vec::new();
                }
                match key.code {
                    KeyCode::Char('1') => {
                        let answer = Answer::Decision {
                            action: "acknowledged",
                            reason: String::new(),
                        };
                        return self.answer(id, answer, "Marked as known");
                    }
                    KeyCode::Char('2') => reason = Some(Input::default()),
                    KeyCode::Char('e') if issue["document"].is_string() => {
                        return self.edit(Some(text_of(&issue["document"])));
                    }
                    _ => {}
                }
                if !cancel {
                    self.dialog = Some(Dialog::Issue { issue, reason });
                }
            }
        }
        Vec::new()
    }

    fn accept(&mut self, id: String, incomplete: bool) -> Vec<Job> {
        self.busy += 1;
        self.transfers.retain(|now| !now.done && now.id != id);
        self.transfers.push(Transfer {
            name: self.name(&id),
            id: id.clone(),
            accepted: false,
            erps: Vec::new(),
            asked: 0,
            done: false,
        });
        self.dialog = Some(Dialog::Transfer(id.clone()));
        vec![Job::Accept(id, incomplete)]
    }

    fn edit_key(&mut self, form: &mut Form, key: KeyEvent) -> Vec<Job> {
        let count = form.fields.len();
        form.error = None;
        match key.code {
            KeyCode::Down | KeyCode::Tab => form.at = (form.at + 1) % count,
            KeyCode::Up | KeyCode::BackTab => form.at = (form.at + count - 1) % count,
            KeyCode::Enter => match form.change(self.vendors.as_deref()) {
                Ok(change) if change.is_empty() => {}
                Ok(change) => {
                    form.saving = true;
                    self.busy += 1;
                    return vec![Job::Save(form.id.clone(), change)];
                }
                Err(error) => form.error = Some(error.to_string()),
            },
            _ => {
                let field = form.field();
                if field.choices.is_empty() {
                    write(&mut field.input, key);
                } else if matches!(
                    key.code,
                    KeyCode::Right | KeyCode::Char(' ') | KeyCode::Left
                ) {
                    field.step(key.code != KeyCode::Left);
                }
                if field.changed() && matches!(key.code, KeyCode::Char(_) | KeyCode::Backspace) {
                    field.found = false;
                }
            }
        }
        Vec::new()
    }
}

/// Changes a line of text.
fn write(input: &mut Input, key: KeyEvent) {
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char('a') if control => input.end(false),
        KeyCode::Char('e') if control => input.end(true),
        KeyCode::Char('u') if control => input.clear(),
        KeyCode::Char(letter) if !control => input.insert(letter),
        KeyCode::Backspace => input.remove_before(),
        KeyCode::Delete => input.remove_after(),
        KeyCode::Left => input.step(false),
        KeyCode::Right => input.step(true),
        KeyCode::Home => input.end(false),
        KeyCode::End => input.end(true),
        _ => {}
    }
}

fn step(erp: &Value, patient: bool) -> Step {
    match text_of(&erp["state"]).as_str() {
        "draft" => Step::Done("draft"),
        "posted" => Step::Done("posted"),
        "sending" => Step::Running,
        "not_sent" if patient => Step::Running,
        "not_sent" => Step::Skipped,
        state => {
            let error = text_of(&erp["transfer"]["error"]);
            Step::Failed(match error.is_empty() {
                true => state.replace('_', " "),
                false => error,
            })
        }
    }
}

/// Whether BillCraft has read the text of a document.
fn is_read(text: &Answered<Value>) -> bool {
    text.as_ref().is_ok_and(|value| value["text"].is_string())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;

    pub fn press(app: &mut App, code: KeyCode) -> Vec<Job> {
        app.message(Message::Key(KeyEvent::new(code, KeyModifiers::NONE)))
    }

    fn letters(app: &mut App, text: &str) {
        for letter in text.chars() {
            press(app, KeyCode::Char(letter));
        }
    }

    fn doc(id: &str, vendor: &str, date: &str) -> Value {
        json!({"id": id, "vendor": vendor, "vendor_id": vendor, "invoice_id": format!("N-{id}"),
            "date": date, "amount": 40.0, "currency": "EUR", "status": "pending", "type": "invoice",
            "waits_for": ["review"], "same_invoice": [], "type_question": false})
    }

    /// Three invoices in the Inbox. The details of the first one are loaded.
    pub fn app() -> App {
        let mut app = App::new("home".into(), true, true);
        let mut docs = vec![
            doc("one", "Acme", "2026-12-01"),
            doc("two", "Water Works", "2026-12-02"),
            doc("three", "Paper & Co", "2026-12-03"),
        ];
        docs[1]["type_question"] = true.into();
        docs[2]["same_invoice"] = json!(["one"]);
        for month in 1..=3 {
            let mut old = doc(&format!("old{month}"), "Acme", &format!("2026-0{month}-01"));
            old["status"] = "accepted".into();
            old["amount"] = (10 * month).into();
            docs.push(old);
        }
        let issue = json!({"id": "overdue:old1", "kind": "overdue", "document": "old1",
            "detail": "It was due on 1 February", "vendor": "Acme", "state": "open"});
        app.message(Message::Loaded(Ok((docs, vec![issue]))));
        shown(&mut app, "one", json!({}));
        app
    }

    pub fn shown(app: &mut App, id: &str, more: Value) {
        let mut shown = json!({"invoice": app.doc(id).unwrap(), "missing": [], "tags": ["Cost/House"],
            "details": {"fields": {"total": "40.00", "subtotal": "33.33"}}, "suggestions": {}});
        for (key, value) in more.as_object().unwrap() {
            shown[key] = value.clone();
        }
        app.message(Message::Shown(id.into(), Ok(shown)));
    }

    fn selected(app: &App) -> String {
        text_of(&app.row().unwrap()["id"])
    }

    #[test]
    fn the_details_wait_until_the_selection_rests() {
        let mut app = app();
        assert_eq!(selected(&app), "one");
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Down);
        assert_eq!(selected(&app), "three");
        assert!(app.tick(Instant::now()).is_empty());
        let jobs = app.tick(Instant::now() + REST);
        assert!(
            matches!(&jobs[..], [Job::Show(a), Job::Page(b, 1)] if a == "three" && b == "three")
        );
        assert!(app.tick(Instant::now() + REST).is_empty());
    }

    #[test]
    fn accepting_asks_first_and_follows_the_transfer() {
        let mut app = app();
        assert!(press(&mut app, KeyCode::Char('a')).is_empty());
        assert!(press(&mut app, KeyCode::Char('x')).is_empty());
        let jobs = press(&mut app, KeyCode::Char('y'));
        assert!(matches!(&jobs[..], [Job::Accept(id, false)] if id == "one"));
        let answer = json!({"changed": 1, "same_invoice": []});
        let jobs = app.message(Message::Accepted("one".into(), Ok(answer)));
        assert!(matches!(&jobs[..], [Job::Transfer(..), Job::Load]));
        // The next invoice is ready, and any key goes on with it.
        assert_eq!(selected(&app), "two");
        press(&mut app, KeyCode::Char(' '));
        assert!(app.dialog.is_none());
        let state = |name: &str| Ok(Some(json!({"erps": [{"erp": "Odoo", "state": name}]})));
        let jobs = app.message(Message::Transfer("one".into(), state("sending")));
        assert!(matches!(&jobs[..], [Job::Transfer(..)]));
        assert!(app.moving());
        assert!(app
            .message(Message::Transfer("one".into(), state("draft")))
            .is_empty());
        assert_eq!(app.notice.as_ref().unwrap().0, "Acme is in Odoo");
    }

    #[test]
    fn a_transfer_that_never_starts_or_stops_ends_the_wait() {
        let mut app = app();
        let start = |app: &mut App| {
            app.accept("one".into(), false);
            let answer = json!({"changed": 1});
            app.message(Message::Accepted("one".into(), Ok(answer)));
        };
        start(&mut app);
        let waiting = json!({"erps": [{"erp": "Odoo", "state": "not_sent"}]});
        for more in [1, 1, 0] {
            let jobs = app.message(Message::Transfer("one".into(), Ok(Some(waiting.clone()))));
            assert_eq!(jobs.len(), more);
        }
        assert_eq!(app.transfers[0].erps[0].1, Step::Skipped);
        start(&mut app);
        let stopped = json!({"erps": [{"erp": "Odoo", "state": "stopped", "transfer": {"error": "No account"}}]});
        app.message(Message::Transfer("one".into(), Ok(Some(stopped))));
        let step = Step::Failed("No account".into());
        assert_eq!(app.transfers[0].erps[0].1, step);
    }

    #[test]
    fn enter_does_not_accept_an_incomplete_invoice() {
        let mut app = app();
        shown(&mut app, "one", json!({"missing": ["total"]}));
        press(&mut app, KeyCode::Char('a'));
        assert!(press(&mut app, KeyCode::Enter).is_empty());
        let jobs = press(&mut app, KeyCode::Char('y'));
        assert!(matches!(&jobs[..], [Job::Accept(_, true)]));
    }

    #[test]
    fn a_refused_accept_leaves_the_invoice_in_the_inbox() {
        let mut app = app();
        for answer in [
            Err("Other IBAN".to_owned()),
            Ok(json!({"changed": 0, "same_invoice": ["two"]})),
        ] {
            press(&mut app, KeyCode::Char('a'));
            press(&mut app, KeyCode::Char('y'));
            app.message(Message::Accepted("one".into(), answer));
            assert!(app.dialog.is_none() && app.transfers.is_empty());
            assert_eq!(app.notice.as_ref().unwrap().1, Tone::Bad);
            assert_eq!((selected(&app), app.busy), ("one".into(), 0));
        }
    }

    #[test]
    fn an_ignored_document_comes_back_and_is_selected() {
        let mut app = app();
        let jobs = press(&mut app, KeyCode::Char('i'));
        assert!(matches!(&jobs[..], [Job::Status(_, "ignored")]));
        let changed = || Ok(json!({"changed": 1}));
        app.message(Message::Status("one".into(), "ignored", changed()));
        assert_eq!(selected(&app), "two");
        let jobs = press(&mut app, KeyCode::Char('u'));
        assert!(matches!(&jobs[..], [Job::Status(id, "pending")] if id == "one"));
        app.message(Message::Status("one".into(), "pending", changed()));
        assert_eq!(selected(&app), "one");
    }

    #[test]
    fn editing_keeps_the_form_when_the_server_refuses() {
        let mut app = app();
        press(&mut app, KeyCode::Char('e'));
        app.message(Message::Vendors(vec!["Acme".into()]));
        press(&mut app, KeyCode::Down);
        letters(&mut app, "9q");
        let jobs = press(&mut app, KeyCode::Enter);
        assert!(matches!(&jobs[..], [Job::Save(id, _)] if id == "one"));
        // It cannot be closed or sent twice while it is saved.
        assert!(press(&mut app, KeyCode::Enter).is_empty());
        app.message(Message::Saved("one".into(), Err("Wrong".into())));
        let Some(Dialog::Edit(form)) = &app.dialog else {
            panic!("the form is closed");
        };
        assert_eq!(form.fields[1].input.text, "N-one9q");
        assert_eq!(form.error.as_deref(), Some("Wrong"));
        press(&mut app, KeyCode::Esc);
        // Without a change, Enter only closes the form.
        press(&mut app, KeyCode::Char('e'));
        assert!(press(&mut app, KeyCode::Enter).is_empty());
        assert!(app.dialog.is_none());
    }

    #[test]
    fn questions_are_answered_from_both_lists() {
        let mut app = app();
        assert!(press(&mut app, KeyCode::Char('?')).is_empty());
        assert!(app.dialog.is_none());
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char('?'));
        let jobs = press(&mut app, KeyCode::Char('2'));
        assert!(
            matches!(&jobs[..], [Job::Answer(id, Answer::Type(kind), _)] if id == "two" && kind == "refund")
        );

        press(&mut app, KeyCode::Down);
        let jobs = press(&mut app, KeyCode::Char('?'));
        assert!(matches!(&jobs[..], [Job::Compare(id)] if id == "three"));
        // Nothing can be chosen before the documents are there.
        assert!(press(&mut app, KeyCode::Char('1')).is_empty());
        let found = json!({"document": {"id": "three"}, "others": [{"id": "one"}, {"id": "old1"}]});
        app.message(Message::Compared("three".into(), Ok(found)));
        press(&mut app, KeyCode::Right);
        let jobs = press(&mut app, KeyCode::Char('3'));
        assert!(
            matches!(&jobs[..], [Job::Answer(_, Answer::Same { other, answer }, _)]
            if other == "old1" && answer == "different")
        );

        press(&mut app, KeyCode::Tab);
        assert_eq!(app.document().as_deref(), Some("old1"));
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('2'));
        // Ignoring needs a reason.
        assert!(press(&mut app, KeyCode::Enter).is_empty());
        letters(&mut app, "paid 1");
        let jobs = press(&mut app, KeyCode::Enter);
        assert!(
            matches!(&jobs[..], [Job::Answer(_, Answer::Decision { action: "ignored", reason }, _)]
            if reason == "paid 1")
        );
    }

    #[test]
    fn the_search_takes_letters_that_are_keys_otherwise() {
        let mut app = app();
        press(&mut app, KeyCode::Char('/'));
        letters(&mut app, "paq");
        assert!(app.rows().is_empty() && !app.quit);
        press(&mut app, KeyCode::Backspace);
        press(&mut app, KeyCode::Enter);
        assert_eq!(selected(&app), "three");
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.rows().len(), 3);
        press(&mut app, KeyCode::Char('q'));
        assert!(app.quit);
    }

    #[test]
    fn a_reload_keeps_the_selection_and_drops_old_details() {
        let mut app = app();
        press(&mut app, KeyCode::Down);
        shown(&mut app, "two", json!({}));
        let mut docs = app.docs.clone();
        docs.remove(0);
        docs[0]["amount"] = 50.into();
        app.message(Message::Loaded(Ok((docs, Vec::new()))));
        assert_eq!(selected(&app), "two");
        assert!(!app.shown.contains_key("two") && app.shown.contains_key("one"));
        app.message(Message::Loaded(Err("No answer".into())));
        assert_eq!((app.rows().len(), app.offline.is_some()), (2, true));
    }

    #[test]
    fn without_a_picture_the_text_is_loaded() {
        let mut app = app();
        app.message(Message::Page(
            "one".into(),
            1,
            Err("install Poppler".into()),
        ));
        let jobs = app.tick(Instant::now() + REST);
        assert!(app.text_view());
        assert!(matches!(&jobs[..], [Job::Text(id)] if id == "one"));
    }

    #[test]
    fn a_picture_is_drawn_once_for_each_size() {
        let mut app = app();
        let image = Arc::new(DynamicImage::new_rgb8(10, 10));
        let jobs = app.message(Message::Page("one".into(), 1, Ok((image, 2))));
        assert!(matches!(&jobs[..], [Job::Marks(..)]));
        app.due = None;
        app.room = Some(Size::new(20, 20));
        let jobs = app.tick(Instant::now());
        let [Job::Draw(key, ..)] = &jobs[..] else {
            panic!("nothing to draw");
        };
        assert!(app.tick(Instant::now()).is_empty());
        app.message(Message::Drawn(key.clone(), Err("no".into())));
        assert!(app.tick(Instant::now()).is_empty());
        // The boxes arrive later, and then the total gets a mark.
        let boxes = vec![
            json!({"text": "40,00", "values": {"amount": "40.00"}, "region": [0.1, 0.1, 0.2, 0.2]}),
            json!({"text": "40,00", "values": {"amount": "40.00"}, "region": [0.5, 0.5, 0.6, 0.6]}),
            json!({"text": "Nr. N-one", "values": {}, "region": [0.3, 0.3, 0.4, 0.4]}),
        ];
        app.message(Message::Marks("one".into(), 1, boxes));
        let jobs = app.tick(Instant::now());
        assert!(
            matches!(&jobs[..], [Job::Draw(_, _, marks)] if marks.len() == 2 && marks[0][0] == 0.5)
        );
        press(&mut app, KeyCode::Right);
        press(&mut app, KeyCode::Right);
        assert_eq!(app.page, 2);
    }

    #[test]
    fn a_change_during_a_load_is_not_undone_by_its_answer() {
        let mut app = app();
        let old = app.docs.clone();
        press(&mut app, KeyCode::Char('r'));
        press(&mut app, KeyCode::Char('i'));
        let jobs = app.message(Message::Status(
            "one".into(),
            "ignored",
            Ok(json!({"changed": 1})),
        ));
        assert!(jobs.is_empty());
        let jobs = app.message(Message::Loaded(Ok((old, Vec::new()))));
        assert!(matches!(&jobs[..], [Job::Load]));
        assert_eq!((app.rows().len(), app.loading), (2, true));
    }

    #[test]
    fn another_document_starts_with_its_first_page() {
        let mut app = app();
        app.page = 3;
        press(&mut app, KeyCode::Char('/'));
        letters(&mut app, "pap");
        assert_eq!((selected(&app), app.page), ("three".into(), 1));
        // The answer for a page of another document changes nothing.
        app.message(Message::Page("one".into(), 5, Err("Unknown page".into())));
        assert_eq!(app.page, 1);
        assert!(app.notice.is_none());
    }

    #[test]
    fn two_accepted_invoices_do_not_hide_each_other() {
        let mut app = app();
        app.accept("one".into(), false);
        app.accept("two".into(), false);
        app.message(Message::Accepted("one".into(), Err("Other IBAN".into())));
        assert_eq!(app.notice.as_ref().unwrap().0, "Acme: Other IBAN");
        assert!(matches!(&app.dialog, Some(Dialog::Transfer(id)) if id == "two"));
        app.message(Message::Accepted("two".into(), Ok(json!({"changed": 1}))));
        // A lost connection is not the end of the transfer.
        let jobs = app.message(Message::Transfer("two".into(), Err("No answer".into())));
        assert!(matches!(&jobs[..], [Job::Transfer(..)]));
        press(&mut app, KeyCode::Esc);
        let state = json!({"erps": [{"erp": "Odoo", "state": "stopped"}]});
        app.message(Message::Transfer("two".into(), Ok(Some(state))));
        assert_eq!(app.notice.as_ref().unwrap().0, "Water Works, Odoo: stopped");
    }

    #[test]
    fn a_text_that_is_read_later_brings_the_picture_back() {
        let mut app = app();
        let unread = json!({"status": "pending", "text": null});
        app.message(Message::Page(
            "one".into(),
            1,
            Err("Unknown source page".into()),
        ));
        app.message(Message::Text("one".into(), Ok(unread)));
        app.message(Message::Loaded(Ok((app.docs.clone(), Vec::new()))));
        let jobs = app.tick(Instant::now() + REST);
        assert!(matches!(&jobs[..], [Job::Text(id)] if id == "one"));
        app.message(Message::Text("one".into(), Ok(json!({"text": "Invoice"}))));
        assert!(!app.text_view());
    }

    #[test]
    fn a_short_failure_of_the_first_page_is_tried_once_per_load() {
        let mut app = app();
        app.message(Message::Page("one".into(), 1, Err("HTTP 500".into())));
        app.message(Message::Text("one".into(), Ok(json!({"text": "Invoice"}))));
        app.tick(Instant::now() + REST);
        app.message(Message::Loaded(Ok((app.docs.clone(), Vec::new()))));
        let jobs = app.tick(Instant::now() + REST);
        assert!(matches!(&jobs[..], [Job::Page(id, 1)] if id == "one"));
        // The text stays until the page is there, and another failure waits for the next load.
        assert!(app.text_view());
        app.message(Message::Page("one".into(), 1, Err("HTTP 500".into())));
        assert!(app.tick(Instant::now() + REST).is_empty());
    }

    #[test]
    fn quitting_waits_for_changes_but_not_for_opened_files() {
        let mut app = app();
        press(&mut app, KeyCode::Char('o'));
        assert_eq!((app.busy, app.opening), (0, 1));
        app.message(Message::Opened(Ok(())));
        assert_eq!(app.opening, 0);
        press(&mut app, KeyCode::Char('o'));
        press(&mut app, KeyCode::Char('i'));
        app.message(Message::Opened(Err("No viewer".into())));
        assert_eq!((app.busy, app.opening), (1, 0));
        press(&mut app, KeyCode::Char('q'));
        assert!(app.quit && app.busy == 1 && app.notice.is_some());
    }

    #[test]
    fn the_chart_has_only_earlier_invoices_of_the_vendor() {
        let app = app();
        assert_eq!(app.history(app.doc("one").unwrap()), [10.0, 20.0, 30.0]);
        assert!(app.history(app.doc("two").unwrap()).is_empty());
    }
}
