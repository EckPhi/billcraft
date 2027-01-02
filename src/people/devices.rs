//! Passkeys, codes from an authenticator app and recovery codes of the people.
use super::{matches, new_stamp, Person};
use crate::secrets::person_place;
use crate::store::Store;
use anyhow::{ensure, Context, Result};
use chrono::Utc;
use passkey_auth::{AuthSuccess, PasskeyCredential};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS person_passkeys (
        id TEXT PRIMARY KEY NOT NULL, person TEXT NOT NULL REFERENCES people(id),
        name TEXT NOT NULL, origin TEXT NOT NULL, credential TEXT NOT NULL,
        created_at TEXT NOT NULL, used_at TEXT
    );
    -- The secret of the authenticator app. A code counts once, so the last one is kept.
    CREATE TABLE IF NOT EXISTS person_codes (
        person TEXT PRIMARY KEY NOT NULL REFERENCES people(id),
        secret TEXT NOT NULL, key_id TEXT, last_step INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS person_recovery_codes (
        person TEXT NOT NULL REFERENCES people(id), code TEXT NOT NULL,
        PRIMARY KEY (person, code)
    );";

const TABLES: [&str; 3] = ["person_passkeys", "person_codes", "person_recovery_codes"];
const MAX_PASSKEYS: i64 = 20;
const RECOVERY_CODES: usize = 10;

/// How a person can sign in besides their password.
#[derive(Debug, Serialize)]
pub struct Devices {
    pub passkeys: Vec<Passkey>,
    /// Whether the password also needs a code.
    pub codes: bool,
    pub recovery_codes: i64,
}

#[derive(Debug, Serialize)]
pub struct Passkey {
    pub id: String,
    pub name: String,
    /// The address that it belongs to.
    pub origin: String,
    pub created_at: String,
    pub used_at: Option<String>,
}

/// The outcome of the second step.
pub enum Code {
    Right,
    Wrong,
    /// The encryption key of the secret is missing. Recovery codes still work.
    Unreadable,
}

/// A passkey with what it takes to check it.
pub struct SavedPasskey {
    pub person: String,
    pub origin: String,
    pub credential: PasskeyCredential,
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("Could not create a code"))?;
    Ok(bytes)
}

/// A new secret for an authenticator app.
pub fn new_secret() -> Result<String> {
    Ok(data_encoding::BASE32_NOPAD.encode(&random::<20>()?))
}

/// What a person types, without the dashes and spaces that make it readable.
fn plain(code: &str) -> String {
    let code = code.chars().filter(|c| c.is_ascii_alphanumeric());
    code.collect::<String>().to_uppercase()
}

/// The codes are long and random, so that a plain digest is enough.
fn digest(person: &str, code: &str) -> String {
    let digest = Sha256::digest(format!("{person}:{}", plain(code)));
    data_encoding::HEXLOWER.encode(&digest)
}

fn new_recovery_codes(db: &Connection, person: &str) -> Result<Vec<String>> {
    db.execute(
        "DELETE FROM person_recovery_codes WHERE person = ?1",
        [person],
    )?;
    let mut codes = vec![];
    for _ in 0..RECOVERY_CODES {
        // 80 bits in 16 characters.
        let code = data_encoding::BASE32_NOPAD.encode(&random::<10>()?);
        let parts = [&code[..4], &code[4..8], &code[8..12], &code[12..]];
        let code = parts.join("-");
        db.execute(
            "INSERT INTO person_recovery_codes (person, code) VALUES (?1, ?2)",
            [person, &digest(person, &code)],
        )?;
        codes.push(code);
    }
    Ok(codes)
}

/// Ends the sign-ins of a person. Returns the stamp of the next ones.
fn renew(db: &Connection, person: &str) -> Result<String> {
    let stamp = new_stamp();
    let sql = "UPDATE people SET stamp = ?2 WHERE id = ?1";
    let changed = db.execute(sql, [person, &stamp])?;
    ensure!(changed == 1, "This person no longer has access");
    Ok(stamp)
}

