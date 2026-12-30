//! Sends a notification to a chat or push service such as ntfy or Slack. Mercurio knows what each
//! service expects. BillCraft makes the requests itself, so it knows whether one may have arrived.
use crate::export::runtime::Failure;
use crate::model::FailureCode;
use anyhow::{anyhow, ensure, Result};
use mercurio::transport::{
    AsyncTransport, BoxFuture, FileOp, FileOutput, Method, Request, Response,
};
use mercurio::{Asset, Error, Target};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const MAX_ADDRESS: usize = 4096;
const MAX_RESPONSE: usize = 256 * 1024;
/// In bytes. An ntfy server turns a message of more than 4096 into a file, or refuses it.
const MAX_NTFY: usize = 3500;
/// In bytes of JSON. Mercurio sends a file if the whole request has more than 8000. The rest is
/// for the title and for the address, which can be in the request twice.
const MAX_NTFY_JSON: usize = 5000;
/// In characters.
const MAX_NTFY_TITLE: usize = 200;
const MAX_NTFY_ADDRESS: usize = 600;
/// For all requests of one message. A service can need several.
const TOTAL: Duration = Duration::from_secs(90);

/// How the service calls itself.
fn name(service: &mercurio::service::ServiceDef) -> &'static str {
    match service.id {
        "homeassistant" => "Home Assistant",
        "signalapi" => "Signal",
        "workflows" => "Microsoft Teams",
        _ => service.name,
    }
}

/// The names of the services in this build.
pub(crate) fn names() -> Vec<&'static str> {
    let mut names: Vec<_> = mercurio::services().iter().map(|def| name(def)).collect();
    names.sort_unstable_by_key(|name| name.to_lowercase());
    names
}

/// Reads an address such as `ntfy://topic`. No error contains it.
pub(super) fn target(address: &str) -> Result<Target> {
    ensure!(!address.is_empty(), "Enter the address of the service");
    ensure!(
        address.len() <= MAX_ADDRESS && !address.chars().any(char::is_control),
        "The address of the service is not valid"
    );
    let query = address.split_once('?').map_or("", |(_, query)| query);
    let has = |name: &str| {
        let mut parts = query.split(['&', ';', '?']);
        parts.any(|part| is_option(part.split('=').next().unwrap_or_default(), name))
    };
    // Mercurio would also repeat a message that may have arrived.
    ensure!(
        !has("retry"),
        "Remove \"retry\" from the address. BillCraft sends a message again by itself"
    );
    let mut full = address.to_owned();
    if !has("overflow") {
        // Services refuse a message that is too long. The numbers are at its start.
        full.push(if address.contains('?') { '&' } else { '?' });
        full.push_str("overflow=truncate");
    }
    ensure!(
        address.len() <= MAX_NTFY_ADDRESS || !is_ntfy(&full),
        "The address of the service is too long"
    );
    // The reasons that Mercurio gives can contain parts of the address.
    mercurio::parse(&full).map_err(|error| match error {
        Error::Config { service, .. } => {
            anyhow!("The address for {service} is not complete or not valid")
        }
        _ => anyhow!(
            "BillCraft does not know this address. It supports {}",
            names().join(", ")
        ),
    })
}

fn is_ntfy(address: &str) -> bool {
    mercurio::parse(address).is_ok_and(|target| target.service().id == "ntfy")
}

/// Cuts a message to what ntfy shows as text.
fn short(text: &str) -> String {
    let (mut bytes, mut json) = (0, 0);
    let end = text.char_indices().find(|(_, letter)| {
        bytes += letter.len_utf8();
        json += match letter {
            '"' | '\\' | '\n' => 2,
            letter if letter.is_control() => 6,
            letter => letter.len_utf8(),
        };
        bytes > MAX_NTFY || json > MAX_NTFY_JSON
    });
    match end {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.into(),
    }
}

/// Whether Mercurio could read this name of an option as the given one.
fn is_option(part: &str, name: &str) -> bool {
    let mut part = part.replace('+', " ");
    // Some services decode it more than once.
    for _ in 0..3 {
        part = percent_encoding::percent_decode_str(&part)
            .decode_utf8_lossy()
            .into_owned();
    }
    part.trim().eq_ignore_ascii_case(name)
}

/// What went wrong. This is saved in the history, so it never has text of the service or the
/// address, which can contain a secret.
fn describe(name: &str, error: &Error) -> String {
    match error.root() {
        Error::Http { status, .. } | Error::RateLimited { status, .. } => {
            format!("{name} answered with status {status}")
        }
        Error::Transport(_) => format!("Could not connect to {name}"),
        Error::Unconfirmed(_) => format!("{name} did not answer"),
        Error::Service(_) => {
            format!("{name} did not accept the message. Check the address and its permissions")
        }
        _ => format!("The address for {name} does not work with BillCraft"),
    }
}

fn code(error: &Error) -> FailureCode {
    match error.root() {
        Error::Transport(_) => FailureCode::ServiceUnavailable,
        Error::Http { status, .. } | Error::RateLimited { status, .. } => match status {
            401 | 403 => FailureCode::AuthenticationFailed,
            429 => FailureCode::RateLimited,
            408 | 500..=599 => FailureCode::ServiceUnavailable,
            _ => FailureCode::PermanentFailure,
        },
        Error::Unconfirmed(_) => FailureCode::PartialDelivery,
        Error::Service(_) => FailureCode::PermanentFailure,
        _ => FailureCode::InvalidConfiguration,
    }
}

