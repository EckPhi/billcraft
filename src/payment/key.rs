//! API keys that people enter for OCR providers. A key belongs to one organization, plugin and
//! address, and only the worker gets it.
use super::{key_place, plugin::KeyKind, plugin_of_place, Setup};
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

/// Checks an entered key and returns it without surrounding spaces.
pub fn check(kind: KeyKind, key: &str) -> Result<&str> {
    let key = key.trim();
    if kind == KeyKind::GoogleServiceAccount {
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
    plugin: &str,
    address: &str,
    key: &str,
) -> Result<()> {
    let place = ocr_place(org, key_place(plugin), address);
    let (secret, key_id) = vault.seal(&place, key)?;
    db.execute(
        "INSERT OR REPLACE INTO ocr_keys (org_id, provider, address, secret, key_id)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![org, key_place(plugin), address, secret, key_id],
    )?;
    Ok(())
}

pub fn remove(db: &Connection, org: &str, plugin: &str) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM ocr_keys WHERE org_id = ?1 AND provider = ?2",
        [org, key_place(plugin)],
    )?;
    Ok(())
}

pub fn saved(db: &Connection, org: &str, plugin: &str) -> rusqlite::Result<bool> {
    let query = "SELECT EXISTS (SELECT 1 FROM ocr_keys WHERE org_id = ?1 AND provider = ?2)";
    db.query_row(query, [org, key_place(plugin)], |row| row.get(0))
}

/// When the organization deletes its plugin.
pub fn remove_plugin(db: &Connection, org: &str, plugin: &str) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM ocr_keys WHERE org_id = ?1 AND provider = ?2",
        [org, key_place(plugin)],
    )?;
    Ok(())
}

pub fn remove_org(db: &Connection, org: &str) -> rusqlite::Result<()> {
    db.execute("DELETE FROM ocr_keys WHERE org_id = ?1", [org])?;
    Ok(())
}

/// Adds the saved key to the settings. While one is saved, BillCraft does not use the environment
/// variable, so it never sends a PDF with another account than the one the person entered.
pub fn load(db: &Connection, vault: &Vault, org: &str, setup: &mut Setup) -> Result<()> {
    let saved: Option<(String, String, Option<String>)> = db
        .query_row(
            "SELECT address, secret, key_id FROM ocr_keys WHERE org_id = ?1 AND provider = ?2",
            [org, key_place(&setup.settings.plugin)],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    setup.saved_key = match saved {
        None => SavedKey::None,
        Some((address, secret, key_id)) => {
            let place = ocr_place(org, key_place(&setup.settings.plugin), &address);
            let key = vault.open(&place, &secret, key_id.as_deref());
            match key.filter(|_| setup.address().as_ref() == Some(&address)) {
                Some(key) => SavedKey::Usable(key),
                None => SavedKey::Unusable,
            }
        }
    };
    Ok(())
}

/// For each plugin with a saved key, its address and whether it can be read.
pub fn overview(db: &Connection, vault: &Vault, org: &str) -> Result<BTreeMap<String, Value>> {
    let mut query =
        db.prepare("SELECT provider, address, secret, key_id FROM ocr_keys WHERE org_id = ?1")?;
    let rows = query.query_map([org], |row| {
        let (provider, address): (String, String) = (row.get(0)?, row.get(1)?);
        let (secret, key_id): (String, Option<String>) = (row.get(2)?, row.get(3)?);
        let place = ocr_place(org, &provider, &address);
        let plugin = plugin_of_place(&provider).to_owned();
        let readable = vault.open(&place, &secret, key_id.as_deref()).is_some();
        Ok((plugin, json!({"address": address, "readable": readable})))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

impl crate::store::Store {
    /// The OCR settings of an organization with its saved key.
    pub fn ocr_setup(&self, org: &str) -> Result<Option<Setup>> {
        self.read(|state| self.ocr_setup_in(state, org))
    }

    pub fn ocr_setup_in(&self, state: &State, org: &str) -> Result<Option<Setup>> {
        let Some(entry) = state.organizations.iter().find(|entry| entry.id == org) else {
            return Ok(None);
        };
        let mut setup = Setup::new(entry.payment_ocr.clone(), state.plugins.of(org));
        let db = self.db.lock().unwrap_or_else(|error| error.into_inner());
        load(&db, &state.secrets.vault, org, &mut setup)?;
        Ok(Some(setup))
    }

    /// Fails if the key was removed or replaced since the setup was loaded, or if its plugin was.
    /// The fingerprint of the settings does not show that, because it must not change with them.
    pub fn ocr_setup_unchanged(&self, org: &str, used: &Setup) -> Result<()> {
        self.read(|state| self.ocr_setup_unchanged_in(state, org, used))
    }

    pub fn ocr_setup_unchanged_in(&self, state: &State, org: &str, used: &Setup) -> Result<()> {
        let current = self.ocr_setup_in(state, org)?;
        ensure!(
            current.is_some_and(
                |current| current.saved_key == used.saved_key && current.plugin == used.plugin
            ),
            "The key or the plugin changed during the analysis. Start it again"
        );
        Ok(())
    }
}