pub(super) fn needs_code(db: &Connection, person: &str) -> Result<bool> {
    let sql = "SELECT EXISTS (SELECT 1 FROM person_codes WHERE person = ?1)";
    Ok(db.query_row(sql, [person], |row| row.get(0))?)
}

/// Administrators with a passkey or codes, in the table `people`.
pub(super) const SECURED: &str = "role = 'admin' AND (id IN (SELECT person FROM person_passkeys)
    OR id IN (SELECT person FROM person_codes))";

fn has_secured(db: &Connection) -> Result<bool> {
    let sql = format!("SELECT EXISTS (SELECT 1 FROM people WHERE {SECURED})");
    Ok(db.query_row(&sql, [], |row| row.get(0))?)
}

/// For someone who only entered the server password. Checked where it is saved, because a request
/// can start long before its content arrives.
pub(super) fn nobody_secured(db: &Connection) -> Result<()> {
    ensure!(
        !has_secured(db)?,
        "There is an administrator now. Sign in with your own name"
    );
    Ok(())
}

fn is_secured(db: &Connection, person: &str) -> Result<bool> {
    let sql = format!("SELECT EXISTS (SELECT 1 FROM people WHERE id = ?1 AND {SECURED})");
    Ok(db.query_row(&sql, [person], |row| row.get(0))?)
}

/// In the same way for a browser that only used the password. Editors and readers may go on.
fn still_first(db: &Connection, person: &Person, first: bool) -> Result<()> {
    ensure!(
        !first || !is_secured(db, &person.id)?,
        "You already have a second step. Sign in with it"
    );
    Ok(())
}

pub(super) fn remove_all(db: &Connection, person: &str) -> Result<()> {
    for table in TABLES {
        let sql = format!("DELETE FROM {table} WHERE person = ?1");
        db.execute(&sql, [person])?;
    }
    Ok(())
}

