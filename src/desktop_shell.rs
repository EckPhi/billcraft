//! Local desktop preferences. Never exposed to content served by an instance.
use crate::instances::instance_url;
use crate::language::translate;
use crate::model::{new_id, InstanceProfile};
use crate::store::Store;
use anyhow::{bail, Result};
use serde::Serialize;
use std::sync::Arc;

#[derive(Serialize)]
pub struct Profiles {
    pub instances: Vec<InstanceProfile>,
    pub default_instance: Option<String>,
    pub active: Option<String>,
    pub message: String,
    /// A newer version of this app. The server in the window can have another version.
    pub newer_release: Option<crate::releases::Release>,
    /// The command for the terminal. Known once its panel was opened.
    #[cfg(feature = "desktop")]
    pub terminal_command: Option<crate::terminal_command::Status>,
    /// What this computer can ask for before the app opens.
    #[cfg(feature = "desktop")]
    pub lock: Option<crate::desktop_lock::Lock>,
    /// Whether it asks. None until someone chose.
    pub lock_on: Option<bool>,
    /// Nobody has answered yet, so the window shows nothing else.
    pub locked: bool,
    pub lock_problem: String,
    /// Why the app opened without asking. It stays beside all other messages.
    pub lock_notice: String,
    /// The language of the system, for the message.
    #[serde(skip)]
    pub language: &'static str,
    #[serde(skip)]
    store: Arc<Store>,
}

impl Profiles {
    pub fn new(store: Arc<Store>) -> Self {
        let (instances, default_instance, legacy) = store.read(|s| {
            (
                s.settings.desktop_instances.clone(),
                s.settings.desktop_default_instance.clone(),
                s.settings.remote_instance_url.clone(),
            )
        });
        let mut this = Self {
            instances,
            default_instance,
            active: None,
            message: String::new(),
            newer_release: None,
            #[cfg(feature = "desktop")]
            terminal_command: None,
            #[cfg(feature = "desktop")]
            lock: None,
            lock_on: store.read(|s| s.settings.desktop_lock),
            locked: false,
            lock_problem: String::new(),
            lock_notice: String::new(),
            language: "en",
            store,
        };
        if !legacy.trim().is_empty() {
            match this.save(None, "External server", &legacy) {
                Ok(id) => {
                    this.default_instance = Some(id);
                    this.store
                        .update(|s| s.settings.remote_instance_url.clear());
                    this.persist();
                }
                Err(error) => this.message = format!("Saved server address is invalid: {error}"),
            }
        }
        this
    }

    /// What the bar shows, as JSON.
    pub fn state(&self) -> Result<serde_json::Value> {
        let mut state = serde_json::to_value(self)?;
        state["message"] = translate(self.language, &self.message).into();
        state["lock_problem"] = translate(self.language, &self.lock_problem).into();
        state["lock_notice"] = translate(self.language, &self.lock_notice).into();
        if let Some(problem) = state.pointer_mut("/terminal_command/problem") {
            if let Some(text) = problem.as_str() {
                *problem = translate(self.language, text).into();
            }
        }
        Ok(state)
    }

    pub fn startup(&mut self, override_url: Option<String>) -> Result<Option<String>> {
        let selected = if let Some(url) = override_url {
            let url = instance_url(&url)?;
            if let Some(profile) = self.instances.iter().find(|p| p.url == url) {
                Some(profile.id.clone())
            } else {
                let profile = InstanceProfile {
                    id: new_id(),
                    name: "Command-line server".into(),
                    url,
                };
                let id = profile.id.clone();
                self.instances.push(profile);
                Some(id)
            }
        } else {
            self.default_instance
                .clone()
                .filter(|id| self.instances.iter().any(|p| &p.id == id))
        };
        // Keep the requested server selected even if its first probe fails, so Local is selectable.
        self.active.clone_from(&selected);
        Ok(selected)
    }

    pub fn accepts_connection(&self, id: &str, url: &str) -> bool {
        self.find(id).is_ok_and(|profile| profile.url == url)
    }

    pub fn find(&self, id: &str) -> Result<&InstanceProfile> {
        self.instances
            .iter()
            .find(|p| p.id == id)
            .ok_or_else(|| anyhow::anyhow!("Unknown server"))
    }

    pub fn save(&mut self, id: Option<String>, name: &str, url: &str) -> Result<String> {
        let url = instance_url(url)?;
        let name = name.trim();
        if name.is_empty() {
            bail!("Enter a server name");
        }
        let id = id.unwrap_or_else(new_id);
        let profile = InstanceProfile {
            id: id.clone(),
            name: name.into(),
            url,
        };
        if let Some(old) = self.instances.iter_mut().find(|p| p.id == id) {
            *old = profile;
        } else {
            self.instances.push(profile);
        }
        self.persist();
        Ok(id)
    }

