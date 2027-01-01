//! What people in the ERP can ask about vendors, over the live connection. The ERP checks what each
//! person may do. Bank details that come from the ERP still wait for a confirmation in BillCraft.
use super::storage::Side;
use super::{begin, compare, create_from, prefer, Condition, CreateInput, Created, Decision, Seen};
use crate::financial::contract::Scope;
use crate::financial::mapping::{self, MappingInput};
use crate::financial::overview::{self, Links};
use crate::financial::service::{seen, with_org, Error, Session};
use crate::financial::storage::Subject;
use crate::financial::{live, valid_id};
use crate::store::Store;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

/// Lists what needs a person, and the vendors without a link.
pub(in crate::financial) const FIND: &str = "find_vendors";
const START: &str = "start_vendors";
const DECIDE: &str = "keep_erp_value";
const LINK: &str = "link_vendor";
const CREATE: &str = "create_vendor";
pub(in crate::financial) const KINDS: [&str; 5] = [FIND, START, DECIDE, LINK, CREATE];

/// Raised with every change that an ERP module could misunderstand.
const VERSION: u32 = 1;
const PAGE: usize = if cfg!(test) { 3 } else { 50 };
const MAX_LINKED: usize = 5000;

pub(in crate::financial) enum Answer {
    Found(Value),
    Done,
    /// It was already so.
    Known,
    NotAllowed,
    Refused(&'static str),
}

/// Where the next page of each list starts.
#[derive(Default, Deserialize)]
#[serde(default)]
struct FindInput {
    skip_waiting: usize,
    skip_billcraft: usize,
}

#[derive(Deserialize)]
struct StartInput {
    vendors: Vec<Seen>,
}

#[derive(Deserialize)]
struct LinkInput {
    vendor: String,
    version: String,
    record: String,
}

/// An error means that another attempt can help.
pub(in crate::financial) async fn carry_out(
    session: &Session<'_>,
    store: &Arc<Store>,
    revision: &str,
    scope: &Scope,
    kind: &str,
    input: &str,
) -> Result<Answer, Error> {
    match run(session, store, revision, scope, kind, input).await {
        // The connection itself changed, so the next one carries it out.
        Err(error @ Error::Changed(_)) => {
            let current = with_org(store, &scope.organization, |_, db| {
                Ok(seen(db, &scope.organization, revision).is_ok())
            })?;
            if current {
                Ok(Answer::Refused("changed"))
            } else {
                Err(error)
            }
        }
        Err(Error::NotFound(_)) => Ok(Answer::Refused("missing")),
        Err(Error::Invalid(_)) => {
            let on = with_org(store, &scope.organization, |_, db| {
                Ok(live::vendors_on(db, scope)?)
            })?;
            Ok(if on {
                Answer::Refused("rejected")
            } else {
                Answer::NotAllowed
            })
        }
        answer => answer,
    }
}

async fn run(
    session: &Session<'_>,
    store: &Arc<Store>,
    revision: &str,
    scope: &Scope,
    kind: &str,
    input: &str,
) -> Result<Answer, Error> {
    const WRONG: Error = Error::Invalid("The request is not valid");
    let org = &scope.organization;
    Ok(match kind {
        FIND => {
            let input = serde_json::from_str(input).map_err(|_| WRONG)?;
            Answer::Found(find(session, store, revision, scope, &input).await?)
        }
        START => {
            let input: StartInput = serde_json::from_str(input).map_err(|_| WRONG)?;
            match begin(store, org, revision, &input.vendors, super::Viewer::Person)? {
                0 => Answer::Done,
                _ => Answer::Refused("changed"),
            }
        }
        DECIDE => {
            let input: Decision = serde_json::from_str(input).map_err(|_| WRONG)?;
            prefer(store, org, revision, Side::Erp, &input)?;
            Answer::Done
        }
        LINK => {
            let input: LinkInput = serde_json::from_str(input).map_err(|_| WRONG)?;
            link(store, revision, scope, input).await?
        }
        _ => {
            let input: CreateInput = serde_json::from_str(input).map_err(|_| WRONG)?;
            match create_from(
                session,
                store,
                org,
                revision,
                &input,
                false,
                super::Viewer::Person,
            )
            .await?
            {
                Created::Now => Answer::Done,
                Created::Linked => Answer::Known,
                Created::SameName => Answer::Refused("same_name"),
            }
        }
    })
}

async fn find(
    session: &Session<'_>,
    store: &Arc<Store>,
    revision: &str,
    scope: &Scope,
    input: &FindInput,
) -> Result<Value, Error> {
    let org = &scope.organization;
    // The ERP asks right after a change. It does not ask again soon, so the list needs that change.
    super::sync::catch_up(store, org, revision).await;
    let loose = compare(session, store, org, revision).await?;
    with_org(store, org, |state, db| {
        let (record, _) = super::active(db, org, revision)?;
        let mut linked = super::linked(state, db, org, &record)?;
        linked.retain(|vendor| !matches!(vendor.condition, Condition::Synced | Condition::Reading));
        // People decide first about what stops the sync, then about new links.
        linked.sort_by_key(|vendor| vendor.condition == Condition::Start);
        let address = overview::address(db, scope)?;
        let links = Links::of(address.as_deref(), org);
        let count = linked.len();
        let waiting = linked.into_iter().skip(input.skip_waiting).take(PAGE);
        let page = loose.billcraft.iter().skip(input.skip_billcraft).take(PAGE);
        // The ERP has its own list. These are only the ones with a suggestion.
        let suggested = loose.erp.iter().filter(|vendor| !vendor.matches.is_empty());
        Ok(json!({
            "version": VERSION,
            "made_at": chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
            "url": links.vendors(),
            "waiting": waiting.collect::<Vec<_>>(),
            "waiting_count": count,
            "billcraft": page.collect::<Vec<_>>(),
            "billcraft_count": loose.billcraft.len(),
            "suggested": suggested.map(|vendor| json!({"id": vendor.id, "matches": vendor.matches}))
                .take(PAGE).collect::<Vec<_>>(),
            "linked": loose.linked.iter().take(MAX_LINKED).collect::<Vec<_>>(),
        }))
    })
}

async fn link(
    store: &Arc<Store>,
    revision: &str,
    scope: &Scope,
    input: LinkInput,
) -> Result<Answer, Error> {
    if !valid_id(&input.record) {
        return Ok(Answer::Refused("rejected"));
    }
    let org = &scope.organization;
    let refusal = with_org(store, org, |state, db| {
        let (record, _) = super::active(db, org, revision)?;
        let links = super::sync::links(state, db, org, &record)?;
        if let Some(link) = links.get(&input.vendor) {
            return Ok(Some(if link.id == input.record {
                Answer::Known
            } else {
                Answer::Refused("vendor_linked")
            }));
        }
        if links.values().any(|link| link.id == input.record) {
            return Ok(Some(Answer::Refused("record_linked")));
        }
        let vendor = super::sync::vendor_of(state, org, &input.vendor);
        let vendor = vendor.ok_or(Error::NotFound("Unknown vendor"))?;
        Ok((super::version(vendor, None) != input.version).then_some(Answer::Refused("changed")))
    })?;
    if let Some(refusal) = refusal {
        return Ok(refusal);
    }
    let mapping = MappingInput {
        revision: revision.to_owned(),
        subject: Subject::Vendor,
        id: input.vendor,
        target: Some(input.record),
    };
    mapping::save(store, org, mapping).await?;
    Ok(Answer::Done)
}
