//! Tagging rules: conditions on the vendor, the email subject and the PDF text that give
//! invoices tags automatically.
//!
//! An organization's enabled rules run in their order. A rule matches when every condition
//! holds. Within a group the first matching rule wins; a matching rule still adds its tags of
//! other groups and its ungrouped tags. The result replaces the invoice's automatic layer
//! (`crate::tags::Catalog::set_rule_results`), so manual overrides keep their precedence and
//! running the rules again never duplicates a tag.
//!
//! Rules run for new invoices when they arrive, again once their PDF text has been read, and
//! when a person changes an invoice's vendor. Changing a rule never rewrites older invoices by
//! itself: `plan_reevaluation` previews and applies that explicitly.
use crate::model::*;
use crate::pdf_text::PdfText;
use crate::tags::Catalog;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use std::cell::OnceCell;
use std::collections::BTreeMap;

/// Text as rules compare it: lower case, with every run of spaces and line breaks as one space.
pub fn normalize(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

// ---------- managing rules ----------

/// The fields of a rule to create or change; missing fields stay as they are.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct RuleInput {
    pub name: Option<String>,
    pub enabled: Option<bool>,
    pub conditions: Option<Vec<Condition>>,
    pub tags: Option<Vec<String>>,
    /// The ID of saved shares, or empty text for none.
    pub shares: Option<String>,
}

/// Check a rule against its organization and tidy its texts.
fn check(s: &State, rule: &mut TaggingRule) -> Result<(), String> {
    let org = rule.org_id.clone();
    rule.name = rule.name.trim().to_string();
    if rule.name.is_empty() {
        return Err("Enter a rule name".into());
    }
    if s.tagging_rules.iter().any(|r| {
        r.org_id == org && r.id != rule.id && r.name.to_lowercase() == rule.name.to_lowercase()
    }) {
        return Err(format!("A rule named \"{}\" already exists", rule.name));
    }
    if rule.conditions.is_empty() {
        return Err("Add at least one condition".into());
    }
    for condition in &mut rule.conditions {
        match condition {
            Condition::Vendor { vendor_id } => {
                if !s
                    .vendors
                    .iter()
                    .any(|v| &v.id == vendor_id && v.org_id == org)
                {
                    return Err("Choose a vendor of this organization".into());
                }
            }
            Condition::SubjectContains { text } | Condition::PdfContains { text } => {
                *text = text.trim().to_string();
                if text.is_empty() {
                    return Err("Enter the text a condition looks for".into());
                }
            }
        }
    }
    if rule.tags.is_empty() && rule.shares.is_none() && rule.enabled {
        return Err("Choose at least one tag".into());
    }
    let catalog = Catalog::of(s);
    let mut groups = Vec::new();
    if let Some(id) = &rule.shares {
        let saved = s.saved_shares.iter();
        let saved = saved
            .filter(|saved| saved.org_id == org)
            .find(|saved| saved.id == *id);
        groups.push(
            saved
                .ok_or("These saved shares do not exist")?
                .group
                .clone(),
        );
    }
    for (i, id) in rule.tags.iter().enumerate() {
        let tag = catalog
            .tag(&org, id)
            .ok_or("A tag does not belong to this organization")?;
        if rule.tags[..i].contains(id) {
            return Err("A tag is listed twice".into());
        }
        if let Some(group) = catalog.group_of(tag) {
            if groups.contains(&group.id) {
                return Err(format!(
                    "Choose at most one tag from the group \"{}\"",
                    group.name
                ));
            }
            groups.push(group.id.clone());
        }
    }
    Ok(())
}

fn apply_input(rule: &mut TaggingRule, input: RuleInput) {
    if let Some(name) = input.name {
        rule.name = name;
    }
    if let Some(enabled) = input.enabled {
        rule.enabled = enabled;
    }
    if let Some(conditions) = input.conditions {
        rule.conditions = conditions;
    }
    if let Some(tags) = input.tags {
        rule.tags = tags;
    }
    if let Some(shares) = input.shares {
        rule.shares = Some(shares).filter(|id| !id.is_empty());
    }
}

/// Add a rule at the end of the organization's rules (lowest priority).
pub fn create_rule(s: &mut State, org_id: &str, input: RuleInput) -> Result<TaggingRule, String> {
    let mut rule = TaggingRule {
        id: new_id(),
        org_id: org_id.into(),
        name: String::new(),
        enabled: true,
        conditions: vec![],
        tags: vec![],
        shares: None,
        created_at: Utc::now(),
    };
    apply_input(&mut rule, input);
    check(s, &mut rule)?;
    s.tagging_rules.push(rule.clone());
    Ok(rule)
}

pub fn update_rule(
    s: &mut State,
    org_id: &str,
    id: &str,
    input: RuleInput,
) -> Result<TaggingRule, String> {
    let index = s
        .tagging_rules
        .iter()
        .position(|r| r.id == id && r.org_id == org_id)
        .ok_or("Not found")?;
    let mut rule = s.tagging_rules[index].clone();
    apply_input(&mut rule, input);
    check(s, &mut rule)?;
    s.tagging_rules[index] = rule.clone();
    Ok(rule)
}

pub fn delete_rule(s: &mut State, org_id: &str, id: &str) -> Result<(), String> {
    let before = s.tagging_rules.len();
    s.tagging_rules
        .retain(|r| !(r.id == id && r.org_id == org_id));
    if s.tagging_rules.len() == before {
        return Err("Not found".into());
    }
    Ok(())
}

/// Put the organization's rules in the order of `ids`, which must list each of them once.
pub fn reorder(s: &mut State, org_id: &str, ids: &[String]) -> Result<(), String> {
    let mut current: Vec<&String> = s
        .tagging_rules
        .iter()
        .filter(|r| r.org_id == org_id)
        .map(|r| &r.id)
        .collect();
    let mut wanted: Vec<&String> = ids.iter().collect();
    current.sort();
    wanted.sort();
    if current != wanted {
        return Err("List every rule of the organization once".into());
    }
    let mut ordered = ids.iter().map(|id| {
        s.tagging_rules
            .iter()
            .find(|r| &r.id == id && r.org_id == org_id)
            .cloned()
            .unwrap()
    });
    let rules: Vec<TaggingRule> = s
        .tagging_rules
        .iter()
        .map(|r| {
            if r.org_id == org_id {
                ordered.next().unwrap()
            } else {
                r.clone()
            }
        })
        .collect();
    s.tagging_rules = rules;
    Ok(())
}

