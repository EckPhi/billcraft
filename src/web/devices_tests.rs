use super::access_tests::{Answer, Server};
use super::*;
use p256::ecdsa::{signature::Signer, Signature, SigningKey};
use sha2::{Digest, Sha256};

const HOME: &str = "https://billcraft.example.com";

/// A device that holds one passkey and answers like a browser.
pub(super) struct Device {
    key: SigningKey,
    person: String,
    uses: u32,
}

fn text(bytes: &[u8]) -> String {
    data_encoding::BASE64URL_NOPAD.encode(bytes)
}

fn client_data(kind: &str, options: &Value, origin: &str) -> String {
    json!({"type": kind, "challenge": options["challenge"], "origin": origin, "crossOrigin": false})
        .to_string()
}

fn authenticator_data(options_domain: &str, flags: u8, uses: u32) -> Vec<u8> {
    let domain = Sha256::digest(options_domain);
    [domain.as_slice(), &[flags], &uses.to_be_bytes()].concat()
}

const ID: &[u8] = b"a passkey of the test";
// Present, verified; and with a new key.
const VERIFIED: u8 = 0x05;
const NEW_KEY: u8 = 0x45;

impl Device {
    fn create(options: &Value, origin: &str) -> (Self, Value) {
        let key = SigningKey::from_slice(&[7; 32]).unwrap();
        let point = key.verifying_key().to_sec1_point(false);
        let cose = [
            &[0xa5, 1, 2, 3, 0x26, 0x20, 1, 0x21, 0x58, 32][..],
            point.x().unwrap(),
            &[0x22, 0x58, 32],
            point.y().unwrap(),
        ]
        .concat();
        let mut data = authenticator_data(options["rp"]["id"].as_str().unwrap(), NEW_KEY, 0);
        data.extend([0; 16]);
        data.extend((ID.len() as u16).to_be_bytes());
        data.extend(ID);
        data.extend(cose);
        let attestation = [
            &[0xa3, 0x63][..],
            b"fmt",
            &[0x64],
            b"none",
            &[0x67],
            b"attStmt",
            &[0xa0, 0x68],
            b"authData",
            &[0x58, data.len() as u8],
            &data,
        ]
        .concat();
        let person = options["user"]["id"].as_str().unwrap().to_owned();
        let device = Device {
            key,
            person,
            uses: 0,
        };
        let answer = json!({
            "id": text(ID),
            "transports": ["internal"],
            "attestationObject": text(&attestation),
            "clientDataJSON": text(client_data("webauthn.create", options, origin).as_bytes()),
        });
        (device, answer)
    }

    fn sign(&mut self, options: &Value, origin: &str, flags: u8) -> Value {
        self.uses += 1;
        let domain = options["rpId"].as_str().unwrap();
        let data = authenticator_data(domain, flags, self.uses);
        let client = client_data("webauthn.get", options, origin);
        let signed = [data.as_slice(), &Sha256::digest(&client)].concat();
        let signature: Signature = self.key.sign(&signed);
        json!({
            "id": text(ID),
            "authenticatorData": text(&data),
            "signature": text(signature.to_der().as_bytes()),
            "clientDataJSON": text(client.as_bytes()),
            "userHandle": self.person,
        })
    }
}

const PASSWORD: &str = "long enough";

impl Server {
    async fn post(&self, cookie: &str, path: &str, body: Value) -> Answer {
        self.send(cookie, "POST", path, None, body).await
    }

    async fn post_from(&self, origin: &str, cookie: &str, path: &str, body: Value) -> Answer {
        self.send_from(Some(origin), cookie, "POST", path, None, body)
            .await
    }

    pub(super) async fn add_passkey(&self, cookie: &str) -> Device {
        let start = "/api/account/passkeys/start";
        let started = self
            .post_from(HOME, cookie, start, json!({"password": PASSWORD}))
            .await;
        assert_eq!(started.status, StatusCode::OK, "{}", started.body);
        let options = &started.body["options"];
        assert_eq!(options["rp"]["id"], "billcraft.example.com");
        assert_eq!(options["authenticatorSelection"]["residentKey"], "required");
        assert_eq!(
            options["authenticatorSelection"]["userVerification"],
            "required"
        );
        let (device, answer) = Device::create(options, HOME);
        let body = json!({"id": started.body["id"], "name": "Laptop", "answer": answer});
        let added = self.post(cookie, "/api/account/passkeys", body).await;
        assert_eq!(added.status, StatusCode::OK, "{}", added.body);
        assert_eq!(added.body["passkeys"][0]["name"], "Laptop");
        device
    }

