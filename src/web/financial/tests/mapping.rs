//! Mappings and the preview, against a mock ERP with vendors, tag targets and invoices.
use super::*;
use crate::financial::contract::{
    self, Allocation, Attachment, BankTransaction, Coverage, CoverageState, Data, DateRange,
    Invocation, InvoiceContent, InvoiceKind, InvoiceMatch, InvoiceSnapshot, InvoiceState,
    MappedTag, MatchBasis, Operation, Page, RecordId, RecordKind, RecordSummary, RecordVersion,
    Reply, TagResolution,
};
use crate::model::{Tag, Vendor};
use crate::pdf_text::{Extraction, TextStatus};
use std::collections::BTreeMap;

mod transfer;

const OPERATIONS: [&str; 21] = [
    "capabilities",
    "search_records",
    "resolve_vendor",
    "resolve_tags",
    "find_invoices",
    "upsert_invoice",
    "upsert_credit_note",
    "upsert_divided_invoice",
    "lookup_invoice_write",
    "read_invoice",
    "attach_original",
    "coverage",
    "booked_transactions",
    "confirmed_allocations",
    "read_changes",
    "read_upload",
    "answer_requests",
    "send_overview",
    "read_vendors",
    "list_vendors",
    "update_vendor",
];

/// An adapter that sends each request to the endpoint named like its operation, and returns the
/// response as its reply.
fn relay(operations: &[&str]) -> (Value, Vec<u8>) {
    let module = wat::parse_str(
        r#"(module
          (import "billcraft_financial_v1" "call" (func $call (param i32 i32 i32 i32) (result i32)))
          (memory (export "memory") 32)
          (global $out (mut i32) (i32.const 0))
          (data (i32.const 61440) "{\"endpoint\":\"") (data (i32.const 61460) "\",\"body\":\"")
          (data (i32.const 61480) "\",\"query\":{\"input\":\"")
          (data (i32.const 61520) "{\"status\":\"ok\",\"data\":{\"operation\":\"read_upload\",\"data\":\"")
          (data (i32.const 61600) "\"}}")
          (func (export "alloc") (param i32) (result i32) i32.const 0)
          (func $put (param $byte i32)
            global.get $out local.get $byte i32.store8
            global.get $out i32.const 1 i32.add global.set $out)
          (func $copy (param $from i32) (param $end i32)
            (block $done (loop $next
              local.get $from local.get $end i32.ge_u br_if $done
              local.get $from i32.load8_u call $put
              local.get $from i32.const 1 i32.add local.set $from
              br $next)))
          (func (export "invoke") (param $ptr i32) (param $len i32) (result i64)
            (local $at i32) (local $byte i32) (local $size i32) (local $query i32) (local $file i32)
            i32.const 65536 global.set $out
            (call $copy (i32.const 61440) (i32.const 61453))
            ;; The operation follows `request":{"operation":"`.
            (loop $find
              local.get $at i32.const 1 i32.add local.tee $at
              i32.load i32.const 0x7b3a2274 i32.ne br_if $find)
            local.get $at i32.const 17 i32.add local.set $at
            ;; `read_upload`, `attach_original`, `lookup_invoice_write` and `list_vendors` have no body.
            local.get $at i32.load8_u offset=5 i32.const 117 i32.eq local.tee $file
            local.get $at i32.load16_u i32.const 0x7461 i32.eq i32.or
            local.get $at i32.load8_u i32.const 108 i32.eq i32.or local.set $query
            (block $named (loop $next
              local.get $at i32.load8_u local.tee $byte i32.const 34 i32.eq br_if $named
              local.get $byte call $put
              local.get $at i32.const 1 i32.add local.set $at
              br $next))
            local.get $query
            if (call $copy (i32.const 61480) (i32.const 61500))
            else (call $copy (i32.const 61460) (i32.const 61470)) end
            i32.const 0 local.set $at
            (loop $next
              local.get $at i32.load8_u local.set $byte
              local.get $byte i32.const 34 i32.eq local.get $byte i32.const 92 i32.eq i32.or
              if i32.const 92 call $put end
              local.get $byte call $put
              local.get $at i32.const 1 i32.add local.tee $at
              local.get $len i32.lt_u br_if $next)
            i32.const 34 call $put i32.const 125 call $put
            local.get $query if i32.const 125 call $put end
            (call $call (i32.const 65536) (i32.sub (global.get $out) (i32.const 65536))
              (i32.const 262144) (i32.const 524288))
            local.set $size
            ;; An error result is already a valid reply.
            i32.const 262155 i32.load8_u i32.const 101 i32.eq
            if
              i64.const 0x4000000000000 local.get $size i64.extend_i32_u i64.or return
            end
            i32.const 1048576 global.set $out
            i32.const 262167 local.set $at
            local.get $size i32.const 262142 i32.add local.set $size
            (block $done (loop $next
              local.get $at local.get $size i32.ge_u br_if $done
              local.get $at i32.load8_u i32.const 92 i32.eq
              if local.get $at i32.const 1 i32.add local.set $at end
              local.get $at i32.load8_u call $put
              local.get $at i32.const 1 i32.add local.set $at
              br $next))
            ;; The host keeps a file and only says `{"sha256":"`, followed by the digest.
            local.get $file
            if
              i32.const 1310720 global.set $out
              (call $copy (i32.const 61520) (i32.const 61577))
              (call $copy (i32.const 1048587) (i32.const 1048651))
              (call $copy (i32.const 61600) (i32.const 61603))
              i64.const 0x14000000000000
              (i64.extend_i32_u (i32.sub (global.get $out) (i32.const 1310720))) i64.or return
            end
            i64.const 0x10000000000000
            (i64.extend_i32_u (i32.sub (global.get $out) (i32.const 1048576))) i64.or))"#,
    )
    .unwrap();
    let endpoints = operations.iter().map(|operation| {
        let method = if matches!(
            *operation,
            "lookup_invoice_write" | "read_upload" | "list_vendors"
        ) {
            "GET"
        } else {
            "POST"
        };
        let query = if matches!(
            *operation,
            "lookup_invoice_write" | "attach_original" | "read_upload" | "list_vendors"
        ) {
            vec!["input"]
        } else {
            vec![]
        };
        json!({"name": operation, "operation": operation, "method": method,
               "path": format!("/api/{operation}"), "queryFields": query})
    });
    let endpoints: Vec<_> = endpoints.collect();
    let definition = json!({
        "kind": "financial-integration", "id": "mock-erp", "name": "Mock ERP", "version": "1.0.0",
        "schemaVersion": 1, "contractVersion": 1, "wasmAbiVersion": 1,
        "authorization": "token", "wasm": test_digest(&module), "endpoints": endpoints,
    });
    (definition, module)
}

struct ErpInvoice {
    number: String,
    vendor: String,
    document: Option<String>,
}

type Hook = Box<dyn FnOnce() + Send>;

#[derive(Debug)]
struct Wire {
    operation: Operation,
    key: Option<String>,
    bytes: Vec<u8>,
    digest: Option<String>,
}

struct ResponsePlan {
    refusal: Option<contract::ProviderError>,
    operation: Operation,
    status: u16,
    commit: bool,
    retry_after: Option<&'static str>,
    gate: Option<Arc<tokio::sync::Notify>>,
}

