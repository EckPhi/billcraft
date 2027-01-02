//! Invoice tags and exclusive tag groups.
//!
//! Every group is exclusive: an invoice has at most one effective tag from it. Ungrouped tags and
//! tags from different groups can be combined. The effective tags come from the automatic layer
//! (tagging rules) with the manual overrides applied on top. No group name has a special meaning.
use crate::model::*;
use chrono::Utc;
use serde_json::{json, Value};

/// The tags of an organization (or more), used to resolve assignments.
#[derive(Clone, Copy)]
pub struct Catalog<'a> {
    pub tags: &'a [Tag],
    pub groups: &'a [TagGroup],
}

impl<'a> Catalog<'a> {
    pub fn of(state: &'a State) -> Self {
        Self {
            tags: &state.tags,
            groups: &state.tag_groups,
        }
    }

    pub(crate) fn tag(&self, org_id: &str, id: &str) -> Option<&'a Tag> {
        self.tags.iter().find(|t| t.id == id && t.org_id == org_id)
    }

    /// The group a tag belongs to, when that group exists in the tag's organization.
    pub(crate) fn group_of(&self, tag: &Tag) -> Option<&'a TagGroup> {
        let id = tag.group_id.as_deref()?;
        self.groups
            .iter()
            .find(|g| g.id == id && g.org_id == tag.org_id)
    }

    fn in_group(&self, org_id: &str, id: &str, group: &str) -> bool {
        self.tag(org_id, id)
            .and_then(|t| self.group_of(t))
            .is_some_and(|g| g.id == group)
    }

    pub(crate) fn group(&self, org_id: &str, id: &str) -> Option<&'a TagGroup> {
        self.groups
            .iter()
            .find(|g| g.id == id && g.org_id == org_id)
    }

    /// How the invoice is divided, if it is: by a person, or by a rule that no person's choice in the
    /// group replaces.
    pub fn shares<'b>(&self, org_id: &str, a: &'b TagAssignments) -> Option<&'b Shares> {
        let automatic = || {
            a.automatic_shares.as_ref().filter(|shares| {
                !a.cleared_groups.contains(&shares.group)
                    && self.pick(org_id, &a.manual, &shares.group).is_none()
            })
        };
        let shares = a.shares.as_ref().or_else(automatic)?;
        let mut parts = shares.parts.iter();
        parts
            .all(|part| self.in_group(org_id, &part.tag, &shares.group))
            .then_some(shares)
    }

    /// Divide an invoice. This replaces its tag of the group.
    pub fn set_shares(&self, doc: &mut Document, shares: Shares) {
        let org = doc.org_id.clone();
        let a = &mut doc.tags;
        a.manual
            .retain(|id| !self.in_group(&org, id, &shares.group));
        a.cleared_groups.retain(|group| *group != shares.group);
        a.shares = Some(shares);
    }

    /// The tag a layer chooses in a group: the last one listed.
    pub(crate) fn pick(&self, org_id: &str, ids: &[String], group: &str) -> Option<&'a Tag> {
        ids.iter()
            .rev()
            .find(|id| self.in_group(org_id, id, group))
            .and_then(|id| self.tag(org_id, id))
    }

    /// Every tag of the layer that decides about a group. More than one is ambiguous, which can
    /// happen when a tag moves to another group.
    pub(crate) fn candidates(&self, org_id: &str, a: &TagAssignments, group: &str) -> Vec<&'a Tag> {
        let of = |ids: &[String]| {
            let mut found: Vec<&'a Tag> = Vec::new();
            for tag in ids.iter().filter_map(|id| self.tag(org_id, id)) {
                if self.in_group(org_id, &tag.id, group) && !found.iter().any(|t| t.id == tag.id) {
                    found.push(tag);
                }
            }
            found
        };
        if let Some(shares) = self.shares(org_id, a).filter(|s| s.group == group) {
            let parts = shares.parts.iter();
            return parts.filter_map(|p| self.tag(org_id, &p.tag)).collect();
        }
        let manual = of(&a.manual);
        if !manual.is_empty() || a.cleared_groups.iter().any(|id| id == group) {
            return manual;
        }
        of(&a.automatic)
    }

    /// The tags that apply to an invoice: per group the manual choice, an explicitly empty
    /// group, or the automatic choice; ungrouped tags are the automatic ones a person did not
    /// remove plus the manual ones. An invoice that is divided has all tags of its shares. Tags of
    /// other organizations are ignored. Catalog order.
    pub fn effective(&self, org_id: &str, a: &TagAssignments) -> Vec<&'a Tag> {
        let mut out = Vec::new();
        let shares = self.shares(org_id, a);
        for group in self.groups.iter().filter(|g| g.org_id == org_id) {
            if let Some(shares) = shares.filter(|shares| shares.group == group.id) {
                let parts = shares.parts.iter();
                out.extend(parts.filter_map(|part| self.tag(org_id, &part.tag)));
                continue;
            }
            let chosen = self.pick(org_id, &a.manual, &group.id).or_else(|| {
                if a.cleared_groups.contains(&group.id) {
                    None
                } else {
                    self.pick(org_id, &a.automatic, &group.id)
                }
            });
            if let Some(tag) = chosen {
                out.push(tag);
            }
        }
        for tag in self.tags.iter().filter(|t| t.org_id == org_id) {
            if self.group_of(tag).is_some() {
                continue;
            }
            let automatic = a.automatic.contains(&tag.id) && !a.excluded.contains(&tag.id);
            if automatic || a.manual.contains(&tag.id) {
                out.push(tag);
            }
        }
        out
    }

    /// Groups that need a tag but have none on this invoice.
    pub fn missing(&self, org_id: &str, a: &TagAssignments) -> Vec<&'a TagGroup> {
        let effective = self.effective(org_id, a);
        self.groups
            .iter()
            .filter(|g| g.org_id == org_id && g.requirement != Requirement::Optional)
            .filter(|g| {
                !effective
                    .iter()
                    .any(|t| self.group_of(t).is_some_and(|x| x.id == g.id))
            })
            .collect()
    }

    /// Groups missing on a document whose requirement blocks export.
    pub fn blocking(&self, doc: &Document) -> Vec<&'a TagGroup> {
        self.missing(&doc.org_id, &doc.tags)
            .into_iter()
            .filter(|g| g.requirement == Requirement::Error)
            .collect()
    }

    /// Give a document a tag. A tag from a group replaces the group's previous tag.
    pub fn assign(&self, doc: &mut Document, tag_id: &str) -> Result<(), String> {
        let tag = self
            .tag(&doc.org_id, tag_id)
            .ok_or("This tag does not belong to the invoice's organization")?;
        let a = &mut doc.tags;
        match self.group_of(tag) {
            Some(group) => {
                a.manual
                    .retain(|id| !self.in_group(&doc.org_id, id, &group.id));
                a.cleared_groups.retain(|g| g != &group.id);
                a.shares.take_if(|shares| shares.group == group.id);
            }
            None => {
                a.excluded.retain(|id| id != tag_id);
                a.manual.retain(|id| id != tag_id);
            }
        }
        a.manual.push(tag.id.clone());
        Ok(())
    }

    /// Take a tag off a document, also when it came from a rule. A tag the invoice does not
    /// show (for example a rule's choice hidden by a manual one) is left alone.
    pub fn unassign(&self, doc: &mut Document, tag_id: &str) -> Result<(), String> {
        let org = doc.org_id.clone();
        let tag = self
            .tag(&org, tag_id)
            .ok_or("This tag does not belong to the invoice's organization")?;
        if !self
            .effective(&org, &doc.tags)
            .iter()
            .any(|t| t.id == tag.id)
        {
            return Ok(());
        }
        if self
            .shares(&org, &doc.tags)
            .is_some_and(|shares| shares.has(tag_id))
        {
            return Err(format!(
                "An invoice is divided with the tag \"{}\". Change its shares instead",
                tag.name
            ));
        }
        doc.tags.manual.retain(|id| id != tag_id);
        match self.group_of(tag) {
            Some(group) => {
                let still = self
                    .effective(&org, &doc.tags)
                    .iter()
                    .any(|t| t.group_id.as_deref() == Some(group.id.as_str()));
                if still && !doc.tags.cleared_groups.contains(&group.id) {
                    doc.tags.cleared_groups.push(group.id.clone());
                }
            }
            None => {
                if doc.tags.automatic.contains(&tag.id) && !doc.tags.excluded.contains(&tag.id) {
                    doc.tags.excluded.push(tag.id.clone());
                }
            }
        }
        Ok(())
    }

    /// Replace the tagging rules' result. Manual choices, groups left empty and removed tags
    /// stay as they are, so rerunning rules never undoes a person's correction. Tags of other
    /// organizations and repeated ids are dropped.
    #[cfg(test)]
    pub fn set_automatic(&self, doc: &mut Document, ids: &[String]) {
        let results: Vec<(String, String)> =
            ids.iter().map(|id| (id.clone(), String::new())).collect();
        self.set_rule_results(doc, &results, None);
    }

    /// Replace the tagging rules' result with `(tag, rule)` pairs and remember which rule chose
    /// each tag. Overrides stay as `set_automatic` describes.
    pub fn set_rule_results(
        &self,
        doc: &mut Document,
        results: &[(String, String)],
        shares: Option<&Shares>,
    ) {
        let mut automatic: Vec<String> = Vec::new();
        let mut sources = std::collections::BTreeMap::new();
        for (id, rule) in results {
            if self.tag(&doc.org_id, id).is_some() && !automatic.contains(id) {
                automatic.push(id.clone());
                if !rule.is_empty() {
                    sources.insert(id.clone(), rule.clone());
                }
            }
        }
        doc.tags.automatic = automatic;
        doc.tags.automatic_sources = sources;
        doc.tags.automatic_shares = shares.cloned();
    }

    /// Let the rules decide a group again: drop its manual choice and the "left empty" mark.
    pub fn reset_group(&self, doc: &mut Document, group_id: &str) -> Result<(), String> {
        let org = doc.org_id.clone();
        self.group(&org, group_id)
            .ok_or("This group does not belong to the invoice's organization")?;
        doc.tags
            .manual
            .retain(|id| !self.in_group(&org, id, group_id));
        doc.tags.cleared_groups.retain(|g| g != group_id);
        doc.tags.shares.take_if(|shares| shares.group == group_id);
        Ok(())
    }

    /// Let the rules decide a tag again: for a grouped tag its whole group, for an ungrouped
    /// one by dropping a manual addition or removal.
    pub fn reset_tag(&self, doc: &mut Document, tag_id: &str) -> Result<(), String> {
        let tag = self
            .tag(&doc.org_id, tag_id)
            .ok_or("This tag does not belong to the invoice's organization")?;
        match self.group_of(tag) {
            Some(group) => self.reset_group(doc, &group.id),
            None => {
                doc.tags.manual.retain(|id| id != tag_id);
                doc.tags.excluded.retain(|id| id != tag_id);
                Ok(())
            }
        }
    }

    /// Leave a group empty on purpose, also before any rule chose a tag for it. Rules don't
    /// fill it until the group is reset. A required group left empty is still missing.
    pub fn clear_group(&self, doc: &mut Document, group_id: &str) -> Result<(), String> {
        let org = doc.org_id.clone();
        self.group(&org, group_id)
            .ok_or("This group does not belong to the invoice's organization")?;
        doc.tags
            .manual
            .retain(|id| !self.in_group(&org, id, group_id));
        doc.tags.shares.take_if(|shares| shares.group == group_id);
        if !doc.tags.cleared_groups.iter().any(|g| g == group_id) {
            doc.tags.cleared_groups.push(group_id.to_string());
        }
        Ok(())
    }

    /// Where each tag comes from, including rule results a manual choice hides.
    /// Per group: the effective tag, its `source` ("manual", "automatic", "cleared" for a group
    /// left empty, or null) and the rules' choice. Per ungrouped tag in any layer: whether it
    /// is manual, automatic, removed (`excluded`) and in effect.
    pub fn details(&self, org_id: &str, a: &TagAssignments) -> Value {
        let groups: Vec<Value> =
            self.groups
                .iter()
                .filter(|g| g.org_id == org_id)
                .map(|g| {
                    let manual = self.pick(org_id, &a.manual, &g.id);
                    let automatic = self.pick(org_id, &a.automatic, &g.id);
                    let cleared = a.cleared_groups.contains(&g.id);
                    let in_group = |shares: &&Shares| shares.group == g.id;
                    // If a person divided the invoice by another group, those of a rule cannot apply.
                    let hidden =
                        a.automatic_shares.as_ref().filter(in_group).filter(|_| {
                            a.shares.as_ref().is_none_or(|shares| shares.group == g.id)
                        });
                    if let Some(shares) = self.shares(org_id, a).filter(in_group) {
                        return json!({
                            "group_id": g.id,
                            "tag_id": null,
                            "source": if a.shares.is_some() { "manual" } else { "automatic" },
                            "divided": true,
                            "automatic_tag_id": automatic.map(|t| &t.id),
                            "automatic_shares": hidden.map(|shares| &shares.name),
                            "rule_id": shares.rule.as_ref().or_else(|| {
                                automatic.and_then(|t| a.automatic_sources.get(&t.id))
                            }),
                        });
                    }
                    let (tag, source) = match (manual, cleared, automatic) {
                        (Some(t), _, _) => (Some(t), Some("manual")),
                        (None, true, _) => (None, Some("cleared")),
                        (None, false, Some(t)) => (Some(t), Some("automatic")),
                        (None, false, None) => (None, None),
                    };
                    json!({
                        "group_id": g.id,
                        "tag_id": tag.map(|t| &t.id),
                        "source": source,
                        "automatic_tag_id": automatic.map(|t| &t.id),
                        "automatic_shares": hidden.map(|shares| &shares.name),
                        "rule_id": hidden.and_then(|shares| shares.rule.as_ref()).or_else(|| {
                            automatic.and_then(|t| a.automatic_sources.get(&t.id))
                        }),
                    })
                })
                .collect();
        let ungrouped: Vec<Value> = self
            .tags
            .iter()
            .filter(|t| t.org_id == org_id && self.group_of(t).is_none())
            .filter(|t| a.manual.contains(&t.id) || a.automatic.contains(&t.id))
            .map(|t| {
                let manual = a.manual.contains(&t.id);
                let automatic = a.automatic.contains(&t.id);
                let excluded = automatic && a.excluded.contains(&t.id);
                json!({
                    "tag_id": t.id,
                    "manual": manual,
                    "automatic": automatic,
                    "excluded": excluded,
                    "effective": manual || (automatic && !excluded),
                    "rule_id": a.automatic_sources.get(&t.id).filter(|_| automatic),
                })
            })
            .collect();
        json!({"groups": groups, "ungrouped": ungrouped})
    }

    /// A document's tags for the web interface: effective tag ids, missing groups and where
    /// each tag comes from.
    pub fn annotate(&self, doc: &mut Value) {
        let org = doc["org_id"].as_str().unwrap_or_default().to_string();
        let a: TagAssignments = serde_json::from_value(doc["tags"].clone()).unwrap_or_default();
        let effective: Vec<&str> = self
            .effective(&org, &a)
            .iter()
            .map(|t| t.id.as_str())
            .collect();
        let missing: Vec<Value> = self
            .missing(&org, &a)
            .iter()
            .map(|g| json!({"id": g.id, "name": g.name, "requirement": g.requirement}))
            .collect();
        doc["effective_tags"] = json!(effective);
        doc["missing_groups"] = json!(missing);
        doc["tag_details"] = self.details(&org, &a);
        doc["awaiting_text"] = json!(a.awaiting_text);
    }
}

