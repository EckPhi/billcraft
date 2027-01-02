use super::*;
use axum::{
    extract::State,
    http::Uri,
    response::{Html, IntoResponse},
    routing::get,
    Router,
};
use std::sync::{Arc, Mutex};

type HttpState = (Arc<Mutex<Value>>, Arc<Mutex<Vec<String>>>);

struct Fixture {
    url: String,
    definition: Arc<Mutex<Value>>,
    requests: Arc<Mutex<Vec<String>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn fixture() -> Fixture {
    let definition = Arc::new(Mutex::new(crate::plugin::example_plugin()));
    definition.lock().unwrap()["version"] = json!("1");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new().fallback(get(|State((definition, requests)): State<HttpState>, uri: Uri| async move {
        requests.lock().unwrap().push(uri.path().to_owned());
        match uri.path() {
            "/plugins/" => Html(r#"<!doctype html><title>Index of /plugins/</title>
                <a href="../">Parent</a><a href="../outside.json">Outside</a>
                <a href="nested/other.json">Nested</a><a href="https://outside.example/evil.json">External</a>
                <a href="plugin.json">Plugin</a><A HREF='/plugins/plugin.json'>Duplicate</A>
                <a href=spaces%20%26%20name.json>Spaces</a><a href="spaces%20&amp;%20name.json">Entity duplicate</a>
                <a href="broken.json">Invalid JSON</a><a href="plugin.json?download=1">Query</a>
                <a href="%2e%2e/outside.json">Traversal</a><a href="nested%2fother.json">Encoded slash</a>
                <a href="README.md">Docs</a><!-- <a href="comment.json"> -->
                <script>const text = '<a href="script.json">';</script>
                "#).into_response(),
            "/plugins/plugin.json" | "/plugins/spaces%20&%20name.json" | "/plugins/spaces%20%26%20name.json" => axum::Json(definition.lock().unwrap().clone()).into_response(),
            "/plugins/broken.json" => "not JSON".into_response(),
            "/empty/" => Html("<title>Empty directory</title><a href='../'>Parent</a>").into_response(),
            _ => axum::http::StatusCode::NOT_FOUND.into_response(),
        }
    })).with_state((definition.clone(), requests.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Fixture {
        url,
        definition,
        requests,
        task,
    }
}

#[tokio::test]
async fn http_directory_plugins_can_be_listed_installed_and_updated() -> Result<()> {
    let server = fixture().await;
    let data = tempfile::tempdir()?;
    let store = Store::open(data.path())?;
    let source = add_source(
        &store,
        SourceInput {
            name: "HTTP directory".into(),
            source_type: "http".into(),
            location: format!("{}/plugins", server.url),
        },
    )?;
    assert_eq!(source.location, format!("{}/plugins/", server.url));
    let files = catalog(&store, &source.id).await?;
    assert_eq!(
        files.iter().map(|f| f.file.as_str()).collect::<Vec<_>>(),
        vec!["broken.json", "plugin.json", "spaces & name.json"]
    );
    assert!(files[0]
        .incompatibility
        .as_ref()
        .unwrap()
        .contains("Invalid plugin JSON"));
    assert!(files[1].incompatibility.is_none());
    assert!(files[2].incompatibility.is_none());
    assert_eq!(
        files[1].location,
        format!("{}/plugins/plugin.json", server.url)
    );
    let installed = install(&store, &source.id, "spaces & name.json").await?;
    assert_eq!(installed.version, "1");
    assert_eq!(installed.source_category, source.id);
    server.definition.lock().unwrap()["version"] = json!("2");
    let checked = check(&store, &store.org("").id, &installed.id, None, None).await?;
    assert_eq!(checked.latest_version.as_deref(), Some("2"));
    assert_eq!(checked.definition["version"], "1");
    let preview = preview(&store, &installed.id, true).await?;
    assert_eq!(preview.version, "2");
    let updated = check(
        &store,
        &store.org("").id,
        &installed.id,
        Some("2"),
        Some(&preview.token),
    )
    .await?;
    assert_eq!(updated.id, installed.id);
    assert_eq!(updated.definition["version"], "2");
    let requests = server.requests.lock().unwrap();
    assert!(
        requests.iter().all(|p| p.starts_with("/plugins/")
            && !p.contains("outside")
            && !p.contains("script")
            && !p.contains("nested")),
        "{requests:?}"
    );
    Ok(())
}

#[tokio::test]
async fn http_empty_directories_and_failed_requests_are_distinct() -> Result<()> {
    let server = fixture().await;
    let data = tempfile::tempdir()?;
    let store = Store::open(data.path())?;
    for (name, path) in [("Empty", "empty"), ("Missing", "missing")] {
        let source = add_source(
            &store,
            SourceInput {
                name: name.into(),
                source_type: "http".into(),
                location: format!("{}/{path}/", server.url),
            },
        )?;
        let result = catalog(&store, &source.id).await;
        if path == "empty" {
            assert!(result?.is_empty());
        } else {
            assert!(format!("{:#}", result.err().unwrap()).contains("404"));
        }
    }
    Ok(())
}

#[test]
fn http_sources_validate_scheme_and_normalize_directory_urls() -> Result<()> {
    let data = tempfile::tempdir()?;
    let store = Store::open(data.path())?;
    let source = add_source(
        &store,
        SourceInput {
            name: "Secure".into(),
            source_type: "http".into(),
            location: "https://example.com/plugins".into(),
        },
    )?;
    assert_eq!(source.location, "https://example.com/plugins/");
    for location in [
        "ftp://example.com/plugins/",
        "https://user:secret@example.com/plugins/",
        "https://example.com/plugins/?token=secret",
        "https://example.com/plugins/#fragment",
    ] {
        assert!(add_source(
            &store,
            SourceInput {
                name: "Invalid".into(),
                source_type: "http".into(),
                location: location.into()
            }
        )
        .is_err());
    }
    Ok(())
}