#[derive(Default)]
struct Books {
    /// Labels by record ID.
    vendors: BTreeMap<String, String>,
    /// The details of vendors by the ID that they had first.
    suppliers: BTreeMap<String, contract::VendorSnapshot>,
    /// Vendors whose read fails.
    unreadable: Vec<String>,
    /// Vendor updates count, but the website stays as it was.
    fixed_website: bool,
    targets: BTreeMap<String, String>,
    /// Records that the ERP itself links to a BillCraft tag.
    linked: BTreeMap<String, Vec<String>>,
    invoices: Vec<ErpInvoice>,
    unsupported: Vec<Operation>,
    status: Option<u16>,
    plans: Vec<ResponsePlan>,
    wire: Vec<Wire>,
    drafts: BTreeMap<String, InvoiceSnapshot>,
    /// The result of each write by its key, so a repeated request changes nothing.
    results: BTreeMap<String, RecordVersion>,
    uploads: BTreeMap<String, Attachment>,
    origins: BTreeMap<String, String>,
    bank_accounts: BTreeMap<String, String>,
    bookings: Vec<BankTransaction>,
    allocations: Vec<Allocation>,
    /// The period that the ERP knows to be complete.
    complete: Option<DateRange>,
    /// When the source of the bank data was last read, if not just now.
    observed: Option<chrono::DateTime<chrono::Utc>>,
    seen: Vec<Invocation>,
    feed: Feed,
    /// Runs during the next request.
    meanwhile: Option<Hook>,
    /// Runs while BillCraft fetches a file.
    during_upload: Option<Hook>,
}

/// The list of the live connection, without the time limits and the other readers of a real module.
struct Feed {
    epoch: String,
    batches: Vec<contract::ChangeBatch>,
    /// Everything before this was confirmed.
    confirmed: usize,
    /// Each answer, also repeated ones.
    results: Vec<contract::RequestResult>,
    files: BTreeMap<String, Vec<u8>>,
    accepts: Vec<String>,
    /// What BillCraft told about its open work.
    overviews: Vec<Option<contract::OpenWork>>,
    /// Requests that wait right now.
    waiting: Arc<()>,
}

impl Default for Feed {
    fn default() -> Self {
        Self {
            epoch: "a".into(),
            batches: vec![],
            confirmed: 0,
            results: vec![],
            files: BTreeMap::new(),
            accepts: vec![],
            overviews: vec![],
            waiting: Arc::new(()),
        }
    }
}

impl Feed {
    /// The end of what the reader has, if the ERP still knows it.
    fn at(&self, position: Option<&String>) -> Option<usize> {
        let (epoch, at) = position?.split_once(':')?;
        let at = at.parse().ok()?;
        (epoch == self.epoch && (self.confirmed..=self.batches.len()).contains(&at)).then_some(at)
    }

    fn next(&mut self, position: Option<&String>) -> contract::ChangeBatch {
        let at = self.at(position);
        self.confirmed = at.unwrap_or(self.batches.len());
        let next = at.and_then(|at| self.batches.get(at).cloned());
        let end = self.confirmed + usize::from(next.is_some());
        contract::ChangeBatch {
            position: format!("{}:{end}", self.epoch),
            reset: at.is_none(),
            ..next.unwrap_or_else(|| batch(&[], &[], &[]))
        }
    }
}

fn batch(
    periods: &[contract::BankQuery],
    invoices: &[RecordId],
    requests: &[contract::ErpRequest],
) -> contract::ChangeBatch {
    contract::ChangeBatch {
        position: String::new(),
        reset: false,
        bank_periods: periods.to_vec(),
        invoices: invoices.to_vec(),
        vendors: vec![],
        requests: requests.to_vec(),
    }
}

