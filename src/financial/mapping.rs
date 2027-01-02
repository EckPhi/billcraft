//! Which ERP record each vendor and tag belongs to. People choose the records, and BillCraft saves
//! their IDs. Names are only shown, so a rename on either side changes nothing.
use super::contract::TagResolution;
use super::contract::{Data, RecordId, RecordKind, RecordSummary, Request, Scope, TagMapping};
use super::service::{scope, seen_used, with_org, Error, Session};
use super::storage::{self, Record, Subject, Target};
use crate::model::{Requirement, State};
use crate::store::Store;
use crate::tags::Catalog;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

/// Pages read for one search. A person narrows the text rather than paging through an ERP.
const SEARCH_PAGES: usize = 4;
const SEARCH_RESULTS: usize = 100;
/// Tags in one request to the adapter.
const TAG_BATCH: usize = 100;
const MAX_CHECKED_VENDORS: usize = 20;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchInput {
    pub revision: String,
    pub subject: Subject,
    pub text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MappingInput {
    pub revision: String,
    pub subject: Subject,
    /// The vendor or tag.
    pub id: String,
    /// The ERP record. `null` removes the mapping.
    #[serde(deserialize_with = "Option::deserialize")]
    pub target: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExclusionInput {
    pub tag: String,
    pub excluded: bool,
    /// Whose mappings to return.
    pub connection: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckInput {
    pub revision: String,
    pub vendors: Vec<String>,
    pub tags: Vec<String>,
}

#[derive(Serialize)]
pub struct Listing {
    /// `null` without a connection. Exclusions can be changed even then.
    revision: Option<String>,
    company: Option<String>,
    /// The name of the ERP plugin.
    erp: Option<String>,
    vendors: Vec<VendorRow>,
    tags: Vec<TagRow>,
}

#[derive(Serialize)]
struct VendorRow {
    id: String,
    name: String,
    target: Option<Target>,
}

#[derive(Serialize)]
struct TagRow {
    id: String,
    name: String,
    group: Option<String>,
    requirement: Requirement,
    excluded: bool,
    target: Option<Target>,
    /// The tag's group was deleted after the mapping was saved, so it must be confirmed again.
    regrouped: bool,
}

/// An ERP record as a person sees it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Shown {
    pub id: String,
    pub label: String,
    pub detail: Option<String>,
    pub url: Option<String>,
}

impl From<RecordSummary> for Shown {
    fn from(summary: RecordSummary) -> Self {
        Self {
            id: summary.record.id,
            label: summary.label,
            detail: summary.detail,
            url: summary.url,
        }
    }
}

#[derive(Serialize)]
pub struct Found {
    pub(super) items: Vec<Shown>,
    /// The ERP has more matches than are listed.
    more: bool,
}

/// What the ERP says about a vendor or tag.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Resolution {
    Mapped {
        record: Shown,
    },
    /// Nobody has chosen a record.
    Unmapped,
    /// The chosen record no longer exists in the ERP.
    Deleted {
        label: String,
    },
    /// The tag lost its group, so the choice must be confirmed again.
    Regrouped,
    /// The ERP links one record to the tag, but nobody has confirmed it.
    Suggested {
        record: Shown,
    },
    /// Several records match, and only a person may choose.
    Ambiguous {
        records: Vec<Shown>,
    },
    /// The adapter cannot check mappings.
    Unsupported,
}

#[derive(Serialize)]
pub struct Checked {
    vendors: HashMap<String, Resolution>,
    tags: HashMap<String, Resolution>,
}

/// The saved choices of the organization, for its current connection and company.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Choices {
    scope: Scope,
    pub vendors: HashMap<String, Target>,
    pub tags: HashMap<String, Target>,
}

impl Choices {
    pub fn load(db: &rusqlite::Connection, org: &str, record: &Record) -> Result<Self, Error> {
        Ok(Self {
            scope: scope(org, record),
            vendors: storage::mappings(db, record, Subject::Vendor)?,
            tags: storage::mappings(db, record, Subject::Tag)?,
        })
    }

