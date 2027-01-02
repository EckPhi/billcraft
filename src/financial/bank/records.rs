//! Invoices and their payments for the read API, which other programs copy into their own tables.
//! Everything is calculated for each request. What nobody knows is `null` or `unknown`, and never a
//! guess. Bank details stay here: the reply only has IDs that cannot be turned back into them.
use super::status::{self, Feed, Standing, Status};
use super::storage::{self, Filter};
use super::{now, scope, with_org, Error};
use crate::attention::{lateness, Lateness};
use crate::financial::contract::{Allocation, DateRange, InvoiceKind, Money, Scope};
use crate::financial::{link, preview};
use crate::invoice_details::Field;
use crate::model::{DocStatus, Document, Organization, State, DOC_TYPES};
use crate::store::{hex, Store};
use crate::tags::{Catalog, TagMode};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

/// Raised with every change that a program could misunderstand. New fields do not count.
const VERSION: u32 = 1;
const PAGE: usize = 100;
const MAX_PAGE: usize = 500;

#[derive(Serialize)]
pub struct Page {
    version: u32,
    items: Vec<Value>,
    /// `null` on the last page.
    next_cursor: Option<String>,
    bank_data: BankData,
}

#[derive(Serialize)]
struct BankData {
    /// Whether an ERP connection has a bank account.
    connected: bool,
    /// Nothing is older than this. `null` until something was read.
    observed_at: Option<DateTime<Utc>>,
}

/// Collects the records of one page.
struct Collector {
    items: Vec<Value>,
    limit: usize,
    /// The ID of the last record on the page, once there is another one.
    next: Option<String>,
}

impl Collector {
    fn new(limit: Option<usize>) -> Result<Self, Error> {
        let limit = limit.unwrap_or(PAGE);
        if !(1..=MAX_PAGE).contains(&limit) {
            return Err(Error::Invalid("Use a limit from 1 to 500"));
        }
        Ok(Self {
            items: Vec::new(),
            limit,
            next: None,
        })
    }

    /// Adds a record with its ID and revision. Returns whether the page is full, and another
    /// record follows. `notes` are facts about the check, which are no change of the record.
    fn add(&mut self, mut record: Value, notes: impl FnOnce(&mut Value)) -> bool {
        if self.items.len() == self.limit {
            let last = self.items.last().and_then(|last| last["id"].as_str());
            self.next = last.map(str::to_owned);
            return true;
        }
        let digest = hex(&Sha256::digest(record.to_string()));
        record["revision"] = json!(digest[..32]);
        notes(&mut record);
        self.items.push(record);
        false
    }

    fn page(self, feeds: &[Feed]) -> Page {
        let observed = feeds.iter().filter_map(Feed::observed).min();
        Page {
            version: VERSION,
            items: self.items,
            next_cursor: self.next,
            bank_data: BankData {
                connected: !feeds.is_empty(),
                observed_at: observed.and_then(|at| DateTime::from_timestamp(at, 0)),
            },
        }
    }
}

/// A list with commas. An empty part is an error, because a program that lost a value would otherwise
/// get everything.
fn list<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let text = String::deserialize(d)?;
    let parts: Vec<_> = text.split(',').map(|part| part.trim().to_owned()).collect();
    if parts.iter().any(String::is_empty) {
        return Err(serde::de::Error::custom("a filter has an empty value"));
    }
    Ok(parts)
}

fn id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let text = String::deserialize(d)?;
    if text.trim().is_empty() {
        return Err(serde::de::Error::custom("a filter has an empty value"));
    }
    Ok(Some(text))
}

/// The days that a filter allows, or `None` without a filter.
fn days(from: Option<NaiveDate>, through: Option<NaiveDate>) -> Result<Option<DateRange>, Error> {
    if from.is_none() && through.is_none() {
        return Ok(None);
    }
    let range = DateRange {
        from: from.unwrap_or(NaiveDate::MIN),
        through: through.unwrap_or(NaiveDate::MAX),
    };
    if range.from > range.through {
        return Err(Error::Invalid("A period ends before it starts"));
    }
    Ok(Some(range))
}

fn names<T: DeserializeOwned>(texts: &[String], error: &'static str) -> Result<Vec<T>, Error> {
    texts
        .iter()
        .map(|text| serde_json::from_value(json!(text)).map_err(|_| Error::Invalid(error)))
        .collect()
}

