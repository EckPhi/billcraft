use super::*;
use crate::model::EmailSettings;
use crate::runner::App;
use crate::store::Store;
use base64::Engine;
use mail_parser::MessageParser;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const PDF: &[u8] = b"%PDF-1.7 invoice";

/// One part of an email: the type, a name, other headers and the content.
type Part<'a> = (&'a str, &'a str, &'a str, &'a [u8]);

fn mail(headers: &str, parts: &[Part]) -> Vec<u8> {
    let mut mail = format!(
        "From: Shop <billing@shop.example>\r\nDate: Tue, 01 Dec 2026 10:00:00 +0000\r\n{headers}\r\n\
         MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=B\r\n\r\n"
    );
    for (kind, name, extra, content) in parts {
        let content = base64::engine::general_purpose::STANDARD.encode(content);
        let name = match *name {
            "" => String::new(),
            name => format!("Content-Disposition: attachment; filename=\"{name}\"\r\n"),
        };
        mail += &format!("--B\r\nContent-Type: {kind}\r\n{name}{extra}Content-Transfer-Encoding: base64\r\n\r\n{content}\r\n");
    }
    (mail + "--B--\r\n").into_bytes()
}

fn text(content: &str) -> Part<'_> {
    ("text/plain; charset=utf-8", "", "", content.as_bytes())
}

fn html(content: &str) -> Part<'_> {
    ("text/html; charset=utf-8", "", "", content.as_bytes())
}

