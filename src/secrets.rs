//! Encryption of saved credentials. The memory holds them as entered. Everything that reaches the
//! database is encrypted with a key that is not in the data folder.
//!
//! Without a key, credentials are stored as they are. Once a key was used, BillCraft never stores
//! one unencrypted again, and it keeps values that it cannot decrypt until they are replaced.
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload},
    XChaCha20Poly1305, XNonce,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

pub const FILE_VARIABLE: &str = "BC_SECRET_KEY_FILE";
/// The only field of the JSON object that replaces an encrypted value.
const SEALED: &str = "$bc_sealed";
const NONCE: usize = 24;

struct Key {
    id: String,
    cipher: XChaCha20Poly1305,
}

impl Key {
    fn new(bytes: &[u8; 32]) -> Self {
        let mut hash = Sha256::new();
        hash.update(b"billcraft credential key id");
        hash.update(bytes);
        Self {
            id: crate::store::hex(&hash.finalize())[..16].into(),
            cipher: XChaCha20Poly1305::new(&(*bytes).into()),
        }
    }

    fn parse(line: &str) -> Result<Self> {
        ensure!(
            line.len() == 64 && line.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "A key must have 64 hexadecimal digits, as `openssl rand -hex 32` creates them"
        );
        let mut bytes = [0; 32];
        for (byte, pair) in bytes.iter_mut().zip(line.as_bytes().chunks(2)) {
            *byte = u8::from_str_radix(std::str::from_utf8(pair)?, 16)?;
        }
        Ok(Self::new(&bytes))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    File,
    Keychain,
}

impl Source {
    fn name(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Keychain => "keychain",
        }
    }
}

/// Where to look for the key when a data folder is opened.
pub enum Keys {
    /// Only in the environment. `window` is the desktop app, which may create a key in the
    /// system keychain. Other commands only use a key that the desktop app created.
    Environment { window: bool },
    /// The key of a data folder that is already open.
    Same(Arc<Vault>),
    #[cfg(test)]
    None,
}

/// The keys of an open data folder. The first one encrypts; the others only decrypt.
#[derive(Default)]
pub struct Vault {
    keys: Vec<Key>,
    source: Option<Source>,
    problem: Option<String>,
    /// The data folder was encrypted before, so nothing may be saved without a key.
    required: bool,
}

impl std::fmt::Debug for Vault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vault")
            .field("keys", &self.keys.len())
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

impl Vault {
    #[cfg(test)]
    pub fn from_lines(lines: &str) -> Result<Self> {
        Ok(Self {
            keys: parse_keys(lines)?,
            source: Some(Source::File),
            ..Default::default()
        })
    }

    fn current(&self) -> Option<&Key> {
        self.keys.first()
    }

    /// Why there is no key, although there should be one.
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// Whether credentials are encrypted when they are saved.
    pub fn encrypts(&self) -> bool {
        !self.keys.is_empty()
    }

    /// Encrypts a credential for one place. It cannot be decrypted for another one.
    /// The second value is the ID of the key, or `None` if this data folder has no encryption.
    pub fn seal(&self, place: &str, secret: &str) -> Result<(String, Option<String>)> {
        let Some(key) = self.current() else {
            ensure!(
                !self.required,
                "BillCraft cannot save credentials without its encryption key. {}",
                self.problem.as_deref().unwrap_or_default()
            );
            return Ok((secret.into(), None));
        };
        let mut nonce = [0; NONCE];
        getrandom::fill(&mut nonce).map_err(|_| anyhow::anyhow!("Could not encrypt"))?;
        let payload = Payload {
            msg: secret.as_bytes(),
            aad: place.as_bytes(),
        };
        let encrypted = key
            .cipher
            .encrypt(&XNonce::from(nonce), payload)
            .map_err(|_| anyhow::anyhow!("Could not encrypt"))?;
        let text = STANDARD.encode([nonce.as_slice(), &encrypted].concat());
        Ok((text, Some(key.id.clone())))
    }

    /// The credential, or `None` if its key is missing or it belongs to another place.
    pub fn open(&self, place: &str, text: &str, key: Option<&str>) -> Option<String> {
        let Some(id) = key else {
            return Some(text.into());
        };
        let key = self.keys.iter().find(|key| key.id == id)?;
        let data = STANDARD.decode(text).ok()?;
        let (nonce, encrypted) = data.split_at_checked(NONCE)?;
        let nonce: [u8; NONCE] = nonce.try_into().ok()?;
        let payload = Payload {
            msg: encrypted,
            aad: place.as_bytes(),
        };
        let secret = key.cipher.decrypt(&XNonce::from(nonce), payload).ok()?;
        String::from_utf8(secret).ok()
    }