/// How several selected tags combine in an invoice filter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TagMode {
    /// The invoice has every selected tag.
    #[default]
    All,
    /// The invoice has at least one selected tag.
    Any,
}

/// Narrows the invoice list by effective tags. Every part that is set must match.
#[derive(Clone, Debug, Default)]
pub struct TagFilter {
    /// Effective tags the invoice has, combined by `mode`.
    pub tags: Vec<String>,
    pub mode: TagMode,
    /// A group the invoice has no effective tag from, also when the group is optional.
    pub missing_group: Option<String>,
    /// Invoices with no effective tag at all.
    pub untagged: bool,
    /// Only these invoices, for example the ones an export reported.
    pub ids: Option<Vec<String>>,
    /// Invoices that Auto Accept took.
    pub auto_accepted: bool,
}

impl TagFilter {
    pub fn is_empty(&self) -> bool {
        self.tags.is_empty()
            && self.missing_group.is_none()
            && !self.untagged
            && self.ids.is_none()
            && !self.auto_accepted
    }

    /// The organization's listed invoices (accepted, not deleted) that match, in no particular
    /// order, or `None` when the filter is empty. Tags and groups must belong to the organization; the rules' results
    /// and manual overrides are resolved the same way as everywhere else.
    pub fn matching(&self, s: &State, org_id: &str) -> Result<Option<Vec<String>>, String> {
        if self.is_empty() {
            return Ok(None);
        }
        let catalog = Catalog::of(s);
        if self.tags.iter().any(|id| catalog.tag(org_id, id).is_none()) {
            return Err("This tag does not belong to the organization".into());
        }
        if let Some(group) = &self.missing_group {
            catalog
                .group(org_id, group)
                .ok_or("This tag group does not belong to the organization")?;
        }
        let scope: Option<std::collections::HashSet<&str>> = self
            .ids
            .as_ref()
            .map(|ids| ids.iter().map(String::as_str).collect());
        let ids = s
            .documents
            .iter()
            // Only what the invoice list shows; the rest would be dropped by its query anyway.
            .filter(|d| {
                d.org_id == org_id && d.status == DocStatus::Accepted && d.deleted_at.is_none()
            })
            .filter(|d| !self.auto_accepted || d.auto_accepted)
            .filter(|d| scope.as_ref().is_none_or(|ids| ids.contains(d.id.as_str())))
            .filter(|d| {
                let effective = catalog.effective(org_id, &d.tags);
                let has = |id: &String| effective.iter().any(|t| &t.id == id);
                let tags = match self.mode {
                    _ if self.tags.is_empty() => true,
                    TagMode::All => self.tags.iter().all(has),
                    TagMode::Any => self.tags.iter().any(has),
                };
                let missing = self.missing_group.as_ref().is_none_or(|g| {
                    !effective
                        .iter()
                        .any(|t| catalog.group_of(t).is_some_and(|x| &x.id == g))
                });
                tags && missing && (!self.untagged || effective.is_empty())
            })
            .map(|d| d.id.clone())
            .collect();
        Ok(Some(ids))
    }
}