    fn record(&self, kind: RecordKind, id: &str) -> RecordId {
        super::transfer::record_id(&self.scope, kind, id)
    }

    pub fn vendor(&self, id: &str) -> RecordId {
        self.record(RecordKind::Vendor, id)
    }
}

/// A tag with the group that it has now.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct TagKey {
    pub id: String,
    pub group: Option<String>,
}

fn tag_key(state: &State, org: &str, id: &str) -> Result<TagKey, Error> {
    let catalog = Catalog::of(state);
    let tag = catalog.tag(org, id).ok_or(Error::NotFound("Unknown tag"))?;
    Ok(TagKey {
        id: tag.id.clone(),
        group: catalog.group_of(tag).map(|group| group.id.clone()),
    })
}

fn require_vendor(state: &State, org: &str, id: &str) -> Result<(), Error> {
    state
        .vendors
        .iter()
        .any(|vendor| vendor.org_id == org && vendor.id == id)
        .then_some(())
        .ok_or(Error::NotFound("Unknown vendor"))
}

fn unexpected() -> Error {
    Error::Erp(super::service::Outcome::AdapterError, None)
}

fn listing(
    state: &State,
    db: &rusqlite::Connection,
    org: &str,
    connection: Option<&str>,
) -> Result<Listing, Error> {
    let connection = storage::used_as(db, org, connection)?;
    let mut choices = connection
        .as_ref()
        .map(|record| Choices::load(db, org, record))
        .transpose()?;
    let mut take = |subject, id: &str| {
        let choices = choices.as_mut()?;
        match subject {
            Subject::Vendor => choices.vendors.remove(id),
            Subject::Tag => choices.tags.remove(id),
        }
    };
    let catalog = Catalog::of(state);
    Ok(Listing {
        vendors: state
            .vendors
            .iter()
            .filter(|vendor| vendor.org_id == org)
            .map(|vendor| VendorRow {
                id: vendor.id.clone(),
                name: vendor.name.clone(),
                target: take(Subject::Vendor, &vendor.id),
            })
            .collect(),
        tags: state
            .tags
            .iter()
            .filter(|tag| tag.org_id == org)
            .map(|tag| {
                let group = catalog.group_of(tag);
                let target = take(Subject::Tag, &tag.id);
                TagRow {
                    id: tag.id.clone(),
                    name: tag.name.clone(),
                    group: group.map(|group| group.name.clone()),
                    requirement: group.map(|group| group.requirement).unwrap_or_default(),
                    excluded: tag.exclude_from_erp,
                    regrouped: target.as_ref().is_some_and(|target| {
                        target.group.as_ref() != group.map(|group| &group.id)
                    }),
                    target,
                }
            })
            .collect(),
        revision: connection.as_ref().map(|record| record.revision.clone()),
        erp: connection
            .as_ref()
            .map(|record| super::service::plugin_name(state, org, &record.package)),
        company: connection.map(|record| record.company),
    })
}

pub fn list(store: &Store, org: &str, connection: Option<&str>) -> Result<Listing, Error> {
    with_org(store, org, |state, db| listing(state, db, org, connection))
}

pub fn exclude(store: &Store, org: &str, input: ExclusionInput) -> Result<Listing, Error> {
    store
        .try_update(|state| {
            Ok(state
                .tags
                .iter_mut()
                .find(|tag| tag.org_id == org && tag.id == input.tag)
                .map(|tag| tag.exclude_from_erp = input.excluded))
        })
        .map_err(Error::Storage)?
        .ok_or(Error::NotFound("Unknown tag"))?;
    list(store, org, input.connection.as_deref())
}

pub async fn search(store: &Arc<Store>, org: &str, input: SearchInput) -> Result<Found, Error> {
    let kind = match input.subject {
        Subject::Vendor => RecordKind::Vendor,
        Subject::Tag => RecordKind::TagTarget,
    };
    find(store, org, &input.revision, kind, &input.text).await
}

