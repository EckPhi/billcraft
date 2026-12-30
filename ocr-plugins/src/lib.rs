//! OCR providers for BillCraft. A provider prepares a request and reads the answer. It has no
//! imports, so it can neither send anything nor see the PDF or the key.
mod mistral;

const PREPARE: i32 = 0;
const READ: i32 = 1;

#[no_mangle]
pub extern "C" fn alloc(size: u32) -> u32 {
    Box::into_raw(vec![0u8; size as usize].into_boxed_slice()) as *mut u8 as u32
}

#[no_mangle]
pub extern "C" fn invoke(operation: i32, ptr: u32, len: u32) -> u64 {
    let input = unsafe { std::slice::from_raw_parts(ptr as *const u8, len as usize) };
    let output = run(operation, input);
    let output = output.unwrap_or_else(|error| serde_json::json!({ "error": error }).to_string());
    let bytes = output.into_bytes().into_boxed_slice();
    let len = bytes.len() as u64;
    let ptr = Box::into_raw(bytes) as *mut u8 as u64;
    (ptr << 32) | len
}

fn run(operation: i32, input: &[u8]) -> Result<String, String> {
    match (env!("BILLCRAFT_OCR_PLUGIN"), operation) {
        ("mistral-ocr", PREPARE) => Ok(mistral::prepare(&parse(input)?).to_string()),
        ("mistral-ocr", READ) => mistral::read(parse(input)?),
        _ => Err("Unsupported operation".into()),
    }
}

fn parse<'a, T: serde::Deserialize<'a>>(input: &'a [u8]) -> Result<T, String> {
    serde_json::from_slice(input).map_err(|_| "Invalid input".into())
}