pub(super) async fn send(address: &str, subject: &str, text: &str) -> Result<()> {
    let target = target(address).map_err(Failure::with_code(FailureCode::InvalidConfiguration))?;
    let asset = Asset {
        app_id: "BillCraft".into(),
        app_desc: "BillCraft".into(),
        app_url: "https://github.com/EckPhi/billcraft".into(),
        http_redirects: false,
        image_url_mask: None,
        image_url_logo: None,
        interpret_emojis: Some(false),
        ..Asset::default()
    };
    // The name of a vendor must not call everybody in a channel, as "@everyone" does.
    let quiet = |text: &str| text.replace('@', "@\u{200b}");
    let mut text = quiet(text);
    let mut title = quiet(subject);
    if target.service().id == "ntfy" {
        text = short(&text);
        title = title.chars().take(MAX_NTFY_TITLE).collect();
    }
    let message = mercurio::Message::new(text)
        .title(title)
        .format(mercurio::NotifyFormat::Text);
    let web = Web::default();
    let sent = tokio::time::timeout(TOTAL, target.send_async(&message, &web, &asset)).await;
    let uncertain = web.accepted.load(Ordering::SeqCst);
    // Some services were signed in to for this message.
    let _ = tokio::time::timeout(TOTAL, target.close_async(&web, &asset)).await;
    let name = name(target.service());
    let Ok(delivery) = sent else {
        let text = format!("{name} did not answer in time");
        return Err(Failure::new(FailureCode::PartialDelivery, text).into());
    };
    if delivery.is_success() {
        return Ok(());
    }
    let codes: Vec<_> = delivery.errors().map(code).collect();
    let code = match codes.first() {
        // With several recipients, one of them can have the message already.
        _ if uncertain => FailureCode::PartialDelivery,
        Some(first) => *first,
        None => FailureCode::PermanentFailure,
    };
    let mut errors: Vec<_> = delivery
        .errors()
        .map(|error| describe(name, error))
        .collect();
    errors.dedup();
    Err(Failure::new(code, errors.join(". ")).into())
}

/// Allows web requests only: no other connections, no files and no programs.
#[derive(Default)]
struct Web {
    /// A service took a request that can have delivered the message, or did not say.
    accepted: AtomicBool,
}

impl Web {
    async fn request(&self, request: &Request) -> mercurio::Result<Response> {
        let reading = matches!(request.method, Method::Get | Method::Head);
        let url = crate::export::package::http_url(&request.url)
            .map_err(|_| Error::Message("the web address is not valid".into()))?;
        // Mercurio creates a Matrix account if the sign-in fails.
        if url.path().contains("/_matrix/") && url.path().ends_with("/register") {
            return Err(Error::Unsupported("BillCraft creates no accounts".into()));
        }
        #[cfg(feature = "package-test")]
        let url = crate::test_endpoints::redirect(url).map_err(Error::transport)?;
        let method = reqwest::Method::from_bytes(request.method.as_str().as_bytes());
        let method = method.map_err(Error::transport)?;
        let mut builder = reqwest::Client::builder()
            .referer(false)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(30))
            .user_agent("BillCraft");
        #[cfg(feature = "package-test")]
        {
            builder = builder.no_proxy();
        }
        if !request.verify_tls {
            // Only with `verify=no` in the address, for a server with its own certificate.
            builder = builder.danger_accept_invalid_certs(true);
        }
        let mut sending = builder
            .build()
            .map_err(Error::transport)?
            .request(method, url)
            .body(request.body.clone());
        for (name, value) in &request.headers {
            sending = sending.header(name, value);
        }
        let mut response = sending.send().await.map_err(|error| {
            // The address can contain a secret.
            let error = error.without_url();
            if error.is_builder() || error.is_connect() || reading {
                return Error::transport(error);
            }
            self.accepted.store(true, Ordering::SeqCst);
            Error::unconfirmed(error)
        })?;
        let status = response.status().as_u16();
        // A service can fail after it did its work, and a gateway after it passed the message on.
        if !reading && matches!(status, 200..=299 | 500 | 502 | 504 | 524) {
            self.accepted.store(true, Ordering::SeqCst);
        }
        let headers = response.headers().iter().filter_map(|(name, value)| {
            Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned()))
        });
        let mut answer = Response::new(status, Vec::new());
        answer.headers = headers.collect();
        while let Ok(Some(chunk)) = response.chunk().await {
            let left = MAX_RESPONSE - answer.body.len();
            answer
                .body
                .extend_from_slice(&chunk[..chunk.len().min(left)]);
            if answer.body.len() == MAX_RESPONSE {
                break;
            }
        }
        Ok(answer)
    }
}

impl AsyncTransport for Web {
    fn http<'a>(&'a self, request: &'a Request) -> BoxFuture<'a, mercurio::Result<Response>> {
        Box::pin(self.request(request))
    }

    fn file<'a>(&'a self, _: &'a FileOp) -> BoxFuture<'a, mercurio::Result<FileOutput>> {
        let error = Error::Unsupported("BillCraft reads no files for a notification".into());
        Box::pin(std::future::ready(Err(error)))
    }

    fn sleep(&self, time: Duration) -> BoxFuture<'_, ()> {
        Box::pin(tokio::time::sleep(time))
    }
}

#[cfg(test)]
mod tests;