impl Books {
    fn answer(&mut self, call: &Invocation, key: Option<&str>) -> Reply {
        let record = |kind, id: &str| RecordId {
            scope: call.scope.clone(),
            account: None,
            kind,
            id: id.into(),
        };
        let summary = |kind, id: &str, label: &str| RecordSummary {
            record: record(kind, id),
            label: label.into(),
            detail: Some(format!("No. {id}")),
            url: None,
        };
        let target = |id: &String| {
            let label = self.targets.get(id)?;
            Some(summary(RecordKind::TagTarget, id, label))
        };
        if self.unsupported.contains(&call.request.operation()) {
            return Reply::Unsupported;
        }
        Reply::Ok(match &call.request {
            contract::Request::ListCompanies => return Reply::Unsupported,
            contract::Request::Capabilities => Data::Capabilities(vec![
                Operation::UpsertInvoice,
                Operation::LookupInvoiceWrite,
                Operation::AttachOriginal,
                Operation::FindInvoices,
                Operation::ReadInvoice,
                Operation::UpsertCreditNote,
                Operation::UpsertDividedInvoice,
            ]),
            contract::Request::SearchRecords { kind, text } => {
                let records = match kind {
                    RecordKind::Vendor => &self.vendors,
                    RecordKind::BankAccount => &self.bank_accounts,
                    _ => &self.targets,
                };
                // Two records on each page.
                let start: usize = call.cursor.as_ref().map_or(0, |at| at.parse().unwrap());
                let found: Vec<_> = records
                    .iter()
                    .filter(|(_, label)| label.contains(text.as_str()))
                    .collect();
                Data::SearchRecords(Page {
                    items: found
                        .iter()
                        .skip(start)
                        .take(2)
                        .map(|(id, label)| summary(*kind, id, label))
                        .collect(),
                    next_cursor: (found.len() > start + 2).then(|| (start + 2).to_string()),
                })
            }
            contract::Request::ResolveVendor { candidate, .. } => {
                let id = &candidate.as_ref().unwrap().id;
                let label = self.vendors.get(id);
                Data::ResolveVendor(label.map(|label| summary(RecordKind::Vendor, id, label)))
            }
            contract::Request::ResolveTags { tags, candidates } => Data::ResolveTags(
                tags.iter()
                    .map(|tag| {
                        let candidate = candidates.iter().find(|entry| entry.tag == *tag);
                        let mut targets: Vec<_> = match candidate {
                            Some(candidate) => target(&candidate.target.id).into_iter().collect(),
                            None => {
                                let linked = self.linked.get(tag).into_iter().flatten();
                                linked.filter_map(target).collect()
                            }
                        };
                        let tag = tag.clone();
                        match targets.len() {
                            0 => TagResolution::Unknown { tag },
                            1 => TagResolution::Mapped(MappedTag {
                                tag,
                                target: targets.remove(0),
                            }),
                            _ => TagResolution::Ambiguous { tag, targets },
                        }
                    })
                    .collect(),
            ),
            contract::Request::FindInvoices {
                document,
                vendor,
                invoice_number,
            } => {
                let vendor = vendor.as_ref().map(|vendor| &vendor.id);
                let matches = self.invoices.iter().enumerate().filter_map(|(at, entry)| {
                    let basis = if entry.document.as_ref() == Some(document) {
                        MatchBasis::Document
                    } else if entry.number == *invoice_number
                        && vendor.is_none_or(|vendor| entry.vendor == *vendor)
                    {
                        MatchBasis::InvoiceNumber
                    } else {
                        return None;
                    };
                    Some(InvoiceMatch {
                        basis,
                        invoice: InvoiceSnapshot {
                            version: RecordVersion {
                                record: record(RecordKind::Invoice, &format!("erp-invoice-{at}")),
                                revision: "1".into(),
                            },
                            state: InvoiceState::Draft,
                            document: entry.document.clone(),
                            content: InvoiceContent {
                                vendor: Some(record(RecordKind::Vendor, &entry.vendor)),
                                invoice_number: Some(entry.number.clone()),
                                ..Default::default()
                            },
                            attachments: vec![],
                            settlement: None,
                            assignments: None,
                            url: None,
                        },
                    })
                });
                let sent = self
                    .drafts
                    .values()
                    .filter(|invoice| {
                        invoice.version.record.scope == call.scope
                            && (invoice.document.as_ref() == Some(document)
                                || invoice.content.invoice_number.as_ref() == Some(invoice_number)
                                    && invoice.content.vendor.as_ref().map(|row| &row.id) == vendor)
                    })
                    .map(|invoice| InvoiceMatch {
                        basis: if invoice.document.as_ref() == Some(document) {
                            MatchBasis::Document
                        } else {
                            MatchBasis::InvoiceNumber
                        },
                        invoice: invoice.clone(),
                    });
                Data::FindInvoices(matches.chain(sent).collect())
            }
            contract::Request::UpsertInvoice(draft)
            | contract::Request::UpsertCreditNote(draft)
            | contract::Request::UpsertDividedInvoice(draft) => {
                let done = |version| match draft.kind {
                    _ if !draft.shares.is_empty() => Data::UpsertDividedInvoice(version),
                    InvoiceKind::Invoice => Data::UpsertInvoice(version),
                    InvoiceKind::CreditNote => Data::UpsertCreditNote(version),
                };
                let key = key.unwrap().to_owned();
                if let Some(version) = self.results.get(&key) {
                    return Reply::Ok(done(version.clone()));
                }
                let content = InvoiceContent {
                    kind: draft.kind,
                    credited_invoice: draft.credited_invoice.clone(),
                    vendor: Some(draft.vendor.clone()),
                    tags: {
                        let parts = draft.shares.iter().map(|share| &share.tag);
                        let tags = draft.tags.iter().chain(parts);
                        tags.map(|tag| tag.target.clone()).collect()
                    },
                    shares: {
                        let parts = draft.shares.iter().map(|share| contract::ShareContent {
                            target: share.tag.target.clone(),
                            total: share.total.clone(),
                        });
                        parts.collect()
                    },
                    invoice_number: Some(draft.invoice_number.clone()),
                    invoice_date: Some(draft.invoice_date),
                    due_date: draft.due_date,
                    total: Some(draft.total.clone()),
                    ..Default::default()
                };
                let version = if let Some(expected) = &draft.expected {
                    let writes = self.results.len();
                    let Some(row) = self.drafts.values_mut().find(|row| {
                        row.version == *expected
                            && row.state == InvoiceState::Draft
                            && row.content.kind == draft.kind
                    }) else {
                        return Reply::Error(contract::ProviderError::Conflict);
                    };
                    row.content = content;
                    row.document = Some(draft.document.clone());
                    row.version.revision = format!("updated-{writes}");
                    row.version.clone()
                } else {
                    let id = format!("sent-{}", self.drafts.len() + 1);
                    let version = RecordVersion {
                        record: record(RecordKind::Invoice, &id),
                        revision: "saved-revision".into(),
                    };
                    let origin = self.origins.get(&call.scope.organization);
                    let invoice = InvoiceSnapshot {
                        version: version.clone(),
                        state: InvoiceState::Draft,
                        document: Some(draft.document.clone()),
                        content,
                        attachments: vec![],
                        settlement: None,
                        assignments: None,
                        url: origin.map(|origin| format!("{origin}/invoices/{id}")),
                    };
                    self.drafts.insert(key.clone(), invoice);
                    version
                };
                self.results.insert(key, version.clone());
                done(version)
            }
            contract::Request::LookupInvoiceWrite { .. } => {
                Data::LookupInvoiceWrite(self.results.get(key.unwrap()).cloned())
            }
            contract::Request::ReadInvoice { invoice } => Data::ReadInvoice(
                self.drafts
                    .values()
                    .find(|row| row.version.record == *invoice)
                    .cloned()
                    .map(Box::new),
            ),
            contract::Request::AttachOriginal {
                invoice,
                document_sha256,
                ..
            } => {
                let key = key.unwrap().to_owned();
                if let Some(upload) = self.uploads.get(&key) {
                    return Reply::Ok(Data::AttachOriginal(upload.clone()));
                }
                let upload = Attachment {
                    record: record(
                        RecordKind::Attachment,
                        &format!("pdf-{}", self.uploads.len() + 1),
                    ),
                    sha256: document_sha256.clone(),
                };
                let draft = self
                    .drafts
                    .values_mut()
                    .find(|row| row.version.record == *invoice)
                    .unwrap();
                draft.attachments.push(upload.clone());
                self.uploads.insert(key, upload.clone());
                Data::AttachOriginal(upload)
            }
            contract::Request::BookedTransactions(query) => {
                let rows = self.bookings.iter().filter(|row| {
                    let record = &row.version.record;
                    record.scope == call.scope
                        && record.account.as_ref() == Some(&query.account)
                        && query.dates.contains(row.booking_date)
                });
                Data::BookedTransactions(page_of_two(rows, call))
            }
            contract::Request::ConfirmedAllocations(query) => {
                let rows = self.allocations.iter().filter(|row| {
                    let record = &row.version.record;
                    record.scope == call.scope
                        && record.account.as_ref() == Some(&query.account)
                        && query.dates.contains(row.booking_date)
                });
                Data::ConfirmedAllocations(page_of_two(rows, call))
            }
            contract::Request::ReadChanges {
                position, accepts, ..
            } => {
                self.feed.accepts.clone_from(accepts);
                Data::ReadChanges(self.feed.next(position.as_ref()))
            }
            contract::Request::ReadUpload { .. } => panic!("the file is the whole response"),
            contract::Request::AnswerRequests { results } => {
                self.feed.results.extend(results.iter().cloned());
                Data::AnswerRequests(())
            }
            contract::Request::SendOverview { overview, .. } => {
                self.feed.overviews.push(overview.clone());
                Data::SendOverview(())
            }
            contract::Request::ReadVendors { vendors } => {
                let find = |requested: &RecordId| {
                    let current =
                        |vendor: &&contract::VendorSnapshot| vendor.version.record == *requested;
                    // The ERP knows the previous ID of a vendor that it renamed.
                    let found = self.suppliers.get(&requested.id);
                    found
                        .or_else(|| self.suppliers.values().find(current))
                        .cloned()
                };
                let lookup = |requested: &RecordId| contract::VendorLookup {
                    requested: requested.clone(),
                    vendor: find(requested),
                };
                Data::ReadVendors(vendors.iter().map(lookup).collect())
            }
            contract::Request::ListVendors => {
                Data::ListVendors(page_of_two(self.suppliers.values(), call))
            }
            contract::Request::UpdateVendor { expected, values } => {
                let mut vendors = self.suppliers.values_mut();
                let Some(vendor) = vendors.find(|vendor| vendor.version == *expected) else {
                    return Reply::Error(contract::ProviderError::Conflict);
                };
                let kept = std::mem::take(&mut vendor.values);
                vendor.values = contract::VendorValues {
                    name: values.name.clone().or(kept.name),
                    address: values.address.clone().or(kept.address),
                    vat_id: values.vat_id.clone().or(kept.vat_id),
                    tax_id: values.tax_id.clone().or(kept.tax_id),
                    email: values.email.clone().or(kept.email),
                    website: values
                        .website
                        .clone()
                        .filter(|_| !self.fixed_website)
                        .or(kept.website),
                    iban: kept.iban,
                    bic: kept.bic,
                    other_accounts: kept.other_accounts,
                };
                vendor.version.revision = crate::model::new_id();
                Data::UpdateVendor(Box::new(vendor.clone()))
            }
            contract::Request::Health => panic!("unexpected health check"),
            contract::Request::Coverage(query) => {
                let part = self.complete.and_then(|complete| {
                    let part = DateRange {
                        from: complete.from.max(query.dates.from),
                        through: complete.through.min(query.dates.through),
                    };
                    (part.from <= part.through).then_some(part)
                });
                Data::Coverage(Coverage {
                    scope: call.scope.clone(),
                    account: query.account.clone(),
                    state: match part {
                        Some(part) if part == query.dates => CoverageState::Complete,
                        Some(_) => CoverageState::Partial,
                        None => CoverageState::Unknown,
                    },
                    intervals: part.into_iter().collect(),
                    source: part.map(|_| "Statement balances".into()),
                    last_successful_at: part
                        .map(|_| self.observed.unwrap_or_else(chrono::Utc::now)),
                })
            }
        })
    }
}