/// One change applied to many invoices at once. Steps run in this order: reset groups, leave
/// groups empty, remove tags, add tags.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct BulkChange {
    pub add: Vec<String>,
    pub remove: Vec<String>,
    pub reset_groups: Vec<String>,
    pub clear_groups: Vec<String>,
}

/// How one tag of a bulk change lands: invoices that get it, already have it, and the tags it
/// replaces in its group (tag id, chosen by a rule, invoices).
#[derive(Clone, Default)]
struct AddCount {
    added: usize,
    already: usize,
    replaced: Vec<(String, bool, usize)>,
}

/// What a bulk change does: a report for people and the new assignments to save.
pub struct BulkPlan {
    pub report: Value,
    changes: Vec<(usize, TagAssignments)>,
}

impl BulkPlan {
    /// Save the planned assignments. Call on the same state the plan was made from.
    pub fn apply(self, s: &mut State) -> Value {
        for (index, tags) in self.changes {
            s.documents[index].tags = tags;
        }
        self.report
    }
}

/// Work out `change` for the organization's invoices among `ids` without saving anything.
/// It fails, changing nothing, unless every step is possible. The report says, per added tag,
/// how many invoices get it, already have it and which tag it replaces in its group (and
/// whether that tag came from a rule), so a person can confirm before applying.
pub fn plan_bulk(
    s: &State,
    org_id: &str,
    ids: &[String],
    change: &BulkChange,
) -> Result<BulkPlan, String> {
    let catalog = Catalog {
        tags: &s.tags,
        groups: &s.tag_groups,
    };
    let foreign_tag = "A tag does not belong to this organization";
    let foreign_group = "A group does not belong to this organization";
    for id in change.add.iter().chain(&change.remove) {
        catalog.tag(org_id, id).ok_or(foreign_tag)?;
    }
    for id in change.reset_groups.iter().chain(&change.clear_groups) {
        catalog.group(org_id, id).ok_or(foreign_group)?;
    }
    for (i, a) in change.add.iter().enumerate() {
        let group = catalog.tag(org_id, a).and_then(|t| t.group_id.as_deref());
        if group.is_some()
            && change.add[i + 1..]
                .iter()
                .any(|b| catalog.tag(org_id, b).and_then(|t| t.group_id.as_deref()) == group)
        {
            return Err("Choose at most one tag from each group".into());
        }
    }
    if change.add.iter().any(|t| change.remove.contains(t)) {
        return Err("A tag cannot be added and removed at once".into());
    }

    let ids: std::collections::HashSet<&str> = ids.iter().map(String::as_str).collect();
    let mut added: Vec<AddCount> = vec![AddCount::default(); change.add.len()];
    let mut removed = vec![0usize; change.remove.len()];
    let mut matched = 0;
    let (mut undivided, mut still_divided) = (0, 0);
    let mut results = Vec::new();
    for (index, doc) in s
        .documents
        .iter()
        .enumerate()
        .filter(|(_, d)| d.org_id == org_id && ids.contains(d.id.as_str()))
    {
        matched += 1;
        let mut d = doc.clone();
        let before: Vec<&Tag> = catalog.effective(org_id, &d.tags);
        let divided = catalog.shares(org_id, &doc.tags);
        for g in &change.reset_groups {
            catalog.reset_group(&mut d, g)?;
        }
        for g in &change.clear_groups {
            catalog.clear_group(&mut d, g)?;
        }
        let mut kept = false;
        for (i, t) in change.remove.iter().enumerate() {
            // A part without its tag would be missing. Only a person who sees the shares can change them.
            if catalog
                .shares(org_id, &d.tags)
                .is_some_and(|shares| shares.has(t))
            {
                kept = true;
                continue;
            }
            if catalog
                .effective(org_id, &d.tags)
                .iter()
                .any(|x| &x.id == t)
            {
                removed[i] += 1;
            }
            catalog.unassign(&mut d, t)?;
        }
        for (i, t) in change.add.iter().enumerate() {
            let tag = catalog.tag(org_id, t).ok_or(foreign_tag)?;
            if divided.is_some_and(|shares| tag.group_id.as_ref() == Some(&shares.group)) {
                // It gets the whole invoice instead of a part. `undivided` tells that.
                added[i].added += 1;
            } else if before.iter().any(|x| x.id == tag.id) {
                added[i].already += 1;
            } else {
                added[i].added += 1;
                if let Some(group) = catalog.group_of(tag) {
                    if let Some(old) = before
                        .iter()
                        .find(|x| catalog.group_of(x).is_some_and(|g| g.id == group.id))
                    {
                        let from_rule = catalog.pick(org_id, &doc.tags.manual, &group.id).is_none();
                        let replaced = &mut added[i].replaced;
                        match replaced.iter_mut().find(|(id, ..)| id == &old.id) {
                            Some(entry) => entry.2 += 1,
                            None => replaced.push((old.id.clone(), from_rule, 1)),
                        }
                    }
                }
            }
            catalog.assign(&mut d, t)?;
        }
        let ends = divided.is_some() && catalog.shares(org_id, &d.tags).is_none();
        undivided += usize::from(ends);
        still_divided += usize::from(kept && !ends);
        if d.tags != doc.tags {
            results.push((index, d.tags));
        }
    }
    let added: Vec<Value> = change
        .add
        .iter()
        .zip(added)
        .map(|(id, count)| {
            let replaced: Vec<Value> = count
                .replaced
                .into_iter()
                .map(|(tag, from_rule, invoices)| {
                    json!({"tag_id": tag, "from_rule": from_rule, "invoices": invoices})
                })
                .collect();
            json!({
                "tag_id": id,
                "added": count.added,
                "already": count.already,
                "replaced": replaced,
            })
        })
        .collect();
    let removed: Vec<Value> = change
        .remove
        .iter()
        .zip(removed)
        .map(|(id, n)| json!({"tag_id": id, "invoices": n}))
        .collect();
    Ok(BulkPlan {
        report: json!({
            "invoices": matched,
            "changed": results.len(),
            "added": added,
            "removed": removed,
            "undivided": undivided,
            "still_divided": still_divided,
        }),
        changes: results,
    })
}