/// A deleted vendor can't match any more: disable the rules that test for it, so that is
/// visible, rather than dropping the condition and matching more invoices. Returns the names of
/// the rules that were disabled.
pub fn disable_for_vendor(s: &mut State, vendor_id: &str) -> Vec<String> {
    let mut names = Vec::new();
    for rule in s.tagging_rules.iter_mut().filter(|r| {
        r.conditions
            .iter()
            .any(|c| matches!(c, Condition::Vendor { vendor_id: v } if v == vendor_id))
    }) {
        if rule.enabled {
            rule.enabled = false;
            names.push(rule.name.clone());
        }
    }
    names
}

/// Rules that test for the duplicate now test for the vendor that stays. Returns the names of these
/// rules and of those that were disabled: a rule that tested for both vendors never matched, and must
/// not start to.
pub fn move_vendor(rules: &mut [TaggingRule], from: &str, to: &str) -> (Vec<String>, Vec<String>) {
    let (mut moved, mut disabled) = (Vec::new(), Vec::new());
    for rule in rules {
        let tests = |id: &str| {
            let mut conditions = rule.conditions.iter();
            conditions.any(|c| matches!(c, Condition::Vendor { vendor_id } if vendor_id == id))
        };
        if !tests(from) {
            continue;
        }
        if tests(to) {
            if rule.enabled {
                rule.enabled = false;
                disabled.push(rule.name.clone());
            }
            let gone = Condition::Vendor {
                vendor_id: from.into(),
            };
            rule.conditions.retain(|condition| *condition != gone);
            continue;
        }
        moved.push(rule.name.clone());
        for condition in &mut rule.conditions {
            if let Condition::Vendor { vendor_id } = condition {
                if vendor_id == from {
                    *vendor_id = to.into();
                }
            }
        }
    }
    (moved, disabled)
}

// ---------- evaluation ----------

/// What the rules decide for one invoice.
#[derive(Debug, Default, PartialEq)]
pub struct Evaluation {
    /// The automatic tags with the rule that chose each, in rule order.
    pub results: Vec<(String, String)>,
    /// How a rule divides the invoice. Only the first rule with shares does.
    pub shares: Option<Shares>,
    /// Rules that could not be decided because the PDF text is missing, failed or incomplete.
    pub undecided: Vec<String>,
    /// Tags that the undecided rules would add if they matched.
    pub possible: Vec<String>,
    /// Some rule waits for PDF text that has not been read yet.
    pub text_pending: bool,
    /// The PDF text status when a rule looked at it: "pending" or a `TextStatus`.
    pub text_status: Option<&'static str>,
    /// Fingerprint of the text an undecided PDF condition saw, for detecting extraction retries.
    pub retry_text: Option<String>,
}

/// Whether the text of the PDF changed since the rules last ran, so the tags can be wrong until
/// they run again.
pub fn outdated(doc: &Document, text: &dyn Fn() -> PdfText) -> bool {
    let seen = doc.tags.retry_text.as_deref();
    seen.is_some_and(|seen| seen != text_fingerprint(&text()))
}

/// Tags that the invoice would have if undecided rules matched the unread part of the PDF, and
/// those that a new text of the PDF brings once the rules run again. A person's choice wins over
/// rules, so it can settle this.
pub fn possible_tags(s: &State, doc: &Document, text: &dyn Fn() -> PdfText) -> Vec<String> {
    if doc.tags.retry_text.is_none() {
        return Vec::new();
    }
    let catalog = Catalog::of(s);
    let effective = |tags: &crate::model::TagAssignments, id: &str| {
        let tags = catalog.effective(&doc.org_id, tags);
        tags.iter().any(|tag| tag.id == id)
    };
    let divided = catalog.shares(&doc.org_id, &doc.tags);
    let evaluation = evaluate(s, catalog, doc, text);
    let mut found = evaluation.possible;
    found.retain(|id| {
        let mut tags = doc.tags.clone();
        // A rule's tag would replace the shares of a later rule.
        let group = catalog
            .tag(&doc.org_id, id)
            .and_then(|tag| tag.group_id.clone());
        tags.automatic_shares
            .take_if(|shares| Some(&shares.group) == group.as_ref());
        tags.automatic.push(id.clone());
        // A tag that has a part now would get another one or the whole invoice.
        let shares = catalog.shares(&doc.org_id, &tags);
        effective(&tags, id) && (!effective(&doc.tags, id) || shares != divided)
    });
    if outdated(doc, text) {
        let mut next = doc.tags.clone();
        next.automatic = evaluation.results.into_iter().map(|(tag, _)| tag).collect();
        next.automatic_shares = evaluation.shares;
        let shares = catalog.shares(&doc.org_id, &next);
        let moved = |id: &str| {
            let mut both = shares.iter().chain(&divided);
            shares != divided && both.any(|shares| shares.has(id))
        };
        let next = catalog.effective(&doc.org_id, &next).into_iter();
        found.extend(
            next.map(|tag| tag.id.clone())
                .filter(|id| !effective(&doc.tags, id) || moved(id)),
        );
    }
    found
}

pub(crate) fn text_fingerprint(text: &PdfText) -> String {
    use sha2::{Digest, Sha256};
    match text {
        PdfText::Pending => "pending".into(),
        PdfText::Read(read) => crate::store::hex(&Sha256::digest(
            serde_json::to_vec(read).expect("PDF extraction is serializable"),
        )),
    }
}

struct Text<'a> {
    load: &'a dyn Fn() -> PdfText,
    cell: OnceCell<(PdfText, String)>,
}

impl Text<'_> {
    fn get(&self) -> &(PdfText, String) {
        self.cell.get_or_init(|| {
            let text = (self.load)();
            let normalized = match &text {
                PdfText::Read(read) => normalize(&read.text),
                PdfText::Pending => String::new(),
            };
            (text, normalized)
        })
    }
}

