//! Who sends a request, and what that person may do.
use super::*;
use crate::people::{sign_ins::SignedIn, Person, Role};
use axum::http::{HeaderValue, Method};

/// Slows down guessing.
pub(super) struct Slowdown {
    /// Of passwords, for each name. A stranger can trigger this one, so it is short. Someone who
    /// keeps guessing can still hold up the password of a person, but not their passkey.
    pub passwords: Attempts,
    /// Of codes, for each person. Only someone who knows the password gets this far.
    pub codes: Attempts,
    /// Of the password of someone who is signed in.
    pub own: Attempts,
}

impl Default for Slowdown {
    fn default() -> Self {
        Self {
            passwords: Attempts::new(15),
            codes: Attempts::new(15 * 60),
            own: Attempts::new(60),
        }
    }
}

/// The attempts that failed or still run, for each name.
pub(super) struct Attempts {
    /// The longest wait in seconds.
    longest: u64,
    open: Mutex<HashMap<String, (u32, Instant)>>,
}

impl Attempts {
    const FREE: u32 = 5;
    const MAX_NAMES: usize = 10_000;
    /// Seconds after which earlier attempts are forgotten.
    const MEMORY: u64 = 60 * 60;

    fn new(longest: u64) -> Self {
        Self {
            longest,
            open: Default::default(),
        }
    }

    /// Nobody has a longer name.
    fn key(name: &str) -> String {
        name.chars().take(200).collect()
    }

    /// Counts an attempt before its check, so that many at once do not get through together.
    /// `succeeded` takes it back.
    pub fn start(&self, name: &str) -> Result<(), (StatusCode, Json<Value>)> {
        let mut open = self.open.lock().unwrap();
        let name = Self::key(name);
        let earlier = open.get(&name).copied();
        let earlier = earlier.filter(|(_, last)| last.elapsed().as_secs() < Self::MEMORY);
        let (count, last) = earlier.unwrap_or((0, Instant::now()));
        let wait = match count.checked_sub(Self::FREE) {
            Some(more) => 2u64.saturating_pow(more + 1).min(self.longest),
            None => 0,
        };
        let left = wait.saturating_sub(last.elapsed().as_secs());
        if left > 0 {
            return Err(err(
                StatusCode::TOO_MANY_REQUESTS,
                format!("Too many wrong attempts. Try again in {left} seconds"),
            ));
        }
        if !open.contains_key(&name) && open.len() >= Self::MAX_NAMES {
            open.retain(|_, (_, last)| last.elapsed().as_secs() < Self::MEMORY);
            // Made-up names have few attempts, so they go before the one that somebody guesses.
            if open.len() >= Self::MAX_NAMES {
                let least = open.iter().min_by_key(|(_, entry)| **entry);
                if let Some(least) = least.map(|(name, _)| name.clone()) {
                    open.remove(&least);
                }
            }
        }
        open.insert(name, (count.saturating_add(1), Instant::now()));
        Ok(())
    }

    pub fn succeeded(&self, name: &str) {
        self.open.lock().unwrap().remove(&Self::key(name));
    }
}

/// The sender of a request that is not automation.
#[derive(Clone, Debug)]
pub(super) enum Caller {
    /// A server without any sign-in. May do everything.
    Server,
    /// Someone who entered the server password. May only create an administrator, and becomes it.
    Setup,
    Person(Person),
    /// An administrator without a passkey and codes. May only set one of them up.
    Unsecured(Person),
}

impl Caller {
    pub fn role(&self) -> Role {
        match self {
            Caller::Server => Role::Admin,
            Caller::Person(person) => person.role,
            Caller::Setup | Caller::Unsecured(_) => Role::Reader,
        }
    }

    pub fn has_right(&self, right: &str) -> bool {
        match self {
            Caller::Server => true,
            Caller::Person(person) => person.has_right(right),
            Caller::Setup | Caller::Unsecured(_) => false,
        }
    }

    pub fn sees(&self, org: &str) -> bool {
        match self {
            Caller::Server => true,
            Caller::Person(person) => person.sees(org),
            Caller::Setup | Caller::Unsecured(_) => false,
        }
    }
}