fn clean_name(name: &str, what: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(format!("Enter a {what} name"));
    }
    Ok(name.to_string())
}

fn check_unique<'a>(
    mut names: impl Iterator<Item = &'a str>,
    name: &str,
    what: &str,
) -> Result<(), String> {
    if names.any(|n| n.to_lowercase() == name.to_lowercase()) {
        return Err(format!("A {what} named \"{name}\" already exists"));
    }
    Ok(())
}

pub fn create_group(
    s: &mut State,
    org_id: &str,
    name: &str,
    requirement: Requirement,
) -> Result<TagGroup, String> {
    let name = clean_name(name, "group")?;
    check_unique(
        s.tag_groups
            .iter()
            .filter(|g| g.org_id == org_id)
            .map(|g| g.name.as_str()),
        &name,
        "group",
    )?;
    let group = TagGroup {
        id: new_id(),
        org_id: org_id.into(),
        name,
        requirement,
        created_at: Utc::now(),
    };
    s.tag_groups.push(group.clone());
    Ok(group)
}

pub fn update_group(
    s: &mut State,
    id: &str,
    name: Option<&str>,
    requirement: Option<Requirement>,
) -> Result<TagGroup, String> {
    let org = s
        .tag_groups
        .iter()
        .find(|g| g.id == id)
        .ok_or("Not found")?
        .org_id
        .clone();
    let name = name.map(|n| clean_name(n, "group")).transpose()?;
    if let Some(name) = &name {
        check_unique(
            s.tag_groups
                .iter()
                .filter(|g| g.org_id == org && g.id != id)
                .map(|g| g.name.as_str()),
            name,
            "group",
        )?;
    }
    let group = s.tag_groups.iter_mut().find(|g| g.id == id).unwrap();
    if let Some(name) = name {
        group.name = name;
    }
    if let Some(r) = requirement {
        group.requirement = r;
    }
    Ok(group.clone())
}

/// Remove a group. Its tags stay, ungrouped, and every invoice keeps the tags it shows: rule
/// choices that a manual choice or an emptied group hid are excluded, so they don't reappear.
pub fn delete_group(s: &mut State, id: &str) -> Result<(), String> {
    let Some(group) = s.tag_groups.iter().find(|g| g.id == id).cloned() else {
        return Err("Not found".into());
    };
    let users = pattern_users(s, &group);
    if !users.is_empty() {
        return Err(format!(
            "“{}” names export folders in {}. Remove it from the export pattern first.",
            group.name,
            users.join(", ")
        ));
    }
    let org = group.org_id.as_str();
    if let Some(users) = crate::shares::in_use(s, org, |group, _| group == id) {
        return Err(format!("“{}” cannot be deleted. {users}.", group.name));
    }
    let members: Vec<String> = s
        .tags
        .iter()
        .filter(|t| t.group_id.as_deref() == Some(id) && t.org_id == group.org_id)
        .map(|t| t.id.clone())
        .collect();
    let catalog = Catalog {
        tags: &s.tags,
        groups: &s.tag_groups,
    };
    for doc in s.documents.iter_mut().filter(|d| d.org_id == group.org_id) {
        let shown = catalog.pick(&doc.org_id, &doc.tags.manual, id).or_else(|| {
            if doc.tags.cleared_groups.iter().any(|g| g == id) {
                None
            } else {
                catalog.pick(&doc.org_id, &doc.tags.automatic, id)
            }
        });
        let a = &mut doc.tags;
        // Only ignored invoices still have shares that count.
        a.automatic_shares.take_if(|shares| shares.group == id);
        a.shares.take_if(|shares| shares.group == id);
        for tag in &members {
            let hidden = a.automatic.contains(tag) && shown.is_none_or(|t| &t.id != tag);
            if hidden && !a.excluded.contains(tag) {
                a.excluded.push(tag.clone());
            }
        }
    }
    s.tag_groups.retain(|g| g.id != id);
    for tag in s
        .tags
        .iter_mut()
        .filter(|t| t.group_id.as_deref() == Some(id))
    {
        tag.group_id = None;
    }
    for doc in &mut s.documents {
        doc.tags.cleared_groups.retain(|g| g != id);
        // Shares of a rule that a person had replaced.
        doc.tags
            .automatic_shares
            .take_if(|shares| shares.group == id);
    }
    Ok(())
}