    /// Signs in with a passkey in a browser at this address.
    async fn use_passkey(&self, device: &mut Device, origin: &str, flags: u8) -> (Answer, Value) {
        let start = "/api/login/passkey/start";
        let started = self.post_from(origin, "", start, json!({})).await;
        assert_eq!(started.status, StatusCode::OK, "{}", started.body);
        let answer = device.sign(&started.body["options"], origin, flags);
        let body = json!({"id": started.body["id"], "answer": answer});
        let signed = self.post("", "/api/login/passkey", body.clone()).await;
        (signed, body)
    }

    /// Turns codes on and returns the secret, the code that confirmed it, and the recovery codes.
    pub async fn use_codes(&self, cookie: &str) -> (String, String, Vec<String>) {
        let started = self
            .post(cookie, "/api/account/codes/start", json!({}))
            .await;
        let secret = started.body["secret"].as_str().unwrap().to_owned();
        assert!(started.body["uri"].as_str().unwrap().contains(&secret));
        let code = crate::totp::now_code(&secret).unwrap();
        let body = json!({"password": PASSWORD, "secret": secret, "code": &code});
        let used = self.post(cookie, "/api/account/codes", body).await;
        assert_eq!(used.status, StatusCode::OK, "{}", used.body);
        let codes = used.body["recovery_codes"].clone();
        (secret, code, serde_json::from_value(codes).unwrap())
    }

    async fn sign_in_with_code(&self, password: &str, code: Option<&str>) -> Answer {
        let body = json!({"name": "Anna", "password": password, "code": code});
        self.post("", "/api/login", body).await
    }

    /// Every passkey and code of the person, without the need to sign in.
    fn devices(&self, person: &str) -> crate::people::devices::Devices {
        self.app.store.devices(person).unwrap()
    }
}

