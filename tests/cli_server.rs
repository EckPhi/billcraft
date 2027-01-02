//! Drive the automation CLI against a real BillCraft server with managed, scoped credentials.
mod common;
use common::{command, Server};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    process::Output,
};

/// Sign in as administrator; returns the session cookie and the first organization's ID.
async fn admin(server: &Server) -> (String, String) {
    let http = reqwest::Client::new();
    let cookie = server.sign_in(&http).await;
    let orgs: Value = http
        .get(format!("{}/api/orgs", server.url))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    (cookie, orgs[0]["id"].as_str().unwrap().to_owned())
}

/// Download a credential with these scopes for the first organization.
async fn provision(server: &Server, scopes: &[&str]) -> (String, String) {
    let (cookie, org) = admin(server).await;
    let token = reqwest::Client::new()
        .post(format!("{}/api/credentials", server.url))
        .header("cookie", &cookie)
        .header("X-BillCraft-Admin", "1")
        .json(&json!({"label": "cli test", "org_id": org, "scopes": scopes}))
        .send()
        .await
        .unwrap();
    assert!(token.status().is_success());
    (org, token.text().await.unwrap())
}

struct Cli {
    dir: tempfile::TempDir,
    token: String,
}
impl Cli {
    fn new(token: &str) -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            token: token.into(),
        }
    }
    fn config(&self) -> PathBuf {
        self.dir.path().join("profiles.json")
    }
    fn run(&self, args: &[&str]) -> Output {
        command()
            .env("BC_CLI_CONFIG", self.config())
            .env("BC_DATA_DIR", self.dir.path().join("not-a-data-folder"))
            .env("BC_API_TOKEN", &self.token)
            .args(args)
            .output()
            .unwrap()
    }
    /// Run with `--json`, check the exit code, and parse the single stdout document.
    fn json(&self, args: &[&str], exit: i32) -> Value {
        let mut args = args.to_vec();
        args.push("--json");
        let output = self.run(&args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(exit), "{args:?}: {stderr}");
        let value: Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|_| panic!("{args:?} stdout is not one JSON document"));
        assert_eq!(value["ok"], exit == 0, "{args:?}");
        if exit != 0 {
            // Human-readable diagnostics stay on stderr in JSON mode.
            assert!(stderr.starts_with("billcraft: "), "{args:?}: {stderr}");
        }
        assert!(!String::from_utf8_lossy(&output.stdout).contains(&self.token));
        assert!(!stderr.contains(&self.token));
        value
    }
    /// Assert a failure with this exit code and JSON error code.
    fn fails(&self, args: &[&str], exit: i32, code: &str) {
        assert_eq!(self.json(args, exit)["error"]["code"], code, "{args:?}");
    }
    fn add_profile(&self, name: &str, url: &str, org: &str) {
        self.json(&["profile", "add", name, "--url", url, "--org", org], 0);
    }
    /// `invoices upload` through profile "test", with optional metadata and export opt-in.
    fn upload(&self, pdf: &str, metadata: Option<&str>, auto_export: bool) -> Value {
        let mut args = vec!["--profile", "test", "invoices", "upload", pdf];
        if let Some(metadata) = metadata {
            args.extend(["--metadata", metadata]);
        }
        if auto_export {
            args.push("--auto-export");
        }
        self.json(&args, 0)
    }
    fn file(&self, name: &str, contents: &str) -> String {
        let path = self.dir.path().join(name);
        std::fs::write(&path, contents).unwrap();
        path.to_str().unwrap().to_owned()
    }
    fn untouched_local_storage(&self) -> bool {
        !Path::new(&self.dir.path().join("not-a-data-folder")).exists()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn intake_and_collection_commands_work_against_a_real_server() {
    let server = Server::start("serve", "127.0.0.1", 0);
    let (org, token) = provision(&server, &["read", "upload", "collect"]).await;
    let cli = Cli::new(&token);
    cli.add_profile("test", &server.url, &org);

    // No --profile and no default: the CLI refuses to guess a server or organization.
    cli.fails(&["status"], 3, "config");

    let status = cli.json(&["--profile", "test", "status"], 0);
    assert_eq!(
        status,
        json!({"ok": true, "target": {"profile": "test", "url": server.url, "org": org},
            "running": false, "run": null})
    );
    let list = cli.json(&["--profile", "test", "invoices", "list"], 0);
    assert_eq!(list["total"], 0);

    // Complete metadata with explicit opt-in: accepted and queued for export.
    let pdf = cli.file("one.pdf", "%PDF-1.4\n% invoice one\n");
    let metadata = cli.file(
        "one.json",
        r#"{"vendor":"Acme","invoice_id":"INV-1","date":"2026-12-01","amount":12.5,"currency":"EUR"}"#,
    );
    let uploaded = cli.upload(&pdf, Some(&metadata), true);
    let id = uploaded["document_id"].as_str().unwrap().to_owned();
    assert_eq!(uploaded["duplicate"], false);
    assert_eq!(uploaded["review"], "accepted");
    // Its text is checked for signs of a credit note first.
    assert_eq!(uploaded["export"], "held_for_text");
    assert_eq!(uploaded["target"]["org"], org);

    // The same PDF again is reported as a duplicate, not as a failure.
    let duplicate = cli.upload(&pdf, Some(&metadata), true);
    assert_eq!(duplicate["document_id"], id.as_str());
    assert_eq!(duplicate["duplicate"], true);
    assert_eq!(duplicate["export"], "not_eligible");

    // Without --auto-export nothing is exported; without metadata the scan waits for review.
    let pdf = cli.file("two.pdf", "%PDF-1.4\n% invoice two\n");
    let pending = cli.upload(&pdf, None, false);
    assert_eq!(pending["review"], "needs_review");
    assert_eq!(pending["export"], "not_requested");

    // Opting in with incomplete metadata still holds the scan for review.
    let pdf = cli.file("three.pdf", "%PDF-1.4\n% invoice three\n");
    let partial = cli.file("three.json", r#"{"vendor":"Acme"}"#);
    let held = cli.upload(&pdf, Some(&partial), true);
    assert_eq!(held["review"], "needs_review");
    assert_eq!(held["export"], "not_eligible");

    // The deprecated alias still works and says so on stderr.
    let output = cli.run(&["--profile", "test", "upload", &pdf, "--json"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("deprecated"));

    // Only accepted invoices are listed.
    let list = cli.json(&["--profile", "test", "invoices", "list"], 0);
    assert_eq!(list["total"], 1);
    assert_eq!(list["invoices"][0]["id"], id.as_str());
    let human = cli.run(&["--profile", "test", "invoices", "list"]);
    assert!(human.status.success());
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(text.contains("1 invoice"), "{text}");
    assert!(text.contains("Acme"), "{text}");

    let collect = cli.json(&["--profile", "test", "collect"], 0);
    let run = collect["run_id"].as_str().unwrap().to_owned();
    assert_eq!(collect["mode"], "ready");
    // Status follows the submitted collection for this organization.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let status = cli.json(&["--profile", "test", "status"], 0);
        if status["run"]["id"] == run.as_str() && status["running"] == false {
            assert_eq!(status["run"]["mode"], "ready");
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{status}");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(cli.untouched_local_storage());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failures_have_meaningful_exit_codes() {
    let server = Server::start("serve", "127.0.0.1", 0);
    let (org, token) = provision(&server, &["upload"]).await;
    let cli = Cli::new(&token);
    cli.add_profile("upload", &server.url, &org);
    cli.json(&["profile", "default", "upload"], 0);
    cli.add_profile("offline", "http://127.0.0.1:1", &org);

    // Upload-only credentials cannot read status or start collection (403).
    cli.fails(&["status"], 4, "auth");
    cli.fails(&["collect"], 4, "auth");
    // Invalid input fails locally, before any request.
    cli.fails(&["invoices", "frobnicate"], 2, "usage");
    let not_pdf = cli.file("note.txt", "not a pdf");
    cli.fails(&["invoices", "upload", &not_pdf], 2, "usage");
    cli.fails(&["--profile", "missing", "status"], 3, "config");
    cli.fails(&["--profile", "offline", "status"], 7, "network");

    // A revoked or unknown credential is rejected (401).
    let stranger = Cli::new("not-a-real-token");
    stranger.add_profile("test", &server.url, &org);
    stranger.fails(&["--profile", "test", "status"], 4, "auth");

    // Unknown integrations in a collection request are not found (404).
    let (_, collector) = provision(&server, &["collect"]).await;
    let collect = Cli::new(&collector);
    collect.add_profile("test", &server.url, &org);
    collect.fails(
        &["--profile", "test", "collect", "--only", "x"],
        5,
        "not_found",
    );
    assert!(cli.untouched_local_storage());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opted_in_scans_missing_a_required_tag_are_held_not_exported() {
    let server = Server::start("serve", "127.0.0.1", 0);
    let (token_org, token) = provision(&server, &["upload"]).await;
    let (cookie, org) = admin(&server).await;
    assert_eq!(org, token_org);
    // An "error" group with no tag assigned blocks every automatic export in the organization.
    let group = reqwest::Client::new()
        .post(format!("{}/api/tag-groups", server.url))
        .header("cookie", &cookie)
        .header("X-Org", &org)
        .json(&json!({"name": "Cost center", "requirement": "error"}))
        .send()
        .await
        .unwrap();
    assert!(group.status().is_success(), "{}", group.status());
    let cli = Cli::new(&token);
    cli.add_profile("test", &server.url, &org);
    let pdf = cli.file("tagged.pdf", "%PDF-1.4\n% needs a cost center\n");
    let metadata = cli.file(
        "tagged.json",
        r#"{"vendor":"Acme","invoice_id":"INV-9","date":"2026-12-01","amount":1,"currency":"EUR"}"#,
    );
    let held = cli.upload(&pdf, Some(&metadata), true);
    assert_eq!(held["review"], "accepted");
    assert_eq!(held["export"], "held_for_tag");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_invoice_is_reviewed_without_the_web_page() {
    let server = Server::start("serve", "127.0.0.1", 0);
    let (org, token) = provision(&server, &["read", "edit", "erp", "upload"]).await;
    let (cookie, _) = admin(&server).await;
    let tag = reqwest::Client::new()
        .post(format!("{}/api/tags", server.url))
        .header("cookie", &cookie)
        .header("X-Org", &org)
        .json(&json!({"name": "House"}))
        .send()
        .await
        .unwrap();
    assert!(tag.status().is_success());
    let cli = Cli::new(&token);
    cli.add_profile("test", &server.url, &org);
    cli.json(&["profile", "default", "test"], 0);
    let pdf = cli.file("one.pdf", "%PDF-1.4\n% review me\n");
    let uploaded = cli.upload(&pdf, None, false);
    let id = uploaded["document_id"].as_str().unwrap();

    let inbox = cli.json(&["invoices", "list", "--status", "pending"], 0);
    assert_eq!(inbox["invoices"][0]["id"], id);
    let waits_for = json!(["missing vendor, number, date, total, currency, payment"]);
    assert_eq!(inbox["invoices"][0]["waits_for"], waits_for);
    let shown = cli.json(&["invoices", "show", id], 0);
    assert_eq!(shown["invoice"]["source"], "scan");
    assert_eq!(
        shown["missing"],
        json!(["vendor", "number", "date", "total", "currency", "payment"])
    );
    assert_eq!(shown["erp"]["erps"], json!([]));
    assert_eq!(shown["erp"]["bank"], Value::Null);

    cli.fails(&["invoices", "ignore", id, "wrong"], 5, "not_found");
    // Nothing is accepted without its values, and a typing mistake creates no vendor.
    cli.fails(&["invoices", "accept", id], 2, "rejected");
    cli.fails(&["invoices", "set", id, "--vendor", "Acme"], 5, "not_found");
    cli.fails(&["invoices", "set", id, "--tag", "Huose"], 5, "not_found");
    let wrong = cli.json(&["invoices", "set", id, "--date", "1.2.2026"], 2);
    let message = wrong["error"]["message"].as_str().unwrap();
    assert!(message.contains("must look like 2025-01-31"), "{message}");
    let set = [
        "invoices",
        "set",
        id,
        "--vendor",
        "Acme",
        "--new-vendor",
        "--number",
        "A-1",
        "--date",
        "2026-12-01",
        "--total",
        "120.00",
        "--net",
        "100.00",
        "--taxes",
        "20:100.00:20.00",
        "--currency",
        "EUR",
        "--payment",
        "direct_debit",
        "--tag",
        "house",
    ];
    let saved = cli.json(&set, 0);
    assert_eq!(saved["missing"], json!([]));
    assert_eq!(saved["invoice"]["amount"], 120.0);
    assert_eq!(saved["tags"], json!(["House"]));
    assert_eq!(saved["details"]["fields"]["subtotal"], "100.00");
    assert_eq!(saved["details"]["tax_breakdown"][0]["tax_amount"], "20.00");

    // The tag of a part cannot be removed, and then nothing else is saved either.
    let send = async |path: &str, body: Value| -> Value {
        let request = reqwest::Client::new()
            .post(format!("{}{path}", server.url))
            .header("cookie", &cookie)
            .header("x-org", &org)
            .json(&body);
        let reply = request.send().await.unwrap().error_for_status().unwrap();
        reply.json().await.unwrap()
    };
    let group = send("/api/tag-groups", json!({"name": "Flat"})).await["id"].clone();
    let mut parts = Vec::new();
    for name in ["North", "South"] {
        let tag = send("/api/tags", json!({"name": name, "group_id": group})).await;
        parts.push(json!({"tag": tag["id"], "share": "50"}));
    }
    let shares = json!({"basis": "percent", "parts": parts});
    send(&format!("/api/documents/{id}/shares"), shares).await;
    let remove = [
        "invoices",
        "set",
        id,
        "--number",
        "A-2",
        "--remove-tag",
        "north",
    ];
    cli.fails(&remove, 2, "rejected");
    let shown = cli.json(&["invoices", "show", id], 0);
    assert_eq!(shown["invoice"]["invoice_id"], "A-1");
    assert_eq!(shown["tags"].as_array().unwrap().len(), 3);
    // Another tag of the group ends the division.
    let other = [
        "invoices",
        "set",
        id,
        "--remove-tag",
        "north",
        "--tag",
        "south",
    ];
    assert_eq!(cli.json(&other, 0)["tags"].as_array().unwrap().len(), 2);

    let accepted = cli.json(&["invoices", "accept", id], 0);
    assert_eq!(accepted["changed"], 1);
    // Accepting it again is no error, even if a value was removed since.
    let removed = reqwest::Client::new()
        .patch(format!("{}/api/documents/{id}", server.url))
        .bearer_auth(&token)
        .header("x-org", &org)
        .json(&json!({"invoice_id": ""}));
    assert!(removed.send().await.unwrap().status().is_success());
    assert_eq!(
        cli.json(&["invoices", "show", id], 0)["missing"],
        json!(["number"])
    );
    cli.json(&["invoices", "accept", id], 0);
    let found = cli.json(&["invoices", "list", "--search", "acme"], 0);
    assert_eq!(found["total"], 1);
    let credit = [
        "invoices", "set", id, "--total", "-5.00", "--type", "refund",
    ];
    let credit = cli.json(&credit, 0);
    assert_eq!(credit["invoice"]["amount"], -5.0);
    assert_eq!(credit["invoice"]["type"], "refund");

    let file = cli.dir.path().join("saved.pdf");
    let download = ["invoices", "pdf", id, "--output", file.to_str().unwrap()];
    cli.json(&download, 0);
    assert!(std::fs::read(&file).unwrap().starts_with(b"%PDF-"));
    // An existing file is never replaced.
    cli.fails(&download, 2, "usage");
    cli.json(&["invoices", "text", id], 0);

    cli.json(&["vendors", "set", "acme", "--website", "acme.example"], 0);
    let vendors = cli.json(&["vendors", "list"], 0);
    assert_eq!(vendors["vendors"][0]["website"], "acme.example");
    for (given, saved) in [
        ("direct_debit", json!("direct_debit")),
        ("none", json!(null)),
    ] {
        cli.json(&["vendors", "set", "acme", "--usual-payment", given], 0);
        let vendors = cli.json(&["vendors", "list"], 0);
        assert_eq!(vendors["vendors"][0]["usual_payment"], saved);
    }
    cli.fails(
        &["vendors", "set", "acme", "--usual-payment", "cash"],
        2,
        "usage",
    );
    assert_eq!(cli.json(&["tags", "list"], 0)["tags"][0]["label"], "House");
    cli.json(&["questions", "list"], 0);
    cli.fails(
        &["questions", "answer", "x:y", "--decision", "reopen"],
        5,
        "not_found",
    );
    assert_eq!(cli.json(&["erp", "list"], 0)["connections"], json!([]));
    let states = cli.json(&["erp", "status"], 0);
    assert_eq!(states["bank_data"], "not_permitted");
    assert_eq!(states["invoices"][0]["id"], id);
    cli.fails(&["erp", "status", id, "no-such-id"], 5, "not_found");
    cli.fails(&["erp", "preview", id], 5, "not_found");
    cli.fails(&["invoices", "show", "no-such-id"], 5, "not_found");
    cli.fails(&["invoices", "show", "../settings"], 2, "usage");

    // The terminal interface starts with the same profile, but not without a terminal.
    cli.fails(&["tui"], 2, "usage");
    cli.fails(&["tui", "--theme", "pink"], 2, "usage");

    // A credential that only reads cannot change anything.
    let (_, reader) = provision(&server, &["read"]).await;
    let reader = Cli::new(&reader);
    reader.add_profile("test", &server.url, &org);
    reader.json(&["profile", "default", "test"], 0);
    assert_eq!(
        reader.json(&["invoices", "show", id], 0)["erp"],
        Value::Null
    );
    reader.fails(&["invoices", "set", id, "--note", "x"], 4, "auth");
    reader.fails(&["invoices", "accept", id], 4, "auth");
    assert!(cli.untouched_local_storage());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tags_and_rules_are_managed_without_the_web_page() {
    let server = Server::start("serve", "127.0.0.1", 0);
    let scopes = ["read", "edit", "upload", "tags:change", "rules:change"];
    let (org, token) = provision(&server, &scopes).await;
    let cli = Cli::new(&token);
    cli.add_profile("test", &server.url, &org);
    cli.json(&["profile", "default", "test"], 0);
    let refused = cli.json(&["tags", "add", "House"], 4);
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(message.contains("Settings, Server"), "{message}");
    let (cookie, _) = admin(&server).await;
    let settings = reqwest::Client::new()
        .put(format!("{}/api/settings", server.url))
        .header("cookie", &cookie)
        .json(&json!({"programs_manage_settings": true}));
    assert!(settings.send().await.unwrap().status().is_success());

    let group = ["tags", "group", "add", "Cost center"];
    let group = cli.json(&[&group[..], &["--requirement", "warning"]].concat(), 0);
    assert_eq!(group["group"]["requirement"], "warning");
    cli.fails(&["tags", "group", "set", "cost center"], 2, "usage");
    let rename = ["tags", "group", "set", "cost center", "--name", "Place"];
    assert_eq!(cli.json(&rename, 0)["group"]["requirement"], "warning");
    cli.json(&["tags", "add", "Hose", "--group", "place"], 0);
    cli.json(&["tags", "rename", "Place/Hose", "--name", "House"], 0);
    cli.json(&["tags", "add", "Checked"], 0);
    cli.fails(&["tags", "add", "checked"], 2, "rejected");
    cli.fails(&["tags", "add", "x", "--group", "Plaec"], 5, "not_found");

    let pdf = cli.file("one.pdf", "%PDF-1.4\n% rules\n");
    let uploaded = cli.upload(&pdf, None, false);
    let id = uploaded["document_id"].as_str().unwrap();
    let vendor = ["--vendor", "Acme", "--new-vendor", "--date", "2026-12-01"];
    cli.json(&[&["invoices", "set", id][..], &vendor].concat(), 0);

    cli.fails(&["rules", "add", "Acme", "--tag", "House"], 2, "usage");
    let missing = ["rules", "add", "x", "--vendor", "Acem", "--tag", "House"];
    cli.fails(&missing, 5, "not_found");
    let add = ["rules", "add", "Acme", "--vendor", "acme", "--tag"];
    let rule = cli.json(&[&add[..], &["House,Checked"]].concat(), 0);
    assert_eq!(rule["rule"]["enabled"], true);
    let texts = ["--pdf-text=- a, b", "--pdf-text", "c", "--subject", "d"];
    let other = ["rules", "add", "Other", "--tag", "House", "--disabled"];
    cli.json(&[&other[..], &texts].concat(), 0);
    cli.json(&["rules", "move", "other", "--to", "1"], 0);
    let rules = cli.json(&["rules", "list"], 0);
    let (first, second) = (&rules["rules"][0], &rules["rules"][1]);
    assert_eq!(first["name"], "Other");
    assert_eq!(first["enabled"], false);
    assert_eq!(
        first["summary"],
        json!([
            "subject contains \"d\"",
            "PDF contains \"- a, b\"",
            "PDF contains \"c\""
        ])
    );
    assert_eq!(second["position"], 2);
    assert_eq!(second["summary"], json!(["vendor is Acme"]));
    assert_eq!(second["tag_labels"], json!(["Place/House", "Checked"]));

    // A preview changes nothing, and its code only works while nothing else changed.
    let none = ["rules", "preview", "--since", "2027-01-01"];
    let none = cli.json(&[&none[..], &["--without-undated"]].concat(), 0);
    assert_eq!(none["report"]["invoices"], 0);
    let preview = cli.json(&["rules", "preview", "--since", "2026-12-01"], 0);
    assert_eq!(preview["report"]["effective_changed"], 1);
    let old = preview["code"].as_str().unwrap();
    cli.json(&["rules", "set", "Acme", "--tag", "House"], 0);
    cli.fails(&["rules", "apply", old], 6, "conflict");
    cli.fails(&["rules", "apply", "x"], 2, "usage");
    cli.fails(&["rules", "set", "Acme", "--tag", ","], 2, "usage");
    let preview = cli.json(&["rules", "preview"], 0);
    let code = preview["code"].as_str().unwrap();
    let applied = cli.json(&["rules", "apply", code], 0);
    assert_eq!(applied["report"]["applied"], true);
    let shown = cli.json(&["invoices", "show", id], 0);
    assert_eq!(shown["tags"], json!(["Place/House"]));

    cli.json(&["rules", "disable", "Acme"], 0);
    cli.json(&["rules", "enable", "Acme"], 0);
    cli.json(&["rules", "remove", "Other"], 0);
    cli.fails(&["tags", "remove", "House"], 2, "usage");
    let removed = cli.json(&["tags", "remove", "House", "--yes"], 0);
    assert_eq!(removed["invoices"], 1);
    assert_eq!(removed["disabled_rules"], json!(["Acme"]));
    cli.json(&["tags", "group", "remove", "Place"], 0);

    // A key for rules alone names tags and rules, but needs the ID of a vendor.
    let (_, token) = provision(&server, &["rules:change"]).await;
    let rules = Cli::new(&token);
    rules.add_profile("test", &server.url, &org);
    rules.json(&["profile", "default", "test"], 0);
    let list = rules.json(&["rules", "list"], 0);
    let vendor = list["rules"][0]["conditions"][0]["vendor_id"].as_str();
    let vendor = vendor.unwrap().to_owned();
    let add = ["rules", "add", "New", "--tag", "Checked", "--vendor"];
    rules.fails(&[&add[..], &["Acme"]].concat(), 4, "auth");
    rules.json(&[&add[..], &[&vendor]].concat(), 0);
    rules.fails(&["tags", "add", "No"], 4, "auth");
}

#[tokio::test]
async fn organizations_and_backups_are_managed_without_the_web_page() {
    let server = Server::start("serve", "127.0.0.1", 0);
    let scopes = ["organizations:change", "backups:create"];
    let (org, token) = provision(&server, &scopes).await;
    let cli = Cli::new(&token);
    cli.add_profile("test", &server.url, &org);
    cli.json(&["profile", "default", "test"], 0);
    let (cookie, _) = admin(&server).await;
    let put = async |path: &str, body: Value| {
        let request = reqwest::Client::new()
            .put(format!("{}{path}", server.url))
            .header("cookie", &cookie)
            .json(&body);
        assert!(request.send().await.unwrap().status().is_success());
    };
    put("/api/settings", json!({"programs_manage_settings": true})).await;

    let listed = cli.json(&["organizations", "list"], 0);
    assert_eq!(listed["organizations"][0]["id"], org.as_str());
    let options = ["--timezone", "Europe/Vienna", "--overdue-after", "0"];
    let more = ["--name", "Mine", "--price-notice", "40"];
    let set = [&["organizations", "set", &org][..], &options, &more].concat();
    let saved = cli.json(&set, 0);
    assert_eq!(saved["organization"]["timezone"], "Europe/Vienna");
    assert_eq!(saved["organization"]["price_notice_percent"], 40);
    let empty = ["organizations", "set", "mine", "--timezone", " "];
    assert!(cli.json(&empty, 0)["organization"]["timezone"].is_null());
    cli.fails(&["organizations", "set", "mine"], 2, "usage");
    cli.fails(
        &["organizations", "set", "other", "--name", "x"],
        5,
        "not_found",
    );
    let refused = cli.json(&["organizations", "add", "New"], 4);
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(message.contains("all organizations"), "{message}");

    let refused = cli.json(&["backups", "create"], 2);
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(message.contains("no backup folder"), "{message}");
    let folder = tempfile::tempdir().unwrap();
    let schedule = json!({"every": "off", "weekday": 0, "hour": 1, "timezone": "", "folder": folder.path(), "keep": 2, "credentials": false});
    put("/api/backup/schedule", schedule).await;
    let created = cli.json(&["backups", "create"], 0);
    assert_eq!(created["finished"], true);
    let name = created["backup"]["name"].as_str().unwrap();
    assert!(folder.path().join(name).is_file());
    let shown = cli.json(&["backups", "show"], 0);
    assert_eq!(shown["backups"]["last"]["name"], name);
    drop(folder);
    cli.fails(&["backups", "create"], 8, "server");
}

#[tokio::test]
async fn plugins_are_managed_without_the_web_page() {
    let server = Server::start("serve", "127.0.0.1", 0);
    let (org, token) = provision(&server, &["plugins:change"]).await;
    let cli = Cli::new(&token);
    cli.add_profile("test", &server.url, &org);
    cli.json(&["profile", "default", "test"], 0);
    let (cookie, _) = admin(&server).await;
    let folder = tempfile::tempdir().unwrap();
    let publish = |version: &str| {
        let shop = json!({"id": "shop", "name": "My Shop", "version": version, "homepage": "https://shop.example.com", "startUrl": "https://shop.example.com", "checkAuth": [], "startAuth": [], "getDocuments": []});
        std::fs::write(folder.path().join("shop.json"), shop.to_string()).unwrap();
    };
    publish("1");
    let source = json!({"name": "Local", "source_type": "local", "location": folder.path()});
    let settings = json!({"programs_manage_settings": true});
    for (method, path, body) in [
        (reqwest::Method::PUT, "/api/settings", settings),
        (reqwest::Method::POST, "/api/plugin-sources", source),
    ] {
        let request = reqwest::Client::new()
            .request(method, format!("{}{path}", server.url))
            .header("cookie", &cookie)
            .header("X-Org", &org)
            .header("X-BillCraft-Admin", "1")
            .json(&body);
        let response = request.send().await.unwrap();
        assert!(response.status().is_success(), "{path}");
    }

    let offered = cli.json(&["plugins", "available", "--source", "Local"], 0);
    assert_eq!(offered["plugins"][0]["id"], "shop", "{offered}");
    let install = ["plugins", "install", "shop", "--source", "Local"];
    let installed = cli.json(&install, 0);
    assert_eq!(installed["plugin"]["version"], "1");
    cli.json(&install, 2);
    let same = cli.json(&["plugins", "update", "My Shop"], 0);
    assert_eq!(same["updated"], false);
    publish("2");
    let checked = cli.json(&["plugins", "check"], 0);
    let found = |plugins: &Value| {
        let mut plugins = plugins["plugins"].as_array().unwrap().iter();
        plugins.find(|plugin| plugin["package"] == "shop").cloned()
    };
    assert_eq!(found(&checked).unwrap()["update"], "2");
    let updated = cli.json(&["plugins", "update", "My Shop"], 0);
    assert_eq!(updated["plugin"]["version"], "2");
    assert_eq!(updated["plugin"]["update"], Value::Null);
    cli.fails(&["plugins", "remove", "My Shop"], 2, "usage");
    cli.fails(&["plugins", "remove", "nothing", "--yes"], 5, "not_found");
    cli.json(&["plugins", "remove", "My Shop", "--yes"], 0);
    assert!(found(&cli.json(&["plugins", "list"], 0)).is_none());
}

#[tokio::test]
async fn integrations_are_managed_without_the_web_page() {
    let server = Server::start("serve", "127.0.0.1", 0);
    let scopes = ["read", "integrations:change"];
    let (org, token) = provision(&server, &scopes).await;
    let cli = Cli::new(&token);
    cli.add_profile("test", &server.url, &org);
    cli.json(&["profile", "default", "test"], 0);
    let (cookie, _) = admin(&server).await;
    let send = async |method: reqwest::Method, path: &str, body: Value| {
        let request = reqwest::Client::new()
            .request(method, format!("{}{path}", server.url))
            .header("cookie", &cookie)
            .header("X-Org", &org)
            .header("X-BillCraft-Admin", "1")
            .json(&body);
        let response = request.send().await.unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        assert!(status.is_success(), "{path}: {body}");
    };
    let settings = json!({"programs_manage_settings": true});
    send(reqwest::Method::PUT, "/api/settings", settings).await;

    let email = ["integrations", "add", "email", "--name", "Mail"];
    cli.fails(&email, 2, "usage");
    let server_options = ["--server", "imap.example.com", "--username", "me"];
    let added = cli.json(&[&email[..], &server_options].concat(), 0);
    let id = added["integration"]["id"].as_str().unwrap();
    assert_eq!(added["integration"]["email"]["imap_port"], 993);
    let mailboxes = ["--mailboxes", "INBOX,Bills", "--since", "2026-01-01"];
    let set = ["integrations", "set", "mail"];
    let saved = cli.json(&[&set[..], &mailboxes].concat(), 0);
    let mail = &saved["integration"]["email"];
    assert_eq!(mail["mailboxes"], json!(["INBOX", "Bills"]));
    assert_eq!(mail["imap_server"], "imap.example.com");
    let password = json!({"email": {"imap_server": "imap.example.com", "imap_port": 993, "username": "me", "password": "hunter2"}});
    let path = format!("/api/integrations/{id}");
    send(reqwest::Method::PATCH, &path, password).await;
    let other = cli.json(&[&set[..], &["--server", "evil.example"]].concat(), 4);
    let message = other["error"]["message"].as_str().unwrap();
    assert!(message.contains("Only a person"), "{message}");
    cli.json(&["integrations", "disable", id], 0);
    let shown = cli.json(&["integrations", "show", "Mail"], 0);
    assert_eq!(shown["integration"]["in_run_all"], false);
    assert!(!shown.to_string().contains("hunter2"));

    let test = ["integrations", "add", "test", "--config"];
    for wrong in ["coutn=3", "files=pdf", "count=many"] {
        cli.fails(&[&test[..], &[wrong]].concat(), 2, "rejected");
    }
    let options = [
        "count=3",
        "--config",
        "content=series",
        "--config=twice=yes",
    ];
    let added = cli.json(&[&test[..], &options].concat(), 0);
    assert_eq!(added["integration"]["config"]["count"], 3);
    let plugins = cli.json(&["integrations", "plugins"], 0);
    assert!(plugins.to_string().contains("e_invoice"), "{plugins}");
    cli.fails(&["integrations", "add", "nothing"], 5, "not_found");
    cli.fails(&["integrations", "remove", "Mail"], 2, "usage");
    cli.json(&["integrations", "remove", "Mail", "--yes"], 0);
    cli.json(
        &["integrations", "add", "Test invoices", "--name", "More"],
        0,
    );
    cli.json(&["integrations", "remove", "More", "--yes"], 0);
    let left = cli.json(&["integrations", "list"], 0);
    assert_eq!(left["integrations"].as_array().unwrap().len(), 1);
}
