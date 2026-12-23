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
            "paperless" => match status(&http("probe", Value::Null, Value::Null)?) {
                401 | 403 => Err("Invalid API token".into()),
                200..=299 => Ok("Connected".into()),
                code => Err(format!("Connection failed with status {code}")),
            },
            "webhook" => Ok("Address looks right; it is checked on the first export".into()),
            _ => Ok("API key saved; it is checked on the first export".into()),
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
                Value::Null,
            )?;
            let body = text(&response["text"]);
            let code = status(&response);
            if !(200..300).contains(&code) {
                return Err(format!("Webhook answered {code}: {}", shortened(body, 200)));
            }
            Ok(shortened(body, 500))
        }
        "paperless" => {
            let clean = |value: &str| {
                value
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                    .collect::<String>()
            };
            let vendor = text(&doc["vendor"]);
            let response = http(
                "send",
                Value::Null,
                json!({
                    "field": "document", "filename": format!("{}-{}.pdf", clean(vendor), clean(id)),
                    "fields": {"title": format!("{vendor} - {id}"), "created": doc["date"]},
                }),
            )?;
            let body = text(&response["text"]);
            let code = status(&response);
            if !(200..300).contains(&code) {
                return Err(format!(
                    "Paperless request failed with status {code}: {}",
                    shortened(body, 500)
                ));
            }
            Ok(body.trim_matches('"').into())
        }
        "sevdesk" => sevdesk(doc, &input["settings"], id),
        "lexware" => lexware(doc, id),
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

fn http(endpoint: &str, body: Value, multipart: Value) -> Result<Value, String> {
    exchange(json!({"op":"http", "endpoint":endpoint, "json":body, "multipart":multipart}))
}

fn status(response: &Value) -> u64 {
    response["status"].as_u64().unwrap_or_default()
}

fn shortened(value: &str, length: usize) -> String {
    value.chars().take(length).collect()
}

fn response_json(response: &Value) -> Value {
    serde_json::from_str(text(&response["text"])).unwrap_or(Value::Null)
}

fn attachment(filename: &Value) -> Value {
    json!({"field": "file", "filename": filename})
}

fn sevdesk(doc: &Value, settings: &Value, id: &str) -> Reply {
    let uploaded = http("upload", Value::Null, attachment(&doc["filename"]))?;
    if status(&uploaded) >= 300 {
        return Err(format!(
            "sevdesk upload failed: {}",
            shortened(text(&uploaded["text"]), 100)
        ));
    }
    let upload = response_json(&uploaded);
    let filename = upload["objects"]["filename"]
        .as_str()
        .ok_or("sevdesk upload did not return filename")?;
    let date = chrono::NaiveDate::parse_from_str(text(&doc["date"]), "%Y-%m-%d")
        .map(|date| date.format("%d.%m.%Y").to_string())
        .unwrap_or_default();
    let amount = doc["amount"].as_f64();
    let rate = sevdesk_tax_rate(
        amount,
        doc["taxAmount"].as_f64().map(f64::abs),
        settings["defaultTaxRate"].as_f64().unwrap_or_default(),
    );
    let mut body = json!({
        "voucher": {
            "objectName": "Voucher", "mapAll": true, "voucherDate": date, "supplier": null,
            "supplierName": doc["vendor"], "description": id, "payDate": null, "status": 50,
            "taxRule": {"id": "9", "objectName": "TaxRule"}, "creditDebit": "C", "voucherType": "VOU"
        },
        "voucherPosSave": [{"objectName": "VoucherPos", "mapAll": true, "sumGross": amount.unwrap_or_default(), "taxRate": rate, "net": false}],
        "voucherPosDelete": null, "filename": filename,
    });
    if let Some(currency) = doc["currency"].as_str().filter(|c| *c != "EUR") {
        body["voucher"]["currency"] = json!(currency);
        body["voucher"]["propertyForeignCurrencyDeadline"] = json!(date);
    }
    let saved = http("save", body, Value::Null)?;
    if !matches!(status(&saved), 200 | 201) {
        return Err(format!(
            "sevdesk voucher creation failed: {}",
            shortened(text(&saved["text"]), 100)
        ));
    }
    let result = response_json(&saved);
    Ok(result["objects"]["voucher"]["voucherNumber"]
        .as_str()
        .or(result["objects"]["voucher"]["id"].as_str())
        .unwrap_or("created")
        .into())
}

fn sevdesk_tax_rate(amount: Option<f64>, tax: Option<f64>, default_rate: f64) -> f64 {
    let fallback = if (0.0..=100.0).contains(&default_rate) {
        (default_rate * 100.0).round() / 100.0
    } else {
        0.0
    };
    if tax == Some(0.0) {
        return 0.0;
    }
    let (Some(amount), Some(tax)) = (amount, tax) else {
        return fallback;
    };
    if !amount.is_finite() || amount <= tax || tax < 0.0 {
        return fallback;
    }
    let rate = tax / (amount - tax) * 100.0;
    let nearest = [0.0f64, 7.0, 10.0, 13.0, 19.0, 20.0]
        .into_iter()
        .fold(0.0, |best, candidate| {
            if (candidate - rate).abs() < (best - rate).abs() {
                candidate
            } else {
                best
            }
        });
    if (nearest - rate).abs() <= 0.5 {
        nearest
    } else {
        fallback
    }
}

fn lexware(doc: &Value, id: &str) -> Reply {
    let voucher_type = match text(&doc["type"]) {
        "outgoing_invoice" => "salesinvoice",
        "outgoing_credit_note" => "salescreditnote",
        "refund" => "purchasecreditnote",
        _ => "purchaseinvoice",
    };
    let mut body = json!({
        "type": voucher_type, "voucherStatus": "unchecked", "taxType": "gross",
        "useCollectiveContact": true, "voucherNumber": id, "contactName": doc["vendor"], "voucherDate": doc["date"],
    });
    if let Some(amount) = doc["amount"].as_f64() {
        body["totalGrossAmount"] = json!(format!("{amount:.2}"));
    }
    let created = http("create", body, Value::Null)?;
    if !matches!(status(&created), 200 | 201) {
        return Err(format!(
            "Lexware voucher creation failed: {}",
            shortened(text(&created["text"]), 500)
        ));
    }
    let voucher = response_json(&created);
    let id = voucher["id"]
        .as_str()
        .ok_or("Lexware voucher creation did not return voucher ID")?;
    let uploaded = http("attach", Value::Null, attachment(&doc["filename"]))?;
    if status(&uploaded) >= 300 {
        return Err(format!(
            "Lexware file upload failed: {}",
            shortened(text(&uploaded["text"]), 500)
        ));
    }
    Ok(id.into())
}