fn page_of_two<'a, T: Clone + 'a>(rows: impl Iterator<Item = &'a T>, call: &Invocation) -> Page<T> {
    let start: usize = call.cursor.as_ref().map_or(0, |at| at.parse().unwrap());
    let rows: Vec<_> = rows.skip(start).take(3).cloned().collect();
    Page {
        next_cursor: (rows.len() > 2).then(|| (start + 2).to_string()),
        items: rows.into_iter().take(2).collect(),
    }
}

struct World {
    fixture: Fixture,
    books: Arc<Mutex<Books>>,
    vendor: String,
    service: String,
}

fn named(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
    entries
        .iter()
        .map(|(id, label)| (id.to_string(), label.to_string()))
        .collect()
}

impl World {
    async fn new() -> Self {
        Self::with(&OPERATIONS).await
    }

    /// An ERP whose adapter has only these operations.
    async fn with(operations: &[&str]) -> Self {
        let books = Arc::new(Mutex::new(Books {
            vendors: named(&[
                ("V1", "Acme"),
                ("V2", "Acme"),
                ("V3", "Acme Ltd"),
                ("V4", "Bolt"),
            ]),
            targets: named(&[("T1", "House A"), ("T2", "House B")]),
            ..Default::default()
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let service = format!("http://{}", listener.local_addr().unwrap());
        let shared = books.clone();
        let router = Router::new().fallback(move |request: Request<Body>| {
            let books = shared.clone();
            async move {
                let (parts, body) = request.into_parts();
                let bytes = axum::body::to_bytes(body, 1 << 20).await.unwrap();
                let key = parts
                    .headers
                    .get("idempotency-key")
                    .map(|key| key.to_str().unwrap().to_owned());
                let digest = parts
                    .headers
                    .get("content-digest")
                    .map(|digest| digest.to_str().unwrap().to_owned());
                let input = parts.uri.query().map(|query| {
                    let url = reqwest::Url::parse(&format!("http://mock/?{query}")).unwrap();
                    url.query_pairs()
                        .find(|(key, _)| key == "input")
                        .unwrap()
                        .1
                        .into_owned()
                });
                let call: Invocation = serde_json::from_slice(
                    input
                        .as_ref()
                        .map_or(bytes.as_ref(), |input| input.as_bytes()),
                )
                .unwrap();
                let operation = call.request.operation();
                assert!(
                    parts.uri.path() == format!("/api/{}", json!(operation).as_str().unwrap())
                        || operation == Operation::AttachOriginal
                            && parts.uri.path() == "/api/new-original"
                );
                if operation == Operation::LookupInvoiceWrite {
                    assert_eq!(parts.method, axum::http::Method::GET);
                    assert!(bytes.is_empty());
                }
                if let contract::Request::ReadChanges {
                    position,
                    wait_seconds,
                    ..
                } = &call.request
                {
                    let _waiting = books.lock().unwrap().feed.waiting.clone();
                    let end = Instant::now() + Duration::from_secs((*wait_seconds).into());
                    while Instant::now() < end && {
                        let books = books.lock().unwrap();
                        let at = books.feed.at(position.as_ref());
                        books.status.is_none() && at == Some(books.feed.batches.len())
                    } {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                }
                let meanwhile = books.lock().unwrap().meanwhile.take();
                if let Some(action) = meanwhile {
                    action();
                }
                if operation == Operation::ReadUpload {
                    let action = books.lock().unwrap().during_upload.take();
                    if let Some(action) = action {
                        action();
                    }
                }
                let (reply, status, plan) = {
                    let mut books = books.lock().unwrap();
                    let plan = books
                        .plans
                        .iter()
                        .position(|plan| plan.operation == operation)
                        .map(|index| books.plans.remove(index));
                    let status = plan
                        .as_ref()
                        .map(|plan| plan.status)
                        .or(books.status)
                        .unwrap_or(200);
                    let status = match &call.request {
                        contract::Request::ReadVendors { vendors }
                            if vendors.iter().any(|v| books.unreadable.contains(&v.id)) =>
                        {
                            500
                        }
                        _ => status,
                    };
                    if let contract::Request::ReadUpload { request, .. } = &call.request {
                        let file = books.feed.files.get(request).cloned();
                        let status = if file.is_some() { status } else { 409 };
                        let status = StatusCode::from_u16(status).unwrap();
                        books.wire.push(Wire {
                            operation,
                            key,
                            bytes: vec![],
                            digest,
                        });
                        return (status, file.unwrap_or_default()).into_response();
                    }
                    let reply = if let Some(refusal) = plan.as_ref().and_then(|plan| plan.refusal) {
                        Reply::Error(refusal)
                    } else if plan.as_ref().is_none_or(|plan| plan.commit) {
                        books.answer(&call, key.as_deref())
                    } else {
                        Reply::Error(contract::ProviderError::Unavailable)
                    };
                    books.wire.push(Wire {
                        operation,
                        key,
                        bytes: bytes.to_vec(),
                        digest,
                    });
                    books.seen.push(call);
                    (reply, status, plan)
                };
                if let Some(gate) = plan.as_ref().and_then(|plan| plan.gate.as_ref()) {
                    gate.notified().await;
                }
                let mut response = (
                    StatusCode::from_u16(status).unwrap(),
                    json!(reply).to_string(),
                )
                    .into_response();
                if let Some(delay) = plan.and_then(|plan| plan.retry_after) {
                    response
                        .headers_mut()
                        .insert("Retry-After", header::HeaderValue::from_static(delay));
                }
                response
            }
        });
        tokio::spawn(async move { axum::serve(listener, router).await });
        let fixture = Fixture::without_adapter().await;
        fixture.publish(&relay(operations));
        fixture.install().await;
        let origin = address(&service);
        fixture.connect(&origin).await;
        books
            .lock()
            .unwrap()
            .origins
            .insert(fixture.org.clone(), origin);
        let vendor = Vendor::new(&fixture.org, "Acme");
        let id = vendor.id.clone();
        fixture.store.update(|state| state.vendors.push(vendor));
        Self {
            fixture,
            books,
            vendor: id,
            service,
        }
    }

    fn books(&self) -> std::sync::MutexGuard<'_, Books> {
        self.books.lock().unwrap()
    }

    fn group(&self, name: &str, requirement: Requirement) -> String {
        let org = &self.fixture.org;
        let create = |s: &mut _| crate::tags::create_group(s, org, name, requirement);
        self.fixture.store.update(create).unwrap().id
    }

    fn tag(&self, name: &str, group: Option<&str>) -> String {
        let org = &self.fixture.org;
        let create = |s: &mut _| crate::tags::create_tag(s, org, name, group);
        self.fixture.store.update(create).unwrap().id
    }

    /// An accepted invoice with everything that a transfer needs.
    fn invoice(&self, id: &str, tags: &[&String]) -> String {
        let doc = json!({
            "id": id, "org_id": self.fixture.org, "type": "invoice", "date": "2026-12-01",
            "vendor": "Acme", "vendor_id": self.vendor, "invoice_id": format!("INV-{id}"),
            "amount": 1234.56, "currency": "EUR", "provider": "local", "pdf_file": "",
            "pdf_sha256": id, "created_at": "2026-12-01T00:00:00Z", "tags": {"manual": tags},
        });
        let doc = serde_json::from_value(doc).unwrap();
        let push = |state: &mut crate::model::State| state.documents.push(doc);
        self.fixture.store.update_documents(push).unwrap();
        id.into()
    }

    fn edit(&self, id: &str, change: impl FnOnce(&mut Document)) {
        self.fixture.store.update(|state| {
            change(state.documents.iter_mut().find(|doc| doc.id == id).unwrap());
        });
    }

    async fn post(&self, path: &str, mut body: Value) -> (StatusCode, Value) {
        body["revision"] = self.fixture.revision().await["revision"].clone();
        let method = if path == "/api/erp-mappings" {
            "PUT"
        } else {
            "POST"
        };
        self.fixture.call(method, path, body).await
    }

    async fn map(&self, subject: &str, id: &str, target: Value) -> (StatusCode, Value) {
        let body = json!({"subject": subject, "id": id, "target": target});
        self.post("/api/erp-mappings", body).await
    }

    async fn map_vendor(&self) {
        let (status, reply) = self.map("vendor", &self.vendor, json!("V1")).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
    }

    async fn exclude(&self, tag: &str, excluded: bool) -> StatusCode {
        let body = json!({"tag": tag, "excluded": excluded});
        let path = "/api/erp-mappings/exclusion";
        self.fixture.call("PUT", path, body).await.0
    }

    async fn check(&self, vendors: &[&String], tags: &[&String]) -> Value {
        let body = json!({"vendors": vendors, "tags": tags});
        let (status, reply) = self.post("/api/erp-mappings/check", body).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        reply
    }

    async fn listing(&self) -> Value {
        let path = "/api/erp-mappings";
        self.fixture.call("GET", path, Value::Null).await.1
    }

    async fn try_preview(&self, ids: &[&str]) -> (StatusCode, Value) {
        self.post("/api/erp-preview", json!({"ids": ids})).await
    }

    /// The status of one invoice, and its findings as `level:code`.
    async fn preview(&self, id: &str) -> (String, Vec<String>, Value) {
        let (status, reply) = self.try_preview(&[id]).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        let row = &reply["invoices"][0];
        assert_eq!(row["id"], id);
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        let codes = row["findings"].as_array().unwrap().iter();
        let codes =
            codes.map(|found| format!("{}:{}", text(&found["level"]), text(&found["code"])));
        (
            text(&row["status"]),
            codes.collect(),
            row["findings"].clone(),
        )
    }
}

#[tokio::test]
async fn records_are_searched_and_mapped_by_id() {
    let world = World::new().await;
    let search = |text: &str| json!({"subject": "vendor", "text": text});
    let path = "/api/erp-mappings/search";
    let (status, found) = world.post(path, search("Acme")).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    let ids: Vec<_> = found["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| &item["id"])
        .collect();
    assert_eq!(ids, ["V1", "V2", "V3"]);
    assert_eq!(found["items"][1]["detail"], "No. V2");
    assert_eq!(found["more"], false);
    for index in 0..20 {
        world
            .books()
            .vendors
            .insert(format!("W{index}"), "Many".into());
    }
    let (_, found) = world.post(path, search("Many")).await;
    assert_eq!(found["more"], true);

    // The same name in both systems maps nothing.
    let checked = world.check(&[&world.vendor], &[]).await;
    assert_eq!(checked["vendors"][&world.vendor]["status"], "unmapped");
    let (_, listing) = world.map("vendor", &world.vendor, json!("V2")).await;
    assert_eq!(listing["vendors"][0]["target"]["id"], "V2");
    assert_eq!(listing["vendors"][0]["target"]["label"], "Acme");

    let (status, _) = world.map("vendor", &world.vendor, json!("Acme")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a name is not an ID");
    assert_eq!(world.listing().await, listing);
    let (_, listing) = world.map("vendor", &world.vendor, Value::Null).await;
    assert_eq!(listing["vendors"][0]["target"], Value::Null);
}

#[tokio::test]
async fn mappings_survive_renames_on_both_sides() {
    let world = World::new().await;
    let group = world.group("House", Requirement::Error);
    let tag = world.tag("A", Some(&group));
    world.map_vendor().await;
    assert_eq!(world.map("tag", &tag, json!("T1")).await.0, StatusCode::OK);
    let invoice = world.invoice("one", &[&tag]);
    assert_eq!(world.preview(&invoice).await.0, "ready");
    world.fixture.store.update(|state| {
        state.vendors[0].name = "Renamed".into();
        state.tags[0].name = "Renamed".into();
        state.tag_groups[0].name = "Renamed".into();
    });
    world.books().vendors = named(&[("V1", "Other"), ("V2", "Renamed")]);
    world.books().targets = named(&[("T1", "Other"), ("T2", "Renamed")]);
    assert_eq!(world.preview(&invoice).await.0, "ready");
    let checked = world.check(&[&world.vendor], &[&tag]).await;
    for (found, id) in [
        (&checked["vendors"][&world.vendor], "V1"),
        (&checked["tags"][&tag], "T1"),
    ] {
        assert_eq!(found["status"], "mapped");
        assert_eq!(found["record"]["id"], id);
        assert_eq!(found["record"]["label"], "Other");
    }
}

#[tokio::test]
async fn the_group_decides_what_an_unresolved_tag_means() {
    for (requirement, level, status) in [
        (Some(Requirement::Error), "blocked", "blocked"),
        (Some(Requirement::Warning), "warning", "warning"),
        (Some(Requirement::Optional), "ready", "ready"),
        (None, "ready", "ready"),
    ] {
        let world = World::new().await;
        world.map_vendor().await;
        let group = requirement.map(|requirement| world.group("House", requirement));
        let tag = world.tag("A", group.as_deref());
        let invoice = world.invoice("one", &[&tag]);
        let expected = (status.to_owned(), vec![format!("{level}:tag")]);
        let check = async |resolution: &str| {
            let (status, codes, findings) = world.preview(&invoice).await;
            assert_eq!((status, codes), expected, "{resolution}");
            assert_eq!(findings[0]["resolution"]["status"], resolution);
            findings[0]["resolution"].clone()
        };
        check("unmapped").await;
        // One link in the ERP is only a suggestion until a person confirms it.
        world.books().linked.insert(tag.clone(), vec!["T1".into()]);
        assert_eq!(check("suggested").await["record"]["label"], "House A");
        let both = vec!["T1".into(), "T2".into()];
        world.books().linked.insert(tag.clone(), both);
        let records = check("ambiguous").await["records"].clone();
        assert_eq!(records[0]["label"], "House A");
        assert_eq!(records[1]["id"], "T2");
        assert_eq!(world.listing().await["tags"][0]["target"], Value::Null);

        assert_eq!(world.map("tag", &tag, json!("T2")).await.0, StatusCode::OK);
        assert_eq!(world.preview(&invoice).await.0, "ready");
        world.books().targets.remove("T2");
        assert_eq!(check("deleted").await["label"], "House B");
        world.books().unsupported.push(Operation::ResolveTags);
        check("unsupported").await;
    }
}

#[tokio::test]
async fn missing_groups_and_vendors_keep_their_severity() {
    let world = World::new().await;
    let invoice = world.invoice("one", &[]);
    let (status, codes, findings) = world.preview(&invoice).await;
    assert_eq!(
        (status.as_str(), codes),
        ("blocked", vec!["blocked:vendor".into()])
    );
    assert_eq!(findings[0]["resolution"]["status"], "unmapped");
    world.map_vendor().await;
    assert_eq!(world.preview(&invoice).await.0, "ready");
    world.group("Optional", Requirement::Optional);
    assert_eq!(world.preview(&invoice).await.0, "ready");
    world.group("Wanted", Requirement::Warning);
    let (status, codes, _) = world.preview(&invoice).await;
    assert_eq!(
        (status.as_str(), codes),
        ("warning", vec!["warning:missing_group".into()])
    );
    world.group("Needed", Requirement::Error);
    let (status, codes, findings) = world.preview(&invoice).await;
    assert_eq!(status, "blocked");
    assert_eq!(codes, ["blocked:missing_group", "warning:missing_group"]);
    assert_eq!(findings[0]["group"], "Needed");
}

#[tokio::test]
async fn a_vendor_deleted_in_the_erp_blocks_its_invoices() {
    let world = World::new().await;
    world.map_vendor().await;
    let invoice = world.invoice("one", &[]);
    world.books().vendors.remove("V1");
    let (status, _, findings) = world.preview(&invoice).await;
    assert_eq!(status, "blocked");
    assert_eq!(
        findings[0]["resolution"],
        json!({"status": "deleted", "label": "Acme"})
    );
    world.books().unsupported.push(Operation::ResolveVendor);
    let (status, _, findings) = world.preview(&invoice).await;
    assert_eq!(status, "blocked");
    assert_eq!(findings[0]["resolution"]["status"], "unsupported");
}

#[tokio::test]
async fn excluded_invoices_name_their_tag_and_never_reach_the_erp() {
    let world = World::new().await;
    world.map_vendor().await;
    let tag = world.tag("Private", None);
    let invoice = world.invoice("one", &[&tag]);
    // Exclusion wins over every other problem.
    world.edit(&invoice, |doc| doc.invoice_id.clear());
    assert_eq!(world.exclude(&tag, true).await, StatusCode::OK);
    world.books().seen.clear();
    let (status, codes, findings) = world.preview(&invoice).await;
    assert_eq!(
        (status.as_str(), codes),
        ("excluded", vec!["excluded:excluded_by_tag".into()])
    );
    assert_eq!(findings[0]["tag"], "Private");
    assert!(world.books().seen.is_empty());

    // Deleting the tag would silently include its invoices.
    let path = format!("/api/tags/{tag}");
    let (status, _) = world.fixture.call("DELETE", &path, Value::Null).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // Backups contain the state, and with it the exclusion.
    let saved = world.fixture.store.read(|state| json!(state));
    assert_eq!(saved["tags"][0]["exclude_from_erp"], true);

    let mut other = world.fixture.store.read(|state| state.tags[0].clone());
    other.id = "foreign".into();
    other.org_id = "other-org".into();
    world.fixture.store.update(|state| state.tags.push(other));
    assert_eq!(world.exclude("foreign", false).await, StatusCode::NOT_FOUND);
    // Works without a connection too.
    let revision = world.fixture.revision().await;
    world.fixture.call("DELETE", PATH, revision).await;
    assert_eq!(world.listing().await["tags"][0]["excluded"], true);
    assert_eq!(world.exclude(&tag, false).await, StatusCode::OK);
    let (status, _) = world.fixture.call("DELETE", &path, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn test_invoices_never_reach_the_erp_unless_allowed() {
    let world = World::new().await;
    world.map_vendor().await;
    let invoice = world.invoice("one", &[]);
    let mark = |export: bool| {
        world.edit(&invoice, move |doc| {
            doc.provider = "test".into();
            let known = json!({"export": export, "expected": {}});
            doc.metadata.insert("test_invoice".into(), known);
        })
    };
    mark(false);
    world.books().seen.clear();
    let (status, codes, _) = world.preview(&invoice).await;
    assert_eq!(
        (status.as_str(), codes),
        ("excluded", vec!["excluded:test_invoice".into()])
    );
    assert!(world.books().seen.is_empty());
    mark(true);
    assert_ne!(world.preview(&invoice).await.0, "excluded");
}

#[tokio::test]
async fn incomplete_and_unsupported_documents_are_blocked_without_asking_the_erp() {
    let world = World::new().await;
    world.map_vendor().await;
    let invoice = world.invoice("one", &[]);
    let original = world.fixture.store.read(|state| state.documents[0].clone());
    world.books().seen.clear();
    type Change = fn(&mut Document);
    let changes: [(&str, Change); 15] = [
        ("type_question", |doc| {
            let signs = Vec::new();
            doc.type_check = Some(crate::type_check::TypeCheck::Asked {
                signs,
                export: true,
            });
        }),
        ("type_not_checked", |doc| {
            doc.type_check = Some(crate::type_check::TypeCheck::Waiting {
                export: false,
                collected: None,
            });
        }),
        ("not_accepted", |doc| doc.status = DocStatus::Pending),
        ("deleted", |doc| doc.deleted_at = Some(chrono::Utc::now())),
        ("unsupported_type", |doc| {
            doc.doc_type = "outgoing_credit_note".into()
        }),
        ("unsupported_type", |doc| doc.doc_type = "receipt".into()),
        ("awaiting_text", |doc| doc.tags.awaiting_text = true),
        ("missing_number", |doc| doc.invoice_id = " ".into()),
        ("missing_date", |doc| doc.date.clear()),
        ("missing_date", |doc| doc.date = "2026-13-01".into()),
        ("missing_total", |doc| doc.amount = None),
        ("negative_total", |doc| doc.amount = Some(-5.0)),
        ("missing_currency", |doc| doc.currency = None),
        ("missing_vendor", |doc| doc.vendor_id = None),
        ("missing_vendor", |doc| doc.vendor_id = Some("gone".into())),
    ];
    for (code, change) in changes {
        world.edit(&invoice, |doc| {
            *doc = original.clone();
            change(doc);
        });
        let (status, codes, _) = world.preview(&invoice).await;
        assert_eq!(status, "blocked");
        assert_eq!(codes, [format!("blocked:{code}")]);
    }
    assert!(world.books().seen.is_empty());
    let (status, _) = world.try_preview(&["unknown"]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn invoices_in_the_erp_are_recognized() {
    let world = World::new().await;
    world.map_vendor().await;
    let invoice = world.invoice("one", &[]);
    let entry = |vendor: &str, document: Option<&str>| ErpInvoice {
        number: "INV-one".into(),
        vendor: vendor.into(),
        document: document.map(Into::into),
    };
    world.books().invoices = vec![entry("V2", None)];
    assert_eq!(world.preview(&invoice).await.0, "ready", "another vendor");
    world.books().invoices.push(entry("V1", None));
    let (status, codes, findings) = world.preview(&invoice).await;
    assert_eq!(
        (status.as_str(), codes),
        ("warning", vec!["warning:same_number".into()])
    );
    assert_eq!(findings[0]["records"][0]["id"], "erp-invoice-1");
    world.books().invoices.push(entry("V1", Some("one")));
    let (status, codes, findings) = world.preview(&invoice).await;
    assert_eq!(
        (status.as_str(), codes),
        ("in_erp", vec!["in_erp:in_erp".into()])
    );
    assert_eq!(
        findings[0]["records"],
        json!([{"id": "erp-invoice-2", "state": "draft", "url": null}])
    );
    world.books().unsupported.push(Operation::FindInvoices);
    let (status, codes, _) = world.preview(&invoice).await;
    assert_eq!(
        (status.as_str(), codes),
        ("warning", vec!["warning:duplicates_not_checked".into()])
    );
}

#[tokio::test]
async fn ambiguous_payment_details_are_shown_but_never_sent() {
    let world = World::new().await;
    world.map_vendor().await;
    let invoice = world.invoice("one", &[]);
    let account = |iban: &str| json!({"iban": iban, "reference": "RF18539007547034"});
    let ibans = ["AT611904300234573201", "DE89370400440532013000"];
    world.edit(&invoice, |doc| {
        let details = json!({"accounts": [account(ibans[0]), account(ibans[1])]});
        doc.invoice_details = serde_json::from_value(details).unwrap();
    });
    world.books().seen.clear();
    let (status, codes, findings) = world.preview(&invoice).await;
    assert_eq!(
        (status.as_str(), codes),
        ("warning", vec!["warning:ambiguous_payment".into()])
    );
    assert_eq!(findings[0]["values"], json!(ibans));

    // The lookups contain neither amounts, dates and payment details nor names.
    let sent: Vec<_> = std::mem::take(&mut world.books().seen);
    let operations: Vec<_> = sent.iter().map(|call| call.request.operation()).collect();
    assert_eq!(
        operations,
        [Operation::ResolveVendor, Operation::FindInvoices]
    );
    let find = json!(sent[1])["request"]["input"].clone();
    assert_eq!(find["invoice_number"], "INV-one");
    assert_eq!(find.as_object().unwrap().len(), 3);
    let text = json!(sent).to_string();
    for private in [
        ibans[0],
        ibans[1],
        "RF18",
        "1234.56",
        "2026-12-01",
        "EUR",
        "Acme",
    ] {
        assert!(!text.contains(private), "{private}");
    }

    // A saved choice settles it, also the choice to send none.
    world.edit(&invoice, |doc| {
        let review = json!({"fields": {"iban": null}});
        doc.payment_review = Some(serde_json::from_value(review).unwrap());
    });
    assert_eq!(world.preview(&invoice).await.0, "ready");
}

#[tokio::test]
async fn a_failing_erp_never_makes_an_invoice_ready() {
    for (failure, outcome) in [
        (401, "credential_rejected"),
        (429, "rate_limited"),
        (503, "erp_error"),
    ] {
        let world = World::new().await;
        world.map_vendor().await;
        let invoice = world.invoice("one", &[]);
        world.books().status = Some(failure);
        let (status, reply) = world.try_preview(&[&invoice]).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(reply["outcome"], outcome);
        assert_eq!(reply["http_status"], failure);
        assert_eq!(reply["invoices"], Value::Null);
        // An unconfirmed record is not saved either.
        let before = world.listing().await;
        let (status, _) = world.map("vendor", &world.vendor, json!("V2")).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(world.listing().await, before);
    }
}

#[tokio::test]
async fn changes_during_a_lookup_discard_the_answer() {
    let world = World::new().await;
    world.map_vendor().await;
    let tag = world.tag("Private", None);
    assert_eq!(world.exclude(&tag, true).await, StatusCode::OK);
    let invoice = world.invoice("one", &[]);
    let store = world.fixture.store.clone();
    world.books().meanwhile = Some(Box::new(move || {
        store.update(|state| state.documents[0].tags.manual.push(tag));
    }));
    assert_eq!(world.try_preview(&[&invoice]).await.0, StatusCode::CONFLICT);
    assert_eq!(world.preview(&invoice).await.0, "excluded");

    // A connection that is disabled meanwhile saves no mapping.
    let (store, org) = (world.fixture.store.clone(), world.fixture.org.clone());
    let before = world.listing().await["vendors"].clone();
    world.books().meanwhile = Some(Box::new(move || {
        let overview = json!(service::overview(&store, &org).ok().unwrap());
        let input = json!({"enabled": false, "revision": overview["connection"]["revision"]});
        let input = serde_json::from_value(input).unwrap();
        assert!(service::set_enabled(&store, &org, input).is_ok());
    }));
    let (status, _) = world.map("vendor", &world.vendor, json!("V2")).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(world.listing().await["vendors"], before);
    world.books().seen.clear();
    let other = world.invoice("two", &[]);
    assert_eq!(
        world.try_preview(&[&other]).await.0,
        StatusCode::BAD_REQUEST
    );
    assert!(world.books().seen.is_empty());
}

#[tokio::test]
async fn a_deleted_group_needs_a_new_confirmation() {
    let world = World::new().await;
    world.map_vendor().await;
    let group = world.group("House", Requirement::Error);
    let tag = world.tag("A", Some(&group));
    assert_eq!(world.map("tag", &tag, json!("T1")).await.0, StatusCode::OK);
    let invoice = world.invoice("one", &[&tag]);
    assert_eq!(world.preview(&invoice).await.0, "ready");
    let path = format!("/api/tag-groups/{group}");
    assert_eq!(
        world.fixture.call("DELETE", &path, Value::Null).await.0,
        StatusCode::OK
    );
    assert_eq!(world.listing().await["tags"][0]["regrouped"], true);
    let (status, _, findings) = world.preview(&invoice).await;
    assert_eq!(status, "ready");
    assert_eq!(findings[0]["resolution"]["status"], "regrouped");
    let (_, listing) = world.map("tag", &tag, json!("T1")).await;
    assert_eq!(listing["tags"][0]["regrouped"], false);
    assert_eq!(world.preview(&invoice).await.1, [""; 0]);
}

#[tokio::test]
async fn mappings_belong_to_one_organization_company_and_erp() {
    let world = World::new().await;
    world.map_vendor().await;
    let fixture = &world.fixture;
    let mapped = async || world.listing().await["vendors"][0]["target"]["id"].clone();
    let rows = || {
        let db = fixture.store.db.lock().unwrap();
        let count = "SELECT count(*) FROM erp_mappings";
        db.query_row(count, [], |row| row.get::<_, i64>(0)).unwrap()
    };
    let origin = fixture.overview().await["connection"]["origin"].clone();
    let origin = origin.as_str().unwrap();

    let invoice = world.invoice("one", &[]);
    let revision = fixture.revision().await["revision"].clone();
    let other = "other-org";
    let body = json!({"revision": revision, "ids": [invoice]});
    let (status, _) = fixture
        .call_as(other, "POST", "/api/erp-preview", body)
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let body =
        json!({"revision": revision, "subject": "vendor", "id": world.vendor, "target": null});
    let (status, _) = fixture
        .call_as(other, "PUT", "/api/erp-mappings", body)
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (_, listing) = fixture
        .call_as(other, "GET", "/api/erp-mappings", Value::Null)
        .await;
    assert_eq!(listing["vendors"], json!([]));
    let foreign = Vendor::new(other, "Foreign");
    let foreign_tag = Tag {
        id: "foreign-tag".into(),
        org_id: other.into(),
        name: "Foreign".into(),
        group_id: None,
        exclude_from_erp: false,
        created_at: chrono::Utc::now(),
    };
    let foreign_id = foreign.id.clone();
    fixture.store.update(|state| {
        state.vendors.push(foreign);
        state.tags.push(foreign_tag);
        let mut doc = state.documents[0].clone();
        doc.id = "foreign-doc".into();
        doc.org_id = other.into();
        state.documents.push(doc);
    });
    for (subject, id, target) in [("vendor", &*foreign_id, "V1"), ("tag", "foreign-tag", "T1")] {
        let (status, _) = world.map(subject, id, json!(target)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    let (status, _) = world.try_preview(&["one", "foreign-doc"]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Record IDs of one company mean nothing in another, and return with it.
    fixture.save(origin, "Other GmbH").await;
    assert_eq!(mapped().await, Value::Null);
    fixture.save(origin, "Example GmbH").await;
    assert_eq!(mapped().await, "V1");
    // Reinstalling the adapter keeps them, because the ERP is the same.
    fixture
        .call("DELETE", "/api/plugins/mock-erp", Value::Null)
        .await;
    fixture.install().await;
    assert_eq!(mapped().await, "V1");
    fixture
        .save("https://new.example.test", "Example GmbH")
        .await;
    assert_eq!((mapped().await, rows()), (Value::Null, 0));

    fixture.connect(origin).await;
    world.map_vendor().await;
    assert_eq!(rows(), 1);
    let path = format!("/api/orgs/{}", fixture.org);
    let (status, _) = fixture.call_as(other, "DELETE", &path, Value::Null).await;
    assert_eq!((status, rows()), (StatusCode::OK, 0));
}

#[tokio::test]
async fn an_invoice_in_the_erp_is_recognized_without_a_usable_vendor() {
    let world = World::new().await;
    world.map_vendor().await;
    let invoice = world.invoice("one", &[]);
    let entry = |document: Option<&str>| ErpInvoice {
        number: "INV-one".into(),
        vendor: "V1".into(),
        document: document.map(Into::into),
    };
    let check = async |resolution: &str| {
        // The number alone says too little without a vendor.
        world.books().invoices = vec![entry(None)];
        let (status, codes, findings) = world.preview(&invoice).await;
        assert_eq!(status, "blocked");
        assert_eq!(codes, ["blocked:vendor"], "{resolution}");
        assert_eq!(findings[0]["resolution"]["status"], resolution);
        world.books().invoices.push(entry(Some("one")));
        let (status, codes, findings) = world.preview(&invoice).await;
        assert_eq!(status, "in_erp", "{resolution}");
        assert_eq!(codes, ["in_erp:in_erp", "blocked:vendor"]);
        assert_eq!(findings[0]["records"][0]["id"], "erp-invoice-1");
    };
    world.books().vendors.remove("V1");
    check("deleted").await;
    world.books().unsupported = vec![Operation::ResolveVendor];
    check("unsupported").await;
    world.map("vendor", &world.vendor, Value::Null).await;
    check("unmapped").await;
    world.books().unsupported = vec![Operation::FindInvoices];
    assert_eq!(world.preview(&invoice).await.1, ["blocked:vendor"]);
}

#[tokio::test]
async fn an_undecided_rule_that_could_exclude_the_invoice_blocks_it() {
    let world = World::new().await;
    world.map_vendor().await;
    let group = world.group("Use", Requirement::Optional);
    let private = world.tag("Private", Some(&group));
    let rule = json!({"name": "Private", "conditions": [{"field": "pdf_contains", "text": "Privat"}],
                      "tags": [private]});
    let (status, reply) = world.fixture.call("POST", "/api/tagging-rules", rule).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let invoice = world.invoice("one", &[]);
    let store = &world.fixture.store;
    let read = |status| {
        let text = Extraction {
            status,
            text: String::new(),
            pages: 1,
            ocr_pages: 0,
            ocr_text_pages: vec![],
            e_invoice: None,
            unread_pages: 1,
            missing_tool: true,
            error: None,
        };
        let org = &world.fixture.org;
        store.save_text(org, "one", &text).unwrap();
    };
    read(TextStatus::Partial);
    world.edit(&invoice, |doc| doc.tags.awaiting_text = true);
    store.update(|state| crate::rules::settle(state, &|doc| store.pdf_text(doc).unwrap()));
    assert!(store.read(|state| !state.documents[0].tags.awaiting_text));

    // The tag only classifies the invoice.
    let (status, codes, findings) = world.preview(&invoice).await;
    assert_eq!(
        (status.as_str(), codes),
        ("warning", vec!["warning:undecided_rules".into()])
    );
    assert_eq!(findings[0]["exclusion"], Value::Null);
    assert_eq!(world.exclude(&private, true).await, StatusCode::OK);
    world.books().seen.clear();
    let (status, codes, findings) = world.preview(&invoice).await;
    assert_eq!(
        (status.as_str(), codes),
        ("blocked", vec!["blocked:undecided_rules".into()])
    );
    assert_eq!(findings[0]["exclusion"], "Private");
    assert!(world.books().seen.is_empty());

    // A person's choice for the group wins over the rule, so nothing is open.
    world.edit(&invoice, |doc| doc.tags.cleared_groups.push(group.clone()));
    assert_eq!(world.preview(&invoice).await.0, "ready");
    world.edit(&invoice, |doc| doc.tags.cleared_groups.clear());
    assert_eq!(world.preview(&invoice).await.0, "blocked");
    // Complete text decides the rule.
    read(TextStatus::Extracted);
    assert_eq!(world.preview(&invoice).await.0, "ready");
}