fn image(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(width, height)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

struct World {
    app: Arc<App>,
    id: String,
    _directory: tempfile::TempDir,
}

/// A mailbox. The server refuses to return the emails in `broken`.
#[derive(Clone, Default)]
struct Mailbox {
    mails: BTreeMap<u32, (String, Vec<u8>)>,
    broken: Vec<u32>,
    /// `SELECT` fails.
    closed: bool,
    /// A `SEARCH` with these words fails.
    busy: Option<&'static str>,
}

impl Mailbox {
    fn with(mut self, uid: u32, date: &str, mail: Vec<u8>) -> Self {
        self.mails.insert(uid, (date.into(), mail));
        self
    }

    /// Answers like a mail server and returns the commands.
    async fn serve(self, stream: tokio::io::DuplexStream) -> Vec<String> {
        let (read, mut write) = tokio::io::split(stream);
        let mut lines = BufReader::new(read).lines();
        let mut commands = Vec::new();
        write.write_all(b"* OK ready\r\n").await.unwrap();
        while let Ok(Some(line)) = lines.next_line().await {
            let (tag, command) = line.split_once(' ').unwrap();
            commands.push(command.to_string());
            let mut out: Vec<u8> = Vec::new();
            let mut state = "OK";
            let words: Vec<&str> = command.split(' ').collect();
            if command.starts_with("SELECT") {
                if self.closed {
                    write
                        .write_all(format!("{tag} NO closed\r\n").as_bytes())
                        .await
                        .unwrap();
                    continue;
                }
                out.extend(b"* 9 EXISTS\r\n* OK [UIDVALIDITY 1] ok\r\n");
            } else if command.starts_with("UID SEARCH")
                && self.busy.is_some_and(|words| command.contains(words))
            {
                state = "NO [UNAVAILABLE]";
            } else if command.starts_with("UID SEARCH") {
                let since = chrono::NaiveDate::parse_from_str(words[3], "%d-%b-%Y").unwrap();
                let since = since.to_string();
                out.extend(b"* SEARCH");
                for (uid, _) in self.mails.iter().filter(|(_, (date, _))| *date >= since) {
                    out.extend(format!(" {uid}").bytes());
                }
                out.extend(b"\r\n");
            } else if command.starts_with("UID FETCH") {
                for uid in words[2].split(',').map(|uid| uid.parse::<u32>().unwrap()) {
                    let mail = &self.mails[&uid].1;
                    if command.contains("BODYSTRUCTURE") {
                        let parts = structure(mail);
                        out.extend(format!("* {uid} FETCH (UID {uid} BODYSTRUCTURE ({parts} \"MIXED\" NIL NIL NIL NIL))\r\n").bytes());
                        continue;
                    }
                    if self.broken.contains(&uid) {
                        state = "NO";
                        continue;
                    }
                    let (origin, body) = match command.contains("<0.32768>") {
                        true => ("<0>", &mail[..mail.len().min(32768)]),
                        false => ("", &mail[..]),
                    };
                    out.extend(
                        format!(
                            "* {uid} FETCH (UID {uid} BODY[]{origin} {{{}}}\r\n",
                            body.len()
                        )
                        .bytes(),
                    );
                    out.extend(body);
                    out.extend(b")\r\n");
                }
            }
            out.extend(format!("{tag} {state} done\r\n").bytes());
            write.write_all(&out).await.unwrap();
        }
        commands
    }
}

fn structure(mail: &[u8]) -> String {
    let mail = MessageParser::default().parse(mail).unwrap();
    let parts = mail.parts.iter().skip(1).map(|part| {
        let kind = part.content_type().unwrap();
        let (main, sub) = (kind.ctype(), kind.subtype().unwrap());
        let name = part.attachment_name().unwrap_or("none");
        // Real servers send the name as it was written.
        let encoded = "=?utf-8?B?UmVjaG51bmcgZsO8ci5wZGY=?=";
        let name = if name == "Rechnung für.pdf" { encoded } else { name };
        let lines = if main == "text" { " 1" } else { "" };
        format!("(\"{main}\" \"{sub}\" (\"NAME\" \"{name}\") NIL NIL \"BASE64\" 900{lines} NIL NIL NIL NIL)")
    });
    parts.collect()
}

impl World {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(directory.path()).unwrap());
        let org = store.org("").id;
        let integration: Integration = serde_json::from_value(json!({
            "id": "mail", "org_id": org, "kind": "email", "name": "Mail",
            "created_at": "2026-12-01T00:00:00Z"
        }))
        .unwrap();
        store.update(|state| state.integrations.push(integration));
        let (app, _jobs) = App::new(store, true);
        Self {
            app,
            id: "mail".into(),
            _directory: directory,
        }
    }

    fn integration(&self) -> Integration {
        let find = |state: &crate::model::State| {
            let mut all = state.integrations.iter();
            all.find(|integration| integration.id == self.id).cloned()
        };
        self.app.store.read(find).unwrap()
    }

    /// Runs the integration once. Returns the found and new invoices and the commands.
    async fn run(&self, mailbox: &Mailbox) -> ((usize, usize), Vec<String>) {
        let (result, commands) = self.try_run(mailbox).await;
        (result.unwrap(), commands)
    }

    async fn try_run(&self, mailbox: &Mailbox) -> (anyhow::Result<(usize, usize)>, Vec<String>) {
        let settings: EmailSettings = serde_json::from_value(json!({
            "imap_server": "mail.example", "imap_port": 993, "username": "me", "password": "x",
            "start_date": "2026-12-01"
        }))
        .unwrap();
        let integration = self.integration();
        let servers = std::sync::Mutex::new(Vec::new());
        let connect = || {
            let (client, server) = tokio::io::duplex(1 << 20);
            let server = tokio::spawn(mailbox.clone().serve(server));
            servers.lock().unwrap().push(server);
            std::future::ready(Ok(client))
        };
        let result = crate::email::read_all(connect, &self.app, &integration, &settings, "run");
        let result = tokio::time::timeout(std::time::Duration::from_secs(20), result);
        let result = result.await.unwrap();
        let mut commands = Vec::new();
        for server in servers.into_inner().unwrap() {
            commands.extend(server.await.unwrap());
        }
        (result, commands)
    }

    fn missed(&self) -> Vec<MissedMail> {
        self.app.store.read(|state| state.missed_mails.clone())
    }

    fn documents(&self) -> usize {
        self.app.store.read(|state| state.documents.len())
    }

    async fn ask(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        use tower::ServiceExt;
        let request = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let router = crate::web::router(self.app.clone());
        let response = router.oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await;
        (
            status,
            serde_json::from_slice(&bytes.unwrap()).unwrap_or_default(),
        )
    }
}

fn check(headers: &str, parts: &[Part]) -> Option<Reason> {
    let raw = mail(headers, parts);
    let message = MessageParser::default().parse(&raw).unwrap();
    points_to_invoice(&message).then(|| reason(&message))
}

