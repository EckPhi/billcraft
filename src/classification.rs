//! Effective classifications shared by export paths, validation and payloads.

use crate::{model::*, tags::Catalog};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct EffectiveTag {
    pub id: String,
    pub name: String,
    pub group_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MissingGroup {
    pub id: String,
    pub name: String,
    pub requirement: Requirement,
}

#[derive(Clone, Debug, Serialize)]
pub struct GroupAssignment {
    pub id: String,
    pub name: String,
    pub requirement: Requirement,
    /// Empty if the invoice is divided among several tags of the group.
    pub tag: Option<EffectiveTag>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Classification {
    pub version: u8,
    pub tags: Vec<EffectiveTag>,
    pub groups: Vec<GroupAssignment>,
    pub missing_groups: Vec<MissingGroup>,
    /// How the invoice is divided among tags of a group, with the amounts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shares: Option<serde_json::Value>,
}

impl Classification {
    pub fn of(catalog: Catalog<'_>, doc: &Document) -> Self {
        let tags: Vec<EffectiveTag> = catalog
            .effective(&doc.org_id, &doc.tags)
            .into_iter()
            .map(|t| EffectiveTag {
                id: t.id.clone(),
                name: t.name.clone(),
                group_id: catalog.group_of(t).map(|g| g.id.clone()),
            })
            .collect();
        let shares = catalog.shares(&doc.org_id, &doc.tags);
        let shared = |group: &str| shares.is_some_and(|shares| shares.group == group);
        let groups = catalog
            .groups
            .iter()
            .filter(|g| g.org_id == doc.org_id)
            .map(|g| GroupAssignment {
                id: g.id.clone(),
                name: g.name.clone(),
                requirement: g.requirement,
                tag: tags
                    .iter()
                    .find(|t| t.group_id.as_ref() == Some(&g.id) && !shared(&g.id))
                    .cloned(),
                shared: shared(&g.id),
            })
            .collect();
        let missing_groups = catalog
            .missing(&doc.org_id, &doc.tags)
            .into_iter()
            .map(|g| MissingGroup {
                id: g.id.clone(),
                name: g.name.clone(),
                requirement: g.requirement,
            })
            .collect();
        Self {
            version: 1,
            tags,
            groups,
            missing_groups,
            shares: crate::shares::describe(catalog, doc),
        }
    }

    pub fn warnings(&self) -> Vec<MissingGroup> {
        self.missing_groups
            .iter()
            .filter(|g| g.requirement == Requirement::Warning)
            .cloned()
            .collect()
    }
}

/// Naming and classifications resolved alongside the invoice under the same state read.
#[derive(Clone)]
pub struct ExportContext {
    pub org: Organization,
    pub classification: Classification,
    pub vendor_source: Option<VendorSource>,
}

impl ExportContext {
    pub fn of(state: &State, doc: &Document) -> Self {
        Self {
            org: state
                .organizations
                .iter()
                .find(|o| o.id == doc.org_id)
                .cloned()
                .unwrap_or_else(|| Organization {
                    payment_ocr: Default::default(),
                    ocr_page_usage: Default::default(),
                    id: doc.org_id.clone(),
                    name: String::new(),
                    vat_number: String::new(),
                    skip_before: String::new(),
                    timezone: String::new(),
                    overdue_after_days: 0,
                    price_notice_percent: crate::price_notice::PERCENT,
                    export_pattern: ExportPattern::default(),
                    payment_accounts: Vec::new(),
                    created_at: chrono::Utc::now(),
                }),
            classification: Classification::of(Catalog::of(state), doc),
            vendor_source: VendorSource::of(state, doc),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tags::Catalog;
    use serde_json::json;

    #[test]
    fn snapshot_resolves_overrides_and_empty_groups_without_foreign_tags() {
        let mut s = State::default();
        let g = crate::tags::create_group(&mut s, "o", "Cost center", Requirement::Error).unwrap();
        let a = crate::tags::create_tag(&mut s, "o", "Rule", Some(&g.id)).unwrap();
        let b = crate::tags::create_tag(&mut s, "o", "Manual", Some(&g.id)).unwrap();
        let u = crate::tags::create_tag(&mut s, "o", "Ungrouped", None).unwrap();
        let foreign = crate::tags::create_tag(&mut s, "other", "Secret", None).unwrap();
        let mut doc: Document = serde_json::from_value(json!({
            "id":"inv", "org_id":"o", "type":"invoice", "date":"2026-12-01",
            "provider":"local", "pdf_file":"", "created_at":"2026-12-01T00:00:00Z"
        }))
        .unwrap();
        doc.tags.automatic = vec![a.id, u.id.clone(), foreign.id];
        doc.tags.manual = vec![b.id.clone()];
        let c = Classification::of(Catalog::of(&s), &doc);
        assert_eq!(
            c.tags.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec![b.id.as_str(), u.id.as_str()]
        );
        assert!(c.missing_groups.is_empty());
        assert_eq!(c.groups[0].tag.as_ref().unwrap().name, "Manual");
        doc.tags.manual.clear();
        doc.tags.cleared_groups.push(g.id.clone());
        doc.tags.excluded.push(u.id);
        let c = Classification::of(Catalog::of(&s), &doc);
        assert!(c.tags.is_empty());
        assert_eq!(c.missing_groups[0].id, g.id);
        assert!(c.groups[0].tag.is_none());
    }
}