/// Export patterns that refer to a group: deleting it would leave them pointing at nothing.
fn pattern_users(s: &State, group: &TagGroup) -> Vec<String> {
    let uses = |p: &ExportPattern| {
        crate::template::pattern_group_ids(p)
            .iter()
            .any(|g| g == &group.id)
    };
    let Some(org) = s.organizations.iter().find(|o| o.id == group.org_id) else {
        return vec![];
    };
    let mut users = vec![];
    if uses(&org.export_pattern) {
        users.push("the organization export pattern".to_string());
    }
    for d in s.destinations.iter().filter(|d| {
        d.org_id == org.id
            && crate::export::package::resolve(s, d).map_or_else(
                |_| crate::export::package::legacy_id(&d.kind) == "billcraft-folder",
                |(_, manifest)| {
                    matches!(
                        manifest.host_capability,
                        crate::export::package::Access::Folder { .. }
                    )
                },
            )
    }) {
        let p = crate::export::pattern_for(d, org);
        if p != org.export_pattern && uses(&p) {
            let name = if d.name.is_empty() {
                "a folder destination"
            } else {
                &d.name
            };
            users.push(format!("the pattern of “{name}”"));
        }
    }
    users
}

fn check_group(s: &State, org_id: &str, group_id: Option<&str>) -> Result<(), String> {
    match group_id {
        Some(g) if !s.tag_groups.iter().any(|x| x.id == g && x.org_id == org_id) => {
            Err("This group does not belong to the organization".into())
        }
        _ => Ok(()),
    }
}

pub fn create_tag(
    s: &mut State,
    org_id: &str,
    name: &str,
    group_id: Option<&str>,
) -> Result<Tag, String> {
    let name = clean_name(name, "tag")?;
    check_unique(
        s.tags
            .iter()
            .filter(|t| t.org_id == org_id)
            .map(|t| t.name.as_str()),
        &name,
        "tag",
    )?;
    check_group(s, org_id, group_id)?;
    let tag = Tag {
        id: new_id(),
        org_id: org_id.into(),
        name,
        group_id: group_id.map(Into::into),
        exclude_from_erp: false,
        created_at: Utc::now(),
    };
    s.tags.push(tag.clone());
    Ok(tag)
}

/// The cleaned name a tag can be renamed to, or why it can't.
pub fn check_rename(s: &State, id: &str, name: &str) -> Result<String, String> {
    let org = &s
        .tags
        .iter()
        .find(|t| t.id == id)
        .ok_or("Not found")?
        .org_id;
    let name = clean_name(name, "tag")?;
    check_unique(
        s.tags
            .iter()
            .filter(|t| &t.org_id == org && t.id != id)
            .map(|t| t.name.as_str()),
        &name,
        "tag",
    )?;
    Ok(name)
}

pub fn rename_tag(s: &mut State, id: &str, name: &str) -> Result<Tag, String> {
    let name = check_rename(s, id, name)?;
    let tag = s.tags.iter_mut().find(|t| t.id == id).unwrap();
    tag.name = name;
    Ok(tag.clone())
}

/// Remove a tag and take it off every invoice and tagging rule. A rule left without tags is
/// disabled; returns the names of the rules that were.
pub fn delete_tag(s: &mut State, id: &str) -> Result<Vec<String>, String> {
    let tag = s.tags.iter().find(|t| t.id == id).ok_or("Not found")?;
    // Without the tag, the ERP sync would start to include its invoices.
    if tag.exclude_from_erp {
        return Err(format!(
            "“{}” keeps invoices out of the ERP. Turn that off under Settings → ERP Mappings first.",
            tag.name
        ));
    }
    let uses = |_: &str, parts: &[Share]| parts.iter().any(|part| part.tag == id);
    if let Some(users) = crate::shares::in_use(s, &tag.org_id, uses) {
        return Err(format!("“{}” cannot be deleted. {users}.", tag.name));
    }
    s.tags.retain(|t| t.id != id);
    for doc in &mut s.documents {
        let a = &mut doc.tags;
        // Shares of a rule that a person had replaced, and those of ignored invoices.
        a.automatic_shares.take_if(|shares| shares.has(id));
        a.shares.take_if(|shares| shares.has(id));
        for list in [&mut a.automatic, &mut a.manual, &mut a.excluded] {
            list.retain(|t| t != id);
        }
        a.automatic_sources.remove(id);
    }
    let mut disabled = Vec::new();
    for rule in s
        .tagging_rules
        .iter_mut()
        .filter(|r| r.tags.iter().any(|t| t == id))
    {
        rule.tags.retain(|t| t != id);
        if rule.tags.is_empty() && rule.shares.is_none() && rule.enabled {
            rule.enabled = false;
            disabled.push(rule.name.clone());
        }
    }
    Ok(disabled)
}

/// How many invoices (not deleted) have each tag in effect.
pub fn usage(s: &State, org_id: &str) -> std::collections::HashMap<String, usize> {
    let catalog = Catalog::of(s);
    let mut out = std::collections::HashMap::new();
    for doc in s
        .documents
        .iter()
        .filter(|d| d.org_id == org_id && d.deleted_at.is_none())
    {
        for tag in catalog.effective(org_id, &doc.tags) {
            *out.entry(tag.id.clone()).or_insert(0) += 1;
        }
    }
    out
}