/// What an administrator may do before they have a passkey or codes.
const SECOND_STEP: &[(&str, &str)] = &[
    ("GET", "/api/account/devices"),
    ("POST", "/api/account/passkeys/start"),
    ("POST", "/api/account/passkeys"),
    ("POST", "/api/account/codes/start"),
    ("POST", "/api/account/codes"),
];

/// Paths for each method.
type Routes = &'static [(&'static str, &'static [&'static str])];

/// Requests for readers and editors. Every other one needs an administrator, so that a new route
/// is closed until someone adds it here. `{}` stands for one part of the path.
const READER: Routes = &[
    (
        "GET",
        &[
            "/api/state",
            "/api/settings",
            "/api/orgs",
            "/api/documents",
            "/api/documents/{}",
            "/api/invoices",
            "/api/documents/zip",
            "/api/documents/{}/pdf",
            "/api/documents/{}/text",
            "/api/documents/{}/payment",
            "/api/documents/{}/payment-code",
            "/api/documents/{}/payment-reminders",
            "/api/documents/{}/payment/pages/{}",
            "/api/documents/{}/payment/pages/{}/boxes",
            "/api/documents/{}/payment/pages/{}/place",
            "/api/pdf-text",
            "/api/tags",
            "/api/tag-groups",
            "/api/tagging-rules",
            "/api/vendors",
            "/api/integrations",
            "/api/missed-mails",
            "/api/plugins",
            "/api/destinations",
            "/api/attention",
            "/api/run",
            "/api/runs",
            "/api/erp-states",
            "/api/erp-transfers/{}",
            "/api/erp-links/{}",
            "/api/erp-payments/{}",
            "/api/credit-links/{}",
            "/api/supplier-providers",
            "/api/account/devices",
            "/api/account/sign-ins",
            "/api/account/keys",
            "/api/v1/invoices",
            "/api/v1/payments",
        ],
    ),
    (
        "POST",
        &[
            "/api/invoices",
            "/api/documents/zip",
            "/api/documents/export-validation",
            "/api/account/passkeys/start",
            "/api/account/passkeys",
            "/api/account/passkeys/{}/remove",
            "/api/account/codes/start",
            "/api/account/codes",
            "/api/account/codes/remove",
            "/api/account/recovery-codes",
            "/api/account/keys",
        ],
    ),
    (
        "PUT",
        &[
            "/api/account/password",
            "/api/account/language",
            "/api/account/guide",
            "/api/account/keys/{}",
        ],
    ),
    (
        "DELETE",
        &[
            "/api/account/keys/{}",
            "/api/account/sign-ins",
            "/api/account/sign-ins/{}",
        ],
    ),
];
const EDITOR: Routes = &[
    (
        "GET",
        &[
            "/api/documents/missing-totals",
            "/api/documents/{}/same-invoice",
            "/api/payment-reminders/{}/choices",
            "/api/erp-connections",
            "/api/erp-mappings",
            "/api/booking-exports",
            "/api/payment-files",
            "/api/payment-files/{}/xml",
            "/api/vendors/{}/merge/{}",
            "/api/vendors/{}/auto-accept-offer",
        ],
    ),
    (
        "POST",
        &[
            "/api/documents/upload",
            "/api/documents/delete",
            "/api/documents/restore",
            "/api/documents/purge",
            "/api/documents/status",
            "/api/documents/export",
            "/api/documents/check-types",
            "/api/documents/missing-totals",
            "/api/documents/tags",
            "/api/documents/{}/type",
            "/api/documents/{}/same-invoice",
            "/api/documents/{}/is-invoice",
            "/api/documents/{}/tags",
            "/api/documents/{}/shares",
            "/api/documents/{}/tags/{}/reset",
            "/api/documents/{}/tag-groups/{}/reset",
            "/api/documents/{}/tag-groups/{}/clear",
            "/api/documents/{}/payment/analyze",
            "/api/documents/{}/supplier-lookup",
            "/api/company-search",
            "/api/vendors",
            "/api/vendors/{}/merge/{}",
            "/api/missed-mails/{}/dismiss",
            "/api/payment-reminders/{}",
            "/api/attention/decisions",
            "/api/erp-preview",
            "/api/erp-transfers",
            "/api/erp-transfers/{}",
            "/api/erp-links",
            "/api/erp-links/{}",
            "/api/booking-exports",
            "/api/booking-exports/retry",
            "/api/booking-exports/preview",
            "/api/payment-files",
            "/api/payment-files/{}/take-back",
            "/api/run",
            "/api/run/stop",
            "/api/integrations/{}/run",
        ],
    ),
    ("PUT", &["/api/payment-files/accounts"]),
    (
        "PATCH",
        &[
            "/api/documents/{}",
            "/api/documents/{}/vendor",
            "/api/documents/{}/payment-review",
            "/api/vendors/{}",
        ],
    ),
    (
        "DELETE",
        &[
            "/api/documents/{}/tags/{}",
            "/api/vendors/{}",
            "/api/vendors/{}/mail-decisions/{}",
            "/api/vendors/{}/layouts/{}/{}",
        ],
    ),
];