impl Store {
    pub fn has_passkeys(&self) -> Result<bool> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let sql = "SELECT EXISTS (SELECT 1 FROM person_passkeys)";
        Ok(db.query_row(sql, [], |row| row.get(0))?)
    }

    /// Whether an administrator has a passkey or codes.
    pub fn has_secured_administrator(&self) -> Result<bool> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        has_secured(&db)
    }

    /// Whether this administrator has a passkey or codes.
    pub fn is_secured_administrator(&self, person: &str) -> Result<bool> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        is_secured(&db, person)
    }

    pub fn devices(&self, person: &str) -> Result<Devices> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let mut passkeys = db.prepare(
            "SELECT id, name, origin, created_at, used_at FROM person_passkeys
             WHERE person = ?1 ORDER BY created_at",
        )?;
        let passkeys = passkeys.query_map([person], |row| {
            Ok(Passkey {
                id: row.get(0)?,
                name: row.get(1)?,
                origin: row.get(2)?,
                created_at: row.get(3)?,
                used_at: row.get(4)?,
            })
        })?;
        let recovery = "SELECT count(*) FROM person_recovery_codes WHERE person = ?1";
        Ok(Devices {
            passkeys: passkeys.collect::<rusqlite::Result<_>>()?,
            codes: needs_code(&db, person)?,
            recovery_codes: db.query_row(recovery, [person], |row| row.get(0))?,
        })
    }

    /// For each person with a passkey or codes, the number of passkeys and whether they use codes.
    pub fn device_counts(&self) -> Result<BTreeMap<String, (i64, bool)>> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let mut found = db.prepare(
            "SELECT id, (SELECT count(*) FROM person_passkeys WHERE person = people.id),
                EXISTS (SELECT 1 FROM person_codes WHERE person = people.id) FROM people",
        )?;
        let found = found.query_map([], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?;
        Ok(found.collect::<rusqlite::Result<_>>()?)
    }

    /// Whether this is the person's password.
    pub fn is_password(&self, person: &str, password: &str) -> Result<bool> {
        let saved: Option<String> = {
            let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
            let sql = "SELECT password FROM people WHERE id = ?1";
            db.query_row(sql, [person], |row| row.get(0)).optional()?
        };
        Ok(saved.is_some_and(|saved| matches(password, &saved)))
    }

    /// Not if the person's sign-ins ended since they started this. With `first`, not if they are
    /// an administrator who has a second step by now.
    pub fn add_passkey(
        &self,
        person: &Person,
        first: bool,
        name: &str,
        origin: &str,
        credential: &PasskeyCredential,
    ) -> Result<()> {
        let name = name.trim();
        ensure!(
            !name.is_empty() && name.chars().count() <= 100 && !name.chars().any(char::is_control),
            "Enter a name (up to 100 characters)"
        );
        let mut db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let tx = db.transaction()?;
        still_first(&tx, person, first)?;
        let sql = "SELECT count(*) FROM person_passkeys WHERE person = ?1";
        let count: i64 = tx.query_row(sql, [&person.id], |row| row.get(0))?;
        ensure!(count < MAX_PASSKEYS, "Remove a passkey first");
        let added = tx.execute(
            "INSERT OR IGNORE INTO person_passkeys
                (id, person, name, origin, credential, created_at)
             SELECT ?1, id, ?3, ?4, ?5, ?6 FROM people WHERE id = ?2 AND stamp = ?7",
            params![
                credential.id.to_b64url(),
                person.id,
                name,
                origin,
                json!(credential).to_string(),
                Utc::now().to_rfc3339(),
                person.stamp
            ],
        )?;
        ensure!(added == 1, "This passkey cannot be added");
        tx.commit()?;
        Ok(())
    }

    /// Returns the stamp for later sign-ins, or None if there is no such passkey.
    pub fn remove_passkey(&self, person: &str, id: &str) -> Result<Option<String>> {
        let mut db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let tx = db.transaction()?;
        let sql = "DELETE FROM person_passkeys WHERE person = ?1 AND id = ?2";
        if tx.execute(sql, [person, id])? == 0 {
            return Ok(None);
        }
        let stamp = renew(&tx, person)?;
        tx.commit()?;
        Ok(Some(stamp))
    }

    pub fn passkey(&self, id: &str) -> Result<Option<SavedPasskey>> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let sql = "SELECT person, origin, credential FROM person_passkeys WHERE id = ?1";
        let columns = |row: &rusqlite::Row<'_>| Ok((row.get(0)?, row.get(1)?, row.get(2)?));
        let found: Option<(String, String, String)> =
            db.query_row(sql, [id], columns).optional()?;
        let Some((person, origin, credential)) = found else {
            return Ok(None);
        };
        Ok(Some(SavedPasskey {
            person,
            origin,
            credential: serde_json::from_str(&credential)?,
        }))
    }

    /// Records a sign-in with a passkey and returns its person. None if it was removed, or used
    /// again, in the meantime.
    pub fn passkey_used(&self, saved: SavedPasskey, used: &AuthSuccess) -> Result<Option<Person>> {
        let id = saved.credential.id.to_b64url();
        let before = json!(saved.credential).to_string();
        let mut credential = saved.credential;
        credential.counter = used.new_counter;
        credential.backup_eligible = Some(used.backup_eligible);
        credential.backup_state = Some(used.backup_state);
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let changed = db.execute(
            "UPDATE person_passkeys SET credential = ?3, used_at = ?4
             WHERE id = ?1 AND credential = ?2",
            params![
                id,
                before,
                json!(credential).to_string(),
                Utc::now().to_rfc3339()
            ],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        super::load(&db, "id", &saved.person)
    }

    /// From now on, the password also needs a code. Returns the recovery codes and the stamp for
    /// later sign-ins, or None if the code does not fit the secret. `first` as for a passkey.
    pub fn use_codes(
        &self,
        person: &Person,
        first: bool,
        secret: &str,
        code: &str,
    ) -> Result<Option<(Vec<String>, String)>> {
        let known = data_encoding::BASE32_NOPAD.decode(secret.as_bytes());
        ensure!(
            known.is_ok_and(|secret| secret.len() >= 20 && secret.len() <= 64),
            "Start again with a new secret"
        );
        let Some(step) = crate::totp::step(secret, &plain(code), 0) else {
            return Ok(None);
        };
        // State comes before database.
        let vault = self.read(|state| state.secrets.vault.clone());
        let (text, key) = vault.seal(&person_place(&person.id), secret)?;
        let mut db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let tx = db.transaction()?;
        still_first(&tx, person, first)?;
        let now = super::load(&tx, "id", &person.id)?;
        ensure!(
            now.is_some_and(|now| now.stamp == person.stamp),
            "Sign in again"
        );
        ensure!(
            !needs_code(&tx, &person.id)?,
            "Codes are already on. Turn them off first"
        );
        tx.execute(
            "INSERT INTO person_codes (person, secret, key_id, last_step) VALUES (?1, ?2, ?3, ?4)",
            params![person.id, text, key, step],
        )?;
        let codes = new_recovery_codes(&tx, &person.id)?;
        let stamp = renew(&tx, &person.id)?;
        tx.commit()?;
        Ok(Some((codes, stamp)))
    }

    /// Replaces the recovery codes of a person who uses codes.
    pub fn renew_recovery_codes(&self, person: &str) -> Result<Vec<String>> {
        let mut db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let tx = db.transaction()?;
        ensure!(needs_code(&tx, person)?, "Codes are off");
        let codes = new_recovery_codes(&tx, person)?;
        tx.commit()?;
        Ok(codes)
    }

    /// The password alone signs in again. Returns the stamp for later sign-ins.
    pub fn stop_codes(&self, person: &str) -> Result<String> {
        let mut db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let tx = db.transaction()?;
        for table in ["person_codes", "person_recovery_codes"] {
            let sql = format!("DELETE FROM {table} WHERE person = ?1");
            tx.execute(&sql, [person])?;
        }
        let stamp = renew(&tx, person)?;
        tx.commit()?;
        Ok(stamp)
    }

    /// Removes the passkeys and codes of a person who lost their device.
    pub fn remove_devices(&self, person: &str) -> Result<String> {
        let mut db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let tx = db.transaction()?;
        remove_all(&tx, person)?;
        let stamp = renew(&tx, person)?;
        tx.commit()?;
        Ok(stamp)
    }

    /// Uses up a code of the authenticator app or a recovery code, for a person whose password
    /// was right.
    pub fn use_code(&self, person: &Person, code: &str) -> Result<Code> {
        let used = self.accept_code(&person.id, code)?;
        // Not if the password changed during the check.
        let now = self.person(&person.id)?;
        Ok(match used {
            Code::Right if now.is_none_or(|now| now.stamp != person.stamp) => Code::Wrong,
            used => used,
        })
    }

    fn accept_code(&self, person: &str, code: &str) -> Result<Code> {
        let vault = self.read(|state| state.secrets.vault.clone());
        let code = plain(code);
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        if code.len() != 6 {
            let sql = "DELETE FROM person_recovery_codes WHERE person = ?1 AND code = ?2";
            let used = db.execute(sql, [person, &digest(person, &code)])? == 1;
            return Ok(if used { Code::Right } else { Code::Wrong });
        }
        let sql = "SELECT secret, key_id, last_step FROM person_codes WHERE person = ?1";
        let columns = |row: &rusqlite::Row<'_>| Ok((row.get(0)?, row.get(1)?, row.get(2)?));
        let saved: Option<(String, Option<String>, i64)> =
            db.query_row(sql, [person], columns).optional()?;
        let (secret, key, last) = saved.context("Codes were turned off. Sign in again")?;
        let Some(secret) = vault.open(&person_place(person), &secret, key.as_deref()) else {
            return Ok(Code::Unreadable);
        };
        let Some(step) = crate::totp::step(&secret, &code, last) else {
            return Ok(Code::Wrong);
        };
        let sql = "UPDATE person_codes SET last_step = ?2 WHERE person = ?1 AND last_step < ?2";
        let used = db.execute(sql, params![person, step])? == 1;
        Ok(if used { Code::Right } else { Code::Wrong })
    }
}