/// How many of the organization's listed invoices (accepted, not deleted) miss each group's tag,
/// optional groups included. The population is the one the invoice list shows, so a count
/// matches the list its shortcut opens.
pub fn missing_counts(s: &State, org_id: &str) -> std::collections::HashMap<String, usize> {
    let catalog = Catalog::of(s);
    let groups: Vec<&TagGroup> = s.tag_groups.iter().filter(|g| g.org_id == org_id).collect();
    let mut out: std::collections::HashMap<String, usize> =
        groups.iter().map(|g| (g.id.clone(), 0)).collect();
    for doc in s
        .documents
        .iter()
        .filter(|d| d.org_id == org_id && d.status == DocStatus::Accepted && d.deleted_at.is_none())
    {
        let effective = catalog.effective(org_id, &doc.tags);
        for group in &groups {
            let has = effective
                .iter()
                .any(|t| catalog.group_of(t).is_some_and(|x| x.id == group.id));
            if !has {
                *out.entry(group.id.clone()).or_insert(0) += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(id: &str, org: &str) -> Document {
        serde_json::from_value(json!({
            "id": id, "org_id": org, "type": "invoice", "date": "2026-12-01",
            "vendor": "Acme", "invoice_id": id, "provider": "local",
            "pdf_file": "x.pdf", "created_at": "2026-12-01T00:00:00Z"
        }))
        .unwrap()
    }

    fn names(s: &State, d: &Document) -> Vec<String> {
        Catalog::of(s)
            .effective(&d.org_id, &d.tags)
            .iter()
            .map(|t| t.name.clone())
            .collect()
    }

    fn setup() -> (State, [String; 5]) {
        let mut s = State::default();
        let cc = create_group(&mut s, "o1", "Cost center", Requirement::Error).unwrap();
        let proj = create_group(&mut s, "o1", "Project", Requirement::Optional).unwrap();
        let a = create_tag(&mut s, "o1", "CC-100", Some(&cc.id)).unwrap();
        let b = create_tag(&mut s, "o1", "CC-200", Some(&cc.id)).unwrap();
        let p = create_tag(&mut s, "o1", "Apollo", Some(&proj.id)).unwrap();
        let u1 = create_tag(&mut s, "o1", "Travel", None).unwrap();
        let u2 = create_tag(&mut s, "o1", "Hardware", None).unwrap();
        s.documents.push(doc("d1", "o1"));
        (s, [a.id, b.id, p.id, u1.id, u2.id])
    }

    fn assign(s: &mut State, tag: &str) {
        let catalog = Catalog {
            tags: &s.tags.clone(),
            groups: &s.tag_groups.clone(),
        };
        catalog.assign(&mut s.documents[0], tag).unwrap();
    }

    #[test]
    fn second_tag_from_a_group_replaces_the_first_and_keeps_others() {
        let (mut s, [a, b, p, u1, u2]) = setup();
        for t in [&a, &p, &u1, &u2, &b] {
            assign(&mut s, t);
        }
        assert_eq!(
            names(&s, &s.documents[0]),
            ["CC-200", "Apollo", "Travel", "Hardware"]
        );
        assert_eq!(s.documents[0].tags.manual.len(), 4);
    }

    #[test]
    fn names_are_required_and_unique_per_organization() {
        let (mut s, _) = setup();
        assert!(create_tag(&mut s, "o1", "  ", None).is_err());
        assert!(create_tag(&mut s, "o1", "travel", None).is_err());
        assert!(create_group(&mut s, "o1", "COST CENTER", Requirement::Optional).is_err());
        assert!(create_tag(&mut s, "o2", "Travel", None).is_ok());
        let group = s.tag_groups[0].id.clone();
        let tag = s.tags[0].id.clone();
        assert_eq!(rename_tag(&mut s, &tag, " CC-150 ").unwrap().name, "CC-150");
        assert!(rename_tag(&mut s, &tag, "Hardware").is_err());
        assert_eq!(
            update_group(&mut s, &group, Some("Kostenstelle"), None)
                .unwrap()
                .name,
            "Kostenstelle"
        );
    }

    #[test]
    fn tags_and_groups_stay_in_their_organization() {
        let (mut s, _) = setup();
        let other = create_group(&mut s, "o2", "Other", Requirement::Optional).unwrap();
        assert!(create_tag(&mut s, "o1", "X", Some(&other.id)).is_err());
        let foreign = create_tag(&mut s, "o2", "Foreign", None).unwrap();
        let catalog = Catalog {
            tags: &s.tags.clone(),
            groups: &s.tag_groups.clone(),
        };
        assert!(catalog.assign(&mut s.documents[0], &foreign.id).is_err());
        s.documents[0].tags.manual.push(foreign.id);
        assert!(names(&s, &s.documents[0]).is_empty());
    }

    #[test]
    fn required_groups_use_the_effective_assignment() {
        let (mut s, [a, b, ..]) = setup();
        let catalog = Catalog {
            tags: &s.tags.clone(),
            groups: &s.tag_groups.clone(),
        };
        let d = &mut s.documents[0];
        assert_eq!(catalog.blocking(d).len(), 1);
        d.tags.automatic.push(a.clone());
        assert!(catalog.blocking(d).is_empty());
        catalog.unassign(d, &a).unwrap();
        assert_eq!(d.tags.cleared_groups.len(), 1);
        assert_eq!(catalog.blocking(d)[0].name, "Cost center");
        catalog.assign(d, &b).unwrap();
        assert!(catalog.blocking(d).is_empty());
        assert!(d.tags.cleared_groups.is_empty());
        let mut warn = s.tag_groups.clone();
        warn[0].requirement = Requirement::Warning;
        let catalog = Catalog {
            tags: &s.tags,
            groups: &warn,
        };
        let empty = doc("d2", "o1");
        assert!(catalog.blocking(&empty).is_empty());
        assert_eq!(catalog.missing(&empty.org_id, &empty.tags).len(), 1);
    }

    #[test]
    fn removing_a_tag_the_invoice_does_not_show_changes_nothing() {
        let (mut s, [a, b, ..]) = setup();
        s.documents[0].tags.automatic.push(a.clone());
        assign(&mut s, &b);
        let catalog = Catalog {
            tags: &s.tags.clone(),
            groups: &s.tag_groups.clone(),
        };
        let before = s.documents[0].tags.clone();
        catalog.unassign(&mut s.documents[0], &a).unwrap();
        assert_eq!(s.documents[0].tags, before);
        // Removing the manual choice leaves the group empty on purpose; rules don't refill it.
        catalog.unassign(&mut s.documents[0], &b).unwrap();
        assert!(names(&s, &s.documents[0]).is_empty());
        assert_eq!(
            s.documents[0].tags.cleared_groups,
            [s.tag_groups[0].id.clone()]
        );
    }

    #[test]
    fn a_refused_rename_changes_nothing() {
        let (s, [_, b, ..]) = setup();
        assert!(check_rename(&s, &b, "Travel").is_err());
        assert_eq!(check_rename(&s, &b, " CC-250 ").unwrap(), "CC-250");
        assert_eq!(s.tags[1].name, "CC-200");
    }

    #[test]
    fn removed_automatic_ungrouped_tags_stay_removed() {
        let (mut s, [.., u1, _]) = setup();
        s.documents[0].tags.automatic.push(u1.clone());
        let catalog = Catalog {
            tags: &s.tags.clone(),
            groups: &s.tag_groups.clone(),
        };
        catalog.unassign(&mut s.documents[0], &u1).unwrap();
        assert!(names(&s, &s.documents[0]).is_empty());
        assign(&mut s, &u1);
        assert_eq!(names(&s, &s.documents[0]), ["Travel"]);
    }

    fn catalog(s: &State) -> (Vec<Tag>, Vec<TagGroup>) {
        (s.tags.clone(), s.tag_groups.clone())
    }

    fn rerun(s: &mut State, automatic: &[&String]) {
        let (tags, groups) = catalog(s);
        let ids: Vec<String> = automatic.iter().map(|t| t.to_string()).collect();
        Catalog {
            tags: &tags,
            groups: &groups,
        }
        .set_automatic(&mut s.documents[0], &ids);
    }

    #[test]
    fn deleting_a_group_keeps_what_invoices_show() {
        let (mut s, [a, b, p, ..]) = setup();
        let (cc, project) = (s.tag_groups[0].id.clone(), s.tag_groups[1].id.clone());
        s.documents.push(doc("d2", "o1"));
        // d1: a rule chose CC-100 and Apollo; a person picked CC-200 and left Project empty.
        // d2: the rule's CC-100 shows.
        for d in &mut s.documents {
            d.tags.automatic = vec![a.clone(), p.clone()];
        }
        let (tags, groups) = catalog(&s);
        let c = Catalog {
            tags: &tags,
            groups: &groups,
        };
        c.assign(&mut s.documents[0], &b).unwrap();
        c.clear_group(&mut s.documents[0], &project).unwrap();
        c.clear_group(&mut s.documents[1], &project).unwrap();
        assert_eq!(names(&s, &s.documents[0]), ["CC-200"]);
        delete_group(&mut s, &cc).unwrap();
        delete_group(&mut s, &project).unwrap();
        assert_eq!(names(&s, &s.documents[0]), ["CC-200"]);
        assert_eq!(names(&s, &s.documents[1]), ["CC-100"]);
        assert!(s.documents.iter().all(|d| d.tags.cleared_groups.is_empty()));
    }

    #[test]
    fn rerunning_rules_keeps_manual_overrides_and_reset_reveals_the_rule() {
        let (mut s, [a, b, _, u1, u2]) = setup();
        let cc = s.tag_groups[0].id.clone();
        rerun(&mut s, &[&a, &u1]);
        assert_eq!(names(&s, &s.documents[0]), ["CC-100", "Travel"]);
        assign(&mut s, &b);
        assign(&mut s, &u2);
        // A rerun with another result changes only the automatic layer.
        rerun(&mut s, &[&a]);
        assert_eq!(names(&s, &s.documents[0]), ["CC-200", "Hardware"]);
        assert_eq!(s.documents[0].tags.manual, [b.clone(), u2.clone()]);
        let (tags, groups) = catalog(&s);
        let c = Catalog {
            tags: &tags,
            groups: &groups,
        };
        // The hidden rule result stays visible.
        let details = c.details("o1", &s.documents[0].tags);
        assert_eq!(details["groups"][0]["source"], "manual");
        assert_eq!(details["groups"][0]["tag_id"], json!(b));
        assert_eq!(details["groups"][0]["automatic_tag_id"], json!(a));
        c.reset_group(&mut s.documents[0], &cc).unwrap();
        assert_eq!(names(&s, &s.documents[0]), ["CC-100", "Hardware"]);
        // A later rule result shows directly once the group is automatic again.
        rerun(&mut s, &[&b]);
        assert_eq!(names(&s, &s.documents[0]), ["CC-200", "Hardware"]);
        let details = c.details("o1", &s.documents[0].tags);
        assert_eq!(details["groups"][0]["source"], "automatic");
        assert_eq!(details["ungrouped"][0]["manual"], true);
        c.reset_tag(&mut s.documents[0], &u2).unwrap();
        assert_eq!(names(&s, &s.documents[0]), ["CC-200"]);
        assert!(c.reset_group(&mut s.documents[0], "other").is_err());
    }

    #[test]
    fn excluded_automatic_tags_can_be_reset() {
        let (mut s, [.., u1, _]) = setup();
        rerun(&mut s, &[&u1]);
        let (tags, groups) = catalog(&s);
        let c = Catalog {
            tags: &tags,
            groups: &groups,
        };
        c.unassign(&mut s.documents[0], &u1).unwrap();
        rerun(&mut s, &[&u1]);
        assert!(names(&s, &s.documents[0]).is_empty());
        let details = c.details("o1", &s.documents[0].tags);
        assert_eq!(details["ungrouped"][0]["excluded"], true);
        assert_eq!(details["ungrouped"][0]["effective"], false);
        c.reset_tag(&mut s.documents[0], &u1).unwrap();
        assert_eq!(names(&s, &s.documents[0]), ["Travel"]);
    }

    #[test]
    fn groups_left_empty_stay_empty_and_required_ones_stay_missing() {
        let (mut s, [a, _, p, ..]) = setup();
        let (cc, project) = (s.tag_groups[0].id.clone(), s.tag_groups[1].id.clone());
        let (tags, groups) = catalog(&s);
        let c = Catalog {
            tags: &tags,
            groups: &groups,
        };
        // Emptied before any rule ran: later rule results don't fill it.
        c.clear_group(&mut s.documents[0], &project).unwrap();
        c.clear_group(&mut s.documents[0], &cc).unwrap();
        rerun(&mut s, &[&a, &p]);
        assert!(names(&s, &s.documents[0]).is_empty());
        let d = &s.documents[0];
        assert_eq!(c.details("o1", &d.tags)["groups"][1]["source"], "cleared");
        assert_eq!(
            c.details("o1", &d.tags)["groups"][1]["automatic_tag_id"],
            json!(p)
        );
        // An optional group left empty is fine; a required one is still missing and blocks.
        let missing: Vec<&str> = c
            .missing("o1", &d.tags)
            .iter()
            .map(|g| g.name.as_str())
            .collect();
        assert_eq!(missing, ["Cost center"]);
        assert_eq!(c.blocking(d).len(), 1);
        c.reset_group(&mut s.documents[0], &project).unwrap();
        assert_eq!(names(&s, &s.documents[0]), ["Apollo"]);
    }

    #[test]
    fn set_automatic_ignores_foreign_and_repeated_tags() {
        let (mut s, [a, ..]) = setup();
        let foreign = create_tag(&mut s, "o2", "Foreign", None).unwrap().id;
        rerun(&mut s, &[&a, &foreign, &a]);
        assert_eq!(s.documents[0].tags.automatic, [a]);
    }

    #[test]
    fn bulk_changes_report_replacements_and_save_only_when_applied() {
        let (mut s, [a, b, p, u1, _]) = setup();
        s.documents.push(doc("d2", "o1"));
        s.documents.push(doc("d3", "o1"));
        s.documents.push(doc("x", "o2"));
        s.documents[0].tags.automatic.push(a.clone());
        s.documents[1].tags.manual.push(b.clone());
        let ids: Vec<String> = ["d1", "d2", "d3", "x"].map(String::from).into();
        let change = BulkChange {
            add: vec![b.clone(), u1.clone()],
            ..Default::default()
        };
        let before = s.documents.clone();
        let report = plan_bulk(&s, "o1", &ids, &change).unwrap().report;
        assert_eq!(report["invoices"], 3);
        assert_eq!(report["changed"], 3);
        assert_eq!(report["added"][0]["added"], 2);
        assert_eq!(report["added"][0]["already"], 1);
        assert_eq!(
            report["added"][0]["replaced"],
            json!([{"tag_id": a, "from_rule": true, "invoices": 1}])
        );
        assert_eq!(report["added"][1]["added"], 3);
        let unchanged = |s: &State, before: &[Document]| {
            s.documents
                .iter()
                .zip(before)
                .all(|(x, y)| x.tags == y.tags)
        };
        assert!(unchanged(&s, &before), "a preview saves nothing");

        plan_bulk(&s, "o1", &ids, &change).unwrap().apply(&mut s);
        for d in &s.documents[..3] {
            assert_eq!(names(&s, d), ["CC-200", "Travel"]);
        }
        assert!(s.documents[3].tags.is_empty());

        // Remove and reset in bulk.
        let cc = s.tag_groups[0].id.clone();
        let change = BulkChange {
            remove: vec![u1.clone()],
            reset_groups: vec![cc],
            ..Default::default()
        };
        let report = plan_bulk(&s, "o1", &ids, &change).unwrap().apply(&mut s);
        assert_eq!(report["removed"][0]["invoices"], 3);
        assert_eq!(names(&s, &s.documents[0]), ["CC-100"]);
        assert!(names(&s, &s.documents[1]).is_empty());

        // Refused changes save nothing.
        let before = s.documents.clone();
        for change in [
            BulkChange {
                add: vec![a.clone(), b.clone()],
                ..Default::default()
            },
            BulkChange {
                add: vec![p.clone()],
                remove: vec![p.clone()],
                ..Default::default()
            },
            BulkChange {
                clear_groups: vec!["nope".into()],
                ..Default::default()
            },
        ] {
            assert!(plan_bulk(&s, "o1", &ids, &change).is_err());
        }
        assert!(unchanged(&s, &before));
    }

    #[test]
    fn deleting_tags_and_groups_cleans_up_invoices() {
        let (mut s, [a, _, p, u1, _]) = setup();
        for t in [&a, &p, &u1] {
            assign(&mut s, t);
        }
        let project = s.tag_groups[1].id.clone();
        s.documents[0].tags.cleared_groups.push(project.clone());
        delete_group(&mut s, &project).unwrap();
        assert!(s.documents[0].tags.cleared_groups.is_empty());
        assert_eq!(names(&s, &s.documents[0]), ["CC-100", "Apollo", "Travel"]);
        delete_tag(&mut s, &a).unwrap();
        assert!(!s.documents[0].tags.manual.contains(&a));
        assert_eq!(names(&s, &s.documents[0]), ["Apollo", "Travel"]);
        assert_eq!(usage(&s, "o1").get(&p), Some(&1));
    }

    #[test]
    fn filters_use_effective_tags_and_find_missing_groups() {
        let (mut s, [a, b, p, u1, _]) = setup();
        for id in ["d2", "d3", "d4"] {
            s.documents.push(doc(id, "o1"));
        }
        s.documents.push(doc("x1", "o2"));
        let (cc, project) = (s.tag_groups[0].id.clone(), s.tag_groups[1].id.clone());
        let (tags, groups) = catalog(&s);
        let c = Catalog {
            tags: &tags,
            groups: &groups,
        };
        // d1: a rule chose CC-100, a person chose CC-200. d2: rule CC-100 and Travel.
        // d3: rule CC-100 but the group was left empty, plus Apollo. d4: nothing.
        c.set_automatic(&mut s.documents[0], std::slice::from_ref(&a));
        c.assign(&mut s.documents[0], &b).unwrap();
        c.set_automatic(&mut s.documents[1], &[a.clone(), u1.clone()]);
        c.set_automatic(&mut s.documents[2], std::slice::from_ref(&a));
        c.clear_group(&mut s.documents[2], &cc).unwrap();
        c.assign(&mut s.documents[2], &p).unwrap();
        let run = |s: &State, f: TagFilter| {
            let mut ids = f.matching(s, "o1").unwrap().unwrap();
            ids.sort();
            ids
        };
        let tags = |ids: &[&String], mode| TagFilter {
            tags: ids.iter().map(|id| id.to_string()).collect(),
            mode,
            ..Default::default()
        };
        // The manual choice decides, not the hidden rule result.
        assert_eq!(run(&s, tags(&[&a], TagMode::All)), ["d2"]);
        assert_eq!(run(&s, tags(&[&b], TagMode::All)), ["d1"]);
        assert_eq!(run(&s, tags(&[&a, &u1], TagMode::All)), ["d2"]);
        assert_eq!(run(&s, tags(&[&b, &u1], TagMode::Any)), ["d1", "d2"]);
        assert!(run(&s, tags(&[&b, &u1], TagMode::All)).is_empty());
        let missing = |group: &String| TagFilter {
            missing_group: Some(group.clone()),
            ..Default::default()
        };
        // Left empty counts as missing; optional groups can be searched too.
        assert_eq!(run(&s, missing(&cc)), ["d3", "d4"]);
        assert_eq!(run(&s, missing(&project)), ["d1", "d2", "d4"]);
        let untagged = TagFilter {
            untagged: true,
            ..Default::default()
        };
        assert_eq!(run(&s, untagged.clone()), ["d4"]);
        // Filters combine with each other and with an invoice scope.
        let scoped = TagFilter {
            ids: Some(vec!["d3".into(), "d4".into(), "x1".into()]),
            missing_group: Some(cc.clone()),
            tags: vec![p.clone()],
            ..Default::default()
        };
        assert_eq!(run(&s, scoped), ["d3"]);
        // Assigning a tag from the group takes the invoice out of the missing result.
        c.assign(&mut s.documents[3], &a).unwrap();
        assert_eq!(run(&s, missing(&cc)), ["d3"]);
        assert!(TagFilter::default().matching(&s, "o1").unwrap().is_none());
        // Inbox and deleted invoices are not listed, so they never match.
        s.documents[1].status = DocStatus::Pending;
        s.documents[2].deleted_at = Some(Utc::now());
        assert_eq!(run(&s, missing(&project)), ["d1", "d4"]);
        assert!(run(&s, missing(&cc)).is_empty());
    }

    #[test]
    fn required_groups_set_to_warn_stay_discoverable() {
        let (mut s, _) = setup();
        let cc = s.tag_groups[0].id.clone();
        update_group(&mut s, &cc, None, Some(Requirement::Warning)).unwrap();
        let f = TagFilter {
            missing_group: Some(cc),
            ..Default::default()
        };
        assert_eq!(f.matching(&s, "o1").unwrap(), Some(vec!["d1".to_string()]));
    }

    #[test]
    fn filters_stay_in_their_organization() {
        let (mut s, [a, ..]) = setup();
        let foreign_group = create_group(&mut s, "o2", "CC", Requirement::Error).unwrap();
        let foreign_tag = create_tag(&mut s, "o2", "CC-1", None).unwrap();
        let mut other = doc("x1", "o2");
        other.tags.manual.push(foreign_tag.id.clone());
        s.documents.push(other);
        let tag = |id: &str| TagFilter {
            tags: vec![id.into()],
            ..Default::default()
        };
        assert!(tag(&foreign_tag.id).matching(&s, "o1").is_err());
        assert!(tag(&a).matching(&s, "o2").is_err());
        let group = TagFilter {
            missing_group: Some(foreign_group.id),
            ..Default::default()
        };
        assert!(group.matching(&s, "o1").is_err());
        let scope = TagFilter {
            ids: Some(vec!["x1".into()]),
            ..Default::default()
        };
        assert_eq!(scope.matching(&s, "o1").unwrap(), Some(vec![]));
    }
}
