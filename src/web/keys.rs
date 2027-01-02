//! The keys with which programs work in the name of a person, and what each key may do.
use super::access::Caller;
use super::*;
use crate::api_auth::{manages_settings, KeyInput, Secret};
use axum::http::Method;

pub(super) fn not_permitted() -> (StatusCode, Json<Value>) {
    err(
        StatusCode::FORBIDDEN,
        "Credential does not permit this operation",
    )
}

fn unavailable(error: anyhow::Error) -> (StatusCode, Json<Value>) {
    eprintln!("Could not read the keys of programs: {error:#}");
    err(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Credential storage unavailable",
    )
}

/// The person behind the key of a request. It is not a `Caller`, because handlers take one for
/// somebody who signed in.
#[derive(Clone)]
pub(super) struct Owner(pub Person);

/// Lets the request of a program through if its key, the person behind the key and the server
/// permit it. After this, `X-Org` and the key name the organization of the request.
pub(super) fn admit(
    web: &Web,
    mut key: Credential,
    req: &mut Request,
) -> Result<(), (StatusCode, Json<Value>)> {
    let (method, path) = (req.method(), req.uri().path());
    let scopes = bearer_scopes(method, path);
    // Reading the rules was part of the read scope before it got a scope of its own.
    let earlier = key.owner.is_none() && *method == Method::GET && path == "/api/tagging-rules";
    let permitted =
        |key: &Credential| scopes.iter().any(|scope| key.has(scope)) || earlier && key.has("read");
    if !permitted(&key) {
        return Err(not_permitted());
    }
    let settings = web.app.store.read(|s| s.settings.programs_manage_settings);
    if !settings {
        key.scopes.retain(|scope| !manages_settings(scope));
        if !permitted(&key) {
            return Err(err(
                StatusCode::FORBIDDEN,
                "Programs may not manage settings on this server. An administrator can allow it under Settings, Server",
            ));
        }
    }
    let owner = owner(web, &key)?;
    if let Some(owner) = &owner {
        key.scopes
            .retain(|scope| crate::api_auth::permits(owner, scope));
        if !access::permits(owner, method, path) || !permitted(&key) {
            return Err(err(
                StatusCode::FORBIDDEN,
                "The role of the person who owns this key does not permit this",
            ));
        }
    }
    let chosen = req.headers().get("x-org").filter(|org| !org.is_empty());
    let chosen = chosen.map(|org| org.to_str().unwrap_or_default().to_owned());
    let other_organization = || {
        err(
            StatusCode::FORBIDDEN,
            "Credential does not permit this organization",
        )
    };
    if key.all_organizations {
        key.org_id = chosen.ok_or_else(|| {
            bad("This key works in several organizations. Name one in the X-Org header")
        })?;
    } else if chosen.is_some_and(|chosen| chosen != key.org_id) {
        return Err(other_organization());
    }
    if owner.as_ref().is_some_and(|owner| !owner.sees(&key.org_id)) {
        return Err(other_organization());
    }
    let Ok(org) = key.org_id.parse() else {
        return Err(err(StatusCode::UNAUTHORIZED, "Invalid organization"));
    };
    web.app.store.key_used(&key.id).map_err(unavailable)?;
    req.headers_mut().insert("x-org", org);
    req.extensions_mut().insert(key);
    if let Some(owner) = owner {
        req.extensions_mut().insert(Owner(owner));
    }
    Ok(())
}

/// The person behind a key, read again for every request, so that a change of the rights counts at
/// once. None for a key from before keys belonged to people.
fn owner(web: &Web, key: &Credential) -> Result<Option<Person>, (StatusCode, Json<Value>)> {
    let Some(id) = &key.owner else {
        return Ok(None);
    };
    let store = &web.app.store;
    let Some(person) = store.person(id).map_err(unavailable)? else {
        return Err(err(StatusCode::UNAUTHORIZED, "Invalid credential"));
    };
    // An administrator without a second step can do nothing in the web interface either.
    if person.role == Role::Admin && !store.is_secured_administrator(id).map_err(unavailable)? {
        return Err(err(
            StatusCode::FORBIDDEN,
            "The person who owns this key has to set up a passkey or codes first",
        ));
    }
    Ok(Some(person))
}

fn person(caller: Caller) -> Result<Person, (StatusCode, Json<Value>)> {
    match caller {
        Caller::Person(person) => Ok(person),
        _ => Err(bad(
            "Keys belong to people. Give yourself a sign-in under Settings, People first",
        )),
    }
}

fn file(secret: Option<Secret>) -> Response {
    let secret = secret.map(|secret| secret.expose().to_owned());
    (
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"billcraft-token.txt\"",
            ),
            (header::CACHE_CONTROL, "no-store"),
        ],
        secret.unwrap_or_default(),
    )
        .into_response()
}

/// The keys of the person who asks.
pub(super) async fn own(State(web): S, Extension(caller): Extension<Caller>) -> ApiResult {
    let person = person(caller)?;
    let mut keys = web.app.store.api_credentials().map_err(unavailable)?;
    keys.retain(|key| key.revoked_at.is_none() && key.owner.as_ref() == Some(&person.id));
    Ok(Json(json!(keys)))
}

/// The secret of the new key, which nobody can read again.
pub(super) async fn create(
    State(web): S,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    Json(input): Json<KeyInput>,
) -> Result<Response, (StatusCode, Json<Value>)> {
    from_this_site(&headers)?;
    let person = person(caller)?;
    let saved = web.app.store.save_key(&person, None, &input);
    let (_, secret) = saved.map_err(people::refused)?;
    Ok(file(secret))
}

pub(super) async fn change(
    State(web): S,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<KeyInput>,
) -> ApiResult {
    from_this_site(&headers)?;
    let person = person(caller)?;
    let saved = web.app.store.save_key(&person, Some(&id), &input);
    let (key, _) = saved.map_err(people::refused)?;
    Ok(Json(json!(key)))
}

pub(super) async fn revoke(
    State(web): S,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    from_this_site(&headers)?;
    let person = person(caller)?;
    revoked(web.app.store.revoke_api_credential(&id, Some(&person.id)))
}

fn revoked(result: anyhow::Result<bool>) -> ApiResult {
    match result.map_err(unavailable)? {
        true => ok(),
        false => Err(err(StatusCode::NOT_FOUND, "Credential not found")),
    }
}

/// All keys with the names of their owners, for administrators.
pub(super) async fn everyone(State(web): S, headers: HeaderMap) -> ApiResult {
    credential_admin(&web, &headers, false)?;
    let keys = web.app.store.api_credentials().map_err(unavailable)?;
    let people = web.app.store.people().map_err(unavailable)?;
    let keys = keys.into_iter().map(|key| {
        let owner = people.iter().find(|p| Some(&p.id) == key.owner.as_ref());
        let name = owner.map(|owner| owner.name.clone());
        let mut key = json!(key);
        key["owner_name"] = json!(name);
        key
    });
    Ok(Json(keys.collect()))
}

/// For scripts that set up a server. The key belongs to the administrator who signed in.
pub(super) async fn create_as_administrator(
    state: S,
    caller: Extension<Caller>,
    headers: HeaderMap,
    input: Json<KeyInput>,
) -> Result<Response, (StatusCode, Json<Value>)> {
    credential_admin(&state.0, &headers, true)?;
    create(state, caller, headers, input).await
}

pub(super) async fn revoke_any(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    credential_admin(&web, &headers, true)?;
    revoked(web.app.store.revoke_api_credential(&id, None))
}
