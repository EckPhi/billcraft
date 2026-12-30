//! API keys that people enter for OCR providers. A key belongs to one organization, provider and
//! address, and only the worker gets it.
use super::{Provider, Settings};
use crate::model::State;
use crate::secrets::{ocr_place, Vault};
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS ocr_keys (
        org_id TEXT NOT NULL, provider TEXT NOT NULL, address TEXT NOT NULL,
        secret TEXT NOT NULL, key_id TEXT, PRIMARY KEY (org_id, provider)
    );";

/// The saved key of the chosen provider. It is looked up when it is needed and never stored in
/// the settings.
#[derive(Clone, Default, PartialEq)]
pub enum SavedKey {
    #[default]
    None,
    Usable(String),
    /// It was entered for another address, or its encryption key is missing.
    Unusable,
}

impl std::fmt::Debug for SavedKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::None => "None",
            Self::Usable(_) => "Usable",
            Self::Unusable => "Unusable",
        })
    }
}

impl Provider {
    pub fn id(self) -> &'static str {
        match self {
            Self::Mistral => "mistral",
            Self::Azure => "azure",
            Self::Google => "google",
            Self::Docling => "docling",
        }
    }
}

/// Checks an entered key and returns it without surrounding spaces.
pub fn check(provider: Provider, key: &str) -> Result<&str> {
    let key = key.trim();
    if provider == Provider::Google {
        // A key from the environment can be a path, but nobody may choose a file of the server here.
        ensure!(
            key.starts_with('{'),
            "Enter the content of the Google service-account JSON file"
        );
        let account = super::google::credentials_json(key)?;
        gcp_auth::CustomServiceAccount::from_json(&account)
            .map_err(|_| anyhow::anyhow!("The private key in the JSON file is not valid"))?;
    } else {
        ensure!(
            !key.is_empty() && key.len() <= 4096 && key.bytes().all(|byte| byte.is_ascii_graphic()),
            "Enter a valid API key"
        );
    }
    Ok(key)
}

pub fn save(
    db: &Connection,
    vault: &Vault,
    org: &str,
    provider: Provider,
    address: &str,
    key: &str,
) -> Result<()> {
    let place = ocr_place(org, provider.id(), address);
    let (secret, key_id) = vault.seal(&place, key)?;
    db.execute(
        "INSERT OR REPLACE INTO ocr_keys (org_id, provider, address, secret, key_id)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![org, provider.id(), address, secret, key_id],
    )?;
    Ok(())
}

pub fn remove(db: &Connection, org: &str, provider: Provider) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM ocr_keys WHERE org_id = ?1 AND provider = ?2",
        [org, provider.id()],
    )?;
    Ok(())
}

pub fn remove_org(db: &Connection, org: &str) -> rusqlite::Result<()> {
    db.execute("DELETE FROM ocr_keys WHERE org_id = ?1", [org])?;
    Ok(())
}

/// Adds the saved key to the settings. While one is saved, BillCraft does not use the environment
/// variable, so it never sends a PDF with another account than the one the person entered.
pub fn load(db: &Connection, vault: &Vault, org: &str, settings: &mut Settings) -> Result<()> {
    let saved: Option<(String, String, Option<String>)> = db
        .query_row(
            "SELECT address, secret, key_id FROM ocr_keys WHERE org_id = ?1 AND provider = ?2",
            [org, settings.provider.id()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    settings.saved_key = match saved {
        None => SavedKey::None,
        Some((address, secret, key_id)) => {
            let place = ocr_place(org, settings.provider.id(), &address);
            let key = vault.open(&place, &secret, key_id.as_deref());
            match key.filter(|_| settings.address().as_ref() == Some(&address)) {
                Some(key) => SavedKey::Usable(key),
                None => SavedKey::Unusable,
            }
        }
    };
    Ok(())
}

/// For each provider with a saved key, its address and whether it can be read.
pub fn overview(db: &Connection, vault: &Vault, org: &str) -> Result<BTreeMap<String, Value>> {
    let mut query =
        db.prepare("SELECT provider, address, secret, key_id FROM ocr_keys WHERE org_id = ?1")?;
    let rows = query.query_map([org], |row| {
        let (provider, address): (String, String) = (row.get(0)?, row.get(1)?);
        let (secret, key_id): (String, Option<String>) = (row.get(2)?, row.get(3)?);
        let place = ocr_place(org, &provider, &address);
        let readable = vault.open(&place, &secret, key_id.as_deref()).is_some();
        Ok((provider, json!({"address": address, "readable": readable})))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

impl crate::store::Store {
    /// The OCR settings of an organization with its saved key.
    pub fn ocr_settings(&self, org: &str) -> Result<Option<Settings>> {
        self.read(|state| self.ocr_settings_in(state, org))
    }

    pub fn ocr_settings_in(&self, state: &State, org: &str) -> Result<Option<Settings>> {
        let Some(entry) = state.organizations.iter().find(|entry| entry.id == org) else {
            return Ok(None);
        };
        let mut settings = entry.payment_ocr.clone();
        let db = self.db.lock().unwrap_or_else(|error| error.into_inner());
        load(&db, &state.secrets.vault, org, &mut settings)?;
        Ok(Some(settings))
    }

    /// Fails if the key was removed or replaced since the settings were loaded. The fingerprint
    /// of the settings does not show that, because it must not change with the key.
    pub fn ocr_key_unchanged(&self, org: &str, used: &Settings) -> Result<()> {
        self.read(|state| self.ocr_key_unchanged_in(state, org, used))
    }

    pub fn ocr_key_unchanged_in(&self, state: &State, org: &str, used: &Settings) -> Result<()> {
        let current = self.ocr_settings_in(state, org)?;
        ensure!(
            current.is_some_and(|current| current.saved_key == used.saved_key),
            "The key changed during the analysis. Start it again"
        );
        Ok(())
    }
}
