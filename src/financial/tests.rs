use super::*;
use crate::{
    model::{Organization, PluginEntry, Tag, TagGroup, Vendor},
    plugin_store::wasm_archive,
};

use chrono::{NaiveDate, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Instant;
use transport::{Call, CallResult};

const ORG: &str = "billcraft-org";
const COMPANY: &str = "erp-company";
const ACCOUNT: &str = "bank-a";
const ORIGIN: &str = "https://erp.example.test";
/// The PDF of every fixture document. Transcripts for `attach_original` use its digest.
const PDF: &[u8] = b"%PDF-1.7\nBillCraft fixture\n";
const CONNECTION: &str = "connection-a";
const PACKAGE: &str = "financial-mock";
const VENDOR: &str = "billcraft-vendor";
const GROUP: &str = "cost-centre";
const TAG: &str = "building-a";

fn scope() -> Scope {
    Scope {
        organization: ORG.into(),
        connection: CONNECTION.into(),
        company: COMPANY.into(),
    }
}

fn settings() -> ConnectionSettings {
    ConnectionSettings {
        enabled: true,
        scope: scope(),
        origin: reqwest::Url::parse(ORIGIN).unwrap(),
        accounts: HashSet::from([ACCOUNT.into()]),
        package: PACKAGE.into(),
    }
}

fn setup(definition: Value, bytes: Vec<u8>) -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    store.update(|state| {
        state.vendors.push(Vendor {
            id: VENDOR.into(),
            ..Vendor::new(ORG, "Fixture vendor")
        });
        state.tag_groups.push(TagGroup {
            id: GROUP.into(),
            org_id: ORG.into(),
            name: "Cost centre".into(),
            requirement: Default::default(),
            created_at: Utc::now(),
        });
        state.tags.push(Tag {
            id: TAG.into(),
            org_id: ORG.into(),
            name: "Building A".into(),
            group_id: Some(GROUP.into()),
            exclude_from_erp: false,
            created_at: Utc::now(),
        });
        state.organizations.push(Organization {
            id: ORG.into(),
            name: "Financial test organization".into(),
            payment_accounts: Vec::new(),
            created_at: Utc::now(),
            vat_number: String::new(),
            skip_before: String::new(),
            timezone: String::new(),
            overdue_after_days: 0,
            price_notice_percent: crate::price_notice::PERCENT,
            export_pattern: Default::default(),
            payment_ocr: Default::default(),
            ocr_page_usage: Default::default(),
        });
        state.plugins.push(PluginEntry {
            org_id: ORG.into(),
            id: PACKAGE.into(),
            name: "Financial test package".into(),
            description: String::new(),
            homepage: String::new(),
            wasm_module: bytes.into(),
            version: definition["version"].as_str().unwrap().into(),
            definition,
            latest_version: None,
            file_path: String::new(),
            is_modified: false,
            updated_at: Utc::now(),
            installed_revision: None,
            source_url: String::new(),
            source_category: "local".into(),
            source_file: String::new(),
            original_definition: None,
        });
    });
    (dir, store)
}

fn mock(reply: &Reply, exchange: bool, trap: bool) -> (tempfile::TempDir, Store) {
    mock_checking_request(reply, exchange, trap, None)
}

