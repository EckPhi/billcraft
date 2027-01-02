//! Sign-in with a passkey, and the passkeys and codes of a person's own account.
use super::access::Caller;
use super::people::{
    blocking, refused, second_step_done, second_step_used, stay_signed_in, storage,
};
use super::*;
use crate::people::Person;
use passkey_auth::{
    Attachment, AuthenticationResponse, AuthenticationState, RegistrationResponse,
    RegistrationState, Webauthn,
};

/// How long someone can take to confirm on their device.
const CEREMONY_SECONDS: u64 = 300;
/// Anyone can start a sign-in, so there is room for many.
const MAX_CEREMONIES: usize = 20_000;

/// A request to a device that still waits for its answer.
pub(super) struct Ceremony {
    since: Instant,
    /// The address in the browser, for example https://billcraft.example.com. A passkey belongs
    /// to one, and the device signs it.
    origin: String,
    kind: Kind,
}

enum Kind {
    SignIn(AuthenticationState),
    Add {
        person: Person,
        state: RegistrationState,
    },
}

fn begin(web: &Web, origin: String, kind: Kind) -> String {
    // Strangers cannot push out what signed-in people started.
    let mut open = match kind {
        Kind::SignIn(_) => web.sign_in_ceremonies.lock().unwrap(),
        Kind::Add { .. } => web.add_ceremonies.lock().unwrap(),
    };
    open.retain(|_, old| old.since.elapsed().as_secs() < CEREMONY_SECONDS);
    if open.len() >= MAX_CEREMONIES {
        let oldest = open.iter().min_by_key(|(_, old)| old.since);
        if let Some(oldest) = oldest.map(|(id, _)| id.clone()) {
            open.remove(&oldest);
        }
    }
    let id = format!("{}{}", new_id(), new_id());
    let since = Instant::now();
    open.insert(
        id.clone(),
        Ceremony {
            since,
            origin,
            kind,
        },
    );
    id
}

/// Each request to a device counts for one answer.
fn finish(ceremonies: &Mutex<HashMap<String, Ceremony>>, id: &str) -> Option<Ceremony> {
    let found = ceremonies.lock().unwrap().remove(id);
    found.filter(|found| found.since.elapsed().as_secs() < CEREMONY_SECONDS)
}

/// The address in the browser. A wrong one gains nothing: a passkey is saved with the address
/// where it was added, and only signs for that one.
fn origin(headers: &HeaderMap) -> Result<String, (StatusCode, Json<Value>)> {
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    let origin = origin.filter(|origin| domain(origin).is_some());
    origin.map(Into::into).ok_or_else(|| {
        bad("Passkeys need an address with HTTPS and a name, such as https://billcraft.example.com")
    })
}

fn domain(origin: &str) -> Option<String> {
    let url = reqwest::Url::parse(origin).ok()?;
    let host = url.domain()?;
    (url.scheme() == "https" || host == "localhost").then(|| host.into())
}

fn webauthn(origin: &str) -> Webauthn {
    let domain = domain(origin).unwrap_or_default();
    Webauthn::new(&domain, "BillCraft", origin)
        // The device asks for a fingerprint, face or PIN, so a passkey needs no password.
        .require_user_verification(true)
        .authenticator_attachment(Attachment::Any)
        .strict_base64(true)
}

pub(super) async fn sign_in_start(State(web): S, headers: HeaderMap) -> ApiResult {
    let origin = origin(&headers)?;
    let (challenge, state) = webauthn(&origin).start_authentication(&[]);
    let id = begin(&web, origin, Kind::SignIn(state));
    Ok(Json(json!({"id": id, "options": challenge})))
}

#[derive(Deserialize)]
pub(super) struct SignInAnswer {
    id: String,
    answer: AuthenticationResponse,
    #[serde(flatten)]
    browser: Browser,
}

pub(super) async fn sign_in(
    State(web): S,
    headers: HeaderMap,
    Json(body): Json<SignInAnswer>,
) -> Response {
    match passkey_person(&web, &body) {
        Ok(Some(person)) => {
            let person = Some((person.id, person.stamp));
            signed_in(&web, &headers, &body.browser, person, true)
        }
        Ok(None) => wrong_password("This passkey does not sign in here").await,
        Err(error) => {
            eprintln!("Could not check a passkey: {error:#}");
            access::storage_unavailable().into_response()
        }
    }
}

