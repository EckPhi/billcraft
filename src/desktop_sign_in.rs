//! Signs the desktop app in to a server, so that its window does not need the sign-in page.
use crate::instances::instance_url;
use anyhow::{bail, Context, Result};
use reqwest::{header, Client, StatusCode};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// How one signs in to a server.
#[derive(Debug, Serialize)]
pub struct Server {
    pub url: String,
    /// False if everyone may use it.
    pub protected: bool,
    /// Otherwise, it only asks for its own password.
    pub people: bool,
}

#[derive(Deserialize)]
pub struct Credentials {
    /// Empty for the password of the server.
    #[serde(default)]
    pub name: String,
    pub password: String,
    #[serde(default)]
    pub code: Option<String>,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// The cookie for the web view, as the server sent it.
    SignedIn(String),
    NeedsCode,
    /// The message of the server.
    Refused(String),
}

const UNREACHABLE: &str = "Could not reach the server. Check the address and your connection";
const NO_BILLCRAFT: &str = "There is no BillCraft at this address";

/// What the person gets to read. The cause of it goes to the log.
pub fn explain(error: &anyhow::Error) -> String {
    eprintln!("Could not sign in to a server: {error:#}");
    error.to_string()
}

fn client() -> Result<Client> {
    Ok(Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        // Checking a password takes the server a moment.
        .timeout(Duration::from_secs(15))
        .user_agent(format!("BillCraft ({})", system()))
        .build()?)
}

/// As browsers write it, for the list of signed-in devices.
fn system() -> &'static str {
    if cfg!(target_os = "macos") {
        "Macintosh"
    } else if cfg!(windows) {
        "Windows"
    } else {
        "Linux"
    }
}

/// Whether there is a BillCraft at this address, and how one signs in.
pub async fn check(url: &str) -> Result<Server> {
    #[derive(Deserialize)]
    struct Auth {
        required: bool,
        #[serde(default)]
        people: bool,
    }
    let url = instance_url(url)?;
    let response = client()?.get(format!("{url}/api/auth")).send().await;
    let response = response.context(UNREACHABLE)?;
    let auth = response
        .error_for_status()
        .context(NO_BILLCRAFT)?
        .json::<Auth>()
        .await
        .context(NO_BILLCRAFT)?;
    Ok(Server {
        url,
        protected: auth.required,
        people: auth.people,
    })
}

pub async fn sign_in(url: &str, credentials: &Credentials) -> Result<Outcome> {
    let body = serde_json::json!({
        "name": credentials.name,
        "password": credentials.password,
        "code": credentials.code,
        "stay": true,
        "desktop_app": true,
    });
    let login = client()?.post(format!("{url}/api/login")).json(&body);
    let response = login.send().await.context(UNREACHABLE)?;
    if response.status().is_success() {
        // A proxy before the server can add cookies of its own.
        let cookies = response.headers().get_all(header::SET_COOKIE).iter();
        let mut cookies = cookies.filter_map(|cookie| cookie.to_str().ok());
        let cookie = cookies.find(|cookie| cookie.starts_with("ir_session="));
        let cookie = cookie.context("The server did not sign you in")?;
        return Ok(Outcome::SignedIn(cookie.to_owned()));
    }
    #[derive(Default, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    struct Refusal {
        error: String,
        needs_code: bool,
    }
    let status = response.status();
    let refusal: Refusal = response.json().await.unwrap_or_default();
    let refused = matches!(
        status,
        StatusCode::UNAUTHORIZED | StatusCode::TOO_MANY_REQUESTS
    );
    if refusal.needs_code && credentials.code.is_none() {
        return Ok(Outcome::NeedsCode);
    }
    if refusal.error.is_empty() || !refused {
        bail!("The server answered with an error ({status})");
    }
    Ok(Outcome::Refused(refusal.error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use std::sync::Arc;

    async fn server() -> (tempfile::TempDir, Arc<Store>, String) {
        /// Like a load balancer that remembers which server a browser got.
        async fn proxy(
            request: axum::extract::Request,
            next: axum::middleware::Next,
        ) -> axum::response::Response {
            let response = next.run(request).await;
            let (parts, body) = response.into_parts();
            let mut all = axum::http::Response::new(body);
            *all.status_mut() = parts.status;
            all.headers_mut()
                .insert(header::SET_COOKIE, "route=a1; Path=/".parse().unwrap());
            for (name, value) in &parts.headers {
                all.headers_mut().append(name, value.clone());
            }
            all
        }
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(directory.path()).unwrap());
        let (app, _) = crate::runner::App::new(store.clone(), true);
        let router = crate::web::router(app).layer(axum::middleware::from_fn(proxy));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await });
        (directory, store, url)
    }

    fn credentials(password: &str, code: Option<String>) -> Credentials {
        Credentials {
            name: "Anna".into(),
            password: password.into(),
            code,
        }
    }

    #[tokio::test]
    async fn the_app_signs_in_like_a_browser_that_stays_signed_in() {
        let (_directory, store, url) = server().await;
        assert!(!check(&format!("{url}/")).await.unwrap().protected);
        let person =
            serde_json::json!({"name": "Anna", "role": "admin", "password": "long enough"});
        let person = serde_json::from_value(person).unwrap();
        let person = store.save_person(None, &person, false).unwrap();
        let found = check(&url).await.unwrap();
        assert!(found.protected && found.people);
        let wrong = sign_in(&url, &credentials("wrong", None)).await.unwrap();
        assert_eq!(wrong, Outcome::Refused("Wrong name or password".into()));
        let right = sign_in(&url, &credentials("long enough", None)).await;
        let Outcome::SignedIn(cookie) = right.unwrap() else {
            panic!("not signed in");
        };
        assert!(cookie.contains("Max-Age"), "{cookie}");
        let token = cookie.split(['=', ';']).nth(1).unwrap();
        let places = store.sign_ins(&person.id, token).unwrap();
        assert!(places[0].current && places[0].stay);
        assert_eq!(places[0].device.browser, "BillCraft");
        assert!(!places[0].device.system.is_empty());
        // With codes, the app asks for one after the password.
        let secret = crate::people::devices::new_secret().unwrap();
        let code = crate::totp::now_code(&secret).unwrap();
        let used = store.use_codes(&person, false, &secret, &code).unwrap();
        let recovery = used.unwrap().0.remove(0);
        let asked = sign_in(&url, &credentials("long enough", None)).await;
        assert_eq!(asked.unwrap(), Outcome::NeedsCode);
        let right = sign_in(&url, &credentials("long enough", Some(recovery))).await;
        assert!(matches!(right.unwrap(), Outcome::SignedIn(_)));
    }

    #[tokio::test]
    async fn another_address_is_not_taken_for_a_server() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let page = axum::Router::new().fallback(|| async { "Hello" });
        tokio::spawn(async move { axum::serve(listener, page).await });
        let error = check(&url).await.err().unwrap();
        assert_eq!(explain(&error), NO_BILLCRAFT);
        assert!(check("ftp://example.com").await.is_err());
    }
}
