//! The people who may sign in, and their own accounts.
use super::access::Caller;
use super::*;
use crate::people::Input;

fn refused(error: anyhow::Error) -> (StatusCode, Json<Value>) {
    if error.is::<rusqlite::Error>() {
        eprintln!("Could not change who has access: {error:#}");
        return access::storage_unavailable();
    }
    bad(error)
}

/// Hashing a password takes a while and must not block other requests.
async fn blocking<T: Send + 'static>(
    action: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> Result<T, (StatusCode, Json<Value>)> {
    tokio::task::spawn_blocking(action)
        .await
        .unwrap_or_else(|error| Err(error.into()))
        .map_err(refused)
}

pub(super) async fn list(State(web): S, headers: HeaderMap) -> ApiResult {
    credential_admin(&web, &headers, false)?;
    let people = web.app.store.people().map_err(refused)?;
    Ok(Json(json!({
        "people": people,
        // Without it, the last administrator has to stay.
        "server_password": web.password.is_some(),
    })))
}

pub(super) async fn add(State(web): S, headers: HeaderMap, Json(input): Json<Input>) -> ApiResult {
    credential_admin(&web, &headers, true)?;
    let password = web.password.is_some();
    let person = blocking(move || web.app.store.save_person(None, &input, password)).await?;
    Ok(Json(json!(person)))
}

pub(super) async fn edit(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<Input>,
) -> ApiResult {
    credential_admin(&web, &headers, true)?;
    let password = web.password.is_some();
    let new_password = input.password.is_some();
    let saving = web.clone();
    let person = blocking(move || {
        let store = &saving.app.store;
        store.save_person(Some(&id), &input, password)
    })
    .await?;
    if new_password {
        sign_out(&web, &person.id, session_cookie(&headers).as_deref());
    }
    Ok(Json(json!(person)))
}

pub(super) async fn remove(State(web): S, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    credential_admin(&web, &headers, true)?;
    let password = web.password.is_some();
    if !web
        .app
        .store
        .remove_person(&id, password)
        .map_err(refused)?
    {
        return Err(err(
            StatusCode::NOT_FOUND,
            "This person no longer has access",
        ));
    }
    sign_out(&web, &id, None);
    ok()
}

#[derive(Deserialize)]
pub(super) struct PasswordChange {
    current: String,
    new: String,
}

/// A person changes their own password. Their other devices have to sign in again.
pub(super) async fn change_password(
    State(web): S,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    Json(change): Json<PasswordChange>,
) -> ApiResult {
    let Caller::Person(person) = caller else {
        return Err(bad(
            "The server password can only be changed where BillCraft is set up",
        ));
    };
    let id = person.id.clone();
    let store = web.app.store.clone();
    let _slot = web.password_checks.acquire().await.map_err(storage)?;
    let changed =
        blocking(move || store.change_password(&id, &change.current, &change.new)).await?;
    if !changed {
        tokio::time::sleep(WRONG_PASSWORD_DELAY).await;
        return Err(err(StatusCode::FORBIDDEN, "The current password is wrong"));
    }
    sign_out(&web, &person.id, session_cookie(&headers).as_deref());
    ok()
}

fn storage(error: impl std::fmt::Display) -> (StatusCode, Json<Value>) {
    err(StatusCode::INTERNAL_SERVER_ERROR, error)
}

/// Ends the person's sessions, except the one to keep.
fn sign_out(web: &Web, person: &str, keep: Option<&str>) {
    web.sessions.lock().unwrap().retain(|token, session| {
        session.person.as_deref() != Some(person) || keep == Some(token.as_str())
    });
}
