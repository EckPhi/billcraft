use super::valid_file;
use anyhow::{bail, Context, Result};
use html5ever::tokenizer::{
    states::RawKind, BufferQueue, StartTag, Token, TokenSink, TokenSinkResult, Tokenizer,
};
use reqwest::Url;
use std::{cell::RefCell, collections::BTreeSet, time::Duration};

pub(super) fn directory_url(location: &str) -> Result<Url> {
    let mut url = Url::parse(location).context("Enter an HTTP(S) plugin directory URL")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        bail!("Enter an HTTP(S) plugin directory URL without credentials, query, or fragment");
    }
    if !url.path().ends_with('/') {
        url.path_segments_mut()
            .map_err(|_| anyhow::anyhow!("Invalid directory URL"))?
            .push("");
    }
    Ok(url)
}

pub(super) fn file_url(location: &str, file: &str) -> Result<Url> {
    if !valid_file(file) {
        bail!("Choose a plugin JSON or ZIP file from this source");
    }
    let mut url = directory_url(location)?;
    url.path_segments_mut()
        .map_err(|_| anyhow::anyhow!("Invalid directory URL"))?
        .pop_if_empty()
        .push(file);
    Ok(url)
}

pub(super) struct Directory {
    base: Url,
    client: reqwest::Client,
}

impl Directory {
    pub(super) fn new(location: &str) -> Result<Self> {
        Ok(Self {
            base: directory_url(location)?,
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(20))
                .connect_timeout(Duration::from_secs(10))
                .redirect(reqwest::redirect::Policy::limited(5))
                .user_agent("billcraft")
                .build()?,
        })
    }

    async fn get(&self, url: Url) -> Result<Vec<u8>> {
        let response = self
            .client
            .get(url)
            .send()
            .await
            .context("Plugin directory HTTP request failed")?
            .error_for_status()
            .context("Plugin directory returned an HTTP error")?;
        super::response_bytes(response)
            .await
            .context("Could not read the HTTP plugin source")
    }

    pub(super) async fn files(&self) -> Result<Vec<String>> {
        let bytes = self.get(self.base.clone()).await?;
        let input = BufferQueue::default();
        input.push_back(String::from_utf8_lossy(&bytes).as_ref().into());
        let tokenizer = Tokenizer::new(Links::default(), Default::default());
        let _ = tokenizer.feed(&input);
        tokenizer.end();
        let mut files = BTreeSet::new();
        for href in tokenizer.sink.0.into_inner() {
            let Ok(url) = self.base.join(&href) else {
                continue;
            };
            if url.origin() != self.base.origin()
                || url.query().is_some()
                || !url.username().is_empty()
                || url.password().is_some()
            {
                continue;
            }
            let Some(path) = url.path().strip_prefix(self.base.path()) else {
                continue;
            };
            let Ok(file) = percent_encoding::percent_decode_str(path).decode_utf8() else {
                continue;
            };
            if valid_file(&file) {
                files.insert(file.into_owned());
            }
        }
        Ok(files.into_iter().collect())
    }

    pub(super) async fn read(&self, file: &str) -> Result<Vec<u8>> {
        self.get(file_url(self.base.as_str(), file)?).await
    }
}

#[derive(Default)]
struct Links(RefCell<Vec<String>>);

impl TokenSink for Links {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        if let Token::TagToken(tag) = token {
            if tag.kind == StartTag {
                match tag.name.as_ref() {
                    "a" => {
                        if let Some(href) = tag
                            .attrs
                            .iter()
                            .find(|attr| attr.name.local == html5ever::local_name!("href"))
                        {
                            self.0.borrow_mut().push(href.value.to_string());
                        }
                    }
                    "script" => return TokenSinkResult::RawData(RawKind::ScriptData),
                    "style" | "xmp" | "iframe" | "noembed" | "noframes" => {
                        return TokenSinkResult::RawData(RawKind::Rawtext)
                    }
                    "textarea" | "title" => return TokenSinkResult::RawData(RawKind::Rcdata),
                    _ => {}
                }
            }
        }
        TokenSinkResult::Continue
    }
}