#[tokio::test]
async fn a_passkey_signs_in_without_a_password() {
    let server = Server::new(Some("server"));
    let id = server.add("Anna", "editor", &["second"]);
    let cookie = server.sign_in("Anna").await;
    let start = "/api/account/passkeys/start";
    let wrong = json!({"password": "wrong"});
    let refused = server.post_from(HOME, &cookie, start, wrong).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    for origin in [
        "http://billcraft.example.com",
        "https://192.0.2.1",
        "null",
        "",
    ] {
        let right = json!({"password": PASSWORD});
        let refused = server.post_from(origin, &cookie, start, right).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{origin}");
    }
    let mut device = server.add_passkey(&cookie).await;
    let auth = server.get("", "/api/auth").await.body;
    assert_eq!(auth["passkeys"], true);

    let (signed, body) = server.use_passkey(&mut device, HOME, VERIFIED).await;
    assert_eq!(signed.status, StatusCode::OK, "{}", signed.body);
    let own = signed.cookie.unwrap();
    let state = server.get(&own, "/api/state").await.body;
    assert_eq!(state["person"]["name"], "Anna");
    assert_eq!(state["orgId"], "second");
    assert!(server.devices(&id).passkeys[0].used_at.is_some());
    // The same answer does not count twice.
    let again = server.post("", "/api/login/passkey", body).await;
    assert_eq!(again.status, StatusCode::UNAUTHORIZED);

    // Removing it signs out the other devices.
    let path = format!("/api/account/passkeys/{}/remove", text(ID));
    let removed = server.post(&own, &path, json!({"password": "wrong"})).await;
    assert_eq!(removed.status, StatusCode::FORBIDDEN);
    let removed = server.post(&own, &path, json!({"password": PASSWORD}));
    assert_eq!(removed.await.status, StatusCode::OK);
    let status = |cookie| server.get(cookie, "/api/state");
    assert_eq!(status(&own).await.status, StatusCode::OK);
    assert_eq!(status(&cookie).await.status, StatusCode::UNAUTHORIZED);
    let (signed, _) = server.use_passkey(&mut device, HOME, VERIFIED).await;
    assert_eq!(signed.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_passkey_only_counts_for_its_person_and_address() {
    let server = Server::new(Some("server"));
    server.add("Anna", "admin", &[]);
    let cookie = server.sign_in("Anna").await;
    let mut device = server.add_passkey(&cookie).await;
    // Other addresses, also of the same name, and a device that did not check the person.
    for (origin, flags) in [
        ("https://other.example.com", VERIFIED),
        ("https://billcraft.example.com:8443", VERIFIED),
        (HOME, 0x01),
    ] {
        let (signed, _) = server.use_passkey(&mut device, origin, flags).await;
        assert_eq!(signed.status, StatusCode::UNAUTHORIZED, "{origin}");
        assert_eq!(signed.cookie, None);
    }
    let other = server.add("Ben", "admin", &[]);
    let anna = std::mem::replace(&mut device.person, text(other.as_bytes()));
    let (signed, _) = server.use_passkey(&mut device, HOME, VERIFIED).await;
    assert_eq!(signed.status, StatusCode::UNAUTHORIZED);
    device.person = anna;
    // A copy of the key falls behind the counter of the original.
    let (signed, _) = server.use_passkey(&mut device, HOME, VERIFIED).await;
    assert_eq!(signed.status, StatusCode::OK);
    device.uses = 0;
    let (signed, _) = server.use_passkey(&mut device, HOME, VERIFIED).await;
    assert_eq!(signed.status, StatusCode::UNAUTHORIZED);
    // Someone else cannot finish what another person started.
    let ben = server.sign_in("Ben").await;
    let start = "/api/account/passkeys/start";
    let body = json!({"password": PASSWORD});
    let started = server.post_from(HOME, &cookie, start, body).await.body;
    let (_, answer) = Device::create(&started["options"], HOME);
    let body = json!({"id": started["id"], "name": "Mine", "answer": answer});
    let added = server.post(&ben, "/api/account/passkeys", body).await;
    assert_eq!(added.status, StatusCode::BAD_REQUEST);
    assert!(server.devices(&other).passkeys.is_empty());
}

#[tokio::test]
async fn codes_are_a_second_step_after_the_password() {
    let server = Server::new(Some("server"));
    let id = server.add("Anna", "editor", &["first"]);
    let [cookie, other] = [server.sign_in("Anna").await, server.sign_in("Anna").await];
    let (secret, code, recovery) = server.use_codes(&cookie).await;
    assert_eq!(recovery.len(), 10);
    let status = |cookie| server.get(cookie, "/api/state");
    assert_eq!(status(&cookie).await.status, StatusCode::OK);
    assert_eq!(status(&other).await.status, StatusCode::UNAUTHORIZED);

    let asked = server.sign_in_with_code(PASSWORD, None).await;
    assert_eq!(asked.status, StatusCode::UNAUTHORIZED);
    assert_eq!(asked.body["needsCode"], true);
    assert_eq!(asked.cookie, None);
    // Without the password, nobody learns that there is a code.
    let wrong = server.sign_in_with_code("wrong password", None).await;
    assert!(wrong.body.get("needsCode").is_none());
    // This one was used to turn the codes on.
    let used = server.sign_in_with_code(PASSWORD, Some(&code)).await;
    assert_eq!(used.status, StatusCode::UNAUTHORIZED);
    let store = &server.app.store;
    let db = || store.db.lock().unwrap();
    db().execute("UPDATE person_codes SET last_step = 0", [])
        .unwrap();
    let code = crate::totp::now_code(&secret).unwrap();
    let spaced = format!("{} {}", &code[..3], &code[3..]);
    let signed = server.sign_in_with_code(PASSWORD, Some(&spaced)).await;
    assert_eq!(signed.status, StatusCode::OK);

    let typed = recovery[3].to_lowercase().replace('-', " ");
    let signed = server.sign_in_with_code(PASSWORD, Some(&typed)).await;
    assert_eq!(signed.status, StatusCode::OK);
    let signed = server.sign_in_with_code(PASSWORD, Some(&typed)).await;
    assert_eq!(signed.status, StatusCode::UNAUTHORIZED);
    assert_eq!(server.devices(&id).recovery_codes, 9);
    let new = "/api/account/recovery-codes";
    let new = server
        .post(&cookie, new, json!({"password": PASSWORD}))
        .await;
    assert_eq!(new.body["recovery_codes"].as_array().unwrap().len(), 10);
    let old = server.sign_in_with_code(PASSWORD, Some(&recovery[4])).await;
    assert_eq!(old.status, StatusCode::UNAUTHORIZED);

    let off = "/api/account/codes/remove";
    let off = server.post(&cookie, off, json!({"password": PASSWORD}));
    assert_eq!(off.await.status, StatusCode::OK);
    server.sign_in("Anna").await;
}

#[tokio::test]
async fn an_administrator_helps_after_a_lost_device() {
    let server = Server::new(Some("server"));
    let id = server.add("Anna", "editor", &["first"]);
    let cookie = server.sign_in("Anna").await;
    server.add_passkey(&cookie).await;
    server.use_codes(&cookie).await;
    server.add("Ben", "admin", &[]);
    let admin = server.sign_in_secured("Ben").await;
    let people = server.get(&admin, "/api/people").await.body;
    assert_eq!(people["people"][0]["passkeys"], 1);
    assert_eq!(people["people"][0]["codes"], true);
    let path = format!("/api/people/{id}/devices");
    let reset = |cookie| server.send(cookie, "DELETE", &path, None, Value::Null);
    assert_eq!(reset(&cookie).await.status, StatusCode::FORBIDDEN);
    assert_eq!(reset(&admin).await.status, StatusCode::OK);
    let state = server.get(&cookie, "/api/state").await;
    assert_eq!(state.status, StatusCode::UNAUTHORIZED);
    let devices = server.devices(&id);
    assert!(devices.passkeys.is_empty() && !devices.codes);
    let cookie = server.sign_in("Anna").await;
    // Nothing stays behind when a person is removed.
    server.add_passkey(&cookie).await;
    server.use_codes(&cookie).await;
    assert!(server.app.store.remove_person(&id, true).unwrap());
    assert!(!server.app.store.has_passkeys().unwrap());
}

#[tokio::test]
async fn a_passkey_that_was_started_before_a_new_password_is_refused() {
    let server = Server::new(Some("server"));
    let id = server.add("Anna", "editor", &["first"]);
    let cookie = server.sign_in("Anna").await;
    let start = "/api/account/passkeys/start";
    let body = json!({"password": PASSWORD});
    let started = server.post_from(HOME, &cookie, start, body).await.body;
    // This browser stays signed in, but the change could also come from an administrator while a
    // request of somebody else is on its way.
    let change = json!({"current": PASSWORD, "new": "even longer than before"});
    let changed = server.send(&cookie, "PUT", "/api/account/password", None, change);
    assert_eq!(changed.await.status, StatusCode::OK);
    let (_, answer) = Device::create(&started["options"], HOME);
    let body = json!({"id": started["id"], "name": "Laptop", "answer": answer});
    let added = server.post(&cookie, "/api/account/passkeys", body).await;
    assert_eq!(added.status, StatusCode::BAD_REQUEST);
    assert!(server.devices(&id).passkeys.is_empty());
}

#[tokio::test]
async fn guessing_codes_slows_down_and_a_missing_key_is_named() {
    let server = Server::new(Some("server"));
    server.add("Anna", "editor", &["first"]);
    let cookie = server.sign_in("Anna").await;
    let (_, _, recovery) = server.use_codes(&cookie).await;
    // Another key than the one that encrypted the secret.
    let sql = "UPDATE person_codes SET key_id = 'missing'";
    let change = |sql| server.app.store.db.lock().unwrap().execute(sql, []);
    change(sql).unwrap();
    let missing = server.sign_in_with_code(PASSWORD, Some("123456")).await;
    let text = missing.body["error"].as_str().unwrap().to_owned();
    assert!(text.contains("recovery code"), "{text}");
    change("UPDATE person_codes SET key_id = NULL").unwrap();
    // Many at once do not get through together.
    let guess = || server.sign_in_with_code(PASSWORD, Some("wrong guess"));
    let answers = tokio::join!(
        guess(),
        guess(),
        guess(),
        guess(),
        guess(),
        guess(),
        guess()
    );
    let answers: [Answer; 7] = answers.into();
    let slowed = answers
        .iter()
        .filter(|answer| answer.status == StatusCode::TOO_MANY_REQUESTS);
    assert!(slowed.count() >= 1);
    for answer in &answers {
        assert_eq!(answer.cookie, None);
    }
    let right = server.sign_in_with_code(PASSWORD, Some(&recovery[0])).await;
    assert_ne!(right.status, StatusCode::OK);
}

#[test]
fn attempts_count_before_their_check() {
    let slowdown = access::Slowdown::default();
    let attempts = &slowdown.passwords;
    for _ in 0..5 {
        assert!(attempts.start("anna").is_ok());
    }
    let (status, _) = attempts.start("anna").unwrap_err();
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    // Made-up names do not make BillCraft forget the one that somebody guesses.
    for number in 0..10_050 {
        assert!(attempts.start(&number.to_string()).is_ok());
    }
    assert!(attempts.start("anna").is_err());
    assert!(slowdown.codes.start("anna").is_ok());
    attempts.succeeded("anna");
    assert!(attempts.start("anna").is_ok());
    // Long names count like others.
    let long = "x".repeat(500);
    for _ in 0..5 {
        assert!(attempts.start(&long).is_ok());
    }
    assert!(attempts.start(&long).is_err());
}

#[tokio::test]
async fn an_administrator_sets_up_a_second_step_first() {
    let server = Server::new(Some("server"));
    let id = server.add("Anna", "admin", &[]);
    let [cookie, other] = [server.sign_in("Anna").await, server.sign_in("Anna").await];
    for (method, path) in [
        ("GET", "/api/state"),
        ("GET", "/api/people"),
        ("GET", "/api/backup"),
        ("GET", "/vnc/ws"),
        ("POST", "/api/invoices"),
        ("PUT", "/api/account/password"),
        ("POST", "/api/account/codes/remove"),
        ("DELETE", &format!("/api/people/{id}/devices")),
    ] {
        let refused = server.send(&cookie, method, path, None, json!({})).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{method} {path}");
        assert_eq!(refused.body["needsSecondStep"], true, "{method} {path}");
    }
    let auth = server.get(&cookie, "/api/auth").await.body;
    assert_eq!(auth["signedIn"], true);
    assert_eq!(auth["needsSecondStep"], true);
    let devices = server.get(&cookie, "/api/account/devices").await;
    assert_eq!(devices.status, StatusCode::OK);

    let mut device = server.add_passkey(&cookie).await;
    let auth = server.get(&cookie, "/api/auth").await.body;
    assert_eq!(auth["needsSecondStep"], false);
    let status = |cookie| server.get(cookie, "/api/people");
    assert_eq!(status(&cookie).await.status, StatusCode::OK);
    // This one only entered the password, and cannot add a second step of its own any more.
    assert_eq!(status(&other).await.status, StatusCode::UNAUTHORIZED);
    let start = server.post(&other, "/api/account/codes/start", json!({}));
    assert_eq!(start.await.status, StatusCode::UNAUTHORIZED);

    // From now on, the password alone is not enough.
    let refused = server.sign_in_with_code(PASSWORD, None).await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert!(refused.body["error"].as_str().unwrap().contains("passkey"));
    let (signed, _) = server.use_passkey(&mut device, HOME, VERIFIED).await;
    let signed = signed.cookie.unwrap();
    assert_eq!(status(&signed).await.status, StatusCode::OK);

    // Without the last one, the setup comes again.
    let path = format!("/api/account/passkeys/{}/remove", text(ID));
    let removed = server.post(&signed, &path, json!({"password": PASSWORD}));
    assert_eq!(removed.await.status, StatusCode::OK);
    assert_eq!(status(&signed).await.body["needsSecondStep"], true);
    server.use_codes(&signed).await;
    assert_eq!(status(&signed).await.status, StatusCode::OK);
}

#[tokio::test]
async fn a_new_administrator_needs_more_than_the_password() {
    let server = Server::new(Some("server"));
    let id = server.add("Anna", "editor", &["first"]);
    let promote = |role: &str| {
        let input = serde_json::from_value(json!({"name": "Anna", "role": role})).unwrap();
        server
            .app
            .store
            .save_person(Some(&id), &input, true)
            .unwrap();
    };
    let password = server.sign_in("Anna").await;
    let status = |cookie| server.get(cookie, "/api/state");
    promote("admin");
    assert_eq!(status(&password).await.body["needsSecondStep"], true);
    promote("editor");
    let own = server.sign_in("Anna").await;
    server.add_passkey(&own).await;
    // Editors can still choose the password.
    let password = server.sign_in("Anna").await;
    promote("admin");
    assert_eq!(status(&own).await.status, StatusCode::OK);
    assert_eq!(status(&password).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn the_server_password_only_creates_the_first_administrator() {
    let server = Server::new(Some("server"));
    let [cookie, other] = [server.sign_in("").await, server.sign_in("").await];
    for (method, path) in [
        ("GET", "/api/state"),
        ("GET", "/api/people"),
        ("POST", "/api/people"),
        ("GET", "/api/backup"),
        ("GET", "/api/account/devices"),
        ("POST", "/api/account/codes/start"),
        ("GET", "/api/administrator"),
    ] {
        let refused = server.send(&cookie, method, path, None, json!({})).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{method} {path}");
        assert_eq!(refused.body["needsAdministrator"], true, "{method} {path}");
    }
    let auth = server.get(&cookie, "/api/auth").await.body;
    assert_eq!(auth["needsAdministrator"], true);
    let create = |cookie, name: &str, password: &str| {
        let body = json!({"name": name, "password": password});
        server.send(cookie, "POST", "/api/administrator", None, body)
    };
    assert_eq!(
        create("", "Anna", PASSWORD).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        create(&cookie, "Anna", "short").await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        create(&cookie, "Anna", PASSWORD).await.status,
        StatusCode::OK
    );
    // The same browser goes on as that person, who still needs a second step.
    let status = |cookie| server.get(cookie, "/api/people");
    assert_eq!(status(&cookie).await.body["needsSecondStep"], true);
    let login = || server.post("", "/api/login", json!({"password": "server"}));
    assert_eq!(login().await.status, StatusCode::OK);
    // The second step of an editor changes nothing.
    server.add("Ben", "editor", &["first"]);
    server.sign_in_secured("Ben").await;
    assert_eq!(login().await.status, StatusCode::OK);
    server.use_codes(&cookie).await;
    let people = status(&cookie).await;
    assert_eq!(people.status, StatusCode::OK);
    assert_eq!(people.body["server_password_works"], false);

    // Now the server password is of no more use, also where it was entered before.
    assert_eq!(
        create(&other, "Eve", PASSWORD).await.status,
        StatusCode::UNAUTHORIZED
    );
    let refused = login().await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert!(refused.body["error"].as_str().unwrap().contains("own name"));
    let wrong = server.post("", "/api/login", json!({"password": "guess"}));
    assert_eq!(wrong.await.body["error"], "Wrong password");
    let auth = server.get("", "/api/auth").await.body;
    assert_eq!(auth["serverPassword"], false);
    // Someone who is signed in adds people in the settings instead.
    assert_eq!(
        create(&cookie, "Eve", PASSWORD).await.status,
        StatusCode::BAD_REQUEST
    );

    // The person who runs the server can let it create another administrator.
    let rescue = server.with_rescue();
    let login = rescue
        .post("", "/api/login", json!({"password": "server"}))
        .await;
    let cookie = login.cookie.unwrap();
    assert_eq!(
        rescue.get(&cookie, "/api/people").await.status,
        StatusCode::FORBIDDEN
    );
    let body = json!({"name": "Rescue", "password": PASSWORD});
    let created = rescue.post(&cookie, "/api/administrator", body).await;
    assert_eq!(created.status, StatusCode::OK);
    rescue.use_codes(&cookie).await;
    assert_eq!(
        rescue.get(&cookie, "/api/people").await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn a_request_that_started_before_the_second_step_changes_nothing() {
    let server = Server::new(Some("server"));
    let id = server.add("Anna", "admin", &[]);
    let store = &server.app.store;
    // How a request sees Anna that was let in now, while its content arrives later.
    let before = store.person(&id).unwrap().unwrap();
    let cookie = server.sign_in("Anna").await;
    server.add_passkey(&cookie).await;
    let secret = crate::people::devices::new_secret().unwrap();
    let code = crate::totp::now_code(&secret).unwrap();
    assert!(store.use_codes(&before, true, &secret, &code).is_err());
    assert!(!server.devices(&id).codes);
    let create = |name: &str, rescue| {
        let input = json!({"name": name, "role": "admin", "password": PASSWORD});
        let input = serde_json::from_value(input).unwrap();
        store.create_administrator(&input, rescue)
    };
    assert!(create("Eve", false).is_err());
    assert!(create("Rescue", true).is_ok());
    // Anna herself still can.
    server.use_codes(&cookie).await;
    // And nothing counts that was let in before her sign-ins ended.
    store.stop_codes(&id).unwrap();
    assert!(store.use_codes(&before, false, &secret, &code).is_err());
}
