//! Sends the requests of OCR plugins. Only this module sees the PDF and the key together, and no
//! error contains any part of an answer or an address.
use super::{
    layout, mistral_template,
    plugin::{self, Answer, Installed, KeyKind, Pending, Plugin},
    provider, transport, Analysis, Setup,
};
use anyhow::{bail, ensure, Context, Result};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{Client, StatusCode, Url};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

/// How long to wait before asking for a result, unless the provider says something else.
const DELAY: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 1000 });

pub(super) type Permit<'a> = &'a (dyn Fn() -> Result<()> + Sync);
pub(super) type Submit<'a> = &'a (dyn Fn(u32) -> Result<()> + Sync);

pub(super) struct OcrRequest<'a> {
    pub pdf: &'a [u8],
    pub pages: u32,
    pub setup: &'a Setup,
    /// The address of a result that was not ready when BillCraft stopped.
    pub resume: Option<&'a str>,
    /// Saves such an address. An empty one means that there is no result to wait for.
    pub persist: &'a (dyn Fn(&str) -> Result<()> + Sync),
    /// Checks right before something is sent that it is still allowed.
    pub permit: Permit<'a>,
    /// Counts the pages right before the PDF is sent.
    pub submit: Submit<'a>,
}

pub(super) async fn extract(request: OcrRequest<'_>) -> Result<Analysis> {
    let OcrRequest {
        pdf, pages, setup, ..
    } = request;
    (request.permit)()?;
    setup.validate()?;
    ensure!(
        (1..=20).contains(&pages) && pdf.len() <= 20 << 20,
        "Payment OCR supports PDFs up to 20 pages and 20 MiB"
    );
    let installed: &Installed = setup.installed()?;
    let settings = &setup.settings;
    installed
        .definition
        .check_document(settings, pages, pdf.len())?;
    if installed.definition.local {
        return super::local::recognize(pdf, pages, setup).await;
    }
    let name = installed.definition.name.as_str();
    let key = setup.key();
    ensure!(
        key.is_some() || !setup.needs_key(),
        "The key for {name} is missing or not allowed for its address"
    );
    let address = setup.address().context("The provider has no address")?;

    // The plugin runs before BillCraft counts the pages, so its failure costs nothing.
    let values = Arc::new(setup.values());
    let fields = settings.template.clone();
    let (loaded, given) = (installed.clone(), values.clone());
    let (plugin, prepared) = tokio::task::spawn_blocking(move || -> Result<_> {
        let plugin = loaded.load()?;
        let wanted = mistral_template::wanted(fields.as_deref());
        let prepared = plugin.prepare(pages, &given, &wanted)?;
        Ok((Arc::new(plugin), prepared))
    })
    .await??;
    let headers = authorize(installed, key).await?;
    let client = Sender {
        client: transport::client()?,
        name,
        address: &address,
        headers,
    };
    let read = |response: Value| {
        let (plugin, values) = (plugin.clone(), values.clone());
        async move { read(plugin, values, response).await }
    };

    let reading = if let Some(saved) = request.resume {
        let Some(operation) = &prepared.operation else {
            (request.persist)("")?;
            bail!("{name} cannot continue the earlier analysis. Start it again");
        };
        let url = client.operation(operation, saved)?;
        client.wait(url, DELAY, &request, read).await?
    } else {
        if let Some(check) = &prepared.check {
            (request.permit)()?;
            client.check(check).await?;
        }
        let mut builder = client
            .client
            .post(client.url(&prepared.path)?)
            .headers(client.headers.clone());
        if let Some(mut body) = prepared.body {
            plugin::insert_pdf(&mut body, pdf)?;
            builder = builder.json(&body);
        } else {
            let part = reqwest::multipart::Part::bytes(pdf.to_vec())
                .file_name("document.pdf")
                .mime_str("application/pdf")?;
            let file = prepared.file.unwrap_or_default();
            let mut form = reqwest::multipart::Form::new().part(file, part);
            for (name, value) in prepared.form {
                form = form.text(name, value);
            }
            builder = builder.multipart(form);
        }
        let upload = builder
            .build()
            .with_context(|| format!("Could not prepare the {name} request"))?;
        // Encoding a PDF takes a moment, so these checks come right before it is sent.
        (request.permit)()?;
        (request.submit)(pages)?;
        let response = client.client.execute(upload).await.map_err(|_| {
            anyhow::anyhow!(
                "{name} request outcome unknown; retry manually to avoid duplicate charges"
            )
        })?;
        if let Some(operation) = &prepared.operation {
            transport::check_key(response.status(), name)?;
            ensure!(
                response.status() == StatusCode::ACCEPTED,
                "{name} returned HTTP {}; verify credentials, quota and configuration before retrying",
                response.status().as_u16()
            );
            let location = response
                .headers()
                .get(&operation.header)
                .and_then(|value| value.to_str().ok());
            let location = location.with_context(|| {
                format!(
                    "{name} did not say where the result will be; it may have accepted the request"
                )
            })?;
            let url = client.operation(operation, location)?;
            (request.persist)(url.as_str())?;
            let delay = retry_after(response.headers());
            client.wait(url, delay, &request, read).await?
        } else {
            match read(transport::json(response, name).await?).await? {
                Answer::Reading(reading) => reading,
                Answer::Failed(message) => bail!("{name}: {message}"),
                Answer::Pending => bail!("{name} returned no result"),
            }
        }
    };
    if reading.fields.is_none() {
        return layout::interpret(reading, pages);
    }
    let mut analysis = provider::interpret(&reading, pages)?;
    mistral_template::apply_annotations(&reading, &mut analysis, settings.template.as_deref());
    Ok(analysis)
}