#[test]
fn words_that_only_end_like_an_invoice_do_not_count() {
    for subject in [
        "Ihre Rechnung 12",
        "Stromrechnung Dezember",
        "Jahresabrechnung 2026",
        "E-Rechnung",
        "Your invoice",
        "Rechnungsnr. 7",
        "Rechnung_12.jpg",
        "Your receipt from Shop",
    ] {
        assert!(names_invoice(subject), "{subject}");
    }
    for subject in [
        "Neue Berechnung der Miete",
        "Gehaltsabrechnung",
        "Hochrechnung",
        "Hallo",
    ] {
        assert!(!names_invoice(subject), "{subject}");
    }
}

#[test]
fn a_mail_without_a_file_says_why_it_is_listed() {
    let hello = text("Hello");
    let link = html("<p>Hello</p><a href=\"https://shop.example/d/7\">Rechnung herunterladen</a>");
    assert_eq!(check("Subject: Rechnung 7", &[hello]), Some(Reason::Text));
    assert_eq!(check("Subject: Your order", &[link]), Some(Reason::Link));
    let zip = ("application/zip", "docs.zip", "", b"PK".as_slice());
    assert_eq!(
        check("Subject: Rechnung 7", &[hello, zip]),
        Some(Reason::File {
            name: "docs.zip".into()
        })
    );
    // An answer quotes the invoice, and a newsletter only uses the word.
    let newsletter = "List-Unsubscribe: <https://shop.example/u>\r\nSubject:";
    let tips = text("Five tips for your next invoice. Read more about writing a Rechnung.");
    assert_eq!(check("Subject: AW: Rechnung 7", &[hello]), None);
    assert_eq!(
        check(&format!("{newsletter} The perfect invoice"), &[tips]),
        None
    );
    assert_eq!(check("Subject: Hello", &[tips]), None);
    let ready = text("Ihre Rechnung steht im Kundenportal bereit.");
    assert_eq!(
        check(&format!("{newsletter} Neues"), &[ready]),
        Some(Reason::Text)
    );
}

#[tokio::test]
async fn a_photo_is_saved_as_a_scan_without_the_logo() {
    let (photo, logo, large) = (image(900, 1200), image(200, 80), image(1000, 700));
    let page = html("<p>Rechnung</p><img src=\"cid:sign\">");
    let raw = mail(
        "Subject: Rechnung 7\r\nMessage-ID: <7@shop>",
        &[
            page,
            ("image/png", "photo.png", "", &photo),
            ("image/png", "logo.png", "", &logo),
            ("image/png", "banner.png", "Content-ID: <sign>\r\n", &large),
        ],
    );
    let holiday = mail(
        "Subject: Holiday",
        &[text("Hi"), ("image/png", "beach.png", "", &photo)],
    );
    let world = World::new();
    let mailbox = Mailbox::default()
        .with(1, "2026-12-02", raw)
        .with(2, "2026-12-02", holiday);
    let ((found, new), commands) = world.run(&mailbox).await;
    assert_eq!((found, new), (1, 1));
    assert!(world.missed().is_empty());
    let full = commands
        .iter()
        .filter(|line| line.ends_with("BODY.PEEK[])"));
    assert_eq!(full.count(), 1, "the holiday photo is not loaded");
    assert_eq!(world.run(&mailbox).await.0, (0, 0));
}

#[tokio::test]
async fn a_mail_that_was_not_returned_is_read_by_the_next_run() {
    let pdf = |id: &str| {
        let content = [PDF, id.as_bytes()].concat();
        mail(
            &format!("Subject: Rechnung\r\nMessage-ID: <{id}>"),
            &[("application/pdf", "a.pdf", "", &content)],
        )
    };
    let world = World::new();
    let mut mailbox = Mailbox::default()
        .with(1, "2026-12-02", pdf("one"))
        .with(2, "2026-12-02", pdf("two"))
        .with(3, "2026-12-02", pdf("three"))
        .with(4, "2026-12-02", mail("Subject: Hi", &[text("Hi")]));
    mailbox.broken = vec![2];
    assert_eq!(world.run(&mailbox).await.0, (2, 2));
    assert_eq!(world.integration().processed.len(), 3);
    mailbox.broken.clear();
    assert_eq!(world.run(&mailbox).await.0, (1, 1));
    assert_eq!(world.integration().processed.len(), 4);
}