    fn resolve(keys: Keys, dir: &Path, used: Option<Source>) -> Arc<Self> {
        let window = match keys {
            #[cfg(test)]
            Keys::None => {
                return Arc::new(Self {
                    required: used.is_some(),
                    ..Default::default()
                })
            }
            Keys::Same(vault) => return vault,
            Keys::Environment { window } => window,
        };
        let mut vault = Self::default();
        let file = std::env::var_os(FILE_VARIABLE).filter(|path| !path.is_empty());
        if let Some(path) = file {
            vault.source = Some(Source::File);
            match key_file(Path::new(&path), dir) {
                Ok(keys) => vault.keys = keys,
                Err(error) => vault.problem = Some(format!("{FILE_VARIABLE}: {error:#}.")),
            }
        } else if cfg!(feature = "desktop") && (window || used == Some(Source::Keychain)) {
            vault.source = Some(Source::Keychain);
            match keychain::key(window) {
                Ok(Some(key)) => vault.keys.push(key),
                Ok(None) => vault.problem = Some("The system keychain has no key.".into()),
                Err(error) => {
                    vault.problem = Some(format!("The system keychain is not available: {error}."))
                }
            }
        }
        vault.required = used.is_some() && vault.keys.is_empty();
        if vault.required && vault.problem.is_none() {
            vault.problem = Some(format!("{FILE_VARIABLE} is not set."));
        }
        Arc::new(vault)
    }
}

fn parse_keys(text: &str) -> Result<Vec<Key>> {
    let keys = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(Key::parse)
        .collect::<Result<Vec<_>>>()?;
    ensure!(!keys.is_empty(), "The file has no key");
    Ok(keys)
}

/// The current key is on the first line. Earlier ones can follow, so that a key can be changed.
fn key_file(path: &Path, dir: &Path) -> Result<Vec<Key>> {
    use std::io::Read;
    let path = path.canonicalize().context("Cannot read the file")?;
    if dir.canonicalize().is_ok_and(|dir| path.starts_with(dir)) {
        bail!("The file must not be in the data folder, because a copy of the folder would then contain the key");
    }
    let mut text = String::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(16 * 1024).read_to_string(&mut text))
        .context("Cannot read the file")?;
    parse_keys(&text)
}

#[cfg(feature = "desktop")]
mod keychain {
    use super::Key;
    use anyhow::{ensure, Result};

    /// The key in the keychain of the signed-in user, shared by all data folders.
    pub fn key(create: bool) -> Result<Option<Key>> {
        let entry = keyring::Entry::new("BillCraft", "Credential encryption key")?;
        match entry.get_password() {
            Ok(text) => return Key::parse(text.trim()).map(Some),
            Err(keyring::Error::NoEntry) if create => {}
            Err(keyring::Error::NoEntry) => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("Could not create a key"))?;
        let text = crate::store::hex(&bytes);
        entry.set_password(&text)?;
        // Never encrypt with a key that the keychain did not keep.
        ensure!(entry.get_password()? == text, "The key was not saved");
        Key::parse(&text).map(Some)
    }
}

#[cfg(not(feature = "desktop"))]
mod keychain {
    pub fn key(_create: bool) -> anyhow::Result<Option<super::Key>> {
        Ok(None)
    }
}

/// What the state needs to save its credentials. It is never serialized.
#[derive(Clone, Debug, Default)]
pub struct Secrets {
    pub vault: Arc<Vault>,
    /// Encrypted values without a usable key, by place. They stay until someone replaces them.
    unreadable: BTreeMap<String, Unreadable>,
    /// Something was stored unencrypted or with an earlier key.
    outdated: bool,
}

#[derive(Clone, Debug)]
struct Unreadable {
    label: String,
    value: Value,
}

/// A value in the saved state that is, or could be, a credential.
struct Slot {
    place: String,
    label: String,
    secret: bool,
}

/// An unambiguous name for where a credential is saved.
pub fn place(parts: &[&str]) -> String {
    json!(parts).to_string()
}

fn blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        Value::Array(items) => items.is_empty(),
        _ => false,
    }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

// Indexing a mutable value would add missing keys.
fn items<'a>(value: &'a mut Value, key: &str) -> impl Iterator<Item = &'a mut Value> {
    let list = value.get_mut(key).and_then(Value::as_array_mut);
    list.into_iter().flatten()
}