/// Requests for editors whom an administrator gave the right. See `people::RIGHTS`.
const RIGHTS: &[(&str, Routes)] = &[
    (
        "tags:change",
        &[
            (
                "POST",
                &["/api/tags", "/api/tag-groups", "/api/saved-shares"],
            ),
            (
                "PATCH",
                &["/api/tags/{}", "/api/tag-groups/{}", "/api/saved-shares/{}"],
            ),
            (
                "DELETE",
                &["/api/tags/{}", "/api/tag-groups/{}", "/api/saved-shares/{}"],
            ),
        ],
    ),
    (
        "rules:change",
        &[
            (
                "POST",
                &[
                    "/api/tagging-rules",
                    "/api/tagging-rules/order",
                    "/api/tagging-rules/reevaluate",
                ],
            ),
            ("PATCH", &["/api/tagging-rules/{}"]),
            ("DELETE", &["/api/tagging-rules/{}"]),
        ],
    ),
    (
        "mappings:read",
        &[
            ("GET", &["/api/erp-sync", "/api/erp-vendors"]),
            // Only compares with the ERP.
            ("POST", &["/api/erp-mappings/check"]),
        ],
    ),
    (
        "mappings:change",
        &[
            ("PUT", &["/api/erp-mappings", "/api/erp-mappings/exclusion"]),
            (
                "POST",
                &[
                    "/api/erp-mappings/search",
                    "/api/erp-sync/check",
                    "/api/erp-backfill",
                    "/api/erp-backfill/send",
                    "/api/erp-vendors/start",
                    "/api/erp-vendors/decide",
                    "/api/erp-vendors/unlinked",
                    "/api/erp-vendors/create",
                ],
            ),
            ("DELETE", &["/api/erp-backfill"]),
        ],
    ),
    (
        "organizations:change",
        &[("POST", &["/api/orgs"]), ("PATCH", &["/api/orgs/{}"])],
    ),
    (
        "integrations:read",
        &[("GET", &["/api/integrations/{}/test-invoices"])],
    ),
    (
        "integrations:change",
        &[
            // The browser of an integration while it runs. Its handlers check the organization,
            // because pictures have no X-Org header.
            ("GET", &["/api/live/{}/screen"]),
            (
                "POST",
                &[
                    "/api/live/{}/input",
                    "/api/live/{}/signed-in",
                    "/api/integrations",
                    "/api/integrations/{}/test-sign-in",
                    "/api/integrations/{}/read-again",
                    "/api/integrations/{}/forget-session",
                    "/api/integrations/{}/load-options",
                    "/api/integrations/{}/choose",
                    "/api/email/test",
                ],
            ),
            ("PATCH", &["/api/integrations/{}"]),
            (
                "DELETE",
                &["/api/integrations/{}", "/api/integrations/{}/test-invoices"],
            ),
        ],
    ),
    (
        "plugins:read",
        &[(
            "GET",
            &[
                "/api/plugin-sources",
                "/api/plugins/catalog",
                "/api/plugins/pending",
                // Whether the plugins are on, without their keys.
                "/api/erp-connection",
                "/api/payment-ocr",
            ],
        )],
    ),
    (
        // Only plugins from the sources that an administrator chose, see `check_managed`.
        "plugins:change",
        &[
            ("GET", &["/api/plugins/{}/preview"]),
            (
                "POST",
                &[
                    "/api/plugins/install",
                    "/api/plugins/{}/check",
                    "/api/plugins/{}/update",
                ],
            ),
            ("DELETE", &["/api/plugins/{}"]),
        ],
    ),
    (
        "plugins:approve",
        &[
            (
                "PUT",
                &[
                    "/api/supplier-providers/{}",
                    "/api/supplier-providers/{}/credential",
                    "/api/payment-ocr",
                    // Only to approve an updated plugin again, see `financial::set_enabled`.
                    "/api/erp-connection/enabled",
                ],
            ),
            (
                "POST",
                &[
                    "/api/supplier-providers/{}/reconcile",
                    "/api/payment-ocr/test",
                    "/api/payment-ocr/template-schema",
                ],
            ),
            ("DELETE", &["/api/payment-ocr/key/{}"]),
        ],
    ),
];

