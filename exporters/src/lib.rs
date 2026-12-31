use serde_json::{json, Value};

#[link(wasm_import_module = "billcraft_exporter_v1")]
extern "C" {
    fn call(ptr: u32, len: u32, out: u32, capacity: u32) -> i32;
}

#[no_mangle]
pub extern "C" fn alloc(size: u32) -> u32 {
    Box::into_raw(vec![0u8; size as usize].into_boxed_slice()) as *mut u8 as u32
}

#[no_mangle]
pub extern "C" fn invoke(operation: i32, ptr: u32, len: u32) -> u64 {
    let input = unsafe { std::slice::from_raw_parts(ptr as *const u8, len as usize) };
    let result = serde_json::from_slice(input)
        .map_err(|_| Failure::from("Invalid exporter input"))
        .and_then(|input| run(operation, &input));
    let bytes = serde_json::to_vec(&match result {
        Ok(reference) => json!({"reference": reference}),
        Err(Failure {
            message,
            code: None,
        }) => json!({"error": message}),
        Err(Failure { message, code }) => json!({"error": message, "code": code}),
    })
    .unwrap()
    .into_boxed_slice();
    let len = bytes.len() as u64;
    let ptr = Box::into_raw(bytes) as *mut u8 as u64;
    (ptr << 32) | len
}

/// Without a code, BillCraft works out from the host calls whether something was delivered.
struct Failure {
    message: String,
    code: Option<String>,
}

impl<T: Into<String>> From<T> for Failure {
    fn from(message: T) -> Self {
        Self {
            message: message.into(),
            code: None,
        }
    }
}

type Reply = Result<String, Failure>;

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn run(operation: i32, input: &Value) -> Reply {
    let kind = env!("BILLCRAFT_EXPORTER");
    if operation == 0 {
        return Ok("Valid".into());
    }
    if operation == 1 {
        return match kind {
            "folder" => reference(exchange(json!({"op":"folder_probe"}))?),
            "email" => reference(exchange(json!({"op":"mail_probe"}))?),
            "webhook" => Ok("Address looks right; it is checked on the first export".into()),
            _ => Err("Unsupported exporter".into()),
        };
    }
    let doc = &input["documents"][0];
    let id = doc["invoiceId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| text(&doc["id"]));
    match kind {
        "folder" => reference(exchange(json!({"op":"folder_write"}))?),
        "email" => email(input),
        "webhook" => {
            let mut request = json!({
                "id": doc["id"], "documentId": id, "type": doc["type"],
                "amount": doc["amount"], "currency": doc["currency"], "vendor": doc["vendor"],
                "date": doc["date"], "classification": doc["classification"],
            });
            if doc["vendorSource"].is_object() {
                request["vendorSource"] = doc["vendorSource"].clone();
            }
            let response = http("send", request)?;
            let body = text(&response["text"]);
            let code = status(&response);
            if !(200..300).contains(&code) {
                return Err(Failure {
                    message: format!("Webhook answered {code}: {}", shortened(body, 200)),
                    code: Some(status_code(code).into()),
                });
            }
            Ok(shortened(body, 500))
        }
        _ => Err("Unsupported exporter".into()),
    }
}

fn email(input: &Value) -> Reply {
    let docs = input["documents"]
        .as_array()
        .ok_or("Missing email documents")?;
    let count = docs.len();
    let subject = text(&input["settings"]["subject"]).trim();
    let subject = if !subject.is_empty() {
        subject
    } else if count > 1 {
        "BillCraft export ({{documentCount}} documents)"
    } else {
        "Invoice {{invoiceId}} from {{vendor}}"
    };
    let rows = docs
        .iter()
        .map(|doc| {
            let amount = doc["amount"]
                .as_f64()
                .map(|a| format!("{a:.2}"))
                .unwrap_or_default();
            format!(
                "- {} {} {} {}",
                text(&doc["date"]),
                text(&doc["vendor"]),
                text(&doc["invoiceId"]),
                amount
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    reference(exchange(json!({
        "op":"mail_send", "subject": subject,
        "body": format!("{count} document(s) from BillCraft.\n\n{rows}{}", credits(docs)),
    }))?)
}

/// Names the company registers that vendor names come from, each with its names.
fn credits(docs: &[Value]) -> String {
    let mut sources: Vec<(&str, Vec<String>)> = Vec::new();
    for doc in docs {
        let source = &doc["vendorSource"];
        if !source.is_object() {
            continue;
        }
        let changed = if source["nameChanged"] == true {
            ", name changed in BillCraft"
        } else {
            ""
        };
        let name = format!(
            "- {} ({} {}, {}{changed})",
            text(&doc["vendor"]),
            text(&source["namespace"]),
            text(&source["id"]),
            // The date of the timestamp.
            text(&source["retrievedAt"]).get(..10).unwrap_or_default(),
        );
        let credit = text(&source["source"]);
        match sources.iter_mut().find(|(known, _)| *known == credit) {
            Some((_, names)) if names.contains(&name) => {}
            Some((_, names)) => names.push(name),
            None => sources.push((credit, vec![name])),
        }
    }
    sources
        .iter()
        .map(|(credit, names)| format!("\n\nSource of these names: {credit}\n{}", names.join("\n")))
        .collect()
}

fn exchange(request: Value) -> Result<Value, Failure> {
    let input = serde_json::to_vec(&request).unwrap();
    let mut output = vec![0u8; 2 * 1024 * 1024];
    let len = unsafe {
        call(
            input.as_ptr() as u32,
            input.len() as u32,
            output.as_mut_ptr() as u32,
            output.len() as u32,
        )
    };
    let bytes = output
        .get(..len as usize)
        .ok_or("Exporter host returned an invalid response")?;
    let result: Value =
        serde_json::from_slice(bytes).map_err(|_| "Invalid exporter host response")?;
    if let Some(error) = result["error"].as_str() {
        return Err(Failure {
            message: error.into(),
            code: result["code"].as_str().map(str::to_owned),
        });
    }
    Ok(result)
}

fn reference(response: Value) -> Reply {
    response["reference"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "Missing export reference".into())
}

fn http(endpoint: &str, body: Value) -> Result<Value, Failure> {
    exchange(json!({"op":"http", "endpoint":endpoint, "json":body, "multipart":null}))
}

fn status(response: &Value) -> u64 {
    response["status"].as_u64().unwrap_or_default()
}

/// The failure code for an HTTP status. Redirects and missing pages mean a wrong address. A
/// service can answer 500 after it saved the document, and a gateway can lose the answer (502,
/// 504, 524), so the document may have arrived. With 503 it usually did not start.
fn status_code(status: u64) -> &'static str {
    match status {
        401 | 403 | 407 => "authentication_failed",
        300..=399 | 404 | 405 | 410 => "invalid_configuration",
        429 => "rate_limited",
        500 | 502 | 504 | 524 => "partial_delivery",
        503 => "service_unavailable",
        408 | 425 | 501..=599 => "temporary_failure",
        _ => "permanent_failure",
    }
}

fn shortened(value: &str, length: usize) -> String {
    value.chars().take(length).collect()
}