#[tokio::test]
async fn emails_can_be_read_again_from_a_date() {
    let world = World::new();
    let pdf = |id: &str| {
        let content = [PDF, id.as_bytes()].concat();
        mail(
            "Subject: Rechnung",
            &[("application/pdf", "a.pdf", "", &content)],
        )
    };
    let link = mail(
        "Subject: Rechnung 9\r\nMessage-ID: <9@shop>",
        &[text("https://shop.example/rechnung/9")],
    );
    let mailbox = Mailbox::default()
        .with(1, "2026-11-02", pdf("before the start date"))
        .with(2, "2026-12-02", pdf("two"))
        .with(3, "2026-12-20", link);
    assert_eq!(world.run(&mailbox).await.0, (1, 1));
    let missed = world.missed();
    assert_eq!((missed.len(), &missed[0].reason), (1, &Reason::Link));

    let (_, listed) = world.ask("GET", "/api/missed-mails", Value::Null).await;
    assert_eq!(listed[0]["subject"], "Rechnung 9");
    assert_eq!(listed[0]["reason"]["kind"], "link");
    let dismiss = format!("/api/missed-mails/{}/dismiss", missed[0].id);
    assert_eq!(world.ask("POST", &dismiss, json!({})).await.0, 200);
    let (_, listed) = world.ask("GET", "/api/missed-mails", Value::Null).await;
    assert_eq!(listed, json!([]));

    let again = "/api/integrations/mail/read-again";
    let (status, _) = world
        .ask("POST", again, json!({"since": "yesterday"}))
        .await;
    assert_eq!(status, 400);
    let since = json!({"since": "2026-11-01"});
    assert_eq!(world.ask("POST", again, since).await.0, 200);
    // Nothing is saved twice, and a dismissed email stays dismissed.
    assert_eq!(world.run(&mailbox).await.0, (2, 1));
    assert_eq!(world.documents(), 2);
    assert!(world.missed()[0].dismissed && world.missed().len() == 1);
    assert!(world.integration().read_again.is_none());
    assert_eq!(world.run(&mailbox).await.0, (0, 0));
}

fn pdf(name: &str, id: &str) -> Vec<u8> {
    let content = [PDF, id.as_bytes()].concat();
    mail(
        &format!("Subject: Hallo\r\nMessage-ID: <{id}>"),
        &[("application/pdf", name, "", &content)],
    )
}

/// Some servers send such a name as it is, and the parser can't read the answer.
#[tokio::test]
async fn an_answer_that_can_not_be_read_does_not_block_the_mailbox() {
    let world = World::new();
    let mailbox = Mailbox::default()
        .with(1, "2026-12-02", pdf("a.pdf", "one"))
        .with(2, "2026-12-02", pdf("für.pdf", "two"))
        .with(3, "2026-12-02", pdf("c.pdf", "three"));
    let (result, commands) = world.run(&mailbox).await;
    assert_eq!(result, (3, 3));
    assert_eq!(world.integration().processed.len(), 3);
    let logins = commands.iter().filter(|line| line.starts_with("LOGIN"));
    assert_eq!(logins.count(), 2);
    assert_eq!(world.run(&mailbox).await.0, (0, 0));
}

#[tokio::test]
async fn reading_again_repeats_only_what_was_not_read() {
    let world = World::new();
    let mut mailbox = Mailbox::default()
        .with(1, "2026-11-02", pdf("a.pdf", "one"))
        .with(2, "2026-11-03", pdf("b.pdf", "two"))
        .with(3, "2026-12-02", pdf("c.pdf", "three"));
    assert_eq!(world.run(&mailbox).await.0, (1, 1));
    let since = json!({"since": "2026-11-01"});
    let path = "/api/integrations/mail/read-again";
    assert_eq!(world.ask("POST", path, since).await.0, 200);
    // A mailbox that does not open is read again once it does.
    mailbox.closed = true;
    assert_eq!(world.run(&mailbox).await.0, (0, 0));
    mailbox.closed = false;
    mailbox.broken = vec![2, 3];
    assert_eq!(world.run(&mailbox).await.0, (1, 1));
    // A document that a person deletes for good does not come back.
    let purge = |state: &mut crate::model::State| state.documents.clear();
    world.app.store.update_documents(purge).unwrap();
    assert_eq!(world.run(&mailbox).await.0, (0, 0));
    mailbox.broken = vec![3];
    assert_eq!(world.run(&mailbox).await.0, (1, 1));
    // One that is gone from the mailbox is given up.
    mailbox.mails.remove(&3);
    world.run(&mailbox).await;
    assert!(world.integration().read_again.is_none());
}

