use super::*;
use axum::{extract::State, http::StatusCode, routing::any, Router};
use std::sync::{Arc, Mutex};

type Seen = Arc<Mutex<Vec<(String, String)>>>;

/// Answers the requests in turn, and the last answer again. Status 0 is no answer.
async fn service(answers: &'static [(u16, &'static str)]) -> (String, Seen) {
    let seen = Seen::default();
    let answer = move |State(seen): State<Seen>, uri: axum::http::Uri, body: String| async move {
        let count = {
            let mut seen = seen.lock().unwrap();
            seen.push((uri.to_string(), body));
            seen.len()
        };
        let (status, body) = answers[(count - 1).min(answers.len() - 1)];
        // This closes the connection without an answer.
        assert_ne!(status, 0, "no answer");
        (StatusCode::from_u16(status).unwrap(), body)
    };
    let router = Router::new().fallback(any(answer)).with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (host, seen)
}

async fn failure(address: &str) -> (Option<FailureCode>, String) {
    let error = send(address, "BillCraft: 1 open issue", "Failed exports: 1").await;
    let failure = Failure::from_error(error.unwrap_err());
    (failure.code, failure.message)
}

#[tokio::test]
async fn a_message_reaches_a_service() {
    let (host, seen) = service(&[(200, "{}")]).await;
    let text = "Failed exports: 1\n\n- Müller & Söhne <GmbH>, *R_1_7*, @everyone";
    send(&format!("ntfy://{host}/marker-topic"), "BillCraft: ü", text)
        .await
        .unwrap();
    let (_, body) = seen.lock().unwrap().remove(0);
    let body: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["topic"], "marker-topic");
    assert_eq!(body["title"], "BillCraft: ü");
    assert_eq!(
        body["message"],
        text.replace("@everyone", "@\u{200b}everyone")
    );
    // No picture from the internet.
    assert!(!body.to_string().contains("http"), "{body}");
}

#[tokio::test]
async fn a_long_message_is_cut_and_sent_once() {
    let (host, seen) = service(&[(200, "{}")]).await;
    let attach = format!("https://example.com/{}", "a".repeat(500));
    let title = "\"".repeat(1000);
    let address = format!("ntfy://{host}/topic?attach={attach}");
    for (letters, address) in [
        ("ü\"", address.clone()),
        ("\"", address.clone()),
        ("\u{1}", address.clone()),
        ("😀", format!("{address}&overflow=upstream")),
        ("\"", format!("{address}&overflow=split")),
    ] {
        seen.lock().unwrap().clear();
        let text = format!("Failed exports: 1\n{}", letters.repeat(20_000));
        send(&address, &title, &text).await.unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        // A file would not be JSON.
        let body: serde_json::Value = serde_json::from_str(&seen[0].1).unwrap();
        let message = body["message"].as_str().unwrap();
        assert!(message.starts_with("Failed exports: 1") && message.len() < 4096);
    }
    let long = format!("ntfy://{host}/topic?attach={attach}{attach}");
    assert!(target(&long).is_err());
}

#[tokio::test]
async fn only_a_definite_failure_is_repeated() {
    use FailureCode::*;
    for (answer, expected) in [
        (&[(401, "no")], AuthenticationFailed),
        (&[(404, "no")], PermanentFailure),
        (&[(302, "")], PermanentFailure),
        (&[(429, "slow")], RateLimited),
        (&[(503, "busy")], ServiceUnavailable),
        (&[(500, "")], PartialDelivery),
        (&[(502, "")], PartialDelivery),
        (&[(504, "")], PartialDelivery),
        (&[(0, "")], PartialDelivery),
    ] {
        let (host, seen) = service(answer).await;
        let (code, text) = failure(&format!("ntfy://{host}/topic")).await;
        assert_eq!(code, Some(expected), "{answer:?}: {text}");
        assert!(text.contains("ntfy"), "{text}");
        assert_eq!(seen.lock().unwrap().len(), 1, "{answer:?}");
    }
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = closed.local_addr().unwrap();
    drop(closed);
    let (code, _) = failure(&format!("ntfy://{host}/topic")).await;
    assert_eq!(code, Some(ServiceUnavailable));
}