async fn read(plugin: Arc<Plugin>, settings: Arc<Value>, response: Value) -> Result<Answer> {
    tokio::task::spawn_blocking(move || plugin.read(&settings, &response)).await?
}

async fn authorize(plugin: &Installed, key: Option<String>) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    let Some(key) = key else {
        return Ok(headers);
    };
    let kind = plugin.definition.key.as_ref();
    let kind = kind.context("This plugin does not use a key")?;
    let (name, value) = match kind.kind {
        KeyKind::Header => (HeaderName::from_bytes(kind.name.as_bytes())?, key),
        KeyKind::Bearer => (reqwest::header::AUTHORIZATION, format!("Bearer {key}")),
        KeyKind::GoogleServiceAccount => {
            let token = super::google::token(key).await?;
            (reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
        }
    };
    let mut value =
        HeaderValue::from_str(&value).map_err(|_| anyhow::anyhow!("Enter a valid API key"))?;
    value.set_sensitive(true);
    headers.insert(name, value);
    Ok(headers)
}

struct Sender<'a> {
    client: Client,
    name: &'a str,
    /// The approved address.
    address: &'a str,
    headers: HeaderMap,
}

impl Sender<'_> {
    /// A path of the plugin at the approved address, as BillCraft requests it.
    fn url(&self, path: &str) -> Result<Url> {
        let address = Url::parse(self.address).context("Invalid OCR address")?;
        let url = Url::parse(&format!("{}{path}", self.address));
        let url = url.context("Invalid OCR address")?;
        ensure!(
            (path.is_empty() || path.starts_with('/'))
                && url.origin() == address.origin()
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none(),
            "{} prepared an invalid address",
            self.name
        );
        routed(url)
    }

    /// The address of a result. The provider chooses it, but the key goes there.
    fn operation(&self, operation: &Pending, location: &str) -> Result<Url> {
        let address = Url::parse(self.address).context("Invalid OCR address")?;
        let url = Url::parse(location).ok().filter(|url| {
            location.len() <= 2048
                && operation.path.starts_with('/')
                && operation.path.ends_with('/')
                && url.origin() == address.origin()
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none()
                && url.path().starts_with(&operation.path)
                && url.path().len() > operation.path.len()
                && url.query().is_none_or(|query| query == operation.query)
        });
        url.with_context(|| {
            format!(
                "The address of the result does not match the address of {}",
                self.name
            )
        })
    }

    async fn check(&self, check: &plugin::Check) -> Result<()> {
        let request = self.client.get(self.url(&check.path)?);
        let response = request.headers(self.headers.clone()).send().await;
        let response = response
            .map_err(|_| anyhow::anyhow!("Could not check the settings of {}", self.name))?;
        let value = transport::json(response, self.name).await?;
        let expected = check
            .expect
            .iter()
            .all(|(name, expected)| value[name] == *expected);
        ensure!(expected, "{}", plugin::printable(&check.message));
        Ok(())
    }

    /// Asks for the result until it is ready.
    async fn wait<F: std::future::Future<Output = Result<Answer>>>(
        &self,
        url: Url,
        mut delay: Duration,
        request: &OcrRequest<'_>,
        read: impl Fn(Value) -> F,
    ) -> Result<plugin::Reading> {
        let name = self.name;
        for _ in 0..60 {
            tokio::time::sleep(delay).await;
            (request.permit)()?;
            let response = self.client.get(routed(url.clone())?);
            let response = response.headers(self.headers.clone()).send().await;
            let response = response.map_err(|_| {
                anyhow::anyhow!("Could not ask {name} for the result. Retry to ask again")
            })?;
            if matches!(response.status(), StatusCode::NOT_FOUND | StatusCode::GONE) {
                (request.persist)("")?;
                bail!("{name} no longer has the result. The next retry sends the PDF again, which can cost money");
            }
            delay = retry_after(response.headers());
            match read(transport::json(response, name).await?).await? {
                Answer::Reading(reading) => return Ok(reading),
                Answer::Pending => {}
                Answer::Failed(message) => {
                    (request.persist)("")?;
                    bail!("{name}: {message}");
                }
            }
        }
        bail!("{name} did not finish in time. Retry to ask for the result again")
    }
}

/// Builds for package tests send everything to local services.
fn routed(url: Url) -> Result<Url> {
    #[cfg(feature = "package-test")]
    let url = crate::test_endpoints::redirect(url)?;
    Ok(url)
}

fn retry_after(headers: &HeaderMap) -> Duration {
    headers
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .map_or(DELAY, |seconds| Duration::from_secs(seconds.clamp(1, 240)))
}
