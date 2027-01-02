//! Where people are signed in. Kept in the database, so that they stay signed in after a restart.
//! Like the people, backups leave them out.
use super::devices::SECURED;
use crate::store::Store;
use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};

/// `stay` is the choice "Stay signed in". Times are seconds since 1970.
pub const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS sign_ins (
        id TEXT PRIMARY KEY NOT NULL, digest TEXT UNIQUE NOT NULL,
        person TEXT REFERENCES people(id) ON DELETE CASCADE, stamp TEXT NOT NULL,
        second_step INTEGER NOT NULL, stay INTEGER NOT NULL,
        browser TEXT NOT NULL, system TEXT NOT NULL,
        created_at INTEGER NOT NULL, used_at INTEGER NOT NULL
    );";

const DAY: i64 = 24 * 60 * 60;
/// How long the browser keeps the cookie of someone who stays signed in. Everyone signs in again
/// after that.
pub const LONGEST: i64 = 365 * DAY;
/// A sign-in also ends when it is not used for a while. Without "Stay signed in", the browser
/// forgets it when it closes, and the server soon after.
const LASTS: &str = "(created_at > ?1 - CASE stay WHEN 1 THEN 365 ELSE 30 END * 86400
    AND used_at > ?1 - CASE stay WHEN 1 THEN 90 ELSE 1 END * 86400)";
/// Not every request has to write to the disk.
const NOTE_USE_AFTER: i64 = 10 * 60;

/// A new sign-in.
pub struct NewSignIn<'a> {
    /// The ID and stamp of the person. None if someone entered the server password, and has no
    /// sign-in of their own yet.
    pub person: Option<(&'a str, &'a str)>,
    /// Whether the person used a passkey or a code.
    pub second_step: bool,
    pub stay: bool,
    pub device: Device,
}

/// What the cookie of a request stands for.
pub struct SignedIn {
    pub person: Option<(String, String)>,
    /// Whether the person used a passkey or a code, or set one up since.
    pub second_step: bool,
}

/// What the person sees in the list of their devices.
#[derive(Debug, Serialize)]
pub struct Place {
    pub id: String,
    /// The one that asks for the list.
    pub current: bool,
    pub stay: bool,
    #[serde(flatten)]
    pub device: Device,
    pub created_at: DateTime<Utc>,
    pub used_at: DateTime<Utc>,
}

/// What a browser says about itself. Empty if it is not a known one.
#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Device {
    pub browser: String,
    pub system: String,
}

impl Device {
    /// The desktop app has the name of its web view in the header, so the page tells us.
    pub fn new(user_agent: &str, desktop_app: bool) -> Self {
        // Several names can appear, and the first of these is the real one.
        let first = |names: &[(&str, &str)]| {
            let found = names.iter().find(|(mark, _)| user_agent.contains(mark));
            found
                .map(|(_, name)| (*name).to_owned())
                .unwrap_or_default()
        };
        let browser = first(&[
            ("Edg", "Edge"),
            ("OPR/", "Opera"),
            ("SamsungBrowser", "Samsung Internet"),
            ("Firefox/", "Firefox"),
            ("FxiOS", "Firefox"),
            ("Chrome/", "Chrome"),
            ("CriOS", "Chrome"),
            ("Safari/", "Safari"),
        ]);
        let system = first(&[
            ("iPhone", "iPhone"),
            ("iPad", "iPad"),
            ("Android", "Android"),
            ("Windows", "Windows"),
            ("Macintosh", "macOS"),
            ("CrOS", "ChromeOS"),
            ("Linux", "Linux"),
        ]);
        let browser = match desktop_app {
            true => "BillCraft".into(),
            false => browser,
        };
        Self { browser, system }
    }
}

/// The token is long and random, so that a plain digest is enough. The database then contains
/// nothing that signs in.
fn digest(token: &str) -> String {
    data_encoding::HEXLOWER.encode(&Sha256::digest(token))
}

fn now() -> i64 {
    Utc::now().timestamp()
}

fn time(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<DateTime<Utc>> {
    Ok(DateTime::from_timestamp(row.get(column)?, 0).unwrap_or_default())
}

/// Removes what no longer signs in.
fn clean(db: &Connection) -> Result<()> {
    let sql = format!(
        "DELETE FROM sign_ins WHERE NOT {LASTS} OR (person IS NOT NULL
            AND stamp <> (SELECT stamp FROM people WHERE id = sign_ins.person))"
    );
    db.execute(&sql, [now()])?;
    Ok(())
}