/// Whether a condition holds: `None` when the PDF text can't decide it.
fn holds(condition: &Condition, doc: &Document, text: &Text) -> Option<bool> {
    match condition {
        Condition::Vendor { vendor_id } => Some(doc.vendor_id.as_deref() == Some(vendor_id)),
        Condition::SubjectContains { text: needle } => {
            let needle = normalize(needle);
            Some(
                !needle.is_empty()
                    && doc
                        .email
                        .as_ref()
                        .is_some_and(|e| normalize(&e.subject).contains(&needle)),
            )
        }
        Condition::PdfContains { text: needle } => {
            let needle = normalize(needle);
            if needle.is_empty() {
                return Some(false);
            }
            let (pdf, normalized) = text.get();
            // `matches` decides whether a miss is final; the comparison uses the normalized text.
            pdf.matches(|_| normalized.contains(&needle))
        }
    }
}

/// Whether all conditions hold: the vendor and subject are tested first, so the PDF text is
/// only loaded when they pass.
fn rule_holds(rule: &TaggingRule, doc: &Document, text: &Text) -> Option<bool> {
    let (pdf, other): (Vec<&Condition>, Vec<&Condition>) = rule
        .conditions
        .iter()
        .partition(|c| matches!(c, Condition::PdfContains { .. }));
    let mut decided = true;
    for condition in other.into_iter().chain(pdf) {
        match holds(condition, doc, text) {
            Some(false) => return Some(false),
            Some(true) => {}
            None => decided = false,
        }
    }
    decided.then_some(true)
}

/// The rules, and the saved shares that they name. A state whose documents are borrowed gives both as
/// slices.
pub trait Rules {
    fn rules(&self) -> (&[TaggingRule], &[SavedShares]);
}

impl Rules for State {
    fn rules(&self) -> (&[TaggingRule], &[SavedShares]) {
        (&self.tagging_rules, &self.saved_shares)
    }
}

impl Rules for (&[TaggingRule], &[SavedShares]) {
    fn rules(&self) -> (&[TaggingRule], &[SavedShares]) {
        *self
    }
}

/// Run the organization's enabled rules on an invoice. `text` loads its PDF text, only when a
/// rule needs it.
pub fn evaluate(
    s: &impl Rules,
    catalog: Catalog,
    doc: &Document,
    text: &dyn Fn() -> PdfText,
) -> Evaluation {
    let text = Text {
        load: text,
        cell: OnceCell::new(),
    };
    let mut out = Evaluation::default();
    let mut claimed: Vec<&str> = Vec::new();
    let (rules, saved) = s.rules();
    for rule in rules.iter().filter(|r| r.org_id == doc.org_id && r.enabled) {
        let shares = rule.shares.as_ref().and_then(|id| {
            let mut saved = saved.iter();
            saved.find(|saved| saved.id == *id && saved.org_id == doc.org_id)
        });
        match rule_holds(rule, doc, &text) {
            Some(true) => {}
            Some(false) => continue,
            None => {
                if let Some(shares) = shares.filter(|_| out.shares.is_none()) {
                    if !claimed.contains(&shares.group.as_str()) {
                        out.possible
                            .extend(shares.parts.iter().map(|part| part.tag.clone()));
                    }
                }
                out.undecided.push(rule.id.clone());
                // A higher rule that matched keeps its group.
                out.possible.extend(
                    rule.tags
                        .iter()
                        .filter(|id| {
                            let group = catalog
                                .tag(&doc.org_id, id)
                                .and_then(|tag| catalog.group_of(tag));
                            !group.is_some_and(|group| claimed.contains(&group.id.as_str()))
                        })
                        .cloned(),
                );
                continue;
            }
        }
        // An invoice is divided by one group at most.
        if let Some(shares) = shares.filter(|_| out.shares.is_none()) {
            if !claimed.contains(&shares.group.as_str()) {
                claimed.push(&shares.group);
                out.shares = Some(shares.shares(Some(&rule.id)));
            }
        }
        for id in &rule.tags {
            let Some(tag) = catalog.tag(&doc.org_id, id) else {
                continue;
            };
            match catalog.group_of(tag) {
                Some(group) if claimed.contains(&group.id.as_str()) => continue,
                Some(group) => claimed.push(&group.id),
                None if out.results.iter().any(|(t, _)| t == id) => continue,
                None => {}
            }
            out.results.push((id.clone(), rule.id.clone()));
        }
    }
    if let Some((pdf, _)) = text.cell.get() {
        out.text_status = Some(match pdf {
            PdfText::Pending => "pending",
            PdfText::Read(read) => read.status.as_str(),
        });
        out.text_pending = !out.undecided.is_empty() && *pdf == PdfText::Pending;
        if !out.undecided.is_empty() {
            out.retry_text = Some(text_fingerprint(pdf));
        }
    }
    out
}

/// Tag a new invoice before it is stored. When a rule waits for the PDF text, the invoice is
/// marked so automatic export holds it until `settle` has run the rules with the text.
pub fn at_intake(s: &State, doc: &mut Document, text: &dyn Fn() -> PdfText) {
    let catalog = Catalog::of(s);
    let found = evaluate(s, catalog, doc, text);
    catalog.set_rule_results(doc, &found.results, found.shares.as_ref());
    doc.tags.awaiting_text = found.text_pending;
    doc.tags.retry_text = found.retry_text;
}

/// Run the rules again on one invoice, for example after its vendor changed.
pub fn refresh(s: &mut State, index: usize, text: &dyn Fn() -> PdfText) {
    let catalog = Catalog {
        tags: &s.tags,
        groups: &s.tag_groups,
    };
    let doc = &mut s.documents[index];
    let rules = (&s.tagging_rules[..], &s.saved_shares[..]);
    let mut found = evaluate(&rules, catalog, doc, text);
    // Saved shares that changed do not change an accepted invoice, unless a person evaluates it again.
    if let (DocStatus::Accepted, Some(old), Some(new)) =
        (&doc.status, &doc.tags.automatic_shares, &mut found.shares)
    {
        if old.saved == new.saved {
            let rule = new.rule.take();
            *new = Shares {
                rule,
                ..old.clone()
            };
        }
    }
    catalog.set_rule_results(doc, &found.results, found.shares.as_ref());
    doc.tags.awaiting_text = found.text_pending;
    doc.tags.retry_text = found.retry_text;
}

