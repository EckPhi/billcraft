use super::*;
use axum::http::{Method, Request};
use tower::ServiceExt;

async fn call(
    router: &Router,
    method: Method,
    path: &str,
    body: Value,
) -> anyhow::Result<(StatusCode, Value)> {
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))?,
        )
        .await?;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await?;
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

#[tokio::test]
async fn custom_sources_can_be_listed_edited_and_removed() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let (app, _) = App::new(store.clone(), true);
    let router = router_with_credentials(app, None, None);
    let (status, added) = call(
        &router,
        Method::POST,
        "/api/plugin-sources",
        json!({"name": "Custom", "source_type": "git", "location": "https://example.com/plugins.git"}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let path = format!("/api/plugin-sources/{}", added["id"].as_str().unwrap());
    let changed = json!({"name": "Renamed", "source_type": "git", "location": "https://example.com/updated.git"});
    let (status, updated) = call(&router, Method::PATCH, &path, changed.clone()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["id"], added["id"]);
    assert_eq!(updated["location"], changed["location"]);
    let (_, listed) = call(&router, Method::GET, "/api/plugin-sources", Value::Null).await?;
    assert_eq!(listed.as_array().unwrap().len(), 2);
    assert_eq!(listed[1], updated);
    drop(router);
    drop(store);
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let (app, _) = App::new(store, true);
    let router = router_with_credentials(app, None, None);
    let (_, listed) = call(&router, Method::GET, "/api/plugin-sources", Value::Null).await?;
    assert_eq!(listed[1], updated, "source edits must survive a restart");
    assert_eq!(
        call(&router, Method::DELETE, &path, Value::Null).await?.0,
        StatusCode::OK
    );
    let (_, listed) = call(&router, Method::GET, "/api/plugin-sources", Value::Null).await?;
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["id"], "official");
    Ok(())
}

#[tokio::test]
async fn invalid_source_edits_leave_the_saved_source_unchanged() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Arc::new(crate::store::Store::open(directory.path())?);
    let (app, _) = App::new(store, true);
    let router = router_with_credentials(app, None, None);
    let (_, added) = call(
        &router, Method::POST, "/api/plugin-sources",
        json!({"name": "Custom", "source_type": "git", "location": "https://example.com/plugins.git"}),
    ).await?;
    let path = format!("/api/plugin-sources/{}", added["id"].as_str().unwrap());
    for (name, location) in [
        ("", "https://example.com/new.git"),
        ("Official", "https://example.com/new.git"),
        ("Custom", "http://example.com/new.git"),
        ("Custom", "https://user:secret@example.com/new.git"),
        ("Custom", "https://github.com/invoiceradar/plugins.git"),
    ] {
        assert_eq!(
            call(
                &router,
                Method::PATCH,
                &path,
                json!({"name": name, "source_type": "git", "location": location})
            )
            .await?
            .0,
            StatusCode::BAD_REQUEST
        );
    }
    let (_, listed) = call(&router, Method::GET, "/api/plugin-sources", Value::Null).await?;
    assert_eq!(listed[1], added);
    assert_eq!(
        call(
            &router,
            Method::PATCH,
            "/api/plugin-sources/official",
            added.clone()
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        call(
            &router,
            Method::DELETE,
            "/api/plugin-sources/official",
            Value::Null
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    Ok(())
}
