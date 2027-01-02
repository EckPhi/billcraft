//! People who sign in with their own name and password, and what they may do.
//! Backups leave them out, like API credentials.
use crate::store::Store;
use anyhow::{ensure, Context, Result};
use argon2::password_hash::phc::PasswordHash;
use argon2::{Argon2, PasswordHasher, PasswordVerifier};
use chrono::Utc;
use rusqlite::types::Type;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

pub mod devices;
pub mod sign_ins;

pub const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS people (
        id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL, sign_in_name TEXT UNIQUE NOT NULL,
        role TEXT NOT NULL, all_organizations INTEGER NOT NULL, password TEXT NOT NULL,
        stamp TEXT NOT NULL, created_at TEXT NOT NULL, language TEXT NOT NULL DEFAULT '',
        guide TEXT NOT NULL DEFAULT ''
    );
    CREATE TABLE IF NOT EXISTS person_organizations (
        person TEXT NOT NULL REFERENCES people(id), org TEXT NOT NULL,
        PRIMARY KEY (person, org)
    );";

/// Rights to settings that an administrator can give an editor. Administrators have all of them,
/// and readers none. The same names are scopes of keys.
pub const RIGHTS: &[&str] = &[
    "tags:change",
    "rules:change",
    "mappings:read",
    "mappings:change",
    "organizations:read",
    "organizations:change",
    "integrations:read",
    "integrations:change",
    "plugins:read",
    "plugins:change",
    "plugins:approve",
];

/// The levels of a right. Each includes the ones before it.
const LEVELS: &[&str] = &["read", "change", "approve"];

/// Adds what the first version of the table did not have.
pub fn migrate(db: &Connection) -> Result<()> {
    for (column, default) in [("rights", "[]"), ("guide", "")] {
        let exists: bool = db.query_row(
            "SELECT count(*) > 0 FROM pragma_table_info('people') WHERE name = ?1",
            [column],
            |row| row.get(0),
        )?;
        if !exists {
            db.execute_batch(&format!(
                "ALTER TABLE people ADD COLUMN {column} TEXT NOT NULL DEFAULT '{default}';"
            ))?;
            if column == "guide" {
                // They know BillCraft already, so they get what is new and not the welcome guide.
                db.execute("UPDATE people SET guide = '2.16.0'", [])?;
            }
        }
    }
    Ok(())
}

const MIN_PASSWORD: usize = 10;
const MAX_PASSWORD: usize = 1000;

/// Each role may do everything that the one before it may do.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Reader,
    Editor,
    Admin,
}

