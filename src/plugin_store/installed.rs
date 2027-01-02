//! The installed plugins. Each belongs to one organization, so a change in one organization never
//! reaches another one.
use crate::model::PluginEntry;
use serde::{Deserialize, Serialize};

/// The plugins of all organizations. A search needs an organization, so that none finds a plugin of
/// another one by accident.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(transparent)]
pub struct Plugins(Vec<PluginEntry>);

impl Plugins {
    pub fn of<'a, 'b>(
        &'a self,
        org: &'b str,
    ) -> impl Iterator<Item = &'a PluginEntry> + Clone + use<'a, 'b> {
        self.0.iter().filter(move |entry| entry.org_id == org)
    }

    pub fn get(&self, org: &str, id: &str) -> Option<&PluginEntry> {
        let mut plugins = self.0.iter();
        plugins.find(|entry| entry.org_id == org && entry.id == id)
    }

    pub fn get_mut(&mut self, org: &str, id: &str) -> Option<&mut PluginEntry> {
        let mut plugins = self.0.iter_mut();
        plugins.find(|entry| entry.org_id == org && entry.id == id)
    }

    pub fn remove(&mut self, org: &str, id: &str) {
        self.0.retain(|entry| entry.org_id != org || entry.id != id);
    }

    pub fn remove_organization(&mut self, org: &str) {
        self.0.retain(|entry| entry.org_id != org);
    }

    /// For what concerns the whole server, such as saving.
    pub fn every(&self) -> &[PluginEntry] {
        &self.0
    }

    pub fn every_mut(&mut self) -> &mut Vec<PluginEntry> {
        &mut self.0
    }
}

#[cfg(test)]
impl crate::model::State {
    /// Installs the same plugin in every organization.
    pub fn install_everywhere(&mut self, entry: PluginEntry) {
        for org in &self.organizations {
            let org_id = org.id.clone();
            self.plugins.0.push(PluginEntry {
                org_id,
                ..entry.clone()
            });
        }
    }

    /// Gives an organization the same plugins as another one, as after an update from older data.
    pub fn copy_plugins(&mut self, from: &str, to: &str) {
        let mut copies: Vec<_> = self.plugins.of(from).cloned().collect();
        for copy in &mut copies {
            copy.org_id = to.into();
        }
        self.plugins.0.extend(copies);
    }
}

/// Tests look at everything that is installed, and most of them have a single organization.
#[cfg(test)]
impl std::ops::Deref for Plugins {
    type Target = Vec<PluginEntry>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

#[cfg(test)]
impl std::ops::DerefMut for Plugins {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