fn organization<'a>(state: &'a State, org: &str) -> Result<&'a Organization, Error> {
    let mut all = state.organizations.iter();
    all.find(|entry| entry.id == org).ok_or(Error::Missing)
}

fn listed(doc: &Document, org: &str) -> bool {
    doc.org_id == org
        && doc.deleted_at.is_none()
        && doc.status == DocStatus::Accepted
        && !crate::test_invoices::held(doc)
}

/// The connection and its bank accounts. Both are empty without a connection.
fn bank(
    db: &rusqlite::Connection,
    org: &str,
) -> Result<(Option<Scope>, Vec<Feed>), rusqlite::Error> {
    let Some(record) = crate::financial::storage::connection(db, org)? else {
        return Ok((None, Vec::new()));
    };
    let scope = scope(org, &record);
    let feeds = Feed::all(db, &scope)?;
    Ok((Some(scope), feeds))
}

fn amount(money: Option<&Money>) -> Value {
    money.map_or(
        Value::Null,
        |money| json!({"amount": money.amount, "currency": money.currency}),
    )
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InvoiceQuery {
    limit: Option<usize>,
    cursor: String,
    #[serde(rename = "type", deserialize_with = "list")]
    types: Vec<String>,
    #[serde(deserialize_with = "id")]
    vendor: Option<String>,
    #[serde(deserialize_with = "list")]
    tags: Vec<String>,
    tag_mode: TagMode,
    /// Invoices with any tag of this group.
    #[serde(deserialize_with = "id")]
    tag_group: Option<String>,
    invoice_from: Option<NaiveDate>,
    invoice_through: Option<NaiveDate>,
    /// Invoices whose service period, or that of a line item, overlaps with these days.
    service_from: Option<NaiveDate>,
    service_through: Option<NaiveDate>,
    /// Invoices with a confirmed payment that was booked on these days.
    booked_from: Option<NaiveDate>,
    booked_through: Option<NaiveDate>,
    #[serde(deserialize_with = "list")]
    payment_status: Vec<String>,
    overdue: Option<bool>,
}

/// The accepted invoices, by their ID, so that changes in between never move the pages.
pub fn invoices(store: &Store, org: &str, query: InvoiceQuery) -> Result<Page, Error> {
    let mut page = Collector::new(query.limit)?;
    let invoiced = days(query.invoice_from, query.invoice_through)?;
    let served = days(query.service_from, query.service_through)?;
    let booked = days(query.booked_from, query.booked_through)?;
    let statuses: Vec<Status> = names(&query.payment_status, "Unknown payment status")?;
    if query
        .types
        .iter()
        .any(|kind| !DOC_TYPES.contains(&kind.as_str()))
    {
        return Err(Error::Invalid("Unknown document type"));
    }
    with_org(store, org, |state, db| {
        let organization = organization(state, org)?;
        let catalog = Catalog::of(state);
        if query.tags.iter().any(|id| catalog.tag(org, id).is_none()) {
            return Err(Error::Invalid(
                "This tag does not belong to the organization",
            ));
        }
        if let Some(group) = &query.tag_group {
            catalog.group(org, group).ok_or(Error::Invalid(
                "This tag group does not belong to the organization",
            ))?;
        }
        let mut docs: Vec<_> = state
            .documents
            .iter()
            .filter(|doc| {
                listed(doc, org)
                    && doc.id > query.cursor
                    && (query.types.is_empty() || query.types.contains(&doc.doc_type))
                    && (query.vendor.is_none() || query.vendor == doc.vendor_id)
                    && invoiced.is_none_or(|days| {
                        let date = doc.date.parse();
                        date.is_ok_and(|date| days.contains(date))
                    })
                    && served.is_none_or(|days| {
                        let details = &doc.invoice_details;
                        let whole = details.service_period().ok().flatten();
                        whole
                            .into_iter()
                            .chain(details.item_periods())
                            .any(|(from, through)| from <= days.through && through >= days.from)
                    })
            })
            .filter(|doc| {
                if query.tags.is_empty() && query.tag_group.is_none() {
                    return true;
                }
                let tags = catalog.effective(org, &doc.tags);
                let has = |id: &String| tags.iter().any(|tag| tag.id == *id);
                let chosen = match query.tag_mode {
                    _ if query.tags.is_empty() => true,
                    TagMode::All => query.tags.iter().all(has),
                    TagMode::Any => query.tags.iter().any(has),
                };
                chosen
                    && query.tag_group.as_ref().is_none_or(|group| {
                        let mut groups = tags.iter().filter_map(|tag| catalog.group_of(tag));
                        groups.any(|found| found.id == *group)
                    })
            })
            .collect();
        docs.sort_by(|a, b| a.id.cmp(&b.id));
        let (scope, feeds) = bank(db, org)?;
        let source = Source {
            db,
            scope: scope.as_ref(),
            feeds: &feeds,
            now: now(),
            today: organization.date(Utc::now()),
            organization,
        };
        for doc in docs {
            let found = source.settle(doc)?;
            if (!statuses.is_empty() && !statuses.contains(&found.status))
                || (query.overdue.is_some() && query.overdue != found.overdue)
                || booked.is_some_and(|days| !found.booked.iter().any(|day| days.contains(*day)))
            {
                continue;
            }
            let covered = found.covered_through;
            let full = page.add(invoice(&catalog, doc, found), |record| {
                record["payment"]["covered_through"] = json!(covered);
            });
            if full {
                break;
            }
        }
        Ok(page.page(&feeds))
    })
}

struct Source<'a> {
    db: &'a rusqlite::Connection,
    scope: Option<&'a Scope>,
    feeds: &'a [Feed],
    organization: &'a Organization,
    now: i64,
    today: NaiveDate,
}