#[tokio::test]
async fn a_message_that_reached_one_recipient_is_not_repeated() {
    let (host, seen) = service(&[(200, "{}"), (429, "slow")]).await;
    let (code, _) = failure(&format!("ntfy://{host}/first/second")).await;
    assert_eq!(code, Some(FailureCode::PartialDelivery));
    assert_eq!(seen.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn errors_do_not_show_the_address() {
    let (host, _) = service(&[(400, "bad password key")]).await;
    let address = format!("ntfy://user:key@{host}/marker-topic");
    let (_, text) = failure(&address).await;
    assert_eq!(text, "ntfy answered with status 400");
    for address in [
        "marker-secret",
        "marker://marker-secret",
        "slack://marker-secret",
    ] {
        let error = target(address).unwrap_err().to_string();
        assert!(!error.contains("marker"), "{error}");
    }
}

#[test]
fn addresses_are_checked() {
    for address in [
        "ntfy://topic",
        "ntfys://user:pass@ntfy.example.com/topic?priority=high",
        "gotify://gotify.example.com/AbCdEf123456",
        "pover://uuuuuuuuuuuuuuuuuuuuuuuuuuuuuu@aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "tgram://123456789:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA/12315544",
        "slack://T00000000/B00000000/XXXXXXXXXXXXXXXXXXXXXXXX/#invoices",
        "https://hooks.slack.com/services/TEAM/BOT/TOKEN",
        "https://discord.com/api/webhooks/123456789012345678/abcdefghijklmnopqrstuvwxyz",
        "matrixs://user:pass@matrix.example.com/#invoices",
        "mmosts://chat.example.com/00000000000000000000000000",
        "signal://signal.example.com/15551234567/15557654321",
        "hassios://home.example.com/long-lived-access-token",
        "nctalks://user:pass@cloud.example.com/room",
        "rockets://user:pass@chat.example.com/#invoices",
    ] {
        assert!(target(address).is_ok(), "{address}: {:?}", target(address));
    }
    for address in [
        "",
        "ntfy://topic?retry=3",
        "ntfy://topic?a=b&%52etry=3",
        "ntfy://topic?a=b;retry=3",
        "ntfy://topic?a=b;+%2552etry+=3",
        "ntfy://a\nb",
        "https://example.com/hook",
        // These would start programs, write files or need other connections.
        "file:///tmp/notification",
        "macosx://",
        "dbus://",
        "syslog://",
        "mailto://user:pass@example.com",
    ] {
        assert!(target(address).is_err(), "{address}");
    }
    let names = names();
    assert_eq!(names.len(), 14);
    for name in ["Home Assistant", "Microsoft Teams", "Signal"] {
        assert!(names.contains(&name), "{names:?}");
    }
}

#[tokio::test]
async fn no_file_is_read_for_a_message() {
    let (host, seen) = service(&[(200, "ok")]).await;
    let file = std::env::current_dir().unwrap().join("Cargo.toml");
    let address = format!(
        "workflow://{host}/workflow/signature?template={}",
        file.display()
    );
    let _ = send(&address, "Title", "Text").await;
    let seen = seen.lock().unwrap();
    assert!(
        !seen.iter().any(|(_, body)| body.contains("mercurio")),
        "{seen:?}"
    );
}

#[tokio::test]
async fn a_failed_sign_in_creates_no_account() {
    let (host, seen) = service(&[(404, "{}"), (403, "{}")]).await;
    let address = format!("matrix://user:marker-password@{host}/#room");
    let (code, text) = failure(&address).await;
    assert_ne!(code, Some(FailureCode::PartialDelivery), "{text}");
    let seen = seen.lock().unwrap();
    assert!(seen.iter().any(|(path, _)| path.contains("login")));
    assert!(!seen.iter().any(|(path, _)| path.contains("register")));
}