    pub fn remove(&mut self, id: &str) -> Result<()> {
        self.find(id)?;
        if self.active.as_deref() == Some(id) {
            bail!("Switch away from this server before removing it");
        }
        self.instances.retain(|p| p.id != id);
        if self.default_instance.as_deref() == Some(id) {
            self.default_instance = None;
        }
        self.persist();
        Ok(())
    }

    pub fn set_lock(&mut self, on: bool) {
        self.lock_on = Some(on);
        self.store.update(|s| s.settings.desktop_lock = Some(on));
    }

    pub fn set_default(&mut self, id: Option<String>) -> Result<()> {
        if let Some(id) = &id {
            self.find(id)?;
        }
        self.default_instance = id;
        self.persist();
        Ok(())
    }

    fn persist(&self) {
        self.store.update(|s| {
            s.settings.desktop_instances.clone_from(&self.instances);
            s.settings
                .desktop_default_instance
                .clone_from(&self.default_instance);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_gets_its_message_in_the_language_of_the_system() {
        let dir = tempfile::tempdir().unwrap();
        let mut profiles = Profiles::new(Arc::new(Store::open(dir.path()).unwrap()));
        let mut show = |language, message: &str| {
            profiles.language = language;
            profiles.message = message.into();
            profiles.state().unwrap()["message"]
                .as_str()
                .unwrap()
                .to_string()
        };
        let message = "Office is unavailable: error sending request. Select it again to retry. Opened Local instead.";
        assert_eq!(show("en", message), message);
        assert_eq!(show("de", message), "Office ist nicht erreichbar: error sending request. Wählen Sie ihn noch einmal aus. Stattdessen ist Lokal geöffnet.");
        assert_eq!(
            show("de", "Connecting to Office…"),
            "Verbindung mit Office wird hergestellt…"
        );
        assert_eq!(
            show("de", "Saved as C:\\Users\\a\\R-1.pdf."),
            "Gespeichert als C:\\Users\\a\\R-1.pdf."
        );
    }

    #[test]
    fn the_lock_is_undecided_until_someone_chooses_and_stays_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let mut profiles = Profiles::new(store.clone());
        assert_eq!(profiles.lock_on, None);
        for on in [true, false] {
            profiles.set_lock(on);
            assert_eq!(Profiles::new(store.clone()).lock_on, Some(on));
        }
    }

    #[test]
    fn migrates_legacy_default_and_persists_profile_changes() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        store.update(|s| s.settings.remote_instance_url = "https://old.example.com/".into());
        let mut profiles = Profiles::new(store.clone());
        assert_eq!(profiles.instances[0].url, "https://old.example.com");
        assert_eq!(profiles.startup(None).unwrap(), profiles.default_instance);
        assert!(store.read(|s| s.settings.remote_instance_url.is_empty()));
        let id = profiles
            .save(None, "New server", "https://new.example.com/")
            .unwrap();
        profiles.set_default(Some(id.clone())).unwrap();
        assert!(profiles.save(None, "Bad", "file:///tmp/test").is_err());
        assert!(profiles.set_default(Some("missing".into())).is_err());
        let loaded = Profiles::new(store);
        assert_eq!(loaded.instances.len(), 2);
        assert_eq!(loaded.default_instance, Some(id.clone()));
        profiles.remove(&id).unwrap();
        assert_eq!(profiles.default_instance, None);
        assert_eq!(profiles.instances.len(), 1);
    }

    #[test]
    fn command_line_override_does_not_replace_saved_default() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let mut profiles = Profiles::new(store);
        assert_eq!(profiles.startup(None).unwrap(), None);
        let id = profiles
            .startup(Some("https://remote.example.com".into()))
            .unwrap()
            .unwrap();
        assert_eq!(
            profiles.find(&id).unwrap().url,
            "https://remote.example.com"
        );
        assert_eq!(profiles.default_instance, None);
        assert_eq!(profiles.active, Some(id));
    }

    #[test]
    fn deleted_or_edited_profiles_cannot_complete_old_connections() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let mut profiles = Profiles::new(store);
        let id = profiles
            .save(None, "Server", "https://server.example.com")
            .unwrap();
        assert!(profiles.accepts_connection(&id, "https://server.example.com"));
        profiles
            .save(Some(id.clone()), "Server", "https://new.example.com")
            .unwrap();
        assert!(!profiles.accepts_connection(&id, "https://server.example.com"));
        profiles.remove(&id).unwrap();
        assert!(!profiles.accepts_connection(&id, "https://new.example.com"));
    }
}