/// What the ERP and the bank data say about one invoice.
struct Found {
    status: Status,
    overdue: Option<bool>,
    /// The booking dates of its confirmed payments.
    booked: Vec<NaiveDate>,
    covered_through: Option<NaiveDate>,
    erp: Value,
    payment: Value,
}

fn due(doc: &Document) -> Option<NaiveDate> {
    let due = doc.invoice_details.fields.get(&Field::DueDate)?;
    due.as_ref()?.parse().ok()
}

impl Source<'_> {
    fn settle(&self, doc: &Document) -> rusqlite::Result<Found> {
        let link = match self.scope {
            Some(scope) => link::storage::get(self.db, scope, &doc.id)?,
            None => None,
        };
        let erp = link.as_ref().map_or(
            Value::Null,
            |link| json!({"record": link.record, "state": link.state, "url": link.url}),
        );
        let (mut verdict, mut booked) = (status::Verdict::default(), Vec::new());
        let mut reason = json!("no_bank_data");
        if let Some(scope) = self.scope.filter(|_| !self.feeds.is_empty()) {
            let payments = match &link {
                Some(link) => status::payments(self.db, scope, &link.record, link.kind())?,
                None => Vec::new(),
            };
            let date = doc.date.parse().ok();
            // Bookings have the bank's local date, like everywhere else in this module.
            let today = super::today();
            verdict = status::verdict(link.as_ref(), date, &payments, self.feeds, self.now, today);
            reason = json!(verdict.doubt);
            booked = payments
                .iter()
                .filter(|payment| payment.standing == Standing::Confirmed)
                .map(|payment| payment.allocation.booking_date)
                .collect();
        }
        let status = verdict.status.unwrap_or(Status::Unknown);
        let overdue = self.overdue(doc, status, &verdict);
        let settled = link.as_ref().and_then(|link| link.settled.as_ref());
        let credited = settled
            .and_then(|settled| settled.settlement.as_ref())
            .map(|settlement| &settlement.credited);
        let payment = json!({
            "status": status,
            "reason": reason,
            "overdue": overdue,
            "total": amount(settled.map(|settled| &settled.total)),
            "credited": amount(credited),
            "paid": amount(verdict.paid.as_ref()),
            "remaining": amount(verdict.remaining.as_ref()),
            "pending": amount(verdict.pending.as_ref()),
            "last_booking_date": booked.iter().max(),
        });
        Ok(Found {
            status,
            overdue,
            booked,
            covered_through: verdict.covered_through,
            erp,
            payment,
        })
    }

    /// `None` if nobody can say it. The rules are those of the overview of open issues.
    fn overdue(&self, doc: &Document, status: Status, found: &status::Verdict) -> Option<bool> {
        // Nobody pays a credit note.
        if doc.doc_type == "refund" {
            return Some(false);
        }
        let due = due(doc);
        let covered = found.covered_through.filter(|_| !found.interrupted);
        let Lateness { late, proven } = lateness(self.organization, due, covered, self.today);
        match status {
            Status::Paid | Status::Credited | Status::Overpaid => Some(false),
            _ if due.is_some() && !late => Some(false),
            Status::Unpaid | Status::Partial => {
                // The rest can be on its way, or a discount that the ERP does not explain.
                let open = found.pending.is_none() && found.remaining.is_some();
                (late && proven && open).then_some(true)
            }
            _ => None,
        }
    }
}