impl Store {
    pub fn add_sign_in(&self, token: &str, new: &NewSignIn) -> Result<()> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        clean(&db)?;
        db.execute(
            "INSERT INTO sign_ins (id, digest, person, stamp, second_step, stay, browser, system,
                created_at, used_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
            params![
                uuid::Uuid::new_v4().to_string(),
                digest(token),
                new.person.map(|(id, _)| id),
                new.person.map_or("", |(_, stamp)| stamp),
                new.second_step,
                new.stay,
                new.device.browser,
                new.device.system,
                now(),
            ],
        )?;
        Ok(())
    }

    /// Compare the stamp with the person's current one. They are signed out if it differs.
    pub fn signed_in(&self, token: &str) -> Result<Option<SignedIn>> {
        let (digest, now) = (digest(token), now());
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let sql = format!(
            "SELECT person, stamp, second_step, used_at FROM sign_ins
             WHERE digest = ?2 AND {LASTS}"
        );
        let found = db
            .prepare_cached(&sql)?
            .query_row(params![now, digest], |row| {
                let person: Option<String> = row.get(0)?;
                let stamp = row.get(1)?;
                let signed_in = SignedIn {
                    person: person.map(|person| (person, stamp)),
                    second_step: row.get(2)?,
                };
                Ok((signed_in, row.get::<_, i64>(3)?))
            });
        let Some((found, used_at)) = found.optional()? else {
            return Ok(None);
        };
        if now - used_at >= NOTE_USE_AFTER {
            let sql = "UPDATE sign_ins SET used_at = ?2 WHERE digest = ?1";
            // A full disk must not sign anyone out.
            if let Err(error) = db.execute(sql, params![digest, now]) {
                eprintln!("Could not note the use of a sign-in: {error}");
            }
        }
        Ok(Some(found))
    }

    /// Someone who entered the server password goes on as this person.
    pub fn sign_in_becomes(&self, token: &str, person: &str, stamp: &str) -> Result<()> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let sql = "UPDATE sign_ins SET person = ?2, stamp = ?3 WHERE digest = ?1";
        db.execute(sql, [&digest(token), person, stamp])?;
        Ok(())
    }

    /// Keeps this sign-in after a change that ends the others of the person.
    pub fn keep_sign_in(&self, token: &str, person: &str, stamp: &str) -> Result<()> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let sql = "UPDATE sign_ins SET stamp = ?3 WHERE digest = ?1 AND person = ?2";
        db.execute(sql, [&digest(token), person, stamp])?;
        Ok(())
    }

    /// The person just proved that they have a passkey or codes.
    pub fn second_step_done(&self, token: &str, person: &str) -> Result<()> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let sql = "UPDATE sign_ins SET second_step = 1 WHERE digest = ?1 AND person = ?2";
        db.execute(sql, [&digest(token), person])?;
        Ok(())
    }

    pub fn sign_out(&self, token: &str) -> Result<()> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        db.execute("DELETE FROM sign_ins WHERE digest = ?1", [digest(token)])?;
        Ok(())
    }

    /// Where the person is signed in, this device first. `token` is the one of the request.
    pub fn sign_ins(&self, person: &str, token: &str) -> Result<Vec<Place>> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        clean(&db)?;
        // An administrator with a second step is no longer signed in where they only used the password.
        let mut found = db.prepare(&format!(
            "SELECT id, digest = ?2, stay, browser, system, created_at, used_at FROM sign_ins
             WHERE person = ?1 AND (second_step OR NOT EXISTS
                (SELECT 1 FROM people WHERE id = ?1 AND {SECURED}))
             ORDER BY digest = ?2 DESC, used_at DESC, created_at DESC"
        ))?;
        let found = found.query_map([person, &digest(token)], |row| {
            Ok(Place {
                id: row.get(0)?,
                current: row.get(1)?,
                stay: row.get(2)?,
                device: Device {
                    browser: row.get(3)?,
                    system: row.get(4)?,
                },
                created_at: time(row, 5)?,
                used_at: time(row, 6)?,
            })
        })?;
        Ok(found.collect::<rusqlite::Result<_>>()?)
    }

    /// Signs the person out on one device. False if they no longer were signed in there.
    pub fn end_sign_in(&self, person: &str, id: &str) -> Result<bool> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let sql = "DELETE FROM sign_ins WHERE person = ?1 AND id = ?2";
        Ok(db.execute(sql, [person, id])? > 0)
    }

    /// Signs the person out everywhere but on the device with this token.
    pub fn end_other_sign_ins(&self, person: &str, token: &str) -> Result<()> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let sql = "DELETE FROM sign_ins WHERE person = ?1 AND digest <> ?2";
        db.execute(sql, [person, &digest(token)])?;
        Ok(())
    }

    /// The server password can be another one after a restart, so nobody goes on with an old one.
    pub fn end_server_password_sign_ins(&self) -> Result<()> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        db.execute("DELETE FROM sign_ins WHERE person IS NULL", [])?;
        Ok(())
    }

    /// As if this many days had passed since the last use, and since the sign-in.
    #[cfg(test)]
    pub fn age_sign_ins(&self, unused_days: i64, days: i64) {
        let db = self.db.lock().unwrap();
        let sql = "UPDATE sign_ins SET used_at = ?1, created_at = ?2";
        let now = now();
        db.execute(sql, [now - unused_days * DAY, now - days * DAY])
            .unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::Device;

    #[test]
    fn devices_have_the_name_of_their_browser_and_system() {
        let mac = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko)";
        for (agent, app, browser, system) in [
            (format!("{mac} Version/18.1 Safari/605.1.15"), false, "Safari", "macOS"),
            (mac.to_owned(), true, "BillCraft", "macOS"),
            ("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0".into(), false, "Edge", "Windows"),
            ("Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36".into(), false, "Chrome", "Android"),
            ("Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1".into(), false, "Safari", "iPhone"),
            ("curl/8.5.0".into(), false, "", ""),
        ] {
            let expected = Device { browser: browser.into(), system: system.into() };
            assert_eq!(Device::new(&agent, app), expected, "{agent}");
        }
    }
}