fn matches(pattern: &str, path: &str) -> bool {
    let (mut pattern, mut path) = (pattern.split('/'), path.split('/'));
    loop {
        match (pattern.next(), path.next()) {
            (None, None) => return true,
            (Some("{}"), Some(part)) if !part.is_empty() => {}
            (Some(expected), Some(part)) if expected == part => {}
            _ => return false,
        }
    }
}

fn listed(table: Routes, method: &Method, path: &str) -> bool {
    // axum answers HEAD with the GET handler.
    let method = if method == Method::HEAD {
        "GET"
    } else {
        method.as_str()
    };
    table
        .iter()
        .filter(|(listed, _)| *listed == method)
        .flat_map(|(_, patterns)| patterns.iter())
        .any(|pattern| matches(pattern, path))
}

/// Whether the role or the rights of a person permit a request.
pub(super) fn permits(person: &Person, method: &Method, path: &str) -> bool {
    person.role >= needed(method, path)
        || RIGHTS
            .iter()
            .any(|(right, table)| person.has_right(right) && listed(table, method, path))
}

/// The least role that may send a request without a special right.
fn needed(method: &Method, path: &str) -> Role {
    let listed = |table| listed(table, method, path);
    // A fixed path such as /api/documents/upload also matches a pattern, but never one of a
    // lower role: the test below compares them.
    if listed(EDITOR) {
        Role::Editor
    } else if listed(READER) {
        Role::Reader
    } else {
        Role::Admin
    }
}

/// Whether people have to sign in. A server with people never opens up when its own password is
/// removed.
pub(super) fn protected(web: &Web) -> anyhow::Result<bool> {
    Ok(web.password.is_some() || web.app.store.has_people()?)
}

/// Whether the server password still creates administrators. It has no second step, so it stops
/// once an administrator has one. The person who runs the server can allow it with a setting.
pub(super) fn server_password_works(web: &Web) -> anyhow::Result<bool> {
    Ok(web.password.is_some()
        && (web.password_rescue || !web.app.store.has_secured_administrator()?))
}

pub(super) fn storage_unavailable() -> (StatusCode, Json<Value>) {
    err(
        StatusCode::INTERNAL_SERVER_ERROR,
        "BillCraft cannot read who has access. See the server log",
    )
}

/// Who sends the request, if they are signed in.
pub(super) fn caller(
    web: &Web,
    headers: &HeaderMap,
) -> Result<Option<Caller>, (StatusCode, Json<Value>)> {
    let failed = |error: anyhow::Error| {
        eprintln!("Could not read who has access: {error:#}");
        storage_unavailable()
    };
    if !protected(web).map_err(failed)? {
        return Ok(Some(Caller::Server));
    }
    let Some(token) = session_cookie(headers) else {
        return Ok(None);
    };
    let Some(SignedIn {
        person,
        second_step,
    }) = web.app.store.signed_in(&token).map_err(failed)?
    else {
        return Ok(None);
    };
    match person {
        None => {
            let works = server_password_works(web).map_err(failed)?;
            Ok(works.then_some(Caller::Setup))
        }
        // Read again for every request, so that a change of the rights counts at once.
        Some((id, stamp)) => {
            let person = web.app.store.person(&id).map_err(failed)?;
            let Some(person) = person.filter(|person| person.stamp == stamp) else {
                return Ok(None);
            };
            if person.role != Role::Admin {
                return Ok(Some(Caller::Person(person)));
            }
            let secured = web.app.store.is_secured_administrator(&id);
            Ok(match (secured.map_err(failed)?, second_step) {
                (true, true) => Some(Caller::Person(person)),
                // Only the password so far, for example before they became an administrator.
                (true, false) => None,
                (false, _) => Some(Caller::Unsecured(person)),
            })
        }
    }
}