fn mock_checking_request(
    reply: &Reply,
    exchange: bool,
    trap: bool,
    request: Option<Request>,
) -> (tempfile::TempDir, Store) {
    let call = exchange.then_some(r#"{"endpoint":"test"}"#);
    mock_calling(reply, call, trap, request)
}

/// A guest that sends `call`, if any, and then returns `reply`.
fn mock_calling(
    reply: &Reply,
    call: Option<&str>,
    trap: bool,
    request: Option<Request>,
) -> (tempfile::TempDir, Store) {
    let response = serde_json::to_string(reply).unwrap();
    let encode = |text: &str| {
        text.as_bytes()
            .iter()
            .map(|byte| format!("\\{byte:02x}"))
            .collect::<String>()
    };
    let exchange = if let Some(call) = call {
        format!(
            "i32.const 16000 i32.const {} i32.const 20000 i32.const 4096 call $call drop",
            call.len()
        )
    } else {
        String::new()
    };
    let finish = if trap {
        "unreachable".to_owned()
    } else {
        format!("i64.const {}", (8192_u64 << 32) | response.len() as u64)
    };
    let (request_data, check_request) = request.map_or_else(
        || (String::new(), String::new()),
        |request| {
            let input = serde_json::to_string(&Invocation {
                contract_version: VERSION,
                scope: scope(),
                request,
                cursor: None,
            })
            .unwrap();
            let data = format!(r#"(data (i32.const 32000) "{}")"#, encode(&input));
            let check = format!(
                r#"
                local.get 1 i32.const {} i32.ne if unreachable end
                (loop $compare
                    local.get 2 i32.load8_u local.get 2 i32.load8_u offset=32000
                    i32.ne if unreachable end
                    local.get 2 i32.const 1 i32.add local.tee 2
                    local.get 1 i32.lt_u br_if $compare)
            "#,
                input.len()
            );
            (data, check)
        },
    );
    let module = wat::parse_str(format!(
        r#"(module
            (import "billcraft_financial_v1" "call" (func $call (param i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 8192) "{}")
            (data (i32.const 16000) "{}")
            {request_data}
            (func (export "alloc") (param i32) (result i32) i32.const 0)
            (func (export "invoke") (param i32 i32) (result i64) (local i32) {check_request} {} {}))"#,
        encode(&response), encode(call.unwrap_or_default()), exchange, finish
    )).unwrap();
    install(module)
}

/// A guest that answers a request without a cursor with `first`, and one with exactly `cursor` with `next`.
/// It traps on any other input.
fn mock_pages(
    request: Request,
    first: &Reply,
    cursor: &str,
    next: &Reply,
) -> (tempfile::TempDir, Store) {
    let encode = |text: &str| text.replace('"', "\\22");
    let [first, next] = [first, next].map(|reply| serde_json::to_string(reply).unwrap());
    let [first_input, next_input] = [None, Some(cursor.to_owned())].map(|cursor| {
        serde_json::to_string(&Invocation {
            contract_version: VERSION,
            scope: scope(),
            request: request.clone(),
            cursor,
        })
        .unwrap()
    });
    let packed = |ptr: u64, text: &str| (ptr << 32) | text.len() as u64;
    let module = wat::parse_str(format!(
        r#"(module
            (import "billcraft_financial_v1" "call" (func $call (param i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 8192) "{}") (data (i32.const 12000) "{}")
            (data (i32.const 16000) "{{\22endpoint\22:\22test\22}}")
            (data (i32.const 32000) "{}") (data (i32.const 40000) "{}")
            (func (export "alloc") (param i32) (result i32) i32.const 0)
            (func $check (param $len i32) (param $expected i32) (param $expected_len i32) (local $i i32)
                local.get $len local.get $expected_len i32.ne if unreachable end
                loop $next
                    local.get $i i32.load8_u
                    local.get $expected local.get $i i32.add i32.load8_u
                    i32.ne if unreachable end
                    local.get $i i32.const 1 i32.add local.tee $i
                    local.get $len i32.lt_u br_if $next
                end)
            (func (export "invoke") (param i32 i32) (result i64) (local $first i32)
                local.get 1 i32.const {} i32.eq local.set $first
                local.get 1
                local.get $first if (result i32) i32.const 32000 else i32.const 40000 end
                local.get $first if (result i32) i32.const {} else i32.const {} end
                call $check
                i32.const 16000 i32.const 19 i32.const 20000 i32.const 4096 call $call drop
                local.get $first if (result i64) i64.const {} else i64.const {} end))"#,
        encode(&first),
        encode(&next),
        encode(&first_input),
        encode(&next_input),
        first_input.len(),
        first_input.len(),
        next_input.len(),
        packed(8192, &first),
        packed(12000, &next),
    ))
    .unwrap();
    install(module)
}

fn install(module: Vec<u8>) -> (tempfile::TempDir, Store) {
    setup(
        json!({
            "kind": "financial-integration", "id": PACKAGE, "name": "Mock", "version": "1.0.0",
            "schemaVersion": 1, "contractVersion": 1, "wasmAbiVersion": 1,
            "wasm": wasm_archive::test_digest(&module), "endpoints": []
        }),
        module,
    )
}

#[derive(Default)]
struct Script(
    Mutex<ScriptState>,
    /// Checks each call like the HTTPS connection does. The synthetic guests skip this.
    Option<Vec<transport::Endpoint>>,
);

#[derive(Default)]
struct ScriptState {
    steps: VecDeque<Step>,
    mismatches: Vec<&'static str>,
    keys: Vec<Option<String>>,
}

impl Script {
    fn new(steps: VecDeque<Step>) -> Self {
        Self(
            Mutex::new(ScriptState {
                steps,
                ..Default::default()
            }),
            None,
        )
    }

    fn verify(&self) -> anyhow::Result<()> {
        let state = self.0.lock().unwrap();
        anyhow::ensure!(
            state.mismatches.is_empty(),
            "Scripted HTTP mismatch: {:?}",
            state.mismatches
        );
        anyhow::ensure!(state.steps.is_empty(), "Unused scripted HTTP steps");
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    operation: Operation,
    endpoint: String,
    #[serde(default)]
    query: std::collections::BTreeMap<String, String>,
    body: Option<String>,
    response: Result<String, ProviderError>,
}

impl Exchange for Script {
    fn call(
        &self,
        operation: Operation,
        key: Option<&str>,
        original: Option<&transport::Original>,
        call: Call,
        _: Instant,
    ) -> CallResult {
        let mut state = self.0.lock().unwrap();
        state.keys.push(key.map(str::to_owned));
        let Some(step) = state.steps.pop_front() else {
            state.mismatches.push("unexpected HTTP call");
            return CallResult::Error(ProviderError::Unavailable);
        };
        let count = state.mismatches.len();
        if let Some(endpoints) = &self.1 {
            if transport::permitted(endpoints, operation, original, &call).is_err() {
                state.mismatches.push("call that the connection rejects");
            }
        }
        for (different, field) in [
            (operation != step.operation, "operation"),
            (call.endpoint != step.endpoint, "endpoint"),
            (call.query != step.query, "query"),
            (call.body != step.body, "body"),
            (
                key.is_some()
                    != matches!(
                        operation,
                        Operation::UpsertInvoice
                            | Operation::UpsertCreditNote
                            | Operation::UpsertDividedInvoice
                            | Operation::LookupInvoiceWrite
                            | Operation::AttachOriginal
                    ),
                "idempotency key",
            ),
            (
                original.map(|original| original.bytes.as_ref())
                    != (operation == Operation::AttachOriginal).then_some(PDF),
                "original",
            ),
        ] {
            if different {
                state.mismatches.push(field);
            }
        }
        if state.mismatches.len() != count {
            return CallResult::Error(ProviderError::Unavailable);
        }
        match step.response {
            Ok(body) => CallResult::Ok(body),
            Err(error) => CallResult::Error(error),
        }
    }
}

fn open(store: &Store, script: Arc<Script>) -> Connection {
    Connection::open(store, settings(), |_| Ok(script)).unwrap()
}

fn date(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, day).unwrap()
}

fn bank_query() -> BankQuery {
    BankQuery {
        account: ACCOUNT.into(),
        dates: DateRange {
            from: date(1),
            through: date(31),
        },
    }
}

fn record(kind: RecordKind, id: &str) -> RecordId {
    let account = matches!(kind, RecordKind::Allocation | RecordKind::BankTransaction)
        .then(|| ACCOUNT.into());
    RecordId {
        scope: scope(),
        account,
        kind,
        id: id.into(),
    }
}

fn tag_mapping() -> TagMapping {
    TagMapping {
        tag: TAG.into(),
        group: Some(GROUP.into()),
        target: record(RecordKind::TagTarget, "erp-target"),
    }
}

fn summary(record: RecordId) -> RecordSummary {
    RecordSummary {
        label: format!("Label of {}", record.id),
        record,
        detail: None,
        url: None,
    }
}

fn mapped_tag() -> MappedTag {
    let TagMapping { tag, target, .. } = tag_mapping();
    MappedTag {
        tag,
        target: summary(target),
    }
}

fn money(amount: &str, currency: &str, scale: u8) -> Money {
    Money {
        amount: amount.into(),
        currency: currency.into(),
        scale,
    }
}

fn allocation(id: &str, invoice: &str, transaction: &str) -> Allocation {
    Allocation {
        version: RecordVersion {
            record: record(RecordKind::Allocation, id),
            revision: "opaque-v2".into(),
        },
        kind: InvoiceKind::Invoice,
        invoice: record(RecordKind::Invoice, invoice),
        transaction: record(RecordKind::BankTransaction, transaction),
        booking_date: date(15),
        bank_amount: money("9007199254740993.13", "EUR", 2),
        invoice_amount: Some(money("123.456", "KWD", 3)),
        status: BankStatus::Confirmed,
        reverses: None,
        provenance: Provenance {
            provider_status: "Statement reconciled".into(),
            observed_at: Utc::now(),
        },
    }
}

#[test]
fn only_an_allocation_of_a_credit_note_names_its_kind() {
    let mut item = allocation("a", "record", "t");
    let mut json = serde_json::to_value(&item).unwrap();
    assert!(json.get("kind").is_none());
    json["kind"] = "credit_note".into();
    item.kind = InvoiceKind::CreditNote;
    assert_eq!(serde_json::to_value(&item).unwrap(), json);
    assert_eq!(serde_json::from_value::<Allocation>(json).unwrap(), item);
}

fn draft(store: &Store) -> Request {
    let draft = InvoiceDraft {
        kind: InvoiceKind::Invoice,
        credited_invoice: None,
        document: "billcraft-doc".into(),
        document_sha256: "a".repeat(64),
        idempotency_key: "draft:key-001".into(),
        expected: None,
        vendor: record(RecordKind::Vendor, "erp-vendor"),
        tags: vec![],
        shares: vec![],
        invoice_number: "INV-001".into(),
        invoice_date: date(1),
        posting_date: Some(date(2)),
        due_date: Some(date(20)),
        service_period: Some(DateRange {
            from: date(3),
            through: date(7),
        }),
        total: money("10.00", "EUR", 2),
        subtotal: Some(money("8.33", "EUR", 2)),
        taxes: vec![TaxLine {
            rate: Some("20".into()),
            taxable: Some(money("8.33", "EUR", 2)),
            amount: Some(money("1.67", "EUR", 2)),
        }],
        payment: Some(PaymentDetails {
            iban: Some("AT611904300234573201".into()),
            reference: Some("RF18539007547034".into()),
            ..Default::default()
        }),
    };
    seed_document(store, &draft);
    Request::UpsertInvoice(Box::new(draft))
}

fn seed_document(store: &Store, draft: &InvoiceDraft) {
    let tags = draft
        .tags
        .iter()
        .map(|mapping| &mapping.tag)
        .collect::<Vec<_>>();
    seed_invoice(
        store,
        &draft.document,
        &draft.document_sha256,
        draft.invoice_date,
        &tags,
    );
    if draft.shares.is_empty() {
        return;
    }
    let share = |share: &DraftShare| json!({"tag": share.tag.tag, "share": share.percent});
    let shares = json!({"group": draft.shares[0].tag.group, "basis": "percent",
        "parts": draft.shares.iter().map(share).collect::<Vec<_>>()});
    store.update(|state| {
        for share in &draft.shares {
            if !state.tags.iter().any(|tag| tag.id == share.tag.tag) {
                let like = state.tags.iter().find(|tag| tag.id == TAG);
                let mut tag = like.unwrap().clone();
                (tag.id, tag.name) = (share.tag.tag.clone(), share.tag.tag.clone());
                state.tags.push(tag);
            }
        }
        let doc = state.documents.last_mut().unwrap();
        doc.tags.shares = Some(serde_json::from_value(shares).unwrap());
    });
}

fn seed_invoice(store: &Store, document: &str, digest: &str, date: NaiveDate, tags: &[&String]) {
    std::fs::write(store.pdf_path("original.pdf"), PDF).unwrap();
    store.update(|state| {
        state.documents.push(
            serde_json::from_value(json!({
                "id": document, "org_id": ORG, "type": "invoice", "date": date,
                "provider": "local", "vendor_id": VENDOR, "created_at": Utc::now(),
                "pdf_file": "original.pdf", "pdf_sha256": digest,
                "tags": {"manual": tags}
            }))
            .unwrap(),
        );
    });
}

#[tokio::test]
async fn adapter_conformance_distinguishes_empty_unsupported_and_unknown_coverage() {
    for reply in [
        Reply::Ok(Data::BookedTransactions(Page {
            items: vec![],
            next_cursor: None,
        })),
        Reply::Unsupported,
        Reply::Error(ProviderError::Unauthorized),
    ] {
        let (_dir, store) = mock(&reply, false, false);
        let got = open(&store, Arc::default())
            .invoke(&store, Request::BookedTransactions(bank_query()), None)
            .await
            .unwrap();
        assert_eq!(got.0, reply);
        assert!(got.1.is_none());
    }
    let reply = Reply::Ok(Data::Coverage(Coverage {
        scope: scope(),
        account: ACCOUNT.into(),
        state: CoverageState::Unknown,
        intervals: vec![],
        source: None,
        last_successful_at: None,
    }));
    let (_dir, store) = mock(&reply, false, false);
    assert_eq!(
        open(&store, Arc::default())
            .invoke(&store, Request::Coverage(bank_query()), None)
            .await
            .unwrap()
            .0,
        reply
    );
}

#[tokio::test]
async fn adapter_conformance_preserves_split_consolidated_and_reversed_allocations() {
    let first = allocation("allocation-a", "invoice-a", "transaction-a");
    let split = allocation("allocation-b", "invoice-a", "transaction-b");
    let consolidated = allocation("allocation-c", "invoice-b", "transaction-b");
    let mut reversed = allocation("reversal-b", "invoice-a", "transaction-b");
    reversed.status = BankStatus::Reversed;
    reversed.reverses = Some(split.version.record.clone());
    reversed.bank_amount = money("-9007199254740993.13", "EUR", 2);
    reversed.invoice_amount = Some(money("-123.456", "KWD", 3));
    let reply = Reply::Ok(Data::ConfirmedAllocations(Page {
        items: vec![first, split, consolidated, reversed],
        next_cursor: Some("opaque-next".into()),
    }));
    let (_dir, store) = mock(&reply, false, false);
    let host = open(&store, Arc::default());
    let request = Request::ConfirmedAllocations(bank_query());
    let (got, cursor) = host.invoke(&store, request, None).await.unwrap();
    assert_eq!(got, reply);
    assert_eq!(cursor.as_ref().unwrap().value, "opaque-next");
    assert_eq!(
        host.invoke(
            &store,
            Request::ConfirmedAllocations(bank_query()),
            cursor.as_ref()
        )
        .await
        .unwrap_err(),
        HostError::InvalidResponse
    );
    assert_eq!(
        host.invoke(
            &store,
            Request::BookedTransactions(bank_query()),
            cursor.as_ref()
        )
        .await
        .unwrap_err(),
        HostError::OutOfScope
    );
    let mut other_connection = settings();
    other_connection.scope.connection = "connection-b".into();
    let other = Connection::open(&store, other_connection, |_| {
        Ok(Arc::new(Script::default()))
    })
    .unwrap();
    assert_eq!(
        other
            .invoke(
                &store,
                Request::ConfirmedAllocations(bank_query()),
                cursor.as_ref()
            )
            .await
            .unwrap_err(),
        HostError::OutOfScope
    );
}

#[tokio::test]
async fn cursors_cannot_cross_adapter_releases() {
    let reply = Reply::Ok(Data::BookedTransactions(Page {
        items: vec![],
        next_cursor: Some("old-format".into()),
    }));
    let (_dir, store) = mock(&reply, false, false);
    let request = Request::BookedTransactions(bank_query());
    let (_, cursor) = open(&store, Arc::default())
        .invoke(&store, request.clone(), None)
        .await
        .unwrap();
    store.update(|state| {
        let package = &mut state.plugins[0];
        package.version = "1.1.0".into();
        package.definition["version"] = json!("1.1.0");
    });
    assert_eq!(
        open(&store, Arc::default())
            .invoke(&store, request, cursor.as_ref())
            .await
            .unwrap_err(),
        HostError::OutOfScope
    );
}

#[tokio::test]
async fn capabilities_cannot_be_unsupported() {
    let (_dir, store) = mock(&Reply::Unsupported, false, false);
    assert_eq!(
        open(&store, Arc::default())
            .invoke(&store, Request::Capabilities, None)
            .await
            .unwrap_err(),
        HostError::InvalidResponse
    );
}

#[tokio::test]
async fn upsert_capability_requires_write_lookup() {
    for (operations, valid) in [
        (vec![Operation::UpsertInvoice], false),
        (
            vec![Operation::UpsertInvoice, Operation::LookupInvoiceWrite],
            true,
        ),
        (vec![Operation::UpsertCreditNote], false),
        (vec![Operation::BookedTransactions], true),
        (vec![], true),
    ] {
        let reply = Reply::Ok(Data::Capabilities(operations));
        let (_dir, store) = mock(&reply, false, false);
        let got = open(&store, Arc::default())
            .invoke(&store, Request::Capabilities, None)
            .await
            .map(|(reply, _)| reply);
        let expected = if valid {
            Ok(reply)
        } else {
            Err(HostError::InvalidResponse)
        };
        assert_eq!(got, expected);
    }
}

#[tokio::test]
async fn write_lookup_distinguishes_no_record_from_a_failed_request() {
    // The guest always claims there is no record, so the host must preserve a failed exchange.
    let no_record = Reply::Ok(Data::LookupInvoiceWrite(None));
    for (response, expected) in [
        (Ok("null".into()), no_record.clone()),
        (
            Err(ProviderError::InvalidRequest),
            Reply::Error(ProviderError::InvalidRequest),
        ),
        (
            Err(ProviderError::Unavailable),
            Reply::Error(ProviderError::Unavailable),
        ),
    ] {
        let (_dir, store) = mock(&no_record, true, false);
        assert_scenario(
            &store,
            Scenario {
                request: Request::LookupInvoiceWrite {
                    document: "billcraft-doc".into(),
                    idempotency_key: "draft:key-001".into(),
                },
                exchange: VecDeque::from([Step {
                    operation: Operation::LookupInvoiceWrite,
                    endpoint: "test".into(),
                    query: Default::default(),
                    body: None,
                    response,
                }]),
                expected,
                next_pages: vec![],
            },
        )
        .await;
    }
}

#[tokio::test]
async fn adapter_conformance_rejects_foreign_or_unproven_evidence() {
    let mut foreign_invoice = allocation("id", "invoice-a", "transaction-a");
    foreign_invoice.invoice.scope.organization = "foreign-org".into();
    let mut foreign_account = allocation("id", "invoice-a", "transaction-a");
    foreign_account.transaction.account = Some("bank-b".into());
    let mut wrong_date = allocation("id", "invoice-a", "transaction-a");
    wrong_date.booking_date = NaiveDate::from_ymd_opt(2027, 1, 1).unwrap();
    let mut opposite = allocation("id", "invoice-a", "transaction-a");
    opposite.invoice_amount = Some(money("-123.456", "KWD", 3));
    for invalid in [foreign_invoice, foreign_account, wrong_date, opposite] {
        let reply = Reply::Ok(Data::ConfirmedAllocations(Page {
            items: vec![invalid],
            next_cursor: None,
        }));
        let (_dir, store) = mock(&reply, false, false);
        let got = open(&store, Arc::default())
            .invoke(&store, Request::ConfirmedAllocations(bank_query()), None)
            .await;
        assert_eq!(got.unwrap_err(), HostError::InvalidResponse);
    }
    let mut unbooked =
        serde_json::to_value(allocation("id", "invoice-a", "transaction-a")).unwrap();
    unbooked.as_object_mut().unwrap().remove("booking_date");
    assert!(serde_json::from_value::<Allocation>(unbooked).is_err());
    assert!(!money("0.001", "EUR", 2).is_valid());
    assert!(!money("1e3", "EUR", 2).is_valid());
    assert!(!money("1.0", "Euro", 2).is_valid());
}

#[tokio::test]
async fn disabled_and_out_of_scope_requests_stop_before_credentials_or_http() {
    let (_dir, store) = mock(&Reply::Unsupported, true, false);
    let mut disabled = settings();
    disabled.enabled = false;
    assert!(matches!(
        Connection::open(&store, disabled, |_| panic!("resolved credentials")),
        Err(HostError::Disabled)
    ));
    let host = open(&store, Arc::default());
    let mut query = bank_query();
    query.account = "bank-b".into();
    assert_eq!(
        host.invoke(&store, Request::BookedTransactions(query), None)
            .await
            .unwrap_err(),
        HostError::OutOfScope
    );
    assert_eq!(
        host.invoke(
            &store,
            Request::ResolveVendor {
                vendor: "unknown".into(),
                candidate: None,
            },
            None
        )
        .await
        .unwrap_err(),
        HostError::OutOfScope
    );
    let mut request = draft(&store);
    let Request::UpsertInvoice(draft) = &mut request else {
        unreachable!()
    };
    draft.vendor.scope.company = "other-company".into();
    assert_eq!(
        host.invoke(&store, request, None).await.unwrap_err(),
        HostError::OutOfScope
    );
}

#[tokio::test]
async fn issued_writes_are_uncertain_after_a_transport_failure_or_guest_trap() {
    let success = Reply::Ok(Data::UpsertInvoice(RecordVersion {
        record: record(RecordKind::Invoice, "erp-invoice"),
        revision: "provider-revision".into(),
    }));
    for (response, trap, expected) in [
        (Ok("{}".into()), false, success.clone()),
        (
            Ok("{}".into()),
            true,
            Reply::Error(ProviderError::UncertainWrite),
        ),
        (
            Err(ProviderError::UncertainWrite),
            false,
            Reply::Error(ProviderError::UncertainWrite),
        ),
    ] {
        let (_dir, store) = mock(&success, true, trap);
        let script = Arc::new(Script::new(VecDeque::from([Step {
            operation: Operation::UpsertInvoice,
            endpoint: "test".into(),
            query: Default::default(),
            body: None,
            response,
        }])));
        let got = open(&store, script.clone())
            .invoke(&store, draft(&store), None)
            .await
            .unwrap();
        assert_eq!(got.0, expected);
        script.verify().unwrap();
    }
}

#[tokio::test]
async fn upsert_success_requires_a_successful_write_exchange() {
    let success = Reply::Ok(Data::UpsertInvoice(RecordVersion {
        record: record(RecordKind::Invoice, "erp-invoice"),
        revision: "provider-revision".into(),
    }));
    for (exchange_error, expected) in [
        (None, ProviderError::Unavailable),
        (
            Some(ProviderError::Unauthorized),
            ProviderError::Unauthorized,
        ),
        (
            Some(ProviderError::InvalidRequest),
            ProviderError::InvalidRequest,
        ),
        (Some(ProviderError::Conflict), ProviderError::Conflict),
    ] {
        let (_dir, store) = mock(&success, exchange_error.is_some(), false);
        let script = Arc::new(Script::new(
            exchange_error
                .into_iter()
                .map(|error| Step {
                    operation: Operation::UpsertInvoice,
                    endpoint: "test".into(),
                    query: Default::default(),
                    body: None,
                    response: Err(error),
                })
                .collect(),
        ));
        let got = open(&store, script)
            .invoke(&store, draft(&store), None)
            .await
            .unwrap();
        assert_eq!(got.0, Reply::Error(expected));
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scenario {
    request: Request,
    exchange: VecDeque<Step>,
    expected: Reply,
    /// The pages after the first, each requested with the cursor of the page before it.
    #[serde(default)]
    next_pages: Vec<ScenarioPage>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScenarioPage {
    exchange: VecDeque<Step>,
    expected: Reply,
}

fn write_step(response: Result<String, ProviderError>) -> Step {
    Step {
        operation: Operation::UpsertInvoice,
        endpoint: "test".into(),
        query: Default::default(),
        body: None,
        response,
    }
}

#[tokio::test]
async fn an_adapter_can_report_a_conflict_from_a_successful_response() {
    let conflict = Reply::Error(ProviderError::Conflict);
    let (_dir, store) = mock(&conflict, true, false);
    let script = Arc::new(Script::new([write_step(Ok("{}".into()))].into()));
    let got = open(&store, script)
        .invoke(&store, draft(&store), None)
        .await
        .unwrap();
    assert_eq!(got.0, conflict);
}

#[tokio::test]
async fn replaying_an_uncertain_write_reuses_its_idempotency_key() {
    let success = Reply::Ok(Data::UpsertInvoice(RecordVersion {
        record: record(RecordKind::Invoice, "erp-invoice"),
        revision: "provider-revision".into(),
    }));
    let (_dir, store) = mock(&success, true, false);
    let script = Arc::new(Script::new(
        [
            write_step(Err(ProviderError::UncertainWrite)),
            write_step(Ok("{}".into())),
        ]
        .into(),
    ));
    let request = draft(&store);
    // Reopening the connection models a restart between the attempts.
    for expected in [Reply::Error(ProviderError::UncertainWrite), success] {
        let got = open(&store, script.clone())
            .invoke(&store, request.clone(), None)
            .await
            .unwrap();
        assert_eq!(got.0, expected);
    }
    script.verify().unwrap();
    let keys = &script.0.lock().unwrap().keys;
    assert!(keys[0].is_some());
    assert_eq!(keys[0], keys[1]);
}

#[tokio::test]
async fn uncertain_write_lookup_survives_reclassification() {
    let recovered = Reply::Ok(Data::LookupInvoiceWrite(Some(RecordVersion {
        record: record(RecordKind::Invoice, "erp-invoice"),
        revision: "original-revision".into(),
    })));
    let (_dir, store) = mock(&recovered, true, false);
    let script = Arc::new(Script::new(
        [
            write_step(Err(ProviderError::UncertainWrite)),
            Step {
                operation: Operation::LookupInvoiceWrite,
                endpoint: "test".into(),
                query: Default::default(),
                body: None,
                response: Ok("{}".into()),
            },
        ]
        .into(),
    ));
    let mut request = draft(&store);
    let Request::UpsertInvoice(invoice) = &mut request else {
        unreachable!()
    };
    invoice.tags.push(tag_mapping());
    store.update(|state| state.documents[0].tags.manual.push(TAG.into()));
    let lookup = Request::LookupInvoiceWrite {
        document: invoice.document.clone(),
        idempotency_key: invoice.idempotency_key.clone(),
    };
    let host = open(&store, script.clone());
    assert_eq!(
        host.invoke(&store, request.clone(), None).await.unwrap().0,
        Reply::Error(ProviderError::UncertainWrite)
    );
    store.update(|state| state.documents[0].tags.manual.clear());
    assert_eq!(
        host.invoke(&store, request, None).await.unwrap_err(),
        HostError::OutOfScope
    );
    assert_eq!(
        host.invoke(&store, lookup.clone(), None).await.unwrap().0,
        recovered
    );
    store.update(|state| state.documents[0].org_id = "another-org".into());
    assert_eq!(
        host.invoke(&store, lookup, None).await.unwrap_err(),
        HostError::OutOfScope
    );
    script.verify().unwrap();
    let keys = &script.0.lock().unwrap().keys;
    assert!(keys[0].is_some());
    assert_eq!(keys[0], keys[1]);
}

#[tokio::test]
async fn scripted_request_mismatches_fail_verification() {
    let reply = Reply::Error(ProviderError::Unavailable);
    let (_dir, store) = mock(&reply, true, false);
    let script = Arc::new(Script::new(
        [Step {
            operation: Operation::BookedTransactions,
            endpoint: "another".into(),
            query: Default::default(),
            body: None,
            response: Err(ProviderError::Unavailable),
        }]
        .into(),
    ));
    let got = open(&store, script.clone())
        .invoke(&store, Request::BookedTransactions(bank_query()), None)
        .await
        .unwrap();
    assert_eq!(got.0, reply);
    assert!(script.verify().is_err());
}

fn resolve_tag(candidates: Vec<TagMapping>) -> Request {
    Request::ResolveTags {
        tags: vec![TAG.into()],
        candidates,
    }
}

#[tokio::test]
async fn tag_mappings_survive_a_rename_on_either_side() {
    let request = resolve_tag(vec![tag_mapping()]);
    let expected = Reply::Ok(Data::ResolveTags(vec![TagResolution::Mapped(mapped_tag())]));
    // The guest traps unless its input is byte-identical, so a local rename cannot reach it.
    let (_dir, store) = mock_checking_request(&expected, true, false, Some(request.clone()));
    for (local, provider) in [
        ("Building A", "Cost centre A"),
        ("Renamed", "Cost centre A"),
        ("Renamed", "Renamed centre"),
    ] {
        store.update(|state| {
            state.tags[0].name = local.into();
            state.tag_groups[0].name = format!("{local} group");
        });
        assert_scenario(
            &store,
            Scenario {
                request: request.clone(),
                exchange: VecDeque::from([Step {
                    operation: Operation::ResolveTags,
                    endpoint: "test".into(),
                    query: Default::default(),
                    body: None,
                    response: Ok(json!({"id": "erp-target", "name": provider}).to_string()),
                }]),
                expected: expected.clone(),
                next_pages: vec![],
            },
        )
        .await;
    }
}

#[tokio::test]
async fn unknown_ambiguous_empty_and_unsupported_tag_results_are_distinct() {
    let unknown = TagResolution::Unknown { tag: TAG.into() };
    let ambiguous = TagResolution::Ambiguous {
        tag: TAG.into(),
        targets: vec![
            summary(record(RecordKind::TagTarget, "erp-target-a")),
            summary(record(RecordKind::TagTarget, "erp-target-b")),
        ],
    };
    let nothing_requested = Request::ResolveTags {
        tags: vec![],
        candidates: vec![],
    };
    for (request, expected) in [
        (
            resolve_tag(vec![]),
            Reply::Ok(Data::ResolveTags(vec![unknown])),
        ),
        (
            resolve_tag(vec![]),
            Reply::Ok(Data::ResolveTags(vec![ambiguous])),
        ),
        (nothing_requested, Reply::Ok(Data::ResolveTags(vec![]))),
        (resolve_tag(vec![]), Reply::Unsupported),
    ] {
        let (_dir, store) = mock(&expected, false, false);
        assert_scenario(
            &store,
            Scenario {
                request,
                exchange: VecDeque::new(),
                expected,
                next_pages: vec![],
            },
        )
        .await;
    }
}

#[tokio::test]
async fn tag_results_must_answer_each_tag_once_with_valid_targets() {
    let target = |id| summary(record(RecordKind::TagTarget, id));
    let ambiguous = |targets| TagResolution::Ambiguous {
        tag: TAG.into(),
        targets,
    };
    let unknown = TagResolution::Unknown { tag: TAG.into() };
    let mut foreign = target("erp-target-b");
    foreign.record.scope.company = "other-company".into();
    let mut changed = mapped_tag();
    changed.target.record.id = "another-target".into();
    let mut unlabelled = mapped_tag();
    unlabelled.target.label = String::new();
    for invalid in [
        vec![],
        vec![unknown.clone(), unknown],
        vec![TagResolution::Unknown {
            tag: "not-requested".into(),
        }],
        vec![ambiguous(vec![target("erp-target-a")])],
        vec![ambiguous(vec![
            target("erp-target-a"),
            target("erp-target-a"),
        ])],
        vec![ambiguous(vec![target("erp-target-a"), foreign])],
        vec![TagResolution::Mapped(changed)],
        vec![TagResolution::Mapped(unlabelled)],
    ] {
        let (_dir, store) = mock(&Reply::Ok(Data::ResolveTags(invalid)), false, false);
        let got = open(&store, Arc::default())
            .invoke(&store, resolve_tag(vec![tag_mapping()]), None)
            .await;
        assert_eq!(got.unwrap_err(), HostError::InvalidResponse);
    }
}

#[tokio::test]
async fn transcripts_send_their_own_update_and_vendor_lookup() {
    let version = |revision: &str| RecordVersion {
        record: record(RecordKind::Invoice, "erp-invoice"),
        revision: revision.into(),
    };
    let update = Request::UpsertInvoice(Box::new(InvoiceDraft {
        kind: InvoiceKind::Invoice,
        credited_invoice: None,
        document: "transcript-doc".into(),
        document_sha256: "b".repeat(64),
        idempotency_key: "update:key-002".into(),
        expected: Some(version("revision-1")),
        vendor: record(RecordKind::Vendor, "erp-vendor"),
        tags: vec![tag_mapping()],
        shares: vec![],
        invoice_number: "INV-002".into(),
        invoice_date: date(4),
        posting_date: None,
        due_date: None,
        service_period: None,
        total: money("42.500", "KWD", 3),
        subtotal: None,
        taxes: vec![],
        payment: None,
    }));
    let vendor = record(RecordKind::Vendor, "erp-vendor");
    for (request, exchange, expected) in [
        (
            update,
            VecDeque::from([write_step(Ok("{}".into()))]),
            Reply::Ok(Data::UpsertInvoice(version("revision-2"))),
        ),
        (
            Request::ResolveVendor {
                vendor: VENDOR.into(),
                candidate: Some(vendor.clone()),
            },
            VecDeque::new(),
            Reply::Ok(Data::ResolveVendor(Some(summary(vendor)))),
        ),
    ] {
        // The guest traps unless it receives exactly this request.
        let (_dir, store) = mock_checking_request(
            &expected,
            !exchange.is_empty(),
            false,
            Some(request.clone()),
        );
        assert_scenario(
            &store,
            Scenario {
                request,
                exchange,
                expected,
                next_pages: vec![],
            },
        )
        .await;
    }
}

fn pdf_digest() -> String {
    use sha2::{Digest, Sha256};
    crate::store::hex(&Sha256::digest(PDF))
}

fn attach_request() -> Request {
    Request::AttachOriginal {
        document: "billcraft-doc".into(),
        document_sha256: pdf_digest(),
        idempotency_key: "draft:key-001".into(),
        invoice: record(RecordKind::Invoice, "erp-invoice"),
        file_name: "INV-001.pdf".into(),
    }
}

fn attachment(sha256: String) -> Attachment {
    Attachment {
        record: record(RecordKind::Attachment, "erp-file"),
        sha256,
    }
}

fn step(operation: Operation, response: Result<String, ProviderError>) -> Step {
    Step {
        operation,
        ..write_step(response)
    }
}

fn assignment(id: &str) -> Assignment {
    Assignment {
        record: record(RecordKind::Invoice, id),
        number: Some("C-1".into()),
        amount: money("2.00", "EUR", 2),
        url: Some(format!("{ORIGIN}/app/invoice#{id}")),
    }
}

fn snapshot() -> InvoiceSnapshot {
    InvoiceSnapshot {
        version: RecordVersion {
            record: record(RecordKind::Invoice, "erp-invoice"),
            revision: "revision-1".into(),
        },
        state: InvoiceState::Draft,
        document: Some("billcraft-doc".into()),
        content: InvoiceContent {
            vendor: Some(record(RecordKind::Vendor, "erp-vendor")),
            tags: vec![record(RecordKind::TagTarget, "erp-target")],
            total: Some(money("10.00", "EUR", 2)),
            ..Default::default()
        },
        attachments: vec![attachment(pdf_digest())],
        settlement: Some(Settlement {
            open: money("4.00", "EUR", 2),
            credited: money("0.00", "EUR", 2),
        }),
        assignments: Some(vec![assignment("other-invoice")]),
        url: Some(format!("{ORIGIN}/app/invoice#erp-invoice")),
    }
}

#[tokio::test]
async fn originals_are_sent_by_the_host_and_failures_stay_uncertain() {
    let success = Reply::Ok(Data::AttachOriginal(attachment(pdf_digest())));
    let uncertain = Reply::Error(ProviderError::UncertainWrite);
    let other_file = Reply::Ok(Data::AttachOriginal(attachment("b".repeat(64))));
    for (reply, response, trap, expected) in [
        (&success, Ok("{}".into()), false, &success),
        (&success, Ok("{}".into()), true, &uncertain),
        // The ERP stored something, but not this PDF.
        (&other_file, Ok("{}".into()), false, &uncertain),
        (
            &success,
            Err(ProviderError::UncertainWrite),
            false,
            &uncertain,
        ),
        (
            &success,
            Err(ProviderError::Unauthorized),
            false,
            &Reply::Error(ProviderError::Unauthorized),
        ),
    ] {
        let (_dir, store) = mock(reply, true, trap);
        assert_scenario(
            &store,
            Scenario {
                request: attach_request(),
                exchange: [step(Operation::AttachOriginal, response)].into(),
                expected: expected.clone(),
                next_pages: vec![],
            },
        )
        .await;
    }
}

#[tokio::test]
async fn originals_must_match_the_reviewed_document() {
    let (_dir, store) = mock(&Reply::Unsupported, true, false);
    seed_invoice(&store, "billcraft-doc", &pdf_digest(), date(1), &[]);
    let script = Arc::new(Script::default());
    let host = open(&store, script.clone());
    let path = store.pdf_path("original.pdf");
    let send = || host.invoke(&store, attach_request(), None);

    std::fs::write(&path, b"%PDF-1.7\nreplaced").unwrap();
    assert_eq!(send().await.unwrap_err(), HostError::OriginalUnavailable);
    std::fs::File::create(&path)
        .unwrap()
        .set_len(MAX_ORIGINAL + 1)
        .unwrap();
    assert_eq!(send().await.unwrap_err(), HostError::OriginalTooLarge);
    std::fs::remove_file(&path).unwrap();
    assert_eq!(send().await.unwrap_err(), HostError::OriginalUnavailable);

    std::fs::write(&path, PDF).unwrap();
    store.update(|state| state.documents[0].status = DocStatus::Ignored);
    assert_eq!(send().await.unwrap_err(), HostError::InvalidRequest);
    store.update(|state| state.documents[0].org_id = "another-org".into());
    assert_eq!(send().await.unwrap_err(), HostError::OutOfScope);
    assert!(script.0.lock().unwrap().keys.is_empty());
}

/// Changes something while an upload waits for a slot, and returns the upload's result.
async fn upload_after_waiting(change: impl FnOnce(&Store)) -> HostResult<Reply> {
    let reply = Reply::Ok(Data::AttachOriginal(attachment(pdf_digest())));
    let (_dir, store) = mock(&reply, true, false);
    seed_invoice(&store, "billcraft-doc", &pdf_digest(), date(1), &[]);
    let script = Arc::new(Script::new(
        [step(Operation::AttachOriginal, Ok("{}".into()))].into(),
    ));
    let host = open(&store, script.clone());
    let slots = wasm::RUNS.acquire_many(wasm::MAX_RUNS).await.unwrap();
    let mut upload = std::pin::pin!(host.invoke(&store, attach_request(), None));
    // Long enough to read the file, if the upload did not wait for its slot first.
    tokio::time::timeout(std::time::Duration::from_millis(200), &mut upload)
        .await
        .expect_err("the upload did not wait for a slot");
    change(&store);
    drop(slots);
    let result = upload.await.map(|(reply, _)| reply);
    let sent = script.0.lock().unwrap().keys.len();
    assert_eq!(sent, usize::from(result.is_ok()));
    result
}

#[tokio::test]
async fn waiting_uploads_hold_no_file() {
    assert!(upload_after_waiting(|_| {}).await.is_ok());
    let replaced = upload_after_waiting(|store| {
        std::fs::write(store.pdf_path("original.pdf"), b"%PDF-1.7\nreplaced").unwrap();
    });
    assert_eq!(replaced.await.unwrap_err(), HostError::OriginalUnavailable);
}

#[tokio::test]
async fn waiting_uploads_recheck_the_invoice_and_package() {
    type Change = fn(&Store);
    let changes: [(Change, HostError); 3] = [
        (
            |store| store.update(|state| state.documents[0].status = DocStatus::Ignored),
            HostError::InvalidRequest,
        ),
        (
            |store| store.update(|state| state.documents[0].deleted_at = Some(Utc::now())),
            HostError::OutOfScope,
        ),
        (
            |store| {
                store.update(|state| {
                    state.plugins[0].definition["endpoints"] = json!([{
                        "name": "other", "operation": "health", "method": "GET", "path": "/other"
                    }]);
                })
            },
            HostError::PackageUnavailable,
        ),
    ];
    for (change, expected) in changes {
        assert_eq!(upload_after_waiting(change).await.unwrap_err(), expected);
    }
}

#[tokio::test]
async fn an_upload_does_not_share_the_key_of_the_draft_write() {
    let (_dir, store) = mock(&Reply::Unsupported, true, false);
    let script = Arc::new(Script::new(
        [
            write_step(Ok("{}".into())),
            step(Operation::AttachOriginal, Ok("{}".into())),
        ]
        .into(),
    ));
    let host = open(&store, script.clone());
    let mut request = draft(&store);
    let Request::UpsertInvoice(invoice) = &mut request else {
        unreachable!()
    };
    invoice.document_sha256 = pdf_digest();
    store.update(|state| state.documents[0].pdf_sha256 = pdf_digest());
    for request in [request, attach_request()] {
        host.invoke(&store, request, None).await.unwrap();
    }
    script.verify().unwrap();
    let keys = &script.0.lock().unwrap().keys;
    assert_ne!(keys[0], keys[1]);
}

#[tokio::test]
async fn invoice_reads_return_state_content_and_a_missing_record() {
    let request = Request::ReadInvoice {
        invoice: record(RecordKind::Invoice, "erp-invoice"),
    };
    let mut posted = snapshot();
    posted.state = InvoiceState::Posted;
    for found in [Some(snapshot()), Some(posted), None] {
        let expected = Reply::Ok(Data::ReadInvoice(found.map(Box::new)));
        let (_dir, store) = mock(&expected, true, false);
        // No BillCraft document exists here, because it can be deleted before its ERP record.
        assert_scenario(
            &store,
            Scenario {
                request: request.clone(),
                exchange: [step(Operation::ReadInvoice, Ok("{}".into()))].into(),
                expected,
                next_pages: vec![],
            },
        )
        .await;
    }
}

#[tokio::test]
async fn invoice_reads_reject_other_records_and_foreign_links() {
    let mut other = snapshot();
    other.version.record.id = "another-invoice".into();
    let mut foreign = snapshot();
    foreign.content.vendor.as_mut().unwrap().scope.company = "other-company".into();
    let mut wrong_kind = snapshot();
    wrong_kind.attachments[0].record.kind = RecordKind::Invoice;
    let mut mixed = snapshot();
    mixed.settlement.as_mut().unwrap().open.currency = "USD".into();
    let mut negative = snapshot();
    negative.settlement.as_mut().unwrap().credited.amount = "-1.00".into();
    let mut invalid = vec![other, foreign, wrong_kind, mixed, negative];
    let assigned: [fn(&mut Vec<Assignment>); 7] = [
        |rows| rows[0].record.scope.company = "other-company".into(),
        |rows| rows[0].record.kind = RecordKind::Vendor,
        |rows| rows[0].record.id = "erp-invoice".into(),
        |rows| rows.push(assignment("other-invoice")),
        |rows| rows[0].amount.amount = "-2.00".into(),
        |rows| rows[0].amount.currency = "USD".into(),
        |rows| rows[0].url = Some("https://another.example.test/".into()),
    ];
    for change in assigned {
        let mut found = snapshot();
        change(found.assignments.as_mut().unwrap());
        invalid.push(found);
    }
    for url in [
        "https://another.example.test/app/invoice",
        "https://erp.example.test:8443/app/invoice",
        "http://erp.example.test/app/invoice",
        "https://user@erp.example.test/app/invoice",
        "javascript:alert(1)",
    ] {
        let mut linked = snapshot();
        linked.url = Some(url.into());
        invalid.push(linked);
    }
    for found in invalid {
        let (_dir, store) = mock(
            &Reply::Ok(Data::ReadInvoice(Some(Box::new(found)))),
            false,
            false,
        );
        let got = open(&store, Arc::default())
            .invoke(
                &store,
                Request::ReadInvoice {
                    invoice: record(RecordKind::Invoice, "erp-invoice"),
                },
                None,
            )
            .await;
        assert_eq!(got.unwrap_err(), HostError::InvalidResponse);
    }
}

#[tokio::test]
async fn duplicate_lookup_requires_evidence_for_each_match() {
    let request = Request::FindInvoices {
        document: "billcraft-doc".into(),
        vendor: Some(record(RecordKind::Vendor, "erp-vendor")),
        invoice_number: "INV-001".into(),
    };
    let found = |basis, document: Option<&str>| {
        let mut invoice = snapshot();
        invoice.document = document.map(str::to_owned);
        InvoiceMatch { basis, invoice }
    };
    let numbered = |number: Option<&str>, vendor| {
        let mut candidate = found(MatchBasis::InvoiceNumber, None);
        candidate.invoice.content.invoice_number = number.map(str::to_owned);
        candidate.invoice.content.vendor = Some(record(RecordKind::Vendor, vendor));
        candidate
    };
    let own = found(MatchBasis::Document, Some("billcraft-doc"));
    for (matches, valid) in [
        (vec![], true),
        (vec![own.clone()], true),
        (vec![numbered(Some("INV-001"), "erp-vendor")], true),
        (vec![numbered(Some(" inv-001 "), "erp-vendor")], true),
        (vec![numbered(None, "erp-vendor")], false),
        (vec![numbered(Some("INV-002"), "erp-vendor")], false),
        (vec![numbered(Some("INV001"), "erp-vendor")], false),
        (vec![numbered(Some("INV-001"), "another-vendor")], false),
        (vec![found(MatchBasis::Document, None)], false),
        (vec![found(MatchBasis::Document, Some("another"))], false),
        (vec![own.clone(), own], false),
    ] {
        let reply = Reply::Ok(Data::FindInvoices(matches));
        let (_dir, store) = mock(&reply, false, false);
        seed_invoice(&store, "billcraft-doc", &pdf_digest(), date(1), &[]);
        let got = open(&store, Arc::default())
            .invoke(&store, request.clone(), None)
            .await
            .map(|(reply, _)| reply);
        let expected = if valid {
            Ok(reply)
        } else {
            Err(HostError::InvalidResponse)
        };
        assert_eq!(got, expected);
    }
}

#[tokio::test]
async fn record_search_pages_stay_within_the_search() {
    let search = |kind, text: &str| Request::SearchRecords {
        kind,
        text: text.into(),
    };
    let item = RecordSummary {
        record: record(RecordKind::Vendor, "erp-vendor"),
        label: "Fixture supplier".into(),
        detail: Some("ATU00000000".into()),
        url: Some(format!("{ORIGIN}/app/supplier/erp-vendor")),
    };
    let reply = Reply::Ok(Data::SearchRecords(Page {
        items: vec![item],
        next_cursor: Some("page-2".into()),
    }));
    let (_dir, store) = mock(&reply, false, false);
    let host = open(&store, Arc::default());
    let (got, cursor) = host
        .invoke(&store, search(RecordKind::Vendor, "fix"), None)
        .await
        .unwrap();
    assert_eq!(got, reply);
    assert!(cursor.is_some());
    for (request, cursor, expected) in [
        (
            search(RecordKind::Vendor, "other"),
            cursor.as_ref(),
            HostError::OutOfScope,
        ),
        // The adapter returned vendors for a tag search.
        (
            search(RecordKind::TagTarget, "fix"),
            None,
            HostError::InvalidResponse,
        ),
        (
            search(RecordKind::Invoice, "fix"),
            None,
            HostError::InvalidRequest,
        ),
    ] {
        assert_eq!(
            host.invoke(&store, request, cursor).await.unwrap_err(),
            expected
        );
    }
}

#[tokio::test]
async fn drafts_reject_mixed_currencies_and_unreviewed_payment_values() {
    let (_dir, store) = mock(&Reply::Unsupported, true, false);
    let valid = draft(&store);
    let script = Arc::new(Script::default());
    let host = open(&store, script.clone());
    let changes: [fn(&mut InvoiceDraft); 4] = [
        |draft| draft.subtotal = Some(money("8.33", "USD", 2)),
        |draft| draft.taxes[0].rate = Some("-20".into()),
        |draft| draft.taxes[0].amount = Some(money("1.670", "EUR", 3)),
        |draft| draft.payment.as_mut().unwrap().iban = Some("AT00 not an IBAN".into()),
    ];
    for change in changes {
        let mut request = valid.clone();
        let Request::UpsertInvoice(invoice) = &mut request else {
            unreachable!()
        };
        change(invoice);
        assert_eq!(
            host.invoke(&store, request, None).await.unwrap_err(),
            HostError::InvalidRequest
        );
    }
    assert!(script.0.lock().unwrap().keys.is_empty());
}

#[tokio::test]
async fn the_kind_of_a_draft_must_match_its_document_and_operation() {
    let (_dir, store) = mock(&Reply::Unsupported, true, false);
    let Request::UpsertInvoice(invoice) = draft(&store) else {
        unreachable!()
    };
    // Adapters that only know invoices refuse unknown fields.
    let sent = json!(invoice);
    assert!(sent.get("kind").is_none() && sent.get("credited_invoice").is_none());

    let credit = |change: fn(&mut InvoiceDraft)| {
        let mut credit = invoice.clone();
        credit.kind = InvoiceKind::CreditNote;
        change(&mut credit);
        credit
    };
    let valid = credit(|_| {});
    let linked = credit(|draft| draft.credited_invoice = Some("INV-000".into()));
    let mut invoice_with_reference = invoice.clone();
    invoice_with_reference.credited_invoice = Some("INV-000".into());
    let negative = credit(|draft| {
        draft.total.amount = "-10.00".into();
    });
    let script = Arc::new(Script::default());
    let host = open(&store, script.clone());
    for (document_type, request, accepted) in [
        ("invoice", Request::UpsertInvoice(invoice.clone()), true),
        ("refund", Request::UpsertInvoice(invoice.clone()), false),
        ("refund", Request::UpsertCreditNote(valid.clone()), true),
        ("refund", Request::UpsertCreditNote(linked), true),
        ("invoice", Request::UpsertCreditNote(valid.clone()), false),
        ("refund", Request::UpsertInvoice(valid), false),
        ("invoice", Request::UpsertCreditNote(invoice), false),
        (
            "invoice",
            Request::UpsertInvoice(invoice_with_reference),
            false,
        ),
        ("refund", Request::UpsertCreditNote(negative), false),
    ] {
        store.update(|state| state.documents[0].doc_type = document_type.into());
        let refused = host.invoke(&store, request.clone(), None).await.err();
        let refused = refused == Some(HostError::InvalidRequest);
        assert_eq!(refused, !accepted, "{document_type} {request:?}");
    }
}

#[tokio::test]
async fn changed_endpoints_invalidate_an_open_connection() {
    let (_dir, store) = mock(&Reply::Unsupported, false, false);
    let host = open(&store, Arc::default());
    store.update(|state| {
        state.plugins[0].definition["endpoints"] = json!([{
            "name": "read", "operation": "read_invoice", "method": "GET", "path": "/other"
        }]);
    });
    assert_eq!(
        host.invoke(&store, Request::Health, None)
            .await
            .unwrap_err(),
        HostError::PackageUnavailable
    );
}

#[tokio::test]
async fn synthetic_adapter_transcript_conformance() {
    let expected = Reply::Ok(Data::BookedTransactions(Page {
        items: vec![],
        next_cursor: None,
    }));
    let (_dir, store) = mock(&expected, true, false);
    assert_scenario(
        &store,
        Scenario {
            request: Request::BookedTransactions(bank_query()),
            exchange: VecDeque::from([Step {
                operation: Operation::BookedTransactions,
                endpoint: "test".into(),
                query: Default::default(),
                body: None,
                response: Ok("[]".into()),
            }]),
            expected,
            next_pages: vec![],
        },
    )
    .await;
}

#[tokio::test]
async fn transcripts_follow_page_cursors() {
    let page = |id: &str, next: Option<&str>| {
        Reply::Ok(Data::SearchRecords(Page {
            items: vec![summary(record(RecordKind::Vendor, id))],
            next_cursor: next.map(Into::into),
        }))
    };
    let request = Request::SearchRecords {
        kind: RecordKind::Vendor,
        text: String::new(),
    };
    let (first, last) = (page("vendor-1", Some("page-2")), page("vendor-2", None));
    let (_dir, store) = mock_pages(request.clone(), &first, "page-2", &last);
    let call = json!([{"operation": "search_records", "endpoint": "test", "body": null,
        "response": {"Ok": "{}"}}]);
    let scenario = json!({
        "request": request, "exchange": call, "expected": first,
        "next_pages": [{"exchange": call, "expected": last}],
    });
    assert_scenario(&store, serde_json::from_value(scenario.clone()).unwrap()).await;

    // A call that the script of a later page does not contain fails the case.
    let mut incomplete = scenario;
    incomplete["next_pages"][0]["exchange"] = json!([]);
    let script = run_scenario(&store, serde_json::from_value(incomplete).unwrap(), None).await;
    assert!(script.verify().is_err());
}

#[tokio::test]
async fn conformance_rejects_calls_that_the_connection_would_not_send() {
    let attached = Reply::Ok(Data::AttachOriginal(attachment(pdf_digest())));
    let lookup = Request::LookupInvoiceWrite {
        document: "billcraft-doc".into(),
        idempotency_key: "draft:key-001".into(),
    };
    let nothing = Reply::Ok(Data::LookupInvoiceWrite(None));
    let json = r#"{"endpoint":"test","body":"{}"}"#;
    let plain = r#"{"endpoint":"test"}"#;
    let undeclared = r#"{"endpoint":"test","query":{"other":"1"}}"#;
    let health = Reply::Unsupported;
    for (request, reply, method, call, valid) in [
        (attach_request(), &attached, "POST", plain, true),
        (attach_request(), &attached, "POST", json, false),
        (lookup.clone(), &nothing, "GET", plain, true),
        (lookup.clone(), &nothing, "GET", json, false),
        (lookup, &nothing, "GET", undeclared, false),
        (Request::Health, &health, "POST", json, true),
        (Request::Health, &health, "POST", plain, false),
    ] {
        let operation = request.operation();
        let (_dir, store) = mock_calling(reply, Some(call), false, None);
        let sent: Call = serde_json::from_str(call).unwrap();
        let definition = json!({"endpoints": [{
            "name": "test", "operation": operation, "method": method, "path": "/test"
        }]});
        let endpoints =
            transport::granted(&definition, &reqwest::Url::parse(ORIGIN).unwrap()).unwrap();
        // The transcript scripts exactly what the guest sends, so only the call rules decide.
        let scenario = Scenario {
            request,
            exchange: [Step {
                query: sent.query,
                body: sent.body,
                ..step(operation, Ok("{}".into()))
            }]
            .into(),
            expected: reply.clone(),
            next_pages: vec![],
        };
        let script = run_scenario(&store, scenario, Some(endpoints)).await;
        assert_eq!(
            script.verify().is_ok(),
            valid,
            "{operation:?} {method} {call}"
        );
    }
}

/// Adapter repos can run their synthetic transcripts through the same BillCraft host.
#[tokio::test]
#[ignore = "requires an external adapter package and transcript"]
async fn external_adapter_conformance() -> anyhow::Result<()> {
    use anyhow::Context;
    let package = std::env::var_os("BILLCRAFT_FINANCIAL_TEST_PACKAGE")
        .context("Set BILLCRAFT_FINANCIAL_TEST_PACKAGE to a compiled adapter package")?;
    let transcript = std::env::var_os("BILLCRAFT_FINANCIAL_TEST_TRANSCRIPT")
        .context("Set BILLCRAFT_FINANCIAL_TEST_TRANSCRIPT to a synthetic transcript")?;
    let package = wasm_archive::Package::from_archive(&std::fs::read(package)?)?;
    let scenarios: Vec<Scenario> = serde_json::from_slice(&std::fs::read(transcript)?)?;
    anyhow::ensure!(!scenarios.is_empty(), "Expected at least one scenario");
    let origin = reqwest::Url::parse(ORIGIN)?;
    for scenario in scenarios {
        let (_dir, store) = setup(package.definition.clone(), package.module.clone());
        let endpoints = transport::granted(&package.definition, &origin)?;
        run_scenario(&store, scenario, Some(endpoints))
            .await
            .verify()?;
    }
    Ok(())
}

async fn assert_scenario(store: &Store, scenario: Scenario) {
    run_scenario(store, scenario, None).await.verify().unwrap();
}

async fn run_scenario(
    store: &Store,
    scenario: Scenario,
    endpoints: Option<Vec<transport::Endpoint>>,
) -> Arc<Script> {
    let mut script = Script::new(scenario.exchange);
    script.1 = endpoints;
    let script = Arc::new(script);
    let host = open(store, script.clone());
    match &scenario.request {
        Request::UpsertInvoice(draft)
        | Request::UpsertCreditNote(draft)
        | Request::UpsertDividedInvoice(draft) => {
            seed_document(store, draft);
            store.update(|state| {
                let doc = state.documents.last_mut().unwrap();
                if draft.kind == InvoiceKind::CreditNote {
                    doc.doc_type = "refund".into();
                }
            });
        }
        Request::LookupInvoiceWrite { document, .. } => {
            seed_invoice(store, document, &"a".repeat(64), date(1), &[]);
        }
        Request::AttachOriginal { document, .. } | Request::FindInvoices { document, .. } => {
            seed_invoice(store, document, &pdf_digest(), date(1), &[]);
        }
        _ => {}
    }
    let (reply, mut cursor) = host
        .invoke(store, scenario.request.clone(), None)
        .await
        .expect("host rejected fixture response");
    // A rejected call explains a different reply, so report it first.
    if script.verify().is_err() {
        return script;
    }
    assert_eq!(reply, scenario.expected);
    for page in scenario.next_pages {
        let previous = cursor
            .take()
            .expect("the page before this one has no cursor");
        script.0.lock().unwrap().steps = page.exchange;
        let (reply, next) = host
            .invoke(store, scenario.request.clone(), Some(&previous))
            .await
            .expect("host rejected fixture response");
        if script.verify().is_err() {
            return script;
        }
        assert_eq!(reply, page.expected);
        cursor = next;
    }
    script
}
