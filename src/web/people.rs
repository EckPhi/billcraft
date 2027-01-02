//! The people who may sign in, and their own accounts.
use super::access::Caller;
use super::*;
use crate::people::Input;

pub(super) fn refused(error: anyhow::Error) -> (StatusCode, Json<Value>) {
    if error.is::<rusqlite::Error>() {
        eprintln!("Could not change who has access: {error:#}");
        return access::storage_unavailable();
    }
    bad(error)
}

/// Hashing a password takes a while and must not block other requests.
pub(super) async fn blocking<T: Send + 'static>(
    action: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> Result<T, (StatusCode, Json<Value>)> {
    tokio::task::spawn_blocking(action)
        .await
        .unwrap_or_else(|error| Err(error.into()))
        .map_err(refused)
}

pub(super) async fn list(State(web): S, headers: HeaderMap) -> ApiResult {
    credential_admin(&web, &headers, false)?;
    let mut people = json!(web.app.store.people().map_err(refused)?);
    let devices = web.app.store.device_counts().map_err(refused)?;
    for person in people.as_array_mut().into_iter().flatten() {
        let found = devices.get(person["id"].as_str().unwrap_or_default());
        let (passkeys, codes) = found.copied().unwrap_or_default();
        person["passkeys"] = json!(passkeys);
        person["codes"] = json!(codes);
    }
    Ok(Json(json!({
        "people": people,
        // Without it, the last administrator has to stay.
        "server_password": web.password.is_some(),
        "server_password_works": access::server_password_works(&web).map_err(refused)?,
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
    let saving = web.clone();
    let person = blocking(move || {
        let store = &saving.app.store;
        store.save_person(Some(&id), &input, password)
    })
    .await?;
    stay_signed_in(&web, &headers, &person.id, &person.stamp);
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
        return Err(bad("Without a sign-in, there is no password to change"));
    };
    crate::people::check_new_password(&change.new).map_err(bad)?;
    web.slowdown.own.start(&person.id)?;
    let id = person.id.clone();
    let store = web.app.store.clone();
    let slot = web.password_checks.acquire().await.map_err(storage)?;
    let stamp = blocking(move || store.change_password(&id, &change.current, &change.new)).await?;
    drop(slot);
    let Some(stamp) = stamp else {
        tokio::time::sleep(WRONG_PASSWORD_DELAY).await;
        return Err(err(StatusCode::FORBIDDEN, "The current password is wrong"));
    };
    web.slowdown.own.succeeded(&person.id);
    stay_signed_in(&web, &headers, &person.id, &stamp);
    ok()
}

#[derive(Deserialize)]
pub(super) struct Language {
    language: String,
}

/// A person chooses the language in which they see BillCraft, on all their devices.
pub(super) async fn choose_language(
    State(web): S,
    Extension(caller): Extension<Caller>,
    Json(choice): Json<Language>,
) -> ApiResult {
    // Without a sign-in, only the browser remembers it.
    if let Caller::Person(person) = caller {
        let store = &web.app.store;
        store
            .choose_language(&person.id, &choice.language)
            .map_err(refused)?;
    }
    ok()
}

#[derive(Deserialize)]
pub(super) struct Guide {
    version: String,
}

/// A person has seen or refused the guide up to this version, on all their devices.
pub(super) async fn saw_guide(
    State(web): S,
    Extension(caller): Extension<Caller>,
    Json(seen): Json<Guide>,
) -> ApiResult {
    // Without a sign-in, only the browser remembers it.
    if let Caller::Person(person) = caller {
        let store = &web.app.store;
        store
            .saw_guide(&person.id, &seen.version)
            .map_err(refused)?;
    }
    ok()
}

pub(super) fn storage(error: impl std::fmt::Display) -> (StatusCode, Json<Value>) {
    err(StatusCode::INTERNAL_SERVER_ERROR, error)
}

#[derive(Deserialize)]
pub(super) struct Administrator {
    name: String,
    password: String,
}

/// Someone who entered the server password creates their own sign-in and goes on with it.
pub(super) async fn create_administrator(
    State(web): S,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    Json(body): Json<Administrator>,
) -> ApiResult {
    if !matches!(caller, Caller::Setup) {
        return Err(bad("Add people under Settings, People"));
    }
    let input = Input {
        name: body.name,
        role: Role::Admin,
        all_organizations: true,
        organizations: vec![],
        rights: vec![],
        password: Some(body.password),
    };
    let (store, rescue) = (web.app.store.clone(), web.password_rescue);
    let person = blocking(move || store.create_administrator(&input, rescue)).await?;
    let mut sessions = web.sessions.lock().unwrap();
    if let Some(session) = session_cookie(&headers).and_then(|token| sessions.get_mut(&token)) {
        session.person = Some((person.id, person.stamp));
    }
    ok()
}

/// The person just proved that they have a passkey or codes.
pub(super) fn second_step_done(web: &Web, headers: &HeaderMap, person: &str) {
    let mut sessions = web.sessions.lock().unwrap();
    let session = session_cookie(headers).and_then(|token| sessions.get_mut(&token));
    if let Some(session) = session {
        session.second_step |= session.person.as_ref().is_some_and(|(id, _)| id == person);
    }
}

/// Whether this browser signed in with more than the password.
pub(super) fn second_step_used(web: &Web, headers: &HeaderMap) -> bool {
    let sessions = web.sessions.lock().unwrap();
    let session = session_cookie(headers).and_then(|token| sessions.get(&token));
    session.is_some_and(|session| session.second_step)
}

/// After a new password, the person's other sessions end by themselves. The one that made the
/// change goes on.
pub(super) fn stay_signed_in(web: &Web, headers: &HeaderMap, person: &str, stamp: &str) {
    let mut sessions = web.sessions.lock().unwrap();
    let session = session_cookie(headers).and_then(|token| sessions.get_mut(&token));
    if let Some((id, old)) = session.and_then(|session| session.person.as_mut()) {
        if id == person {
            *old = stamp.into();
        }
    }
}