impl Role {
    fn name(self) -> &'static str {
        match self {
            Role::Reader => "reader",
            Role::Editor => "editor",
            Role::Admin => "admin",
        }
    }

    fn of(name: &str) -> rusqlite::Result<Self> {
        match name {
            "reader" => Ok(Role::Reader),
            "editor" => Ok(Role::Editor),
            "admin" => Ok(Role::Admin),
            _ => Err(rusqlite::Error::InvalidQuery),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub role: Role,
    /// Also organizations that are created later. Always true for administrators.
    pub all_organizations: bool,
    pub organizations: Vec<String>,
    /// Some of `RIGHTS`. Ask `has_right`, because each level includes the ones before it.
    pub rights: Vec<String>,
    pub created_at: String,
    /// Two letters, such as "de". Empty until the person chooses a language.
    pub language: String,
    /// The version up to which the person has seen or refused the guide. Empty until then.
    pub guide: String,
    /// New with every password, so that sign-ins with an earlier one end.
    #[serde(skip)]
    pub stamp: String,
}

impl Person {
    pub fn sees(&self, org: &str) -> bool {
        self.role == Role::Admin
            || self.all_organizations
            || self.organizations.iter().any(|id| id == org)
    }

    pub fn has_right(&self, right: &str) -> bool {
        let given = |right: &str| self.rights.iter().any(|known| known == right);
        match self.role {
            Role::Admin => true,
            Role::Editor => {
                let (setting, level) = right.split_once(':').unwrap_or((right, ""));
                let from = LEVELS.iter().position(|known| *known == level);
                let included = &LEVELS[from.unwrap_or(LEVELS.len())..];
                let mut included = included.iter().map(|level| format!("{setting}:{level}"));
                included.any(|right| given(&right))
            }
            Role::Reader => false,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub name: String,
    pub role: Role,
    #[serde(default)]
    pub all_organizations: bool,
    #[serde(default)]
    pub organizations: Vec<String>,
    /// Only kept for editors.
    #[serde(default)]
    pub rights: Vec<String>,
    /// Needed for a new person. Otherwise the password stays.
    #[serde(default)]
    pub password: Option<String>,
}

/// The outcome of a sign-in with name and password.
pub enum SignIn {
    Accepted(Person),
    WrongPassword,
    /// The password is right, but this person also uses codes.
    NeedsCode(Person),
}

/// Names that differ only in case or spaces around them are the same.
pub fn sign_in_name(name: &str) -> String {
    name.trim().to_lowercase()
}

fn new_stamp() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Whether someone could have this password.
pub fn possible_password(password: &str) -> bool {
    password.len() <= MAX_PASSWORD
}

pub fn check_new_password(password: &str) -> Result<()> {
    ensure!(
        password.chars().count() >= MIN_PASSWORD && possible_password(password),
        "The password needs at least {MIN_PASSWORD} characters"
    );
    Ok(())
}

fn hash(password: &str) -> Result<String> {
    check_new_password(password)?;
    let hash = Argon2::default().hash_password(password.as_bytes());
    Ok(hash
        .map_err(|error| anyhow::anyhow!("Could not protect the password: {error}"))?
        .to_string())
}

fn matches(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|hash| {
        Argon2::default()
            .verify_password(password.as_bytes(), &hash)
            .is_ok()
    })
}

fn load(db: &Connection, column: &str, value: &str) -> Result<Option<Person>> {
    let sql = format!(
        "SELECT id, name, role, all_organizations, created_at, stamp, language, rights, guide FROM people
         WHERE {column} = ?1"
    );
    let person = db.query_row(&sql, [value], row).optional()?;
    person
        .map(|person| with_organizations(db, person))
        .transpose()
}

fn row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Person> {
    Ok(Person {
        id: row.get(0)?,
        name: row.get(1)?,
        role: Role::of(&row.get::<_, String>(2)?)?,
        all_organizations: row.get(3)?,
        organizations: vec![],
        created_at: row.get(4)?,
        stamp: row.get(5)?,
        language: row.get(6)?,
        rights: serde_json::from_str(&row.get::<_, String>(7)?).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(7, Type::Text, error.into())
        })?,
        guide: row.get(8)?,
    })
}

fn with_organizations(db: &Connection, mut person: Person) -> Result<Person> {
    let mut found =
        db.prepare_cached("SELECT org FROM person_organizations WHERE person = ?1 ORDER BY org")?;
    let found = found.query_map([&person.id], |row| row.get(0))?;
    person.organizations = found.collect::<rusqlite::Result<_>>()?;
    Ok(person)
}

fn save_rights(db: &Connection, person: &str, input: &Input) -> Result<()> {
    let rights = match input.role {
        Role::Editor => serde_json::to_string(&input.rights)?,
        _ => "[]".into(),
    };
    let sql = "UPDATE people SET rights = ?2 WHERE id = ?1";
    db.execute(sql, [person, &rights])?;
    Ok(())
}

fn save_organizations(db: &Connection, person: &str, input: &Input) -> Result<()> {
    db.execute(
        "DELETE FROM person_organizations WHERE person = ?1",
        [person],
    )?;
    if input.role == Role::Admin || input.all_organizations {
        return Ok(());
    }
    for org in &input.organizations {
        db.execute(
            "INSERT OR IGNORE INTO person_organizations (person, org) VALUES (?1, ?2)",
            [person, org],
        )?;
    }
    Ok(())
}

/// Without a server password, only an administrator can manage BillCraft.
fn keep_an_administrator(db: &Connection, server_password: bool) -> Result<()> {
    let admins: i64 = db.query_row(
        "SELECT count(*) FROM people WHERE role = 'admin'",
        [],
        |row| row.get(0),
    )?;
    ensure!(
        server_password || admins > 0,
        "BillCraft needs an administrator, because the server has no password of its own"
    );
    Ok(())
}