fn fields<'a>(
    value: &'a mut Value,
    key: &str,
) -> impl Iterator<Item = (&'a String, &'a mut Value)> {
    let map = value.get_mut(key).and_then(Value::as_object_mut);
    map.into_iter().flatten()
}

/// Settings of a destination that cannot contain a credential. Backups without credentials keep
/// only these.
pub fn public_destination_field(field: &str) -> bool {
    matches!(
        field,
        "directoryPath"
            | "patternMode"
            | "subPathPattern"
            | "filePattern"
            | "recipientEmail"
            | "subject"
            | "body"
            | "sendAllDocumentsInSingleEmail"
            | "defaultTaxRate"
            | "defaultCurrency"
    )
}

/// Visits the credentials in the JSON form of the state.
fn visit(state: &mut Value, mut action: impl FnMut(Slot, &mut Value) -> Result<()>) -> Result<()> {
    let schemas: BTreeMap<String, Value> = state["plugins"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|plugin| {
            let schema = plugin["definition"]["configSchema"].clone();
            (text(plugin, "id").to_owned(), schema)
        })
        .collect();
    if let Some(password) = state.pointer_mut("/settings/smtp/password") {
        let slot = Slot {
            place: place(&["smtp", "password"]),
            label: "Outgoing email (SMTP): password".into(),
            secret: true,
        };
        action(slot, password)?;
    }
    for integration in items(state, "integrations") {
        let (org, id) = (text(integration, "org_id"), text(integration, "id"));
        let (org, id) = (org.to_owned(), id.to_owned());
        let name = text(integration, "name").to_owned();
        let schema = schemas.get(text(integration, "plugin_id")).cloned();
        for (pointer, label) in [
            ("/credentials/password", "password"),
            ("/credentials/otp_secret", "one-time code secret"),
            ("/email/password", "mailbox password"),
        ] {
            if let Some(value) = integration.pointer_mut(pointer) {
                let slot = Slot {
                    place: place(&["integration", &org, &id, pointer]),
                    label: format!("{name}: {label}"),
                    secret: true,
                };
                action(slot, value)?;
            }
        }
        let config = fields(integration, "config");
        for (key, value) in config {
            let slot = Slot {
                place: place(&["integration", &org, &id, "config", key]),
                label: format!("{name}: {key}"),
                secret: schema
                    .as_ref()
                    .is_none_or(|schema| schema[key]["type"] == "password"),
            };
            action(slot, value)?;
        }
    }
    for destination in items(state, "destinations") {
        let (org, id) = (text(destination, "org_id"), text(destination, "id"));
        let (org, id) = (org.to_owned(), id.to_owned());
        let name = text(destination, "name").to_owned();
        let secret: Vec<String> =
            serde_json::from_value(destination["secret_fields"].clone()).unwrap_or_default();
        for (key, value) in fields(destination, "fields") {
            let slot = Slot {
                place: place(&["destination", &org, &id, key]),
                label: format!("{name}: {key}"),
                secret: secret.contains(key) || !public_destination_field(key),
            };
            action(slot, value)?;
        }
    }
    for (org, settings) in fields(state, "notifications") {
        if let Some(url) = settings.get_mut("url") {
            let slot = Slot {
                place: place(&["notifications", org, "url"]),
                label: "Notifications: webhook address".into(),
                secret: true,
            };
            action(slot, url)?;
        }
    }
    Ok(())
}

impl Secrets {
    /// Decrypts the credentials in the saved state. Those without a usable key become empty.
    pub fn open(vault: Arc<Vault>, state: &mut Value) -> Result<Self> {
        let mut unreadable = BTreeMap::new();
        let mut outdated = false;
        let current = vault.current().map(|key| key.id.clone());
        visit(state, |slot, value| {
            let sealed = value
                .as_object()
                .filter(|fields| fields.len() == 1)
                .and_then(|fields| fields.get(SEALED));
            let Some(sealed) = sealed else {
                outdated |= slot.secret && !blank(value);
                return Ok(());
            };
            let key = text(sealed, "key");
            let opened = vault
                .open(&slot.place, text(sealed, "data"), Some(key))
                .and_then(|text| serde_json::from_str(&text).ok());
            match opened {
                Some(opened) => {
                    outdated |= Some(key) != current.as_deref();
                    *value = opened;
                }
                None => {
                    let label = slot.label;
                    let sealed = std::mem::replace(value, json!(""));
                    let entry = Unreadable {
                        label,
                        value: sealed,
                    };
                    unreadable.insert(slot.place, entry);
                }
            }
            Ok(())
        })?;
        Ok(Self {
            vault,
            unreadable,
            outdated,
        })
    }