fn invoice(catalog: &Catalog<'_>, doc: &Document, found: Found) -> Value {
    let currency = doc
        .currency
        .as_deref()
        .map(|text| text.trim().to_uppercase());
    let currency = currency.filter(|code| !code.is_empty());
    let (total, net, taxes) = preview::amounts(doc);
    let own = |money: Option<&Money>| {
        money.map_or(
            Value::Null,
            |money| json!({"amount": money.amount, "currency": currency}),
        )
    };
    let parts = taxes.iter().flatten().map(|line| line.amount.as_ref());
    let tax = parts.collect::<Option<Vec<_>>>().and_then(super::sum);
    let lines = taxes.as_ref().map(|taxes| {
        let lines = taxes.iter().map(|line| {
            json!({"rate": line.rate, "net": own(line.taxable.as_ref()),
                "tax": own(line.amount.as_ref())})
        });
        lines.collect::<Vec<_>>()
    });
    let tags: Vec<_> = catalog
        .effective(&doc.org_id, &doc.tags)
        .into_iter()
        .map(|tag| {
            let group = catalog.group_of(tag);
            json!({"id": tag.id, "name": tag.name,
                "group": group.map(|group| json!({"id": group.id, "name": group.name}))})
        })
        .collect();
    let dates = |(from, through)| json!({"from": from, "through": through});
    let details = &doc.invoice_details;
    let items: Vec<_> = details.item_periods().into_iter().map(dates).collect();
    let mut record = json!({
        "id": doc.id,
        "type": doc.doc_type,
        "type_confirmed": crate::type_check::open(doc).is_none(),
        "number": Some(&doc.invoice_id).filter(|number| !number.is_empty()),
        "invoice_date": doc.date.parse::<NaiveDate>().ok(),
        "due_date": due(doc),
        "vendor": {"id": doc.vendor_id, "name": Some(&doc.vendor).filter(|name| !name.is_empty())},
        "tags": tags,
        "service_period": details.service_period().ok().flatten().map(dates),
        "item_service_periods": items,
        "total": own(total.as_ref()),
        "net": own(net.as_ref()),
        "tax": own(tax.as_ref()),
        "tax_lines": lines,
        "erp": found.erp,
        "payment": found.payment,
    });
    // Only for divided invoices, so that the others keep their revision.
    if let Some(shares) = catalog.shares(&doc.org_id, &doc.tags) {
        let (parts, _) = crate::shares::parts_of(doc, shares);
        let percentages = shares.percentages();
        let rows = shares.parts.iter().enumerate().map(|(index, share)| {
            let part = parts.as_ref().map(|parts| &parts[index]);
            json!({
                "tag": {"id": share.tag, "name": catalog.tag(&doc.org_id, &share.tag).map(|tag| &tag.name)},
                "percent": percentages.as_ref().map(|all| &all[index]),
                "total": own(part.map(|part| &part.total)),
                "net": own(part.and_then(|part| part.net.as_ref())),
            })
        });
        let group = catalog.group(&doc.org_id, &shares.group);
        record["shares"] = json!({
            "group": group.map(|group| json!({"id": group.id, "name": group.name})),
            "parts": rows.collect::<Vec<_>>(),
        });
    }
    record
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PaymentQuery {
    limit: Option<usize>,
    cursor: String,
    /// The BillCraft ID of an invoice.
    #[serde(deserialize_with = "id")]
    invoice: Option<String>,
    booked_from: Option<NaiveDate>,
    booked_through: Option<NaiveDate>,
    #[serde(deserialize_with = "list")]
    standing: Vec<String>,
}

/// An ID for a bank record. The ID in the ERP can contain an account number, and the connection's
/// own ID, which this API never shows, keeps anybody from guessing it.
fn opaque(scope: &Scope, kind: &str, account: &str, id: &str) -> String {
    let parts = json!([scope.connection, scope.company, kind, account, id]);
    hex(&Sha256::digest(parts.to_string()))[..32].to_owned()
}

/// Each part of a booking that the ERP assigned to an invoice or a credit note, in any standing, so
/// that a correction reaches the other program as well.
pub fn payments(store: &Store, org: &str, query: PaymentQuery) -> Result<Page, Error> {
    let mut page = Collector::new(query.limit)?;
    let booked = days(query.booked_from, query.booked_through)?;
    let standings: Vec<Standing> = names(&query.standing, "Unknown standing")?;
    with_org(store, org, |state, db| {
        let (scope, feeds) = bank(db, org)?;
        let Some(scope) = scope.filter(|_| !feeds.is_empty()) else {
            return Ok(page.page(&feeds));
        };
        let documents: HashMap<_, _> = state
            .documents
            .iter()
            .filter(|doc| listed(doc, org))
            .map(|doc| (doc.id.as_str(), doc))
            .collect();
        // Programs can ask for one invoice after another, so this must not read all of them.
        let chosen = match &query.invoice {
            Some(id) => {
                let known = documents.contains_key(id.as_str());
                let link = link::storage::get(db, &scope, id)?.filter(|_| known);
                let Some(link) = link else {
                    return Ok(page.page(&feeds));
                };
                Some(link)
            }
            None => None,
        };
        let links = match &chosen {
            Some(link) => vec![link.clone()],
            None => link::storage::all(db, &scope, false)?,
        };
        let links: HashMap<_, _> = links
            .into_iter()
            .map(|link| (link.record.clone(), link))
            .collect();
        let of = |record: &str| {
            let link = links.get(record);
            let doc = link.and_then(|link| documents.get(link.document.as_str()));
            (link, doc.copied())
        };
        let filter = match &chosen {
            Some(link) => Filter::Invoice(&link.record),
            None => Filter::All,
        };
        let mut found: Vec<_> = storage::facts::<Allocation>(db, &scope, filter)?
            .into_iter()
            .filter(|known| booked.is_none_or(|days| days.contains(known.item.booking_date)))
            .map(|known| {
                let record = &known.item.version.record;
                let account = record.account.as_deref().unwrap_or_default();
                (opaque(&scope, "payment", account, &record.id), known)
            })
            .filter(|(id, _)| *id > query.cursor)
            .collect();
        found.sort_by(|a, b| a.0.cmp(&b.0));
        for (id, known) in found {
            let (link, doc) = of(&known.item.invoice.id);
            let kind = link.and_then(link::Link::kind);
            let payment = status::payment(db, &scope, known, kind)?;
            if !standings.is_empty() && !standings.contains(&payment.standing) {
                continue;
            }
            let settled = link.and_then(|link| link.settled.as_ref());
            let currency = settled
                .map(|settled| settled.total.currency.clone())
                .or_else(|| Some(doc?.currency.as_deref()?.trim().to_uppercase()));
            let paid = currency.and_then(|currency| {
                let scale = payment.allocation.bank_amount.scale;
                payment.amount(&currency)?.money(&currency, scale)
            });
            let allocation = &payment.allocation;
            let account = allocation.transaction.account.as_deref();
            let account = account.unwrap_or_default();
            let booking = payment.booking.as_ref();
            let kind = kind.unwrap_or(allocation.kind);
            let record = json!({
                "id": id,
                "standing": payment.standing,
                "invoice": doc.map(|doc| &doc.id),
                "invoice_type": if kind == InvoiceKind::CreditNote { "refund" } else { "invoice" },
                "amount": amount(Some(&allocation.bank_amount)),
                "paid": amount(paid.as_ref()),
                "booking": {
                    "id": opaque(&scope, "booking", account, &allocation.transaction.id),
                    "account": opaque(&scope, "account", account, ""),
                    "date": allocation.booking_date,
                    "value_date": booking.and_then(|booking| booking.value_date),
                    "amount": amount(booking.map(|booking| &booking.amount)),
                },
            });
            if page.add(record, |_| {}) {
                break;
            }
        }
        Ok(page.page(&feeds))
    })
}