impl Store {
    pub fn has_people(&self) -> Result<bool> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        Ok(db.query_row("SELECT EXISTS (SELECT 1 FROM people)", [], |row| row.get(0))?)
    }

    pub fn people(&self) -> Result<Vec<Person>> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let mut found = db.prepare(
            "SELECT id, name, role, all_organizations, created_at, stamp, language, rights, guide FROM people
             ORDER BY sign_in_name",
        )?;
        let found = found.query_map([], row)?;
        found
            .map(|person| with_organizations(&db, person?))
            .collect()
    }

    pub fn person(&self, id: &str) -> Result<Option<Person>> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        load(&db, "id", id)
    }

    /// Checks a name and password. It takes as long for an unknown name, so that
    /// nobody can find out who has access.
    pub fn sign_in(&self, name: &str, password: &str) -> Result<SignIn> {
        static NOBODY: OnceLock<String> = OnceLock::new();
        if !possible_password(password) {
            return Ok(SignIn::WrongPassword);
        }
        let found = {
            let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
            let sql = "SELECT id, password, stamp FROM people WHERE sign_in_name = ?1";
            let columns = |row: &rusqlite::Row<'_>| Ok((row.get(0)?, row.get(1)?, row.get(2)?));
            let name = sign_in_name(name);
            db.query_row(sql, [name], columns).optional()?
        };
        let (id, saved, stamp): (String, String, String) = match found {
            Some(found) => found,
            None => {
                let nobody =
                    NOBODY.get_or_init(|| hash("a password of nobody").unwrap_or_default());
                matches(password, nobody);
                return Ok(SignIn::WrongPassword);
            }
        };
        if !matches(password, &saved) {
            return Ok(SignIn::WrongPassword);
        }
        // Not if the password changed, or codes were turned on, during the check.
        let person = self.person(&id)?.filter(|person| person.stamp == stamp);
        let Some(person) = person else {
            return Ok(SignIn::WrongPassword);
        };
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        Ok(match devices::needs_code(&db, &id)? {
            true => SignIn::NeedsCode(person),
            false => SignIn::Accepted(person),
        })
    }

    /// Adds a person, or changes the one with this ID.
    pub fn save_person(
        &self,
        id: Option<&str>,
        input: &Input,
        server_password: bool,
    ) -> Result<Person> {
        self.save_person_if(id, input, server_password, |_| Ok(()))
    }

    /// Adds an administrator for someone who only entered the server password. Without `rescue`,
    /// not if another one already has a second step.
    pub fn create_administrator(&self, input: &Input, rescue: bool) -> Result<Person> {
        self.save_person_if(None, input, true, |db| match rescue {
            true => Ok(()),
            false => devices::nobody_secured(db),
        })
    }

    fn save_person_if(
        &self,
        id: Option<&str>,
        input: &Input,
        server_password: bool,
        allowed: impl Fn(&Connection) -> Result<()>,
    ) -> Result<Person> {
        let name = input.name.trim();
        ensure!(
            !name.is_empty() && name.chars().count() <= 100 && !name.chars().any(char::is_control),
            "Enter a name (up to 100 characters)"
        );
        for right in &input.rights {
            ensure!(RIGHTS.contains(&right.as_str()), "Unknown right: {right}");
        }
        // Hashing takes a while, so it happens before the database is locked.
        let password = input.password.as_deref().map(hash).transpose()?;
        // Hold the state, so that no organization disappears. State comes before database.
        self.read(|state| {
            let known = |id: &String| state.organizations.iter().any(|org| org.id == *id);
            ensure!(
                input.organizations.iter().all(known),
                "Unknown organization"
            );
            let mut db = self.db.lock().unwrap_or_else(|p| p.into_inner());
            let tx = db.transaction()?;
            allowed(&tx)?;
            let taken: Option<String> = tx
                .query_row(
                    "SELECT id FROM people WHERE sign_in_name = ?1",
                    [sign_in_name(name)],
                    |row| row.get(0),
                )
                .optional()?;
            ensure!(
                taken.is_none() || taken.as_deref() == id,
                "Someone with this name already has access"
            );
            let all = input.role == Role::Admin || input.all_organizations;
            let id = match id {
                Some(id) => {
                    let changed = tx.execute(
                        "UPDATE people SET name = ?2, sign_in_name = ?3, role = ?4,
                            all_organizations = ?5, password = coalesce(?6, password),
                            stamp = CASE WHEN ?6 IS NULL THEN stamp ELSE ?7 END
                         WHERE id = ?1",
                        params![
                            id,
                            name,
                            sign_in_name(name),
                            input.role.name(),
                            all,
                            password,
                            new_stamp()
                        ],
                    )?;
                    ensure!(changed == 1, "This person no longer has access");
                    id.to_owned()
                }
                None => {
                    let password = password.context("Enter a password")?;
                    let id = uuid::Uuid::new_v4().to_string();
                    tx.execute(
                        "INSERT INTO people
                            (id, name, sign_in_name, role, all_organizations, password, created_at,
                             stamp)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                        params![
                            id,
                            name,
                            sign_in_name(name),
                            input.role.name(),
                            all,
                            password,
                            Utc::now().to_rfc3339(),
                            new_stamp()
                        ],
                    )?;
                    id
                }
            };
            save_organizations(&tx, &id, input)?;
            save_rights(&tx, &id, input)?;
            keep_an_administrator(&tx, server_password)?;
            let person = load(&tx, "id", &id)?.context("This person no longer has access")?;
            tx.commit()?;
            Ok(person)
        })
    }

    pub fn remove_person(&self, id: &str, server_password: bool) -> Result<bool> {
        let mut db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let tx = db.transaction()?;
        tx.execute("DELETE FROM person_organizations WHERE person = ?1", [id])?;
        devices::remove_all(&tx, id)?;
        tx.execute("DELETE FROM api_credentials WHERE owner = ?1", [id])?;
        let removed = tx.execute("DELETE FROM people WHERE id = ?1", [id])? > 0;
        if removed {
            keep_an_administrator(&tx, server_password)?;
        }
        tx.commit()?;
        Ok(removed)
    }

    /// Lets a person see an organization that they add.
    pub fn show_organization(&self, person: &str, org: &str) -> Result<()> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let sql = "INSERT OR IGNORE INTO person_organizations (person, org)
                   SELECT id, ?2 FROM people WHERE id = ?1";
        db.execute(sql, [person, org])?;
        Ok(())
    }

    /// Saves the language that the person chose for themselves.
    pub fn choose_language(&self, id: &str, language: &str) -> Result<()> {
        ensure!(
            language.len() == 2 && language.bytes().all(|byte| byte.is_ascii_lowercase()),
            "Unknown language"
        );
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let sql = "UPDATE people SET language = ?2 WHERE id = ?1";
        db.execute(sql, [id, language])?;
        Ok(())
    }

    /// Saves up to which version the person knows the guide, so that it is not offered again.
    pub fn saw_guide(&self, id: &str, version: &str) -> Result<()> {
        let numbers: Vec<_> = version.split('.').collect();
        ensure!(
            numbers.len() == 3
                && numbers.iter().all(|part| {
                    (1..=6).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_digit())
                }),
            "Unknown version"
        );
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        db.execute("UPDATE people SET guide = ?2 WHERE id = ?1", [id, version])?;
        Ok(())
    }

    /// Changes the person's own password and returns the new stamp. None if the current one is
    /// wrong.
    pub fn change_password(&self, id: &str, current: &str, new: &str) -> Result<Option<String>> {
        let read = |db: &Connection| -> Result<Option<String>> {
            let sql = "SELECT password FROM people WHERE id = ?1";
            Ok(db.query_row(sql, [id], |row| row.get(0)).optional()?)
        };
        let saved = read(&self.db.lock().unwrap_or_else(|p| p.into_inner()))?;
        let Some(saved) = saved.filter(|saved| matches(current, saved)) else {
            return Ok(None);
        };
        let (new, stamp) = (hash(new)?, new_stamp());
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        // Another change in the meantime wins.
        let changed = db.execute(
            "UPDATE people SET password = ?2, stamp = ?4 WHERE id = ?1 AND password = ?3",
            [id, &new, &saved, &stamp],
        )?;
        Ok((changed == 1).then_some(stamp))
    }
}