    /// Encrypts the credentials in a state that is about to be saved, and returns what the state
    /// needs once that succeeded.
    pub fn seal(&self, state: &mut Value) -> Result<Self> {
        let mut unreadable = BTreeMap::new();
        visit(state, |slot, value| {
            if blank(value) {
                if let Some(kept) = self.unreadable.get(&slot.place) {
                    *value = kept.value.clone();
                    unreadable.insert(slot.place, kept.clone());
                }
            } else if slot.secret {
                let text = serde_json::to_string(value)?;
                if let (data, Some(key)) = self.vault.seal(&slot.place, &text)? {
                    *value = json!({ SEALED: { "key": key, "data": data } });
                }
            }
            Ok(())
        })?;
        Ok(Self {
            vault: self.vault.clone(),
            unreadable,
            outdated: false,
        })
    }
}

const TABLES: &str = "
    -- One row once credentials are encrypted. `cleanup` is set until the earlier values are gone
    -- from the free space of the database and from the snapshot of the previous storage format.
    CREATE TABLE IF NOT EXISTS credential_key (
        id INTEGER PRIMARY KEY CHECK (id = 1), key_id TEXT NOT NULL,
        source TEXT NOT NULL, cleanup INTEGER NOT NULL
    );";

pub fn create_table(db: &Connection) -> Result<()> {
    Ok(db.execute_batch(TABLES)?)
}

pub fn migrate(db: &Connection) -> Result<()> {
    create_table(db)?;
    for table in ["supplier_credentials", "erp_credentials"] {
        let exists: bool = db.query_row(
            "SELECT count(*) > 0 FROM pragma_table_info(?1) WHERE name = 'key_id'",
            [table],
            |row| row.get(0),
        )?;
        if !exists {
            // Without a key ID, the credential is not encrypted.
            db.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN key_id TEXT;"))?;
        }
    }
    Ok(())
}

/// Finds the key for an open database.
pub fn unlock(db: &Connection, dir: &Path, keys: Keys) -> Result<Arc<Vault>> {
    let used: Option<String> = db
        .query_row("SELECT source FROM credential_key", [], |row| row.get(0))
        .optional()?;
    let used = used.map(|source| match source.as_str() {
        "keychain" => Source::Keychain,
        _ => Source::File,
    });
    Ok(Vault::resolve(keys, dir, used))
}

pub fn supplier_place(org: &str, plugin: &str, lookup: &str, reconcile: Option<&str>) -> String {
    json!(["supplier", org, plugin, lookup, reconcile]).to_string()
}

pub fn erp_place(connection: &str) -> String {
    place(&["erp", connection])
}

struct Row {
    table: &'static str,
    rowid: i64,
    place: String,
    label: String,
    secret: String,
    key: Option<String>,
}