/// Searches the ERP for records that a person can choose.
pub(super) async fn find(
    store: &Arc<Store>,
    org: &str,
    revision: &str,
    kind: RecordKind,
    text: &str,
) -> Result<Found, Error> {
    let text = text.trim();
    if text.len() > 200 || text.chars().any(char::is_control) {
        return Err(Error::Invalid("Enter a shorter search text"));
    }
    let request = Request::SearchRecords {
        kind,
        text: text.to_owned(),
    };
    let session = Session::open(store, org, revision).await?;
    let mut items: Vec<Shown> = Vec::new();
    let mut cursor = None;
    for _ in 0..SEARCH_PAGES {
        let (data, next) = session
            .ask(request.clone(), cursor.as_ref())
            .await?
            .ok_or(Error::Invalid("The ERP adapter does not support searching"))?;
        let Data::SearchRecords(page) = data else {
            return Err(unexpected());
        };
        for item in page.items.into_iter().map(Shown::from) {
            // An ERP can repeat a record on the next page if its data changes meanwhile.
            if !items.iter().any(|known| known.id == item.id) {
                items.push(item);
            }
        }
        cursor = next;
        if cursor.is_none() || items.len() >= SEARCH_RESULTS {
            break;
        }
    }
    let more = cursor.is_some() || items.len() > SEARCH_RESULTS;
    items.truncate(SEARCH_RESULTS);
    Ok(Found { items, more })
}

/// Asks the ERP about a vendor's saved record.
pub(super) async fn resolve_vendor(
    session: &Session<'_>,
    choices: &Choices,
    vendor: &str,
) -> Result<Resolution, Error> {
    let Some(target) = choices.vendors.get(vendor) else {
        return Ok(Resolution::Unmapped);
    };
    let request = Request::ResolveVendor {
        vendor: vendor.to_owned(),
        candidate: Some(choices.vendor(&target.id)),
    };
    Ok(match session.ask(request, None).await? {
        None => Resolution::Unsupported,
        Some((Data::ResolveVendor(Some(record)), _)) => Resolution::Mapped {
            record: record.into(),
        },
        Some((Data::ResolveVendor(None), _)) => Resolution::Deleted {
            label: target.label.clone(),
        },
        Some(_) => return Err(unexpected()),
    })
}

/// Asks the ERP about tags, with the saved record of those that have one.
pub(super) async fn resolve_tags(
    session: &Session<'_>,
    choices: &Choices,
    tags: &[TagKey],
) -> Result<HashMap<String, Resolution>, Error> {
    let mut resolved = HashMap::new();
    for batch in tags.chunks(TAG_BATCH) {
        let saved = |tag: &TagKey| choices.tags.get(&tag.id);
        let candidates = batch
            .iter()
            .filter_map(|tag| {
                let target = saved(tag).filter(|target| target.group == tag.group)?;
                Some(TagMapping {
                    tag: tag.id.clone(),
                    group: tag.group.clone(),
                    target: choices.record(RecordKind::TagTarget, &target.id),
                })
            })
            .collect::<Vec<_>>();
        let request = Request::ResolveTags {
            tags: batch.iter().map(|tag| tag.id.clone()).collect(),
            candidates: candidates.clone(),
        };
        let answers = match session.ask(request, None).await? {
            None => None,
            Some((Data::ResolveTags(answers), _)) => Some(answers),
            Some(_) => return Err(unexpected()),
        };
        let Some(answers) = answers else {
            resolved.extend(
                batch
                    .iter()
                    .map(|tag| (tag.id.clone(), Resolution::Unsupported)),
            );
            continue;
        };
        for answer in answers {
            let id = answer.tag().to_owned();
            let confirmed = candidates.iter().any(|candidate| candidate.tag == id);
            let resolution = match answer {
                TagResolution::Mapped(mapped) if confirmed => Resolution::Mapped {
                    record: mapped.target.into(),
                },
                TagResolution::Mapped(mapped) => Resolution::Suggested {
                    record: mapped.target.into(),
                },
                TagResolution::Ambiguous { targets, .. } => Resolution::Ambiguous {
                    records: targets.into_iter().map(Shown::from).collect(),
                },
                TagResolution::Unknown { .. } => match choices.tags.get(&id) {
                    None => Resolution::Unmapped,
                    Some(_) if !confirmed => Resolution::Regrouped,
                    Some(target) => Resolution::Deleted {
                        label: target.label.clone(),
                    },
                },
            };
            resolved.insert(id, resolution);
        }
    }
    Ok(resolved)
}