fn passkey_person(web: &Web, body: &SignInAnswer) -> anyhow::Result<Option<Person>> {
    let Some(Ceremony {
        origin,
        kind: Kind::SignIn(state),
        ..
    }) = finish(&web.sign_in_ceremonies, &body.id)
    else {
        return Ok(None);
    };
    let store = &web.app.store;
    let Some(saved) = store.passkey(&body.answer.id)? else {
        return Ok(None);
    };
    let person = data_encoding::BASE64URL_NOPAD.encode(saved.person.as_bytes());
    if saved.origin != origin || body.answer.user_handle.as_ref() != Some(&person) {
        return Ok(None);
    }
    match webauthn(&origin).finish_authentication(&state, &body.answer, &saved.credential) {
        Ok(used) => store.passkey_used(saved, &used),
        Err(error) => {
            eprintln!("Refused a passkey: {error}");
            Ok(None)
        }
    }
}

fn own(caller: Caller) -> Result<Person, (StatusCode, Json<Value>)> {
    match caller {
        Caller::Person(person) | Caller::Unsecured(person) => Ok(person),
        _ => Err(bad("Without a sign-in, there are no passkeys or codes")),
    }
}

pub(super) async fn list(State(web): S, Extension(caller): Extension<Caller>) -> ApiResult {
    let person = own(caller)?;
    Ok(Json(json!(web
        .app
        .store
        .devices(&person.id)
        .map_err(refused)?)))
}

/// Someone who finds an open browser must not be able to add their own way in.
async fn confirm(
    web: &Web,
    person: &Person,
    password: String,
) -> Result<(), (StatusCode, Json<Value>)> {
    web.slowdown.own.start(&person.id)?;
    let slot = web.password_checks.acquire().await.map_err(storage)?;
    let (store, id) = (web.app.store.clone(), person.id.clone());
    let right = blocking(move || store.is_password(&id, &password)).await?;
    drop(slot);
    if right {
        web.slowdown.own.succeeded(&person.id);
        return Ok(());
    }
    tokio::time::sleep(WRONG_PASSWORD_DELAY).await;
    Err(err(StatusCode::FORBIDDEN, "The password is wrong"))
}

#[derive(Deserialize)]
pub(super) struct Confirmed {
    password: String,
}

pub(super) async fn add_start(
    State(web): S,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    Json(body): Json<Confirmed>,
) -> ApiResult {
    let person = own(caller)?;
    let origin = origin(&headers)?;
    confirm(&web, &person, body.password).await?;
    let devices = web.app.store.devices(&person.id).map_err(refused)?;
    let same = devices.passkeys.iter().filter(|key| key.origin == origin);
    let existing: Vec<_> = same
        .filter_map(|key| passkey_auth::CredentialId::from_b64url(&key.id).ok())
        .collect();
    let (challenge, state) = webauthn(&origin).start_registration(
        person.id.as_bytes(),
        &person.name,
        &person.name,
        &existing,
    );
    let mut options = json!(challenge);
    // Without it, a security key would not know the person at the sign-in.
    options["authenticatorSelection"]["residentKey"] = json!("required");
    options["authenticatorSelection"]["requireResidentKey"] = json!(true);
    let kind = Kind::Add { person, state };
    let id = begin(&web, origin, kind);
    Ok(Json(json!({"id": id, "options": options})))
}

#[derive(Deserialize)]
pub(super) struct AddAnswer {
    id: String,
    name: String,
    answer: RegistrationResponse,
}