/// Revisit pending PDF conditions and changed retryable extraction results. A failed or partial
/// result can release export while retaining retry tracking. Unchanged results do not silently
/// apply rule edits to historical invoices. Returns refreshed invoices that do not hold export.
pub fn settle(s: &mut State, text: &dyn Fn(&Document) -> PdfText) -> Vec<String> {
    let waiting: Vec<usize> = (0..s.documents.len())
        .filter(|&i| s.documents[i].tags.awaiting_text || s.documents[i].tags.retry_text.is_some())
        .collect();
    let mut released = Vec::new();
    for index in waiting {
        let doc = s.documents[index].clone();
        let current = text(&doc);
        // The PDF is read again. Until then, the tags from its old text stay.
        if !doc.tags.awaiting_text && current == PdfText::Pending {
            continue;
        }
        if !doc.tags.awaiting_text
            && doc.tags.retry_text.as_deref() == Some(text_fingerprint(&current).as_str())
        {
            continue;
        }
        refresh(s, index, &|| current.clone());
        // A retry must not reestablish an export hold that was already released.
        s.documents[index].tags.awaiting_text &= doc.tags.awaiting_text;
        if !s.documents[index].tags.awaiting_text {
            released.push(doc.id);
        }
    }
    released
}

/// Run rules for pending text and changed extraction retries, then release eligible blocked
/// exports. Runs whenever text is saved or rules change.
pub async fn worker(app: std::sync::Arc<crate::runner::App>) {
    loop {
        crate::same_invoice::settle_now(&app);
        crate::type_check::settle_now(&app);
        settle_now(&app);
        // Automatic exports of the invoices found here already see their tags.
        crate::mail_check::settle_now(&app);
        app.store.rules_wanted.notified().await;
    }
}

pub fn settle_now(app: &crate::runner::App) -> usize {
    let store = &app.store;
    if !store.read(|s| {
        s.documents
            .iter()
            .any(|d| d.tags.awaiting_text || d.tags.retry_text.is_some())
    }) {
        return 0;
    }
    let text = |d: &Document| {
        store.pdf_text(d).unwrap_or_else(|error| {
            eprintln!("Could not read PDF text for tagging rules: {error:#}");
            PdfText::Pending
        })
    };
    match store.update_documents(|s| settle(s, &text)) {
        Ok(released) => {
            if !released.is_empty() {
                crate::web::requeue_unblocked(app);
            }
            released.len()
        }
        Err(error) => {
            eprintln!("Could not save tagging rule results: {error:#}");
            0
        }
    }
}

// ---------- re-evaluating invoices ----------

/// Which invoices a re-evaluation covers: those dated on or after `since` (all dates when
/// missing) and, when asked, those without a date.
#[derive(Clone, Debug, Deserialize)]
pub struct Scope {
    #[serde(default)]
    pub since: Option<String>,
    #[serde(default = "yes")]
    pub include_undated: bool,
}

fn yes() -> bool {
    true
}

impl Scope {
    pub fn check(&mut self) -> Result<(), String> {
        if let Some(since) = &self.since {
            let since = since.trim();
            if since.is_empty() {
                self.since = None;
            } else if chrono::NaiveDate::parse_from_str(since, "%Y-%m-%d").is_err() {
                return Err("The start date must look like 2025-01-31".into());
            } else {
                self.since = Some(since.to_string());
            }
        }
        Ok(())
    }

    fn covers(&self, doc: &Document) -> bool {
        match chrono::NaiveDate::parse_from_str(&doc.date, "%Y-%m-%d") {
            Ok(date) => self.since.as_ref().is_none_or(|since| {
                chrono::NaiveDate::parse_from_str(since, "%Y-%m-%d").is_ok_and(|s| date >= s)
            }),
            Err(_) => self.include_undated,
        }
    }
}

/// A re-evaluation: the report a person confirms, a token naming exactly this result, and the
/// assignments to save.
pub struct ReevalPlan {
    pub report: Value,
    pub token: String,
    changes: Vec<(usize, TagAssignments)>,
}

impl ReevalPlan {
    /// Save the new assignments. Call on the same state the plan was made from.
    pub fn apply(self, s: &mut State) -> Value {
        for (index, tags) in self.changes {
            s.documents[index].tags = tags;
        }
        let mut report = self.report;
        report["applied"] = json!(true);
        report
    }
}

/// At most this many invoices are listed in a report; the counts cover all of them.
const LISTED: usize = 500;

