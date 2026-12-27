//! Deterministic supplier guest. Build once for each fixture using build.sh.
#[allow(dead_code)]
#[path = "../../../../../src/supplier/contract.rs"]
mod contract;
#[cfg(feature = "vat")]
#[allow(dead_code)]
#[path = "../../../../../src/supplier/contract_v2.rs"]
mod contract_v2;
#[allow(dead_code)]
#[path = "../../../../../src/supplier/synthetic_data.rs"]
mod synthetic_data;
#[cfg(feature = "vat")]
mod vat;

use chrono::{DateTime, Utc};
#[cfg(not(feature = "vat"))]
use contract::{LookupContext, LookupStatus, ProviderResult, Settlement, SupplierQuery};
#[cfg(feature = "vat")]
use contract_v2::SupplierQuery;
use serde::Deserialize;
#[cfg(not(feature = "vat"))]
use synthetic_data::Adapter;

#[cfg(feature = "company")]
const PROVIDER: Adapter = Adapter::Company;
#[cfg(not(any(feature = "company", feature = "vat")))]
const PROVIDER: Adapter = Adapter::Trade;

#[cfg(feature = "company")]
#[link(wasm_import_module = "billcraft_supplier_v1")]
extern "C" {
    fn exchange(output: *mut u8, capacity: u32) -> i32;
}

#[cfg(feature = "company")]
fn receipt() {
    let mut buffer = [0; 16];
    // BillCraft consumes this capability at most once in the current invocation.
    assert!(unsafe { exchange(buffer.as_mut_ptr(), buffer.len() as u32) } >= 0);
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Lookup {
    query: SupplierQuery,
    retrieved_at: DateTime<Utc>,
}

#[no_mangle]
pub extern "C" fn alloc(length: u32) -> u32 {
    Box::leak(vec![0u8; length as usize].into_boxed_slice()).as_mut_ptr() as u32
}

#[no_mangle]
/// # Safety
/// The host must pass the input range allocated by this instance.
pub unsafe extern "C" fn invoke(operation: i32, offset: u32, length: u32) -> u64 {
    let input = unsafe { std::slice::from_raw_parts(offset as *const u8, length as usize) };
    let bytes = match operation {
        #[cfg(feature = "vat")]
        0 => serde_json::to_vec(&vat::capabilities()).unwrap(),
        #[cfg(not(feature = "vat"))]
        0 => {
            let mut capabilities = PROVIDER.capabilities();
            capabilities.policy.timeout_ms = 1_000;
            serde_json::to_vec(&capabilities).unwrap()
        }
        1 => {
            let input: Lookup = serde_json::from_slice(input).unwrap();
            serde_json::to_vec(&lookup(input)).unwrap()
        }
        #[cfg(feature = "company")]
        2 => {
            receipt();
            b"{}".to_vec()
        }
        _ => panic!("unsupported supplier operation"),
    };
    let bytes = Box::leak(bytes.into_boxed_slice());
    (u64::from(bytes.as_mut_ptr() as u32) << 32) | bytes.len() as u64
}

#[cfg(feature = "vat")]
fn lookup(input: Lookup) -> contract_v2::ProviderResult {
    vat::lookup(&input.query, input.retrieved_at)
}

#[cfg(not(feature = "vat"))]
fn lookup(input: Lookup) -> ProviderResult {
    let value = match &input.query {
        SupplierQuery::Identifier { value, .. } => value,
        SupplierQuery::NameLocation { name, .. } => name,
    };
    match value.as_str() {
        "OUTAGE" => {
            let mut result =
                ProviderResult::empty(LookupStatus::Unavailable, Settlement::Uncharged);
            result.retry_after_seconds = Some(60);
            return result;
        }
        "ERROR" => return ProviderResult::empty(LookupStatus::ServiceError, Settlement::Uncharged),
        _ => {}
    }
    #[cfg(feature = "company")]
    receipt();
    if value == "TIMEOUT" {
        loop {
            std::hint::spin_loop();
        }
    }
    let context = LookupContext {
        operation_key: "",
        retrieved_at: input.retrieved_at,
        credential: None,
    };
    PROVIDER.response(&input.query, &context, Settlement::Uncharged)
}
