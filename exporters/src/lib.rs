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
        .map_err(|_| "Invalid exporter input".into())
        .and_then(|input| run(operation, &input));
    let bytes = serde_json::to_vec(&match result {
        Ok(reference) => json!({"reference": reference}),
        Err(error) => json!({"error": error}),
    })
    .unwrap()
    .into_boxed_slice();
    let len = bytes.len() as u64;
    let ptr = Box::into_raw(bytes) as *mut u8 as u64;
    (ptr << 32) | len
}

type Reply = Result<String, String>;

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
            let response = http(
                "send",
                json!({
                    "id": doc["id"], "documentId": id, "type": doc["type"],
                    "amount": doc["amount"], "currency": doc["currency"], "vendor": doc["vendor"],
                    "date": doc["date"], "classification": doc["classification"],
                }),
            )?;
            let body = text(&response["text"]);
            let code = status(&response);
            if !(200..300).contains(&code) {
                return Err(format!("Webhook answered {code}: {}", shortened(body, 200)));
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
        "body": format!("{count} document(s) from BillCraft.\n\n{rows}"),
    }))?)
}

fn exchange(request: Value) -> Result<Value, String> {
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
        return Err(error.into());
    }
    Ok(result)
}

fn reference(response: Value) -> Reply {
    response["reference"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "Missing export reference".into())
}

fn http(endpoint: &str, body: Value) -> Result<Value, String> {
    exchange(json!({"op":"http", "endpoint":endpoint, "json":body, "multipart":null}))
}

fn status(response: &Value) -> u64 {
    response["status"].as_u64().unwrap_or_default()
}

fn shortened(value: &str, length: usize) -> String {
    value.chars().take(length).collect()
}