/// Lets a signed-in person through if their role and organizations permit the request. After
/// this, `X-Org` names an organization that the person sees.
pub(super) fn admit(
    web: &Web,
    caller: &Caller,
    req: &mut Request,
) -> Result<(), (StatusCode, Json<Value>)> {
    if let Caller::Setup = caller {
        if *req.method() == Method::POST && req.uri().path() == "/api/administrator" {
            return Ok(());
        }
        let message = "The server password only creates an administrator. Do that first";
        let refused = json!({"error": message, "needsAdministrator": true});
        return Err((StatusCode::FORBIDDEN, Json(refused)));
    }
    if let Caller::Unsecured(_) = caller {
        let request = (req.method().as_str(), req.uri().path());
        if SECOND_STEP.contains(&request) {
            return Ok(());
        }
        let message = "Administrators need a passkey or codes from an app. Set one up first";
        let refused = json!({"error": message, "needsSecondStep": true});
        return Err((StatusCode::FORBIDDEN, Json(refused)));
    }
    let (method, path) = (req.method(), req.uri().path());
    let permitted = match caller {
        Caller::Person(person) => permits(person, method, path),
        _ => caller.role() >= needed(method, path),
    };
    if !permitted {
        return Err(err(
            StatusCode::FORBIDDEN,
            "Your role does not permit this. Ask an administrator",
        ));
    }
    if caller.role() == Role::Admin {
        return Ok(());
    }
    let chosen = req.headers().get("x-org").filter(|id| !id.is_empty());
    let chosen = chosen.map(|id| id.to_str().unwrap_or_default().to_owned());
    let reads = matches!(*req.method(), Method::GET | Method::HEAD);
    let org = web.app.store.read(|state| {
        let mut seen = state.organizations.iter().map(|org| &org.id);
        let mut visible = seen.by_ref().filter(|id| caller.sees(id));
        match &chosen {
            Some(chosen) => {
                let visible: Vec<_> = visible.collect();
                let found = visible.iter().find(|id| **id == chosen);
                // A page can still have an organization selected that the person lost.
                found
                    .or(visible.first().filter(|_| reads))
                    .map(|id| (*id).clone())
            }
            None => visible.next().cloned(),
        }
    });
    let own_account = req.uri().path().starts_with("/api/account/");
    match org {
        Some(org) => {
            let org = HeaderValue::from_str(&org)
                .map_err(|_| err(StatusCode::NOT_FOUND, "Unknown organization"))?;
            req.headers_mut().insert("x-org", org);
            Ok(())
        }
        None if own_account => Ok(()),
        None if chosen.is_some() && !reads => {
            Err(err(StatusCode::NOT_FOUND, "Unknown organization"))
        }
        None => Err(err(
            StatusCode::FORBIDDEN,
            "You have no organization yet. Ask an administrator",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every route of the router with its methods.
    fn routes() -> Vec<(String, String)> {
        let source = include_str!("../web.rs");
        let start = source.find("let api = Router::new()").unwrap();
        let end = start + source[start..].find("require_login").unwrap();
        let mut found = vec![];
        for route in source[start..end].split(".route(").skip(1) {
            let path = route.split('"').nth(1).unwrap();
            let parts = path.split('/').map(|part| match part {
                part if part.starts_with('{') => "{}",
                part => part,
            });
            let path = parts.collect::<Vec<_>>().join("/");
            let rest = route.split_once(',').unwrap().1;
            for method in ["get", "post", "put", "patch", "delete"] {
                let call = format!("{method}(");
                let called = rest.match_indices(&call);
                let called = called.filter(|(at, _)| {
                    !rest[..*at].ends_with(|c: char| c.is_alphanumeric() || c == '_')
                });
                if called.count() > 0 {
                    found.push((method.to_uppercase(), path.clone()));
                }
            }
        }
        found
    }

    #[test]
    fn roles_only_name_routes_that_exist() {
        let routes = routes();
        assert!(routes.len() > 150, "{}", routes.len());
        for (method, patterns) in READER.iter().chain(EDITOR) {
            for pattern in *patterns {
                let route = (method.to_string(), pattern.to_string());
                assert!(routes.contains(&route), "{method} {pattern}");
            }
        }
    }

    #[test]
    fn a_route_has_the_role_that_the_tables_name() {
        // A pattern with a placeholder must not open a fixed route next to it.
        for (method, path) in routes() {
            let listed = |table: Routes| {
                let mut entries = table.iter().filter(|(listed, _)| *listed == method);
                entries.any(|(_, patterns)| patterns.contains(&path.as_str()))
            };
            let expected = match (listed(EDITOR), listed(READER)) {
                (true, true) => panic!("{method} {path} is listed twice"),
                (true, false) => Role::Editor,
                (false, true) => Role::Reader,
                (false, false) => Role::Admin,
            };
            let example = path.replace("{}", "some-id");
            let method = Method::from_bytes(method.as_bytes()).unwrap();
            assert_eq!(needed(&method, &example), expected, "{method} {path}");
        }
    }

    #[test]
    fn each_right_opens_its_own_routes_only() {
        let person = |right: &str| -> Person {
            serde_json::from_value::<crate::people::Input>(json!({"name": "", "role": "editor"}))
                .map(|input| Person {
                    id: String::new(),
                    name: input.name,
                    role: input.role,
                    all_organizations: false,
                    organizations: vec![],
                    rights: vec![right.into()],
                    created_at: String::new(),
                    language: String::new(),
                    guide: String::new(),
                    stamp: String::new(),
                })
                .unwrap()
        };
        let routes = routes();
        for (right, table) in RIGHTS {
            assert!(crate::people::RIGHTS.contains(right), "{right}");
            for (method, patterns) in *table {
                for pattern in *patterns {
                    let route = (method.to_string(), pattern.to_string());
                    assert!(routes.contains(&route), "{method} {pattern}");
                }
            }
        }
        for right in crate::people::RIGHTS {
            let person = person(right);
            for (method, path) in &routes {
                let named = RIGHTS.iter().any(|(listed, table)| {
                    let mut entries = table.iter().filter(|(listed, _)| listed == method);
                    person.has_right(listed)
                        && entries.any(|(_, patterns)| patterns.contains(&path.as_str()))
                });
                let method = Method::from_bytes(method.as_bytes()).unwrap();
                let example = path.replace("{}", "some-id");
                let expected = named || Role::Editor >= needed(&method, &example);
                let permitted = permits(&person, &method, &example);
                assert_eq!(permitted, expected, "{right}: {method} {path}");
            }
        }
    }

    #[test]
    fn settings_need_an_administrator() {
        for (method, path) in [
            ("PUT", "/api/settings"),
            ("GET", "/api/people"),
            ("GET", "/api/credentials"),
            ("GET", "/api/backup"),
            ("POST", "/api/tags"),
            ("PATCH", "/api/orgs/some-id"),
            ("PATCH", "/api/integrations/some-id"),
            ("POST", "/api/integrations/some-id/choose"),
            ("GET", "/api/live/some-id/screen"),
            ("GET", "/vnc/ws"),
            ("GET", "/vnc/vnc_lite.html"),
            ("GET", "/api/not-listed"),
        ] {
            let method = Method::from_bytes(method.as_bytes()).unwrap();
            assert_eq!(needed(&method, path), Role::Admin, "{method} {path}");
        }
        assert_eq!(needed(&Method::HEAD, "/api/state"), Role::Reader);
    }
}