pub(super) async fn add(
    State(web): S,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    Json(body): Json<AddAnswer>,
) -> ApiResult {
    let first = !second_step_used(&web, &headers);
    let caller = own(caller)?;
    let open = finish(&web.add_ceremonies, &body.id);
    let Some(Ceremony {
        origin,
        kind: Kind::Add { person, state },
        ..
    }) = open
        .filter(|open| matches!(&open.kind, Kind::Add { person, .. } if person.id == caller.id))
    else {
        return Err(bad("That took too long. Try again"));
    };
    let checked = webauthn(&origin).finish_registration(&state, &body.answer);
    let credential = checked.map_err(|error| {
        eprintln!("Refused a new passkey: {error}");
        bad("BillCraft cannot use this passkey. Try another device")
    })?;
    let store = &web.app.store;
    store
        .add_passkey(&person, first, &body.name, &origin, &credential)
        .map_err(refused)?;
    second_step_done(&web, &headers, &person.id);
    Ok(Json(json!(store.devices(&person.id).map_err(refused)?)))
}

pub(super) async fn remove(
    State(web): S,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<Confirmed>,
) -> ApiResult {
    let person = own(caller)?;
    confirm(&web, &person, body.password).await?;
    let removed = web.app.store.remove_passkey(&person.id, &id);
    let Some(stamp) = removed.map_err(refused)? else {
        return Err(err(
            StatusCode::NOT_FOUND,
            "This passkey is already removed",
        ));
    };
    stay_signed_in(&web, &headers, &person.id, &stamp);
    ok()
}

/// A secret for the authenticator app, also as a QR code. It counts once a code confirms it.
pub(super) async fn codes_start(Extension(caller): Extension<Caller>) -> ApiResult {
    let person = own(caller)?;
    let secret = crate::people::devices::new_secret().map_err(refused)?;
    let mut uri = reqwest::Url::parse("otpauth://totp/").map_err(storage)?;
    uri.set_path(&format!("BillCraft:{}", person.name));
    uri.query_pairs_mut()
        .append_pair("secret", &secret)
        .append_pair("issuer", "BillCraft");
    let svg = zxingcpp::create(zxingcpp::BarcodeFormat::QRCode)
        .from_str(uri.as_str())
        .and_then(|code| code.to_svg())
        .map_err(storage)?;
    let image = data_encoding::BASE64.encode(svg.as_bytes());
    Ok(Json(json!({
        "secret": secret,
        "uri": uri.as_str(),
        "image": format!("data:image/svg+xml;base64,{image}"),
    })))
}

#[derive(Deserialize)]
pub(super) struct UseCodes {
    password: String,
    secret: String,
    code: String,
}

pub(super) async fn use_codes(
    State(web): S,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    Json(body): Json<UseCodes>,
) -> ApiResult {
    let first = !second_step_used(&web, &headers);
    let person = own(caller)?;
    confirm(&web, &person, body.password).await?;
    let store = &web.app.store;
    let used = store.use_codes(&person, first, &body.secret, &body.code);
    let Some((codes, stamp)) = used.map_err(refused)? else {
        return Err(bad(
            "This code does not fit. Enter the one that the app shows now",
        ));
    };
    stay_signed_in(&web, &headers, &person.id, &stamp);
    second_step_done(&web, &headers, &person.id);
    Ok(Json(json!({"recovery_codes": codes})))
}

pub(super) async fn recovery_codes(
    State(web): S,
    Extension(caller): Extension<Caller>,
    Json(body): Json<Confirmed>,
) -> ApiResult {
    let person = own(caller)?;
    confirm(&web, &person, body.password).await?;
    let codes = web.app.store.renew_recovery_codes(&person.id);
    Ok(Json(json!({"recovery_codes": codes.map_err(refused)?})))
}

pub(super) async fn stop_codes(
    State(web): S,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    Json(body): Json<Confirmed>,
) -> ApiResult {
    let person = own(caller)?;
    confirm(&web, &person, body.password).await?;
    let stamp = web.app.store.stop_codes(&person.id).map_err(refused)?;
    stay_signed_in(&web, &headers, &person.id, &stamp);
    ok()
}

/// An administrator helps someone who lost their device. Their password signs in again.
pub(super) async fn reset(State(web): S, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    credential_admin(&web, &headers, true)?;
    let stamp = web.app.store.remove_devices(&id).map_err(refused)?;
    stay_signed_in(&web, &headers, &id, &stamp);
    ok()
}
