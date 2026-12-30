//! Requests of the published plugins to a local service.
use super::key::SavedKey;
use super::ocr::{extract, OcrRequest};
use super::plugin::testing::{setup, setup_at, DOCLING};
use super::*;
use anyhow::{bail, ensure, Result};
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const PDF: &[u8] = b"%PDF-1.7";
const RESULT: &str = "/documentintelligence/documentModels/prebuilt-layout/analyzeResults/";

struct Received {
    request: String,
    headers: HeaderMap,
    body: String,
}

struct Service {
    address: String,
    received: Arc<Mutex<Vec<Received>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Service {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Service {
    async fn start(reply: impl Fn(&str) -> Response + Clone + Send + Sync + 'static) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let received = Arc::new(Mutex::new(Vec::new()));
        let log = received.clone();
        let router = axum::Router::new().fallback(
            move |method: Method, uri: Uri, headers: HeaderMap, body: axum::body::Bytes| {
                let request = format!("{method} {uri}");
                let response = reply(&request);
                log.lock().unwrap().push(Received {
                    request,
                    headers,
                    body: String::from_utf8_lossy(&body).into(),
                });
                async move { response }
            },
        );
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            address,
            received,
            task,
        }
    }

    fn requests(&self) -> Vec<String> {
        let received = self.received.lock().unwrap();
        received
            .iter()
            .map(|received| received.request.clone())
            .collect()
    }
}

/// Runs a request that nothing stops, and returns the saved result addresses as well.
async fn run(setup: &Setup, resume: Option<&str>) -> (Result<Analysis>, Vec<String>, usize) {
    let (saved, counted) = (Mutex::new(Vec::new()), AtomicUsize::new(0));
    let result = extract(OcrRequest {
        pdf: PDF,
        pages: 1,
        setup,
        resume,
        persist: &|address| {
            saved.lock().unwrap().push(address.to_owned());
            Ok(())
        },
        permit: &|| Ok(()),
        submit: &|pages| {
            counted.fetch_add(pages as usize, Ordering::SeqCst);
            Ok(())
        },
    })
    .await;
    (result, saved.into_inner().unwrap(), counted.into_inner())
}

fn azure(address: &str) -> Setup {
    let settings = json!({"enabled": true, "provider": "azure", "azure_tier": "s0"});
    setup_at(settings, address, "secret")
}

fn google(address: &str) -> Setup {
    let settings = json!({"enabled": true, "provider": "google", "region": "eu",
        "google_project": "p-1", "google_processor": "abc"});
    setup_at(settings, address, "token")
}

fn docling(address: &str) -> Setup {
    let mut setup = setup(json!({"enabled": true, "provider": "docling",
        "docling_endpoint": address, "docling_version": "test"}));
    setup.settings.approved_address = address.into();
    setup
}

#[tokio::test]
async fn pages_are_only_counted_for_documents_that_the_provider_accepts() {
    let mut free = azure("http://127.0.0.1:9");
    free.settings.values.insert("tier".into(), "f0".into());
    let google = google("http://127.0.0.1:9");
    for (setup, pages, expected) in [
        (&free, 3, "Azure F0 supports up to 2 pages"),
        (&google, 16, "Google supports up to 15 pages"),
        (&google, 21, "Payment OCR supports PDFs up to 20 pages"),
    ] {
        let error = extract(OcrRequest {
            pdf: PDF,
            pages,
            setup,
            resume: None,
            persist: &|_| panic!("nothing to save"),
            permit: &|| Ok(()),
            submit: &|_| panic!("nothing to count"),
        });
        let error = error.await.unwrap_err().to_string();
        assert!(error.starts_with(expected), "{error}");
    }
}

#[tokio::test]
async fn mistral_gets_the_pdf_and_the_wanted_fields_in_one_request() -> Result<()> {
    let service = Service::start(|_| {
        let answer = include_str!("../../tests/fixtures/payment-slips/standalone.json");
        Json(serde_json::from_str::<Value>(answer).unwrap()).into_response()
    })
    .await;
    let settings = json!({"enabled": true, "region": "eu"});
    let address = format!("{}/v1/ocr", service.address);
    let (result, saved, counted) = run(&setup_at(settings, &address, "secret"), None).await;
    assert_eq!(result?.classification, "standalone_slip");
    assert_eq!((saved.len(), counted), (0, 1));
    assert_eq!(service.requests(), ["POST /v1/ocr"]);
    let received = service.received.lock().unwrap();
    assert_eq!(received[0].headers["authorization"], "Bearer secret");
    let body: Value = serde_json::from_str(&received[0].body)?;
    assert_eq!(body["model"], MODEL);
    assert_eq!(
        body["document"]["document_url"],
        "data:application/pdf;base64,JVBERi0xLjc="
    );
    Ok(())
}

#[tokio::test]
async fn a_refused_request_is_not_repeated_or_quoted() -> Result<()> {
    let service = Service::start(|_| {
        (
            StatusCode::TOO_MANY_REQUESTS,
            "secret reflected by provider",
        )
            .into_response()
    })
    .await;
    let settings = json!({"enabled": true, "region": "eu", "mistral_template": ["items.quantity"]});
    let (result, ..) = run(&setup_at(settings, &service.address, "secret"), None).await;
    let error = result.unwrap_err().to_string();
    assert!(
        error.contains("429") && !error.contains("secret"),
        "{error}"
    );
    assert_eq!(service.requests().len(), 1);
    let received = service.received.lock().unwrap();
    let body: Value = serde_json::from_str(&received[0].body)?;
    let schema = &body["document_annotation_format"]["json_schema"]["schema"];
    let detailed = &schema["properties"]["invoice_detail"]["properties"];
    assert_eq!(detailed["items"]["items"]["required"], json!(["quantity"]));
    assert!(detailed.get("totals").is_none());
    Ok(())
}

fn azure_result() -> Response {
    Json(json!({"status":"succeeded","analyzeResult":{"pages":[{"pageNumber":1,"lines":[{"content":"Zahlungsanweisung"},{"content":"Betrag: 12,30"}]}]}})).into_response()
}

#[tokio::test]
async fn azure_saves_where_the_result_is_and_continues_there() -> Result<()> {
    let address = Arc::new(Mutex::new(String::new()));
    let (own, asked) = (address.clone(), Arc::new(AtomicUsize::new(0)));
    let service = Service::start(move |request| {
        if request.starts_with("POST") {
            let location = format!("{}{RESULT}new?api-version=2024-11-30", own.lock().unwrap());
            return (StatusCode::ACCEPTED, [("Operation-Location", location)]).into_response();
        }
        if request.contains("/old?") {
            return StatusCode::NOT_FOUND.into_response();
        }
        if asked.fetch_add(1, Ordering::SeqCst) == 0 {
            return Json(json!({"status": "running"})).into_response();
        }
        azure_result()
    })
    .await;
    address.lock().unwrap().clone_from(&service.address);
    let setup = azure(&service.address);
    let operation = format!("{}{RESULT}new?api-version=2024-11-30", service.address);
    let (result, saved, counted) = run(&setup, None).await;
    assert_eq!(result?.classification, "standalone_slip");
    assert_eq!((saved, counted), (vec![operation.clone()], 1));
    let ask = format!("GET {RESULT}new?api-version=2024-11-30");
    let send =
        "POST /documentintelligence/documentModels/prebuilt-layout:analyze?api-version=2024-11-30";
    assert_eq!(service.requests(), [send, &ask, &ask]);
    {
        let received = service.received.lock().unwrap();
        assert!(received
            .iter()
            .all(|received| received.headers["ocp-apim-subscription-key"] == "secret"));
        let body: Value = serde_json::from_str(&received[0].body)?;
        assert_eq!(body, json!({"base64Source": "JVBERi0xLjc="}));
    }
    // After a restart, BillCraft only asks for the result.
    let (result, saved, counted) = run(&setup, Some(&operation)).await;
    assert!(result.is_ok() && saved.is_empty() && counted == 0);
    assert_eq!(service.requests().len(), 4);
    // An expired result is forgotten, but only a retry by a person sends the PDF again.
    let old = operation.replace("/new?", "/old?");
    let (result, saved, counted) = run(&setup, Some(&old)).await;
    assert!(result.unwrap_err().to_string().contains("can cost money"));
    assert_eq!((saved, counted), (vec![String::new()], 0));
    Ok(())
}

#[tokio::test]
async fn the_key_never_follows_a_result_to_another_address() -> Result<()> {
    let service = Service::start(|_| azure_result()).await;
    let setup = azure(&service.address);
    let own = &service.address;
    for address in [
        format!("https://evil.invalid{RESULT}a"),
        format!("{own}/unrelated"),
        format!("{own}{RESULT}"),
        format!("{own}{RESULT}a?api-version=2024-11-30&x=1"),
        format!("{own}{RESULT}../../a"),
        format!("{}{RESULT}a", own.replace("http://", "http://user:pass@")),
    ] {
        let (result, ..) = run(&setup, Some(&address)).await;
        let error = result.unwrap_err().to_string();
        assert!(error.contains("does not match"), "{address}: {error}");
    }
    assert!(service.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn waiting_for_a_result_stops_when_it_is_no_longer_allowed() {
    let service = Service::start(|_| Json(json!({"status": "running"})).into_response()).await;
    let asked = AtomicBool::new(false);
    let error: Result<Analysis> = extract(OcrRequest {
        pdf: PDF,
        pages: 1,
        setup: &azure(&service.address),
        resume: Some(&format!("{}{RESULT}a", service.address)),
        persist: &|_| panic!("the result stays saved"),
        permit: &|| {
            // The first check is the one before anything starts.
            ensure!(!asked.swap(true, Ordering::SeqCst), "turned off");
            Ok(())
        },
        submit: &|_| panic!("nothing to count"),
    })
    .await;
    assert_eq!(error.unwrap_err().to_string(), "turned off");
    assert!(service.requests().is_empty());
}

#[tokio::test]
async fn google_checks_the_processor_before_it_gets_the_document() -> Result<()> {
    let kind = Arc::new(Mutex::new("INVOICE_PROCESSOR"));
    let current = kind.clone();
    let service = Service::start(move |request| {
        if request.starts_with("GET") {
            return Json(json!({"type": *current.lock().unwrap()})).into_response();
        }
        (StatusCode::FORBIDDEN, "token reflected by provider").into_response()
    })
    .await;
    let setup = google(&service.address);
    let (result, _, counted) = run(&setup, None).await;
    assert!(result.unwrap_err().to_string().contains("OCR_PROCESSOR"));
    assert_eq!(counted, 0);
    let processor = "/v1/projects/p-1/locations/eu/processors/abc";
    assert_eq!(service.requests(), [format!("GET {processor}")]);

    *kind.lock().unwrap() = "OCR_PROCESSOR";
    let (result, _, counted) = run(&setup, None).await;
    let error = result.unwrap_err().to_string();
    assert!(error.contains("403") && !error.contains("token"), "{error}");
    assert_eq!(counted, 1);
    let received = service.received.lock().unwrap();
    assert_eq!(received[2].request, format!("POST {processor}:process"));
    assert_eq!(received[2].headers["authorization"], "Bearer token");
    let body: Value = serde_json::from_str(&received[2].body)?;
    assert_eq!(body["rawDocument"]["content"], "JVBERi0xLjc=");
    assert!(body["fieldMask"].as_str().unwrap().contains("pages.lines"));
    Ok(())
}

#[tokio::test]
async fn docling_gets_a_form_and_a_key_only_if_there_is_one() -> Result<()> {
    let service = Service::start(|_| {
        let source = |length: usize| json!([{"page_no": 1, "charspan": [0, length]}]);
        let texts = ["Zahlungsanweisung", "Betrag: 12,30 EUR"]
            .map(|text| json!({"text": text, "prov": source(text.len())}));
        Json(json!({"status": "success", "document": {"json_content": {
            "pages": {"1": {"page_no": 1, "size": {}}}, "texts": texts,
            "body": {"children": [{"$ref": "#/texts/0"}, {"$ref": "#/texts/1"}]}}}}))
        .into_response()
    })
    .await;
    let mut setup = docling(&service.address);
    let stopped = extract(OcrRequest {
        pdf: PDF,
        pages: 1,
        setup: &setup,
        resume: None,
        persist: &|_| panic!("nothing to save"),
        permit: &|| Ok(()),
        submit: &|_| bail!("monthly limit reached"),
    });
    assert_eq!(
        stopped.await.unwrap_err().to_string(),
        "monthly limit reached"
    );
    assert!(service.requests().is_empty());

    let (result, _, counted) = run(&setup, None).await;
    let result = result?;
    assert_eq!(result.classification, "standalone_slip");
    assert_eq!(result.model, "docling:test:");
    assert_eq!(counted, 1);
    {
        let received = service.received.lock().unwrap();
        assert_eq!(received[0].request, "POST /v1/convert/file");
        for part in [
            "name=\"files\"; filename=\"document.pdf\"",
            "%PDF-1.7",
            "name=\"to_formats\"",
            "name=\"pipeline\"",
            "name=\"do_ocr\"",
            "placeholder",
        ] {
            assert!(received[0].body.contains(part), "missing {part}");
        }
        assert!(!received[0].headers.contains_key("x-api-key"));
        assert!(!received[0].headers.contains_key("authorization"));
    }
    setup.saved_key = SavedKey::Usable("secret".into());
    run(&setup, None).await.0?;
    assert_eq!(
        service.received.lock().unwrap()[1].headers["x-api-key"],
        "secret"
    );
    // The variable needs a companion that names the server its key is for.
    setup.saved_key = SavedKey::None;
    setup.settings.key_env = "BC_DOCLING_WITHOUT_ORIGIN".into();
    assert!(run(&setup, None).await.0.is_err());
    // Another address than the approved one gets nothing.
    let mut moved = docling(&service.address);
    moved.settings.approved_address = "http://localhost:1".into();
    let error = run(&moved, None).await.0.unwrap_err().to_string();
    assert!(error.contains("Approve it"), "{error}");
    assert_eq!(service.requests().len(), 2);
    assert_eq!(moved.settings.plugin, DOCLING);
    Ok(())
}