pub async fn check(store: &Arc<Store>, org: &str, input: CheckInput) -> Result<Checked, Error> {
    if input.vendors.len() > MAX_CHECKED_VENDORS || input.tags.len() > TAG_BATCH {
        return Err(Error::Invalid("Check fewer mappings at once"));
    }
    let (choices, tags) = with_org(store, org, |state, db| {
        let record = seen_used(db, org, &input.revision)?;
        for vendor in &input.vendors {
            require_vendor(state, org, vendor)?;
        }
        let tags = input
            .tags
            .iter()
            .map(|tag| tag_key(state, org, tag))
            .collect::<Result<Vec<_>, _>>()?;
        Ok((Choices::load(db, org, &record)?, tags))
    })?;
    let session = Session::open(store, org, &input.revision).await?;
    let tags = resolve_tags(&session, &choices, &tags).await?;
    let mut vendors = HashMap::new();
    for vendor in input.vendors {
        let resolution = resolve_vendor(&session, &choices, &vendor).await?;
        vendors.insert(vendor, resolution);
    }
    Ok(Checked { vendors, tags })
}

/// Saves the record that a person chose, once the ERP confirms that it exists.
pub async fn save(store: &Arc<Store>, org: &str, input: MappingInput) -> Result<Listing, Error> {
    // What the mapping is saved for. A tag also needs the group that it has now.
    let current = |state: &State| match input.subject {
        Subject::Vendor => require_vendor(state, org, &input.id).map(|()| None),
        Subject::Tag => tag_key(state, org, &input.id).map(Some),
    };
    let (mut choices, tag) = with_org(store, org, |state, db| {
        let record = seen_used(db, org, &input.revision)?;
        Ok((Choices::load(db, org, &record)?, current(state)?))
    })?;
    let group = tag.as_ref().and_then(|tag| tag.group.clone());
    let target = match &input.target {
        None => None,
        Some(id) if !super::valid_id(id) => return Err(Error::Invalid("Choose an ERP record")),
        Some(id) => {
            let chosen = Target {
                id: id.clone(),
                label: String::new(),
                detail: None,
                group: group.clone(),
            };
            let session = Session::open(store, org, &input.revision).await?;
            let resolution = match &tag {
                None => {
                    choices.vendors.insert(input.id.clone(), chosen);
                    resolve_vendor(&session, &choices, &input.id).await?
                }
                Some(tag) => {
                    choices.tags.insert(input.id.clone(), chosen);
                    resolve_tags(&session, &choices, std::slice::from_ref(tag))
                        .await?
                        .remove(&input.id)
                        .ok_or_else(unexpected)?
                }
            };
            let record = match resolution {
                Resolution::Mapped { record } => record,
                Resolution::Unsupported => {
                    return Err(Error::Invalid(match tag {
                        None => "The ERP adapter does not support vendor mappings",
                        Some(_) => "The ERP adapter does not support tag mappings",
                    }));
                }
                _ => {
                    return Err(Error::Invalid(
                        "The ERP does not confirm this record. Search again and choose another one.",
                    ));
                }
            };
            Some(Target {
                id: record.id,
                label: record.label,
                detail: record.detail,
                group,
            })
        }
    };
    with_org(store, org, |state, db| {
        let record = seen_used(db, org, &input.revision)?;
        if current(state)? != tag {
            return Err(Error::Changed("The tag changed. Try again."));
        }
        storage::save_mapping(db, &record, input.subject, &input.id, target.as_ref())?;
        store.erp_wanted.notify_one();
        listing(state, db, org, Some(&record.id))
    })
}