/// The credentials outside the state.
fn rows(db: &Connection) -> Result<Vec<Row>> {
    let mut rows = db
        .prepare(
            "SELECT rowid, org_id, plugin_id, lookup, reconcile, secret, key_id
             FROM supplier_credentials",
        )?
        .query_map([], |row| {
            let plugin: String = row.get(2)?;
            let reconcile: Option<String> = row.get(4)?;
            Ok(Row {
                table: "supplier_credentials",
                rowid: row.get(0)?,
                place: supplier_place(
                    &row.get::<_, String>(1)?,
                    &plugin,
                    &row.get::<_, String>(3)?,
                    reconcile.as_deref(),
                ),
                label: plugin,
                secret: row.get(5)?,
                key: row.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let erp = db
        .prepare("SELECT rowid, connection_id, secret, key_id FROM erp_credentials")?
        .query_map([], |row| {
            Ok(Row {
                table: "erp_credentials",
                rowid: row.get(0)?,
                place: erp_place(&row.get::<_, String>(1)?),
                label: "ERP connection: credential".into(),
                secret: row.get(2)?,
                key: row.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.extend(erp);
    Ok(rows)
}

/// Encrypts everything that is stored unencrypted or with an earlier key, and removes the
/// earlier values. An interrupted cleanup continues on the next start.
pub fn secure(db: &mut Connection, dir: &Path, state: &mut crate::model::State) -> Result<()> {
    let vault = state.secrets.vault.clone();
    let (Some(current), Some(source)) = (vault.current(), vault.source) else {
        return Ok(());
    };
    let used: Option<(String, bool)> = db
        .query_row("SELECT key_id, cleanup FROM credential_key", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()?;
    let outdated: Vec<Row> = rows(db)?
        .into_iter()
        .filter(|row| row.key.as_ref() != Some(&current.id))
        .collect();
    let changed = state.secrets.outdated
        || used.as_ref().is_none_or(|(key, _)| *key != current.id)
        || outdated.iter().any(|row| {
            vault
                .open(&row.place, &row.secret, row.key.as_deref())
                .is_some()
        });
    if changed {
        let tx = db.transaction()?;
        crate::database::save_state(&tx, state)?;
        for row in &outdated {
            let Some(secret) = vault.open(&row.place, &row.secret, row.key.as_deref()) else {
                continue;
            };
            let (text, key) = vault.seal(&row.place, &secret)?;
            tx.execute(
                &format!(
                    "UPDATE {} SET secret = ?1, key_id = ?2 WHERE rowid = ?3",
                    row.table
                ),
                params![text, key, row.rowid],
            )?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO credential_key VALUES (1, ?1, ?2, 1)",
            [current.id.as_str(), source.name()],
        )?;
        tx.commit()?;
    }
    if changed || used.is_some_and(|(_, cleanup)| cleanup) {
        if let Err(error) = clean_up(db, dir) {
            eprintln!("Credentials are encrypted, but earlier copies could not be removed yet. BillCraft tries again on the next start: {error:#}");
        }
    }
    Ok(())
}

fn clean_up(db: &Connection, dir: &Path) -> Result<()> {
    redact_snapshot(&dir.join("state.json"))?;
    db.execute_batch("VACUUM;")?;
    let busy: bool = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
    ensure!(!busy, "The database is in use");
    db.execute("UPDATE credential_key SET cleanup = 0", [])?;
    Ok(())
}

/// Removes the credentials from the file that was imported into the database.
fn redact_snapshot(path: &Path) -> Result<()> {
    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let mut state: Value =
        serde_json::from_slice(&data).context("Could not read the credentials in state.json")?;
    let mut changed = false;
    visit(&mut state, |slot, value| {
        if slot.secret && !blank(value) {
            *value = json!("");
            changed = true;
        }
        Ok(())
    })?;
    if changed {
        let dir = path.parent().context("Invalid path")?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut file, &state)?;
        file.as_file().sync_all()?;
        file.persist(path)?;
    }
    Ok(())
}

/// How credentials are stored, for the settings page.
pub fn status(state: &crate::model::State, db: &Connection) -> Result<Value> {
    let vault = &state.secrets.vault;
    let mut unreadable: Vec<String> = state
        .secrets
        .unreadable
        .values()
        .map(|entry| entry.label.clone())
        .collect();
    for row in rows(db)? {
        if vault
            .open(&row.place, &row.secret, row.key.as_deref())
            .is_none()
        {
            let plugin = state.plugins.iter().find(|plugin| plugin.id == row.label);
            unreadable.push(plugin.map_or(row.label, |plugin| format!("{}: key", plugin.name)));
        }
    }
    Ok(json!({
        "status": if vault.encrypts() { "encrypted" } else if vault.required { "locked" } else { "unencrypted" },
        "source": vault.source.map(Source::name),
        "problem": vault.problem,
        "unreadable": unreadable,
    }))
}

/// Keeps passwords, keys and tokens of BillCraft out of the programs that it starts.
pub trait WithoutSecrets {
    fn without_secrets(&mut self) -> &mut Self;
}

fn own_variables() -> impl Iterator<Item = std::ffi::OsString> {
    std::env::vars_os().map(|(name, _)| name).filter(|name| {
        name.to_str()
            .is_some_and(|name| name.starts_with("BC_") || name.starts_with("BILLCRAFT_"))
    })
}

impl WithoutSecrets for tokio::process::Command {
    fn without_secrets(&mut self) -> &mut Self {
        for name in own_variables() {
            self.env_remove(name);
        }
        self
    }
}

#[cfg(feature = "desktop")]
impl WithoutSecrets for std::process::Command {
    fn without_secrets(&mut self) -> &mut Self {
        for name in own_variables() {
            self.env_remove(name);
        }
        self
    }
}

#[cfg(test)]
mod tests;