/// Run the current rules on the organization's invoices in `scope` (not those in the trash)
/// without saving: what the automatic layer gains, loses and replaces, how the effective tags
/// change, which manual overrides stay in place over a changed rule result, and which invoices
/// a rule could not decide for lack of PDF text.
pub fn plan_reevaluation(
    s: &State,
    org_id: &str,
    scope: &Scope,
    text: &dyn Fn(&Document) -> PdfText,
) -> ReevalPlan {
    let catalog = Catalog::of(s);
    let groups: Vec<&TagGroup> = s.tag_groups.iter().filter(|g| g.org_id == org_id).collect();
    let mut entries: Vec<Value> = Vec::new();
    let mut changes = Vec::new();
    let mut scoped = 0;
    let (mut added, mut removed, mut replaced) = (0, 0, 0);
    let (mut effective_changed, mut kept, mut undecided) = (0, 0, 0);
    let mut text_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for (index, doc) in s
        .documents
        .iter()
        .enumerate()
        .filter(|(_, d)| d.org_id == org_id && d.deleted_at.is_none() && scope.covers(d))
    {
        scoped += 1;
        let found = evaluate(s, catalog, doc, &|| text(doc));
        let mut next = doc.clone();
        catalog.set_rule_results(&mut next, &found.results, found.shares.as_ref());
        next.tags.retry_text = found.retry_text;
        next.tags.awaiting_text &= found.text_pending;
        let (old, new) = (&doc.tags, &next.tags);
        let rule_of = |a: &TagAssignments, tag: &str| a.automatic_sources.get(tag).cloned();

        let mut auto_added = Vec::new();
        let mut auto_removed = Vec::new();
        let mut auto_replaced = Vec::new();
        let mut overrides = Vec::new();
        for group in &groups {
            let before = catalog.pick(org_id, &old.automatic, &group.id);
            let after = catalog.pick(org_id, &new.automatic, &group.id);
            let (before, after) = (before.map(|t| &t.id), after.map(|t| &t.id));
            if before == after {
                continue;
            }
            match (before, after) {
                (None, Some(to)) => {
                    auto_added.push(json!({"tag_id": to, "rule_id": rule_of(new, to)}))
                }
                (Some(from), None) => {
                    auto_removed.push(json!({"tag_id": from, "rule_id": rule_of(old, from)}))
                }
                (Some(from), Some(to)) => auto_replaced.push(json!({
                    "group_id": group.id, "from": from, "to": to, "rule_id": rule_of(new, to),
                })),
                (None, None) => {}
            }
            let manual = catalog.pick(org_id, &old.manual, &group.id);
            if let Some(tag) = manual {
                overrides.push(
                    json!({"group_id": group.id, "kind": "manual", "tag_id": tag.id,
                    "automatic_tag_id": after}),
                );
            } else if old.cleared_groups.contains(&group.id) {
                overrides.push(json!({"group_id": group.id, "kind": "cleared",
                    "automatic_tag_id": after}));
            }
        }
        let ungrouped = |a: &TagAssignments| -> Vec<String> {
            a.automatic
                .iter()
                .filter(|id| {
                    catalog
                        .tag(org_id, id)
                        .is_some_and(|t| catalog.group_of(t).is_none())
                })
                .cloned()
                .collect()
        };
        let (before, after) = (ungrouped(old), ungrouped(new));
        for id in after.iter().filter(|id| !before.contains(id)) {
            auto_added.push(json!({"tag_id": id, "rule_id": rule_of(new, id)}));
            if old.excluded.contains(id) {
                overrides.push(json!({"tag_id": id, "kind": "excluded"}));
            } else if old.manual.contains(id) {
                overrides.push(json!({"tag_id": id, "kind": "manual"}));
            }
        }
        for id in before.iter().filter(|id| !after.contains(id)) {
            auto_removed.push(json!({"tag_id": id, "rule_id": rule_of(old, id)}));
            if old.manual.contains(id) {
                overrides.push(json!({"tag_id": id, "kind": "manual"}));
            }
        }

        let ids = |a: &TagAssignments| -> Vec<String> {
            catalog
                .effective(org_id, a)
                .iter()
                .map(|t| t.id.clone())
                .collect()
        };
        let (shown_before, shown_after) = (ids(old), ids(new));
        let effective_added: Vec<&String> = shown_after
            .iter()
            .filter(|t| !shown_before.contains(t))
            .collect();
        let effective_removed: Vec<&String> = shown_before
            .iter()
            .filter(|t| !shown_after.contains(t))
            .collect();

        let content = |shares: &Option<Shares>| {
            let shares = shares.as_ref();
            shares.map(|s| (s.group.clone(), s.parts.clone(), s.name.clone()))
        };
        let divided =
            (content(&old.automatic_shares) != content(&new.automatic_shares)).then(|| {
                let name = |shares: &Option<Shares>| shares.as_ref().map(|s| s.name.clone());
                json!({"from": name(&old.automatic_shares), "to": name(&new.automatic_shares),
                "rule_id": new.automatic_shares.as_ref().map(|s| &s.rule),
                "shown": catalog.shares(org_id, old) != catalog.shares(org_id, new)})
            });
        let reshared = divided
            .as_ref()
            .is_some_and(|divided| divided["shown"] == true);
        let affected = divided.is_some()
            || !(auto_added.is_empty() && auto_removed.is_empty() && auto_replaced.is_empty());
        added += auto_added.len();
        removed += auto_removed.len();
        replaced += auto_replaced.len();
        if !effective_added.is_empty() || !effective_removed.is_empty() || reshared {
            effective_changed += 1;
        }
        if !overrides.is_empty() {
            kept += 1;
        }
        if !found.undecided.is_empty() {
            undecided += 1;
            *text_counts
                .entry(found.text_status.unwrap_or("pending"))
                .or_insert(0) += 1;
        }
        if affected || !found.undecided.is_empty() {
            entries.push(json!({
                "id": doc.id,
                "vendor": doc.vendor,
                "invoice_id": doc.invoice_id,
                "date": doc.date,
                "automatic": {"added": auto_added, "removed": auto_removed, "replaced": auto_replaced},
                "effective": {"added": effective_added, "removed": effective_removed},
                "shares": divided,
                "overrides_kept": overrides,
                "undecided_rules": found.undecided,
                "text_status": found.text_status,
            }));
        }
        if next.tags != doc.tags {
            changes.push((index, next.tags));
        }
    }
    let token = {
        use sha2::{Digest, Sha256};
        let changed: Vec<(&String, &TagAssignments)> = changes
            .iter()
            .map(|(i, tags)| (&s.documents[*i].id, tags))
            .collect();
        let encoded = serde_json::to_vec(&(&scope.since, scope.include_undated, &entries, changed))
            .unwrap_or_default();
        crate::store::hex(&Sha256::digest(encoded))
    };
    let affected = entries
        .iter()
        .filter(|e| {
            !e["shares"].is_null()
                || ["added", "removed", "replaced"]
                    .iter()
                    .any(|k| e["automatic"][k].as_array().is_some_and(|a| !a.is_empty()))
        })
        .count();
    let listed = entries.len().min(LISTED);
    let report = json!({
        "scope": {"since": scope.since, "include_undated": scope.include_undated},
        "invoices": scoped,
        "affected": affected,
        "changed": changes.len(),
        "automatic": {"added": added, "removed": removed, "replaced": replaced},
        "effective_changed": effective_changed,
        "overrides_kept": kept,
        "undecided": undecided,
        "text": text_counts,
        "listed": &entries[..listed],
        "unlisted": entries.len() - listed,
        "token": token,
        "applied": false,
    });
    ReevalPlan {
        report,
        token,
        changes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf_text::{Extraction, TextStatus};

    fn doc(id: &str, vendor: Option<&str>, subject: Option<&str>) -> Document {
        let mut d: Document = serde_json::from_value(json!({
            "id": id, "org_id": "o1", "type": "invoice", "date": "2026-12-01",
            "vendor": "Acme", "invoice_id": id, "provider": "local",
            "pdf_file": "x.pdf", "created_at": "2026-12-01T00:00:00Z"
        }))
        .unwrap();
        d.vendor_id = vendor.map(Into::into);
        d.email = subject.map(|s| EmailMeta {
            subject: s.into(),
            ..Default::default()
        });
        d
    }

    fn read(status: TextStatus, text: &str) -> PdfText {
        PdfText::Read(Extraction {
            status,
            text: text.into(),
            pages: 1,
            ocr_pages: 0,
            ocr_text_pages: Vec::new(),
            e_invoice: None,
            unread_pages: 0,
            missing_tool: false,
            error: None,
        })
    }

    struct Setup {
        s: State,
        cc100: String,
        cc200: String,
        apollo: String,
        travel: String,
        acme: String,
    }

    fn setup() -> Setup {
        let mut s = State::default();
        let cc =
            crate::tags::create_group(&mut s, "o1", "Cost center", Requirement::Error).unwrap();
        let proj =
            crate::tags::create_group(&mut s, "o1", "Project", Requirement::Optional).unwrap();
        let cc100 = crate::tags::create_tag(&mut s, "o1", "CC-100", Some(&cc.id))
            .unwrap()
            .id;
        let cc200 = crate::tags::create_tag(&mut s, "o1", "CC-200", Some(&cc.id))
            .unwrap()
            .id;
        let apollo = crate::tags::create_tag(&mut s, "o1", "Apollo", Some(&proj.id))
            .unwrap()
            .id;
        let travel = crate::tags::create_tag(&mut s, "o1", "Travel", None)
            .unwrap()
            .id;
        let acme = "v-acme".to_string();
        for (id, org) in [(&acme, "o1"), (&"v-other".to_string(), "o2")] {
            s.vendors.push(Vendor {
                id: id.clone(),
                org_id: org.into(),
                name: id.clone(),
                acceptance: Acceptance::AutoAccepted,
                ..Vendor::new(org, id)
            });
        }
        Setup {
            s,
            cc100,
            cc200,
            apollo,
            travel,
            acme,
        }
    }

    fn rule(s: &mut State, name: &str, conditions: Vec<Condition>, tags: &[&String]) -> String {
        create_rule(
            s,
            "o1",
            RuleInput {
                name: Some(name.into()),
                conditions: Some(conditions),
                tags: Some(tags.iter().map(|t| t.to_string()).collect()),
                ..Default::default()
            },
        )
        .unwrap()
        .id
    }

    fn vendor(id: &str) -> Condition {
        Condition::Vendor {
            vendor_id: id.into(),
        }
    }
    fn subject(text: &str) -> Condition {
        Condition::SubjectContains { text: text.into() }
    }
    fn pdf(text: &str) -> Condition {
        Condition::PdfContains { text: text.into() }
    }

    fn tags_of(s: &State, d: &Document, text: PdfText) -> Vec<String> {
        evaluate(s, Catalog::of(s), d, &|| text.clone())
            .results
            .into_iter()
            .map(|(t, _)| t)
            .collect()
    }

    #[test]
    fn vendor_and_subject_combine_with_and_ignoring_case_and_spacing() {
        let Setup {
            mut s, cc100, acme, ..
        } = setup();
        rule(
            &mut s,
            "Acme hosting",
            vec![vendor(&acme), subject("  Your   HOSTING ")],
            &[&cc100],
        );
        let none = PdfText::Pending;
        let hit = doc("a", Some(&acme), Some("Re: your\nhosting invoice"));
        assert_eq!(tags_of(&s, &hit, none.clone()), vec![cc100.clone()]);
        let other_vendor = doc("b", Some("v-x"), Some("Your hosting invoice"));
        assert!(tags_of(&s, &other_vendor, none.clone()).is_empty());
        let no_email = doc("c", Some(&acme), None);
        assert!(tags_of(&s, &no_email, none).is_empty());
    }

    #[test]
    fn first_rule_wins_a_group_and_others_still_add_their_other_tags() {
        let Setup {
            mut s,
            cc100,
            cc200,
            apollo,
            travel,
            acme,
        } = setup();
        let first = rule(&mut s, "First", vec![vendor(&acme)], &[&cc100]);
        let second = rule(
            &mut s,
            "Second",
            vec![vendor(&acme)],
            &[&cc200, &apollo, &travel],
        );
        rule(&mut s, "Third", vec![vendor(&acme)], &[&travel]);
        let d = doc("a", Some(&acme), None);
        let found = evaluate(&s, Catalog::of(&s), &d, &|| PdfText::Pending);
        assert_eq!(
            found.results,
            [
                (cc100.clone(), first.clone()),
                (apollo.clone(), second.clone()),
                (travel.clone(), second.clone()),
            ]
        );
        // Changing the order changes the winner in the group.
        let third = s.tagging_rules[2].id.clone();
        reorder(&mut s, "o1", &[second.clone(), first.clone(), third]).unwrap();
        assert_eq!(tags_of(&s, &d, PdfText::Pending)[0], cc200);
        // Disabled rules don't run.
        update_rule(
            &mut s,
            "o1",
            &second,
            RuleInput {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(tags_of(&s, &d, PdfText::Pending), [cc100, travel]);
    }

    #[test]
    fn pdf_conditions_only_match_read_text_and_report_what_is_undecided() {
        let Setup {
            mut s,
            apollo,
            acme,
            ..
        } = setup();
        let id = rule(
            &mut s,
            "Apollo",
            vec![vendor(&acme), pdf("Projekt   apollo")],
            &[&apollo],
        );
        let d = doc("a", Some(&acme), None);
        let run = |text: PdfText| evaluate(&s, Catalog::of(&s), &d, &|| text.clone());
        let hit = run(read(TextStatus::Extracted, "Rechnung\nPROJEKT\nApollo"));
        assert_eq!(hit.results, [(apollo.clone(), id.clone())]);
        assert!(hit.undecided.is_empty());
        assert!(run(read(TextStatus::Extracted, "other")).results.is_empty());
        let pending = run(PdfText::Pending);
        assert!(pending.results.is_empty());
        assert_eq!(pending.undecided, vec![id.clone()]);
        assert!(pending.text_pending);
        for status in [
            TextStatus::Failed,
            TextStatus::Unavailable,
            TextStatus::Partial,
        ] {
            let found = run(read(status, ""));
            assert!(found.results.is_empty());
            assert_eq!(found.undecided, vec![id.clone()]);
            assert!(!found.text_pending);
        }
        // Another vendor decides the rule without loading the text.
        let other = doc("b", Some("v-x"), None);
        let found = evaluate(&s, Catalog::of(&s), &other, &|| panic!("text loaded"));
        assert_eq!(found, Evaluation::default());
    }

    #[test]
    fn rules_are_checked_against_their_organization() {
        let Setup {
            mut s,
            cc100,
            cc200,
            acme,
            ..
        } = setup();
        let foreign = crate::tags::create_tag(&mut s, "o2", "Foreign", None)
            .unwrap()
            .id;
        let input = |conditions: Vec<Condition>, tags: Vec<&String>| RuleInput {
            name: Some("R".into()),
            conditions: Some(conditions),
            tags: Some(tags.into_iter().cloned().collect()),
            ..Default::default()
        };
        for bad in [
            input(vec![vendor("v-other")], vec![&cc100]),
            input(vec![vendor(&acme)], vec![&foreign]),
            input(vec![vendor(&acme)], vec![&cc100, &cc200]),
            input(vec![vendor(&acme)], vec![&cc100, &cc100]),
            input(vec![], vec![&cc100]),
            input(vec![subject("  ")], vec![&cc100]),
            input(vec![vendor(&acme)], vec![]),
        ] {
            assert!(create_rule(&mut s, "o1", bad).is_err());
        }
        assert!(s.tagging_rules.is_empty());
        let id = rule(&mut s, "R", vec![vendor(&acme)], &[&cc100]);
        assert!(create_rule(&mut s, "o1", input(vec![vendor(&acme)], vec![&cc100])).is_err());
        assert!(update_rule(&mut s, "o2", &id, RuleInput::default()).is_err());
        assert!(delete_rule(&mut s, "o2", &id).is_err());
        assert!(reorder(&mut s, "o1", &[]).is_err());
    }

    #[test]
    fn deleting_vendors_and_tags_disables_rules_that_depend_on_them() {
        let Setup {
            mut s,
            cc100,
            travel,
            acme,
            ..
        } = setup();
        rule(&mut s, "Vendor", vec![vendor(&acme)], &[&travel]);
        rule(&mut s, "Tag", vec![subject("x")], &[&cc100]);
        assert_eq!(disable_for_vendor(&mut s, &acme), ["Vendor"]);
        assert!(!s.tagging_rules[0].enabled);
        assert_eq!(crate::tags::delete_tag(&mut s, &cc100).unwrap(), ["Tag"]);
        assert!(!s.tagging_rules[1].enabled && s.tagging_rules[1].tags.is_empty());
    }

    #[test]
    fn new_invoices_wait_for_pdf_text_and_settle_once_it_is_read() {
        let Setup {
            mut s,
            cc100,
            apollo,
            acme,
            ..
        } = setup();
        rule(&mut s, "CC", vec![vendor(&acme)], &[&cc100]);
        rule(&mut s, "Apollo", vec![pdf("apollo")], &[&apollo]);
        let mut d = doc("a", Some(&acme), None);
        at_intake(&s, &mut d, &|| PdfText::Pending);
        assert_eq!(d.tags.automatic, vec![cc100.clone()]);
        assert!(d.tags.awaiting_text);
        s.documents.push(d);
        assert!(settle(&mut s, &|_| PdfText::Pending).is_empty());
        assert!(s.documents[0].tags.awaiting_text);
        let released = settle(&mut s, &|_| read(TextStatus::Extracted, "Apollo"));
        assert_eq!(released, ["a"]);
        let a = &s.documents[0].tags;
        assert_eq!(a.automatic, [cc100, apollo.clone()]);
        assert!(!a.awaiting_text);
        assert_eq!(a.automatic_sources[&apollo], s.tagging_rules[1].id);
        // Without a PDF rule, nothing waits.
        s.tagging_rules.pop();
        let mut d = doc("b", Some(&acme), None);
        at_intake(&s, &mut d, &|| panic!("text loaded"));
        assert!(!d.tags.awaiting_text);
    }

    #[test]
    fn vendor_change_waits_for_newly_relevant_pdf_rules() {
        let Setup {
            mut s,
            acme,
            apollo,
            ..
        } = setup();
        rule(
            &mut s,
            "Apollo",
            vec![vendor(&acme), pdf("apollo")],
            &[&apollo],
        );
        let mut d = doc("a", None, None);
        at_intake(&s, &mut d, &|| PdfText::Pending);
        assert!(!d.tags.awaiting_text);
        d.vendor_id = Some(acme);
        s.documents.push(d);
        refresh(&mut s, 0, &|| PdfText::Pending);
        assert!(s.documents[0].tags.awaiting_text);
        assert_eq!(
            settle(&mut s, &|_| read(TextStatus::Extracted, "Apollo")),
            ["a"]
        );
        assert_eq!(s.documents[0].tags.automatic, [apollo]);
    }

    #[test]
    fn retried_pdf_text_updates_rules_without_reholding_exports() {
        for status in [TextStatus::Unavailable, TextStatus::Partial] {
            let Setup {
                mut s,
                acme,
                cc100,
                cc200,
                travel,
                ..
            } = setup();
            rule(&mut s, "PDF", vec![pdf("apollo")], &[&cc100]);
            let mut d = doc("a", Some(&acme), None);
            Catalog::of(&s).assign(&mut d, &cc200).unwrap();
            at_intake(&s, &mut d, &|| PdfText::Pending);
            s.documents.push(d);
            let incomplete = read(status, "other text");
            assert_eq!(settle(&mut s, &|_| incomplete.clone()), ["a"]);
            assert!(!s.documents[0].tags.awaiting_text);

            // Retry tracking must survive a restart and must not apply a rule edit when
            // the invoice's PDF text has not changed.
            s = serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
            rule(&mut s, "New rule", vec![vendor(&acme)], &[&travel]);
            assert!(settle(&mut s, &|_| incomplete.clone()).is_empty());
            assert!(s.documents[0].tags.automatic.is_empty());

            // Missing-tool results are reset to pending before extraction is retried.
            settle(&mut s, &|_| PdfText::Pending);
            assert!(!s.documents[0].tags.awaiting_text);
            settle(&mut s, &|_| read(TextStatus::Extracted, "Apollo"));
            assert_eq!(s.documents[0].tags.automatic, [cc100, travel]);
            assert_eq!(s.documents[0].tags.manual, std::slice::from_ref(&cc200));
            let effective: Vec<_> = Catalog::of(&s)
                .effective("o1", &s.documents[0].tags)
                .iter()
                .map(|t| t.id.clone())
                .collect();
            assert_eq!(effective[0], cc200);
            assert!(!s.documents[0].tags.awaiting_text);
            assert!(settle(&mut s, &|_| read(TextStatus::Extracted, "Apollo")).is_empty());
        }
    }

    #[test]
    fn saved_pdf_retry_is_evaluated_after_reopening_the_store() -> anyhow::Result<()> {
        use crate::store::Store;
        use std::sync::Arc;
        let directory = tempfile::tempdir()?;
        let (org, sha, tag) = {
            let store = Arc::new(Store::open(directory.path())?);
            let org = store.org("").id;
            let tag = store.update(|s| {
                let tag = crate::tags::create_tag(s, &org, "Apollo", None).unwrap();
                create_rule(
                    s,
                    &org,
                    RuleInput {
                        name: Some("PDF".into()),
                        conditions: Some(vec![pdf("apollo")]),
                        tags: Some(vec![tag.id.clone()]),
                        ..Default::default()
                    },
                )
                .unwrap();
                tag.id
            });
            let mut d = doc("retry", None, None);
            d.org_id = org.clone();
            let saved = store.store_document(d, b"%PDF-1.7 retry").ok().unwrap();
            let PdfText::Read(mut incomplete) = read(TextStatus::Unavailable, "") else {
                unreachable!()
            };
            incomplete.missing_tool = true;
            store.save_text(&org, &saved.pdf_sha256, &incomplete)?;
            let (app, _rx) = crate::runner::App::new(store.clone(), true);
            assert_eq!(settle_now(&app), 1);
            assert!(!store.read(|s| s.documents[0].tags.awaiting_text));
            (org, saved.pdf_sha256, tag)
        };
        let store = Arc::new(Store::open(directory.path())?);
        assert_eq!(store.retry_missing_tools()?, 1);
        let PdfText::Read(complete) = read(TextStatus::Extracted, "Apollo") else {
            unreachable!()
        };
        store.save_text(&org, &sha, &complete)?;
        let (app, _rx) = crate::runner::App::new(store.clone(), true);
        assert_eq!(settle_now(&app), 1);
        assert_eq!(store.read(|s| s.documents[0].tags.automatic.clone()), [tag]);
        Ok(())
    }

    #[test]
    fn reevaluation_previews_then_rebuilds_the_automatic_layer_and_keeps_overrides() {
        let Setup {
            mut s,
            cc100,
            cc200,
            travel,
            acme,
            ..
        } = setup();
        let r = rule(&mut s, "CC", vec![vendor(&acme)], &[&cc100]);
        let mut old = doc("old", Some(&acme), None);
        old.date = "2026-01-01".into();
        let mut undated = doc("undated", Some(&acme), None);
        undated.date = String::new();
        let mut manual = doc("manual", Some(&acme), None);
        let mut stale = doc("stale", Some("v-x"), None);
        let catalog_tags = (s.tags.clone(), s.tag_groups.clone());
        let catalog = Catalog {
            tags: &catalog_tags.0,
            groups: &catalog_tags.1,
        };
        catalog.assign(&mut manual, &cc200).unwrap();
        catalog.set_rule_results(&mut stale, &[(travel.clone(), "gone".into())], None);
        s.documents = vec![doc("new", Some(&acme), None), old, undated, manual, stale];
        let before = s.documents.clone();
        let mut scope = Scope {
            since: Some("2026-06-01".into()),
            include_undated: false,
        };
        scope.check().unwrap();
        let text = |_: &Document| PdfText::Pending;
        let plan = plan_reevaluation(&s, "o1", &scope, &text);
        let report = &plan.report;
        assert_eq!(report["invoices"], 3);
        assert_eq!(report["affected"], 3);
        assert_eq!(report["automatic"]["added"], 2);
        assert_eq!(report["automatic"]["removed"], 1);
        assert_eq!(
            report["effective_changed"], 2,
            "the manual choice still shows"
        );
        assert_eq!(report["overrides_kept"], 1);
        let manual_entry = report["listed"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == "manual")
            .unwrap();
        assert_eq!(manual_entry["overrides_kept"][0]["kind"], "manual");
        assert_eq!(
            manual_entry["overrides_kept"][0]["automatic_tag_id"],
            json!(cc100)
        );
        assert_eq!(s.documents, before, "a preview saves nothing");

        // The same inputs give the same token; applying twice changes nothing more.
        assert_eq!(plan_reevaluation(&s, "o1", &scope, &text).token, plan.token);
        plan.apply(&mut s);
        assert_eq!(s.documents[0].tags.automatic, vec![cc100.clone()]);
        assert_eq!(s.documents[0].tags.automatic_sources[&cc100], r);
        assert!(s.documents[1].tags.is_empty() && s.documents[2].tags.is_empty());
        assert_eq!(s.documents[3].tags.manual, vec![cc200.clone()]);
        assert!(s.documents[4].tags.automatic.is_empty());
        let again = plan_reevaluation(&s, "o1", &scope, &text);
        assert_eq!(again.report["changed"], 0);
        assert_ne!(
            again.token,
            plan_reevaluation(
                &s,
                "o1",
                &Scope {
                    since: None,
                    include_undated: true
                },
                &text
            )
            .token
        );

        // All dates, including undated invoices.
        let all = Scope {
            since: None,
            include_undated: true,
        };
        assert_eq!(
            plan_reevaluation(&s, "o1", &all, &text).report["invoices"],
            5
        );
        let mut bad = Scope {
            since: Some("01.02.2026".into()),
            include_undated: false,
        };
        assert!(bad.check().is_err());
    }

    #[test]
    fn reevaluation_reports_invoices_whose_pdf_text_could_not_decide() {
        let Setup { mut s, apollo, .. } = setup();
        rule(&mut s, "Apollo", vec![pdf("apollo")], &[&apollo]);
        s.documents = vec![doc("a", None, None), doc("b", None, None)];
        let text = |d: &Document| {
            if d.id == "a" {
                read(TextStatus::Failed, "")
            } else {
                PdfText::Pending
            }
        };
        let all = Scope {
            since: None,
            include_undated: true,
        };
        let plan = plan_reevaluation(&s, "o1", &all, &text);
        let report = &plan.report;
        assert_eq!(report["undecided"], 2);
        assert_eq!(report["text"], json!({"failed": 1, "pending": 1}));
        assert_eq!(report["affected"], 0);
        assert_eq!(report["effective_changed"], 0);
        assert_eq!(
            report["changed"], 2,
            "applying records the retryable evaluations"
        );
        assert!(s.documents.iter().all(|d| d.tags.retry_text.is_none()));
        plan.apply(&mut s);
        settle(&mut s, &|_| read(TextStatus::Extracted, "Apollo"));
        assert!(s
            .documents
            .iter()
            .all(|d| d.tags.automatic == [apollo.clone()]));
    }
}