#[tokio::test]
async fn a_file_after_a_large_logo_is_found() {
    // Random pixels, so that the logo is larger than the preview.
    let mut seed = 1u32;
    let logo = image::RgbImage::from_fn(200, 200, |_, _| {
        image::Rgb([0; 3].map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 24) as u8
        }))
    });
    let mut bytes = std::io::Cursor::new(Vec::new());
    logo.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    let logo = bytes.into_inner();
    assert!(logo.len() > 40_000);
    let photo = image(900, 1200);
    let after = |id: &str, kind: &str, name: &str, content: &[u8]| {
        let logo = ("image/png", "logo.png", "Content-ID: <l>\r\n", &logo[..]);
        let page = html("Hallo <img src=\"cid:l\">");
        mail(
            &format!("Subject: Hallo\r\nMessage-ID: <{id}>"),
            &[page, logo, (kind, name, "", content)],
        )
    };
    let world = World::new();
    let mailbox = Mailbox::default()
        .with(
            1,
            "2026-12-02",
            after("1", "image/png", "Rechnung.png", &photo),
        )
        .with(
            2,
            "2026-12-02",
            after("2", "application/zip", "Rechnung.zip", b"PK"),
        )
        // "Rechnung für.pdf"
        .with(
            3,
            "2026-12-02",
            after(
                "3",
                "application/octet-stream",
                "=?utf-8?B?UmVjaG51bmcgZsO8ci5wZGY=?=",
                PDF,
            ),
        )
        .with(4, "2026-12-02", after("4", "image/png", "team.png", &photo));
    let (result, commands) = world.run(&mailbox).await;
    assert_eq!(result, (2, 2));
    let missed = world.missed();
    assert_eq!(missed.len(), 1);
    assert_eq!(
        missed[0].reason,
        Reason::File {
            name: "Rechnung.zip".into()
        }
    );
    let full = commands
        .iter()
        .filter(|line| line.ends_with("BODY.PEEK[])"));
    assert_eq!(full.count(), 3, "The team photo is not loaded");
}

#[tokio::test]
async fn an_invoice_that_could_not_be_saved_is_tried_again() {
    let world = World::new();
    let mailbox = Mailbox::default().with(1, "2026-12-02", pdf("a.pdf", "one"));
    let folder = world.app.store.dir.join("documents");
    std::fs::remove_dir_all(&folder).unwrap();
    let (result, _) = world.try_run(&mailbox).await;
    let error = result.unwrap_err().to_string();
    assert!(error.contains("could not be saved"), "{error}");
    assert!(world.integration().processed.is_empty());
    std::fs::create_dir(&folder).unwrap();
    assert_eq!(world.run(&mailbox).await.0, (1, 1));
}

#[tokio::test]
async fn a_search_that_fails_is_no_empty_mailbox() {
    let world = World::new();
    let mut mailbox = Mailbox::default().with(1, "2026-11-02", pdf("a.pdf", "one"));
    let since = json!({"since": "2026-11-01"});
    let path = "/api/integrations/mail/read-again";
    assert_eq!(world.ask("POST", path, since).await.0, 200);
    mailbox.busy = Some("SINCE");
    let (result, _) = world.try_run(&mailbox).await;
    assert!(result.unwrap_err().to_string().contains("INBOX"));
    // New emails do not wait for the older ones.
    mailbox.busy = Some("Nov");
    let mut mailbox = mailbox.with(2, "2026-12-02", pdf("b.pdf", "two"));
    assert!(world.try_run(&mailbox).await.0.is_err());
    assert_eq!(world.documents(), 1);
    mailbox.busy = None;
    // Both are read again, and only the older one is new.
    assert_eq!(world.run(&mailbox).await.0, (2, 1));
}
