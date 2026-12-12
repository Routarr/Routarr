//! Penetration tests through the assembled router, as a remote client sends: authentication
//! cannot be walked around, user text is data and never SQL, a guessed webhook token fails closed,
//! and no answer carries a decrypted secret.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;

use super::{LogCapture, TestApp};

/// Send with an arbitrary `X-Api-Key`, returning the status.
async fn get_with_key(app: &TestApp, path: &str, key: &str) -> StatusCode {
    app.send(Request::get(path).header("x-api-key", key).body(Body::empty()).unwrap()).await.status
}

/// Log in and return the cookie, for the tests that need a live session.
async fn open_session(app: &TestApp) -> String {
    sign_in(app, &generated_password(app)).await
}

/// The same, for the two routes that change the key and are themselves behind
/// it: `TestApp::post` sends no credential, so a mode that demands one would
/// answer 401 and the test would prove nothing about the handler.
async fn post_with_key(app: &TestApp, path: &str, key: &str) -> super::TestResponse {
    app.send(
        Request::post(path)
            .header("x-api-key", key)
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .unwrap(),
    )
    .await
}

async fn delete_with_key(app: &TestApp, path: &str, key: &str) -> super::TestResponse {
    app.send(Request::delete(path).header("x-api-key", key).body(Body::empty()).unwrap()).await
}

/// The template a declared path was probed under, as `GRANTS` and the
/// contract write it.
pub(super) fn route_template(path: &str) -> String {
    path.strip_prefix("/api/v1").unwrap_or(path).replace("probe", "{id}")
}

/// Every route the API declares, read out of `main.rs`, both routers: a route moved into
/// `public` must fail the walk until somebody adds it to `OPEN` on purpose.
pub(super) fn declared_routes() -> Vec<(&'static str, String)> {
    let block = route_block();

    let mut routes = Vec::new();
    for (start, call) in block.match_indices(".route(") {
        // The call's own arguments, read to its closing parenthesis whatever
        // the lines it spans.
        let args = &block[start + call.len()..];
        let mut depth = 1;
        let end = args
            .char_indices()
            .find_map(|(at, c)| {
                match c {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                (depth == 0).then_some(at)
            })
            .expect("every `.route(` call is closed");
        let Some(rest) = args[..end].trim_start().strip_prefix('"') else { continue };
        let Some((path, handlers)) = rest.split_once('"') else { continue };
        for (needle, method) in [
            ("get(", "GET"),
            ("post(", "POST"),
            ("put(", "PUT"),
            ("delete(", "DELETE"),
            ("patch(", "PATCH"),
        ] {
            if handlers.contains(needle) {
                // `{id}` is a real segment to axum, so any value routes the
                // same, and none of these is reached without a key anyway.
                routes.push((method, format!("/api/v1{}", path.replace("{id}", "probe"))));
            }
        }
    }
    routes
}

/// The `public` and `protected` routers of `main.rs`, as written.
pub(super) fn route_block() -> &'static str {
    // Compile-time, so the test cannot pass by reading nothing: a path that
    // does not resolve fails the build rather than the assertion.
    const MAIN: &str = include_str!("../main.rs");

    let block = MAIN
        .split_once("let public = Router::new()")
        .expect("main.rs declares a `public` router")
        .1;
    // The webhook router authenticates by a token in the path, which is a
    // different mechanism with its own tests.
    block.split_once("let webhooks").expect("`webhooks` follows the two").0
}

/// The walk reads every route the routers declare, however it is laid out:
/// `rustfmt` puts a long route over several lines, and a route the walk
/// cannot read is a route it never probes.
#[test]
fn the_route_walk_reads_every_declared_route() {
    let declared = route_block().matches(".route(").count();
    let parsed: std::collections::HashSet<String> =
        declared_routes().into_iter().map(|(_, path)| path).collect();
    assert_eq!(parsed.len(), declared, "the walk reads {} of {declared} routes", parsed.len());
}

/// What answers without a key: `/ping` for liveness, `/openapi.json` read before a key is held,
/// what the shell needs to show a gate, and the OIDC pair, since neither leg of the redirect
/// carries a session.
pub(super) const OPEN: &[(&str, &str)] = &[
    ("GET", "/api/v1/ping"),
    ("GET", "/api/v1/openapi.json"),
    ("GET", "/api/v1/localization"),
    ("GET", "/api/v1/localization/languages"),
    ("GET", "/api/v1/auth/mode"),
    ("POST", "/api/v1/auth/login"),
    ("POST", "/api/v1/auth/logout"),
    ("GET", "/api/v1/auth/oidc/start"),
    ("GET", "/api/v1/auth/oidc/callback"),
    ("POST", "/api/v1/auth/key-session"),
];

#[tokio::test]
async fn every_route_but_the_declared_few_refuses_a_request_with_no_key() {
    let app = TestApp::with_api_key("s3cret").await;
    let routes = declared_routes();

    // The counts are the guard on the guard: a parser that stops matching
    // returns an empty list, and every assertion below then passes without
    // probing anything at all.
    assert!(routes.len() > 40, "only {} route(s) parsed out of main.rs", routes.len());
    assert!(
        routes.iter().filter(|(method, _)| *method != "GET").count() > 10,
        "too few write verbs among {} route(s): the walk is not representative",
        routes.len()
    );

    for (method, path) in routes {
        if OPEN.contains(&(method, path.as_str())) {
            continue;
        }
        let request = Request::builder()
            .method(method)
            .uri(&path)
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .unwrap();
        let status = app.send(request).await.status;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path} was reachable without a key");
    }
}

/// A list nothing checks would let one of them be quietly closed. A sign-in route answers 404
/// outside its mode, so each is asked in its own.
#[tokio::test]
async fn the_open_routes_answer_without_a_key() {
    let keyed = TestApp::with_api_key("s3cret").await;
    let (forms, _dir) = forms_app("open-routes").await;
    let idp = super::fake_oidc::FakeOidc::start().await;
    let oidc = super::oidc::oidc_app(&idp).await;

    for (method, path) in OPEN {
        let app = match *path {
            "/api/v1/auth/login" => &forms,
            path if path.contains("/oidc/") => &oidc,
            _ => &keyed,
        };
        let request = Request::builder()
            .method(*method)
            .uri(*path)
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .unwrap();
        let status = app.send(request).await.status;
        assert!(
            ![StatusCode::UNAUTHORIZED, StatusCode::NOT_FOUND].contains(&status),
            "{method} {path} answered {status} without a key"
        );
        if *method == "GET" && !path.contains("/oidc/") {
            assert!(status.is_success(), "{method} {path} answered {status} without a key");
        }
    }
}

/// Each way of signing in answers in its own mode only. In every mode, a
/// request for the provider's start on an install without one logs an error
/// anyone reaching the port can repeat, and `/auth/login` checks a password a
/// former `forms` mode left behind.
#[tokio::test]
async fn a_sign_in_route_outside_its_mode_is_not_found_and_logs_no_error() {
    use tracing::instrument::WithSubscriber;
    use tracing_subscriber::layer::SubscriberExt;

    let app = TestApp::with_api_key("s3cret").await;
    let capture = LogCapture::default();
    let subscriber = tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_ansi(false).with_writer(capture.clone()));
    let answers = async {
        let start = Request::get("/api/v1/auth/oidc/start").body(Body::empty()).unwrap();
        let callback =
            Request::get("/api/v1/auth/oidc/callback?code=c&state=s").body(Body::empty()).unwrap();
        let login = Request::post("/api/v1/auth/login")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"username":"admin","password":"a long enough password"}"#))
            .unwrap();
        let mut statuses = Vec::new();
        for request in [start, callback, login] {
            statuses.push(app.send(request).await.status);
        }
        statuses
    }
    .with_subscriber(tracing::Dispatch::new(subscriber))
    .await;

    assert_eq!(answers, [StatusCode::NOT_FOUND; 3]);
    let log = capture.contents();
    assert!(!log.contains("ERROR") && !log.contains("WARN"), "{log}");
}

/// The keys are compared in constant time, but the comparison must still reject
/// every near-miss a brute-force or a copy-paste error would produce.
#[tokio::test]
async fn no_near_miss_key_is_accepted() {
    let app = TestApp::with_api_key("s3cret").await;

    for wrong in [
        "",        // empty
        " ",       // whitespace
        "s3cre",   // prefix
        "s3cret ", // trailing space, trimmed, so this one matches (see below)
        "s3crets", // suffix
        "S3CRET",  // wrong case
        "s3cret.", // trailing punctuation
        "0s3cret", // leading digit
    ] {
        let status = get_with_key(&app, "/api/v1/settings", wrong).await;
        // "s3cret " trims to "s3cret" and is a legitimate accept. Every other
        // entry must be rejected.
        if wrong.trim() == "s3cret" {
            assert_eq!(status, StatusCode::OK, "{wrong:?} should trim to a match");
        } else {
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{wrong:?} was wrongly accepted");
        }
    }
}

/// RFC 9110 requires a challenge on every 401. The one named is the scheme a
/// key is honoured under, and a Bearer challenge opens no browser dialog.
#[tokio::test]
async fn a_refused_key_names_the_scheme_to_use() {
    let app = TestApp::with_api_key("s3cret").await;

    for key in [None, Some("wrong"), Some("rtr_gone_x")] {
        let mut request = Request::get("/api/v1/settings");
        if let Some(key) = key {
            request = request.header("x-api-key", key);
        }
        let refused = app.send(request.body(Body::empty()).unwrap()).await;
        assert_eq!(refused.status, StatusCode::UNAUTHORIZED, "{key:?}");
        assert_eq!(refused.json["error"], "unauthorized", "{key:?}");
        assert_eq!(
            refused.header("www-authenticate").as_deref(),
            Some(r#"Bearer realm="Routarr""#),
            "{key:?}"
        );
    }
}

/// A `Bearer` token is accepted under that scheme however it is cased, as
/// HTTP compares a scheme. `Basic` and a bare token do not slip through.
#[tokio::test]
async fn only_the_bearer_scheme_is_honoured() {
    let app = TestApp::with_api_key("s3cret").await;

    let cases = [
        ("Bearer s3cret", StatusCode::OK),
        ("bearer s3cret", StatusCode::OK),
        ("BEARER s3cret", StatusCode::OK),
        ("Basic s3cret", StatusCode::UNAUTHORIZED),
        ("s3cret", StatusCode::UNAUTHORIZED),
        ("Bearers3cret", StatusCode::UNAUTHORIZED),
        ("Bearer  s3cret", StatusCode::OK), // extra space is trimmed
    ];

    for (header, expected) in cases {
        let request = Request::get("/api/v1/settings")
            .header("authorization", header)
            .body(Body::empty())
            .unwrap();
        assert_eq!(app.send(request).await.status, expected, "authorization: {header:?}");
    }
}

/// A page of another site can send a browser to `/health` with its cookie,
/// and a probe reaches every Arr and source and records what it found. Such a
/// request answers from the last probe, and the same request from this site
/// still probes.
#[tokio::test]
async fn a_cross_site_health_request_does_not_probe() {
    let arr = super::fake_arr::FakeArr::start().await;
    let app = TestApp::new().await;
    app.seed_instance_at("inst-1", "radarr", &arr.base_url).await;
    let health = |site: &'static str| {
        Request::get("/api/v1/health").header("sec-fetch-site", site).body(Body::empty()).unwrap()
    };

    app.send(health("cross-site")).await.assert_ok();
    assert_eq!(app.count("SELECT COUNT(*) FROM probe_results").await, 0, "probed for another site");
    // Another port of the same host is the same site, and its pages are another service's.
    app.send(health("same-site")).await.assert_ok();
    assert_eq!(app.count("SELECT COUNT(*) FROM probe_results").await, 0, "probed for a neighbour");

    app.send(health("same-origin")).await.assert_ok();
    assert!(app.count("SELECT COUNT(*) FROM probe_results").await > 0, "this site's probe ran");
}

/// The header name is case-insensitive per HTTP, and the middleware must honour
/// that or a proxy that normalises casing would lock everyone out.
#[tokio::test]
async fn the_key_header_name_is_case_insensitive() {
    let app = TestApp::with_api_key("s3cret").await;
    for name in ["x-api-key", "X-Api-Key", "X-API-KEY"] {
        let request =
            Request::get("/api/v1/settings").header(name, "s3cret").body(Body::empty()).unwrap();
        assert_eq!(app.send(request).await.status, StatusCode::OK, "header {name}");
    }
}

/// The search term flows into a `LIKE ? ESCAPE '\'`. A classic injection, a
/// wildcard, and the escape character itself must all be treated as data: the
/// query must succeed and match literally, never error and never widen.
#[tokio::test]
async fn the_search_parameter_cannot_inject_or_widen() {
    let app = TestApp::new().await;
    app.seed_library().await; // one movie: "My Neighbor Totoro"

    let hostile = [
        "'; DROP TABLE media;--",
        "' OR '1'='1",
        "%",  // LIKE wildcard: must not match everything
        "_",  // single-char wildcard
        "\\", // the escape character
        "Totoro' UNION SELECT * FROM instances--",
    ];

    for term in hostile {
        let encoded = urlencode(term);
        let response = app.get(&format!("/api/v1/library?search={encoded}")).await;
        response.assert_ok();
        // The table is intact and nothing was dropped: a follow-up query works.
        let count = response.json["pagination"]["total"].as_i64().unwrap();
        assert_eq!(count, 0, "{term:?} matched something it should not have");
    }

    let all = app.get("/api/v1/library").await;
    assert_eq!(all.json["pagination"]["total"], 1);

    // The positive control: a percent a title holds finds that title, and it alone.
    app.execute(&["INSERT INTO media (id, instance_id, arr_id, media_type, title, current_path,
                                      current_root_folder)
                   VALUES ('m-pct', 'inst-1', 990, 'movie', '100% Wolf', '/movies/standard/100',
                           '/movies/standard')"])
        .await;
    let found = app.get("/api/v1/library?search=100%25").await;
    let found = found.assert_ok()["data"].as_array().unwrap().clone();
    let titles: Vec<&str> = found.iter().map(|item| item["title"].as_str().unwrap()).collect();
    assert_eq!(titles, ["100% Wolf"]);
}

/// A category name is compared by value against rules and root folders, so it
/// is the kind of field an injection would target. The handler does better than
/// bind it: an allowlist refuses anything but letters, digits, `-` and `_`, so
/// the hostile string never reaches storage in the first place.
#[tokio::test]
async fn a_hostile_category_name_is_refused_by_the_allowlist() {
    let app = TestApp::new().await;

    for name in [
        "anime'); DROP TABLE categories;--",
        "a b", // a space is not on the allowlist
        "a/b",
        "a\'b",
        "../etc",
    ] {
        let created = app.post("/api/v1/categories", serde_json::json!({ "name": name })).await;
        assert_eq!(created.status, StatusCode::BAD_REQUEST, "{name:?} should be refused");
    }

    // No partial row was written: none of the hostile names is present.
    let list = app.get("/api/v1/categories").await;
    let names: Vec<String> = list
        .json
        .as_array()
        .or(list.json["data"].as_array())
        .unwrap()
        .iter()
        .filter_map(|c| c["name"].as_str().map(str::to_string))
        .collect();
    assert!(
        !names.iter().any(|n| n.contains("drop") || n.contains('/') || n.contains(' ')),
        "a hostile category name reached storage: {names:?}"
    );
}

/// A rule's condition values are JSON, stored and read back. A value crafted to
/// break out of the JSON or the SQL underneath must survive as an ordinary
/// string.
#[tokio::test]
async fn rule_condition_values_are_inert() {
    let app = TestApp::new().await;
    app.seed_library().await;

    let rule = serde_json::json!({
        "name": "x'); DROP TABLE rules;--",
        "priority": 10,
        "media_type": "movie",
        "match_mode": "all",
        "target_category": "anime",
        "conditions": [{ "type": "genre_contains", "value": ["'; DELETE FROM media;--"] }],
        "exclusions": []
    });
    app.post("/api/v1/rules", rule).await.assert_ok();

    // Both tables are intact.
    assert_eq!(app.get("/api/v1/rules").await.json.as_array().map(|a| a.len()), Some(1));
    assert_eq!(app.get("/api/v1/library").await.json["pagination"]["total"], 1);
}

/// An instance's API key is sealed at rest and appears in no answer, in the
/// clear or sealed: not the creation's, the edit's or the token rotation's,
/// not the list or the detail. The configuration export holds its own check.
#[tokio::test]
async fn an_arr_key_never_appears_in_a_response() {
    let app = TestApp::new().await;
    let secret = "super-secret-arr-key-8f3a";
    let instance = |name: &str| {
        serde_json::json!({
            "name": name, "instance_type": "radarr",
            "base_url": "http://radarr:7878", "api_key": secret,
            "enabled": true, "sync_interval_minutes": 15
        })
    };

    let created = app.post("/api/v1/instances", instance("Radarr")).await;
    let id = created.assert_ok()["id"].as_str().unwrap().to_string();
    let edited = app.put(&format!("/api/v1/instances/{id}"), instance("Radarr 4K")).await;
    let rotated =
        app.post(&format!("/api/v1/instances/{id}/webhook-token"), serde_json::json!({})).await;
    let mut answers = vec![
        ("the creation".to_string(), created.json.to_string()),
        ("the edit".into(), edited.assert_ok().to_string()),
        ("the rotation".into(), rotated.assert_ok().to_string()),
    ];
    for path in ["/api/v1/instances".to_string(), format!("/api/v1/instances/{id}")] {
        answers.push((path.clone(), app.text(&path).await));
    }

    for (answer, body) in answers {
        assert!(body.contains("Radarr"), "{answer} said something else: {body}");
        assert!(!body.contains(secret), "the Arr key leaked through {answer}");
        assert!(!body.contains("enc:v"), "the sealed key leaked through {answer}");
    }
}

/// The body cap stops an unauthenticated party from making the server buffer unbounded input.
#[tokio::test]
async fn an_oversized_body_is_refused() {
    let app = TestApp::new().await;

    let huge = serde_json::json!({ "settings": { "x": "A".repeat(3 * 1024 * 1024) } });
    let body = serde_json::to_vec(&huge).unwrap();
    let request = Request::put("/api/v1/settings")
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap();

    let status = app.send(request).await.status;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
}

/// A sign-in needs under a kilobyte, and a peer holding the 512 connections with bodies of the
/// 2 MiB every other route takes would hold a gigabyte before the first is refused.
#[tokio::test]
async fn a_sign_in_body_past_its_size_is_refused() {
    let (forms, _dir) = forms_app("sign-in-size").await;
    let keyed = TestApp::with_api_key("a-key-long-enough-for-the-api-key-mode").await;
    let padding = "A".repeat(32 * 1024);
    for (app, path, body) in [
        (&forms, "/api/v1/auth/login", serde_json::json!({ "username": padding, "password": "p" })),
        (&keyed, "/api/v1/auth/key-session", serde_json::json!({ "key": padding })),
    ] {
        let request = Request::post(path)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        assert_eq!(app.send(request).await.status, StatusCode::PAYLOAD_TOO_LARGE, "{path}");
    }
}

/// The webhook is the route anyone reaches: its token is checked before its body is read, so
/// a stranger's body costs nothing and a refusal says nothing about its shape.
#[tokio::test]
async fn a_webhook_with_a_wrong_token_is_refused_before_its_body() {
    let app = TestApp::new().await;
    app.seed_library().await;
    let post = |path: &str, body: &'static str| {
        let request = Request::post(path)
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap();
        app.send(request)
    };

    let refused = post("/api/v1/webhook/inst-1/wrong-token", "this is not json").await;
    assert_eq!(refused.status, StatusCode::NOT_FOUND, "{}", refused.json);
    let read = post("/api/v1/webhook/inst-1/tok", "this is not json").await;
    assert_eq!(read.status, StatusCode::BAD_REQUEST, "the control: the right token reads it");
}

/// Only `none` opens the door. Starting open is the one outcome a typo or a
/// spelling no release documented must never produce: each falls back to the
/// API key.
#[test]
fn only_none_opts_out_and_anything_else_keeps_the_key() {
    use crate::config::AuthMode;

    assert_eq!(AuthMode::parse("none").0, AuthMode::None);
    assert_eq!(AuthMode::parse("NONE").0, AuthMode::None);

    assert_eq!(AuthMode::parse("apikey").0, AuthMode::ApiKey);
    assert_eq!(AuthMode::parse("").0, AuthMode::ApiKey);
    for undocumented in ["disabled", "required", "nome", "off"] {
        assert_eq!(AuthMode::parse(undocumented).0, AuthMode::ApiKey, "{undocumented}");
    }
}

/// Radarr wires its own `External` to the same handler as `None`: it reads no
/// identity header, so there is none to forge. What it asks in exchange is
/// that nothing reach the port except through the proxy, which is why it says
/// so at startup and in the diagnostics.
#[tokio::test]
async fn external_asks_for_nothing_and_says_so() {
    use crate::config::AuthMode;

    assert_eq!(AuthMode::parse("external").0, AuthMode::External);
    assert_eq!(AuthMode::parse("proxy").0, AuthMode::External);

    let mut config = crate::config::Config::for_tests();
    config.auth_mode = AuthMode::External;
    // A key is present and still not demanded: the mode decides, not the key.
    config.api_key = Some("s3cret".into());

    let state = crate::state::AppState::for_tests().await.with_config(config);
    let app = TestApp::around(state);

    app.get("/api/v1/status").await.assert_ok();

    let warnings = app.get("/api/v1/status").await.assert_ok()["warnings"].to_string();
    assert!(warnings.contains("reverse proxy"), "{warnings}");
}

/// Each one gets its own data directory: the generated password is written to
/// `data_dir`, and two of these sharing one would each overwrite the other's
/// file while keeping their own account, so whichever read second would read a
/// password that opens nothing.
pub(super) async fn forms_app(label: &str) -> (TestApp, super::TempDir) {
    forms_app_under(label, "").await
}

/// The same, served under the mount point `base`.
async fn forms_app_under(label: &str, base: &str) -> (TestApp, super::TempDir) {
    use crate::config::AuthMode;

    let dir = super::TempDir::new(&format!("forms-{label}"));

    let mut config = crate::config::Config::for_tests();
    config.auth_mode = AuthMode::Forms;
    config.data_dir = dir.to_path_buf();
    config.base_path = crate::config::normalise_base_path(base);

    let state = crate::state::AppState::for_tests().await.with_config(config);
    crate::services::accounts::ensure_account(&state.pool, &state.config.password_path())
        .await
        .unwrap();
    // The generated password is written beside the database, and the file is
    // the only copy a test can read, as it is for an operator who missed the
    // log.
    (TestApp::around(state), dir)
}

pub(super) fn generated_password(app: &TestApp) -> String {
    std::fs::read_to_string(app.state.config.password_path()).unwrap()
}

/// Sign in and return the session cookie, as a browser would carry it.
pub(super) async fn sign_in(app: &TestApp, password: &str) -> String {
    use axum::body::Body;
    use axum::http::{Request, header};
    use tower::ServiceExt;

    let body = serde_json::json!({ "username": "admin", "password": password });
    let request = Request::post("/api/v1/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK, "sign-in failed");
    response.headers()[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string()
}

/// The row slides while the session is used, but the browser keeps the cookie
/// only as long as the `Max-Age` it was last given. Given once at sign-in, the
/// cookie goes on the seventh day whatever the use.
#[tokio::test]
async fn a_session_close_to_expiry_gets_a_fresh_cookie() {
    use axum::http::header;
    use tower::ServiceExt;

    let (app, _dir) = forms_app("renewal").await;
    let cookie = sign_in(&app, &generated_password(&app)).await;
    let id = cookie.split_once('=').unwrap().1.to_string();
    let read = |cookie: String| {
        let router = app.router.clone();
        async move {
            let request =
                Request::get("/api/v1/status").header(header::COOKIE, cookie).body(Body::empty());
            let response = router.oneshot(request.unwrap()).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            response.headers().get(header::SET_COOKIE).map(|v| v.to_str().unwrap().to_string())
        }
    };

    assert_eq!(read(cookie.clone()).await, None, "a session with days left was re-issued");

    sqlx::query("UPDATE sessions SET expires_at = datetime('now', '+2 hours') WHERE id = ?")
        .bind(crate::services::accounts::stored(&id))
        .execute(&app.state.pool)
        .await
        .unwrap();
    let renewed = read(cookie).await.expect("no cookie came back with the extended session");
    assert!(renewed.starts_with(&format!("routarr_session={id};")), "{renewed}");
    assert!(renewed.contains("Max-Age=604800"), "{renewed}");
}

/// A password change ends every session the old password opened, the one it
/// was made from included, and hands that browser a new one, alone: the old
/// cookie renewed in the same answer would come back.
#[tokio::test]
async fn a_password_change_ends_the_old_session_and_hands_a_new_one() {
    use axum::http::header;
    use tower::ServiceExt;

    let (app, _dir) = forms_app("renewal-change").await;
    let password = generated_password(&app);
    let cookie = sign_in(&app, &password).await;
    sqlx::query("UPDATE sessions SET expires_at = datetime('now', '+2 hours')")
        .execute(&app.state.pool)
        .await
        .unwrap();

    let body = serde_json::json!({ "current": password, "new_password": "another long password" });
    let request = Request::put("/api/v1/auth/password")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, &cookie)
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.router.clone().oneshot(request).await.unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let cookies: Vec<&str> = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|value| value.to_str().unwrap())
        .collect();
    assert_eq!(cookies.len(), 1, "{cookies:?}");
    let handed = cookies[0].split(';').next().unwrap().to_string();
    assert_ne!(handed, cookie, "the old session was handed back");

    let me = |cookie: String| {
        let app = &app;
        async move {
            let request = Request::get("/api/v1/auth/me").header(header::COOKIE, cookie);
            app.send(request.body(Body::empty()).unwrap()).await.status
        }
    };
    assert_eq!(me(cookie).await, StatusCode::UNAUTHORIZED, "the old session lives on");
    assert_eq!(me(handed).await, StatusCode::OK);
}

/// A refused sign-in leaves a line naming where it came from, which is what a
/// fail2ban filter reads, and never the password that was tried. Behind a
/// proxy listed in `ROUTARR_TRUSTED_PROXIES`, where it came from is what the
/// proxy forwarded.
#[tokio::test]
async fn a_refused_sign_in_is_logged_with_its_address_and_without_its_password() {
    use axum::extract::ConnectInfo;
    use tracing::instrument::WithSubscriber;
    use tracing_subscriber::layer::SubscriberExt;

    let (app, _dir) = forms_app("refusal-log").await;
    let mut config = (*app.state.config).clone();
    config.trusted_proxies = vec![crate::config::Network::parse("172.18.0.2").unwrap()];
    let app = TestApp::around(app.state.clone().with_config(config));
    let tried = "not the password at all";
    let mut request = Request::post("/api/v1/auth/login")
        .header("content-type", "application/json")
        .header("x-forwarded-for", "203.0.113.9")
        .body(Body::from(serde_json::json!({ "username": "admin", "password": tried }).to_string()))
        .unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo(std::net::SocketAddr::from(([172, 18, 0, 2], 41000))));

    let capture = LogCapture::default();
    let subscriber = tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_ansi(false).with_writer(capture.clone()));
    let status = app.send(request).with_subscriber(tracing::Dispatch::new(subscriber)).await.status;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let log = capture.contents();
    assert!(log.contains("A sign-in was refused") && log.contains("client=203.0.113.9"), "{log}");
    assert!(!log.contains(tried), "the password tried is in the log:\n{log}");
}

/// A sign-in sent from `address`, as the listener hands it on.
fn sign_in_from(address: [u8; 4], password: &str) -> Request<Body> {
    let body = serde_json::json!({ "username": "admin", "password": password });
    let mut request = Request::post("/api/v1/auth/login")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((address, 41000))));
    request
}

/// One address guessing back to back is slowed after five failures: the next
/// attempt waits, the right password included, and is checked against
/// nothing. The owner signing in from another address is not slowed.
#[tokio::test]
async fn repeated_failures_from_one_address_are_slowed_and_another_address_is_not() {
    let (app, _dir) = forms_app("held-back").await;
    let password = generated_password(&app);
    for _ in 0..5 {
        let refused = app.send(sign_in_from([198, 51, 100, 7], "not the password at all")).await;
        assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    }

    let held = app.send_raw(sign_in_from([198, 51, 100, 7], &password)).await;
    assert_eq!(held.status(), StatusCode::TOO_MANY_REQUESTS);
    let wait: u64 =
        held.headers()[axum::http::header::RETRY_AFTER].to_str().unwrap().parse().unwrap();
    assert!((1..=31).contains(&wait), "Retry-After: {wait}");

    let elsewhere = app.send(sign_in_from([203, 0, 113, 9], &password)).await;
    assert_eq!(elsewhere.status, StatusCode::OK, "{}", elsewhere.json);

    app.state.audit.flush().await;
    let held: Vec<String> = sqlx::query_scalar(
        "SELECT client FROM security_events WHERE message = 'AuditSignInHeldBack'",
    )
    .fetch_all(&app.state.pool)
    .await
    .unwrap();
    assert_eq!(held, ["198.51.100.7"], "the attempt held back left no event");
}

/// A request carrying the session, since `TestApp` sends no cookies.
pub(super) async fn with_session(
    app: &TestApp,
    method: &str,
    path: &str,
    cookie: &str,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    use axum::body::Body;
    use axum::http::{Request, header};
    use tower::ServiceExt;

    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookie)
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null))
}

#[tokio::test]
async fn forms_refuses_until_a_session_is_opened() {
    let (app, _dir) = forms_app("refuses").await;
    app.get("/api/v1/status").await.assert_status(StatusCode::UNAUTHORIZED);

    let bad = app
        .post(
            "/api/v1/auth/login",
            serde_json::json!({ "username": "admin", "password": "not it" }),
        )
        .await;
    bad.assert_status(StatusCode::UNAUTHORIZED);
    // One message for a wrong name and a wrong password alike.
    assert_eq!(bad.message(), "Wrong username or password.");

    let unknown = app
        .post(
            "/api/v1/auth/login",
            serde_json::json!({ "username": "root", "password": generated_password(&app) }),
        )
        .await;
    assert_eq!(unknown.message(), "Wrong username or password.");
}

/// A password shorter than the minimum cannot be the stored one, so hashing it
/// would spend a whole argon2 hash proving what its length already says. The
/// test writes a short password's hash straight into the table: refused anyway
/// is what shows the check was skipped rather than merely failed.
#[tokio::test]
async fn a_password_too_short_to_have_been_set_is_refused_without_hashing() {
    let (app, _dir) = forms_app("short").await;

    let hash = crate::services::accounts::hash_password("short").unwrap();
    sqlx::query("UPDATE users SET password_hash = ?")
        .bind(&hash)
        .execute(&app.state.pool)
        .await
        .unwrap();

    // It *is* the stored password, and it is still refused.
    app.post("/api/v1/auth/login", serde_json::json!({ "username": "admin", "password": "short" }))
        .await
        .assert_status(StatusCode::UNAUTHORIZED);
}

/// Refused before the queue, not after a hash: with every place in the
/// sign-in queue taken, a short password is still answered 401 at once,
/// where a password of a length that could be the stored one meets the full
/// queue.
#[tokio::test]
async fn a_short_password_is_refused_before_it_queues_for_a_hash() {
    use crate::services::accounts::{MAX_IN_FLIGHT, hash_password};

    let (app, _dir) = forms_app("short-queue").await;
    let hash = hash_password("correct horse battery").unwrap();
    let mut holding = Vec::new();
    for _ in 0..MAX_IN_FLIGHT {
        let (throttle, hash) = (app.state.sign_in.clone(), hash.clone());
        holding.push(tokio::spawn(async move {
            throttle.verify("a wrong password of length", &hash, None).await
        }));
    }
    while app.state.sign_in.in_flight() < MAX_IN_FLIGHT {
        tokio::task::yield_now().await;
    }

    let login = |password: &'static str| {
        app.post(
            "/api/v1/auth/login",
            serde_json::json!({ "username": "admin", "password": password }),
        )
    };
    login("short").await.assert_status(StatusCode::UNAUTHORIZED);
    login("long enough to be the password").await.assert_status(StatusCode::SERVICE_UNAVAILABLE);
    for held in holding {
        held.abort();
    }
}

/// Unbounded, simultaneous sign-ins run as many argon2 hashes at once, a core and many MiB each,
/// and a lockout counts failures only after their hashes.
#[tokio::test]
async fn a_burst_of_sign_ins_is_bounded_and_still_lets_the_password_through() {
    use axum::body::Body;
    use axum::http::{Request, header};

    let (app, _dir) = forms_app("burst").await;
    let password = generated_password(&app);

    let attempt = |body: String| {
        let app = &app;
        async move {
            let response = app
                .send_raw(
                    Request::post("/api/v1/auth/login")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await;
            let retry_after = response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .map(str::to_string);
            (response.status(), retry_after)
        }
    };

    let wrong =
        serde_json::json!({ "username": "admin", "password": "not the password" }).to_string();
    let answers = futures::future::join_all((0..24).map(|_| attempt(wrong.clone()))).await;

    // Every one is answered: refused, or told to come back in a moment. None is
    // dropped, and none locks anybody out.
    for (status, _) in &answers {
        assert!(
            *status == StatusCode::UNAUTHORIZED || *status == StatusCode::SERVICE_UNAVAILABLE,
            "unexpected {status} under load"
        );
    }
    // More arrive at once than the queue holds, so some are turned away, and
    // each of those says when to come back.
    let turned_away: Vec<_> =
        answers.iter().filter(|(status, _)| *status == StatusCode::SERVICE_UNAVAILABLE).collect();
    assert!(!turned_away.is_empty(), "twenty-four hashes ran at once: the queue is unbounded");
    for (_, retry_after) in turned_away {
        assert_eq!(retry_after.as_deref(), Some("1"), "a refusal without a Retry-After");
    }

    // And the operator still gets in: the property a lockout gives away.
    let right = serde_json::json!({ "username": "admin", "password": password }).to_string();
    assert_eq!(attempt(right).await.0, StatusCode::OK, "the burst locked the account out");
}

/// The cookie has to carry the three attributes that make it survivable: out of
/// reach of script, refused on a cross-site form, and scoped to the mount point
/// rather than to every application behind the same proxy.
#[tokio::test]
async fn a_session_cookie_is_httponly_lax_and_scoped() {
    use axum::body::Body;
    use axum::http::{Request, header};

    for (label, base, scope) in [("cookie", "", "/"), ("cookie-sub", "/routarr", "/routarr/")] {
        let (app, _dir) = forms_app_under(label, base).await;
        let body = serde_json::json!({ "username": "admin", "password": generated_password(&app) });
        let request = Request::post(format!("{base}/api/v1/auth/login"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();

        let response = app.send_raw(request).await;
        assert_eq!(response.status(), StatusCode::OK, "under {base:?}");

        let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap().to_string();
        let attributes: Vec<&str> = cookie.split("; ").collect();
        assert!(cookie.starts_with("routarr_session="), "{cookie}");
        assert!(attributes.contains(&"HttpOnly"), "{cookie}");
        assert!(attributes.contains(&"SameSite=Lax"), "{cookie}");
        // The whole attribute: `Path=/` is also the start of `Path=/routarr/`.
        let path = format!("Path={scope}");
        assert!(attributes.contains(&path.as_str()), "under {base:?}: {cookie}");
    }
}

/// An operator who moves from `forms` to `oidc` does so to change who may enter,
/// and the database, sessions included, survives the restart. A session the
/// old mode opened and the new one still honours is the old door left open,
/// sliding for as long as someone keeps using it.
#[tokio::test]
async fn a_session_is_honoured_only_by_the_mode_that_opened_it() {
    use crate::config::AuthMode;

    let (forms, _dir) = forms_app("mode-change").await;
    let cookie = sign_in(&forms, &generated_password(&forms)).await;
    let (status, _) =
        with_session(&forms, "GET", "/api/v1/status", &cookie, serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK, "the session must work under the mode that opened it");

    // The same database after a restart with ROUTARR_AUTH=oidc.
    let mut config = (*forms.state.config).clone();
    config.auth_mode = AuthMode::Oidc;
    let state = forms.state.clone().with_config(config);
    let oidc = TestApp::around(state);

    let (status, _) =
        with_session(&oidc, "GET", "/api/v1/status", &cookie, serde_json::json!({})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "a forms session got through under oidc");

    // And the other way: a provider's session presented once the operator has
    // gone back to the local account.
    let under = crate::api::auth::opened_under(&oidc.state).unwrap();
    let full = crate::services::accounts::Reach::Full;
    let id =
        crate::services::accounts::open_session(&oidc.state.pool, "someone", "oidc", full, &under)
            .await
            .unwrap();
    let provider_cookie = format!("routarr_session={id}");
    let (status, _) =
        with_session(&oidc, "GET", "/api/v1/status", &provider_cookie, serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK, "the provider's session must work under oidc");
    let (status, _) =
        with_session(&forms, "GET", "/api/v1/status", &provider_cookie, serde_json::json!({}))
            .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "an oidc session got through under forms");
}

/// A cookie travels on a cross-site request whether or not the page meant to
/// send it. SameSite refuses the dangerous shapes and the JSON extractor
/// refuses a form's content type. This is the third of the three.
#[tokio::test]
async fn a_write_from_another_origin_is_refused_even_with_the_cookie() {
    use axum::body::Body;
    use axum::http::{Request, header};
    use tower::ServiceExt;

    let (app, _dir) = forms_app("origin").await;
    let session = open_session(&app).await;

    // The same cookie, read: allowed, because a read forges nothing.
    let read = Request::get("/api/v1/status")
        .header(header::COOKIE, &session)
        .header(header::ORIGIN, "https://evil.example")
        .header(header::HOST, "routarr.local")
        .body(Body::empty())
        .unwrap();
    assert_eq!(app.router.clone().oneshot(read).await.unwrap().status(), StatusCode::OK);

    // The same cookie, writing, from somewhere else: refused.
    let write = Request::post("/api/v1/simulate")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, &session)
        .header(header::ORIGIN, "https://evil.example")
        .header(header::HOST, "routarr.local")
        .body(Body::from("{}"))
        .unwrap();
    assert_eq!(app.router.clone().oneshot(write).await.unwrap().status(), StatusCode::FORBIDDEN);
}

/// With no sign-in in the way (`none`), or a proxy in front that signs the
/// browser in (`external`), a page of another site posts here as easily as
/// this application does. The Origin the browser states is then the one thing
/// that tells the two apart.
#[tokio::test]
async fn a_cross_origin_write_is_refused_in_the_open_modes() {
    use crate::config::AuthMode;

    for mode in [AuthMode::None, AuthMode::External] {
        let mut config = crate::config::Config::for_tests();
        config.auth_mode = mode;
        config.allowed_hosts = vec!["routarr.local".to_string()];
        let app = TestApp::around(crate::state::AppState::for_tests().await.with_config(config));
        let write = |origin: &str| {
            Request::post("/api/v1/simulate")
                .header("content-type", "application/json")
                .header("origin", origin)
                .header("host", "routarr.local")
                .body(Body::from("{}"))
                .unwrap()
        };

        let foreign = app.send(write("https://evil.example")).await.status;
        assert_eq!(foreign, StatusCode::FORBIDDEN, "{mode:?}: another site's write went through");
        let own = app.send(write("http://routarr.local")).await.status;
        assert!(own.is_success(), "{mode:?}: this application's own write was refused: {own}");
    }
}

/// In `none`, a page of another site can make its own name resolve to
/// Routarr's address (DNS rebinding), and the browser then treats its calls as
/// same-origin. Routarr answers only to an address, `localhost`, or a name
/// `ROUTARR_ALLOWED_HOSTS` lists. `external` leaves the host to its proxy.
#[tokio::test]
async fn in_none_mode_routarr_answers_only_to_its_own_names() {
    use crate::config::AuthMode;

    let mut config = crate::config::Config::for_tests();
    config.auth_mode = AuthMode::None;
    config.allowed_hosts = vec!["nas.lan".to_string()];
    let app = TestApp::around(crate::state::AppState::for_tests().await.with_config(config));
    let read = |host: &str| {
        Request::get("/api/v1/backups").header("host", host).body(Body::empty()).unwrap()
    };

    let rebound = app.send(read("rebind.example:9876")).await;
    assert_eq!(rebound.status, StatusCode::FORBIDDEN, "a rebound name read the backups");
    assert!(rebound.message().contains("ROUTARR_ALLOWED_HOSTS"), "{}", rebound.message());
    for own in ["127.0.0.1:9876", "localhost:9876", "[::1]:9876", "192.168.1.20", "NAS.lan:9876"] {
        let answered = app.send(read(own)).await.status;
        assert!(answered.is_success(), "{own} was refused: {answered}");
    }

    let mut config = crate::config::Config::for_tests();
    config.auth_mode = AuthMode::External;
    let app = TestApp::around(crate::state::AppState::for_tests().await.with_config(config));
    assert!(app.send(read("routarr.example.com")).await.status.is_success());
}

/// An origin listed in `ROUTARR_CORS_ORIGINS` is one the operator trusts to
/// call from a browser: it writes as Routarr's own pages do, asks not to wait
/// with `Prefer`, and reads the task a 202 names in `Location`.
#[tokio::test]
async fn a_listed_origin_writes_and_follows_a_task_from_another_page() {
    use crate::config::AuthMode;
    use tower::ServiceExt;

    let mut config = crate::config::Config::for_tests();
    config.auth_mode = AuthMode::None;
    config.cors_origins = vec!["https://dash.lan".to_string()];
    let app = TestApp::around(crate::state::AppState::for_tests().await.with_config(config));

    let write = Request::post("/api/v1/simulate")
        .header("content-type", "application/json")
        .header("origin", "https://dash.lan")
        .header("host", "127.0.0.1:9876")
        .body(Body::from("{}"))
        .unwrap();
    let written = app.send(write).await;
    assert!(written.status.is_success(), "a listed origin's write was refused: {}", written.status);

    let preflight = Request::builder()
        .method("OPTIONS")
        .uri("/api/v1/simulate")
        .header("origin", "https://dash.lan")
        .header("access-control-request-method", "POST")
        .header("access-control-request-headers", "content-type, prefer")
        .body(Body::empty())
        .unwrap();
    let answered = app.router.clone().oneshot(preflight).await.unwrap();
    let allowed = answered
        .headers()
        .get("access-control-allow-headers")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    assert!(allowed.contains("prefer"), "the preflight refuses Prefer: {allowed:?}");

    let get = Request::get("/api/v1/status")
        .header("origin", "https://dash.lan")
        .header("host", "127.0.0.1:9876")
        .body(Body::empty())
        .unwrap();
    let read = app.router.clone().oneshot(get).await.unwrap();
    let exposed = read
        .headers()
        .get("access-control-expose-headers")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    assert!(exposed.contains("location"), "a 202's Location is hidden from the page: {exposed:?}");
    for header in ["deprecation", "link", "x-routarr-truncated", "content-disposition"] {
        assert!(exposed.contains(header), "{header} is hidden from the page: {exposed:?}");
    }
}

/// Sends a write with the cookie and the given browser and proxy headers.
async fn write_from(
    app: &TestApp,
    session: &str,
    origin: &str,
    host: &str,
    forwarded_host: Option<&str>,
) -> StatusCode {
    use axum::http::header;
    let mut request = Request::post("/api/v1/simulate")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, session)
        .header(header::ORIGIN, origin)
        .header(header::HOST, host);
    if let Some(public) = forwarded_host {
        request = request.header("x-forwarded-host", public);
    }
    app.send(request.body(Body::from("{}")).unwrap()).await.status
}

/// The control of the refusal above, behind the proxies people run: nginx sends the upstream's
/// name as `Host` and the public one as `X-Forwarded-Host`, and a browser omits a default port a
/// proxy may write out.
#[tokio::test]
async fn a_write_from_this_origin_goes_through_with_the_cookie() {
    let (app, _dir) = forms_app("origin-ok").await;
    let session = open_session(&app).await;

    for (origin, host, forwarded) in [
        ("http://routarr.local", "routarr.local", None),
        ("https://routarr.example.com", "routarr.example.com", None),
        ("https://routarr.example.com", "routarr:9876", Some("routarr.example.com")),
        ("https://routarr.example.com", "routarr.example.com:443", None),
        ("http://routarr.local:80", "routarr.local", None),
        ("http://[::1]:9876", "[::1]:9876", None),
    ] {
        let status = write_from(&app, &session, origin, host, forwarded).await;
        assert_eq!(status, StatusCode::OK, "{origin} for {host} ({forwarded:?}) was refused");
    }
}

/// A proxy header does not widen anything: the origin still has to be the
/// public host, an opaque origin names nobody, and a port is part of it.
#[tokio::test]
async fn a_foreign_or_opaque_origin_is_refused_through_a_proxy_too() {
    let (app, _dir) = forms_app("origin-proxy").await;
    let session = open_session(&app).await;

    for (origin, host, forwarded) in [
        ("null", "routarr.local", None),
        ("https://evil.example", "routarr:9876", Some("routarr.example.com")),
        ("https://routarr.example.com:8443", "routarr.example.com", None),
        ("https://routarr.example.com.evil.example", "routarr.example.com", None),
    ] {
        let status = write_from(&app, &session, origin, host, forwarded).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "{origin} for {host} ({forwarded:?}) went through"
        );
    }
}

/// Behind a proxy terminating TLS, the cookie follows the scheme `X-Forwarded-Proto` names, both
/// ways, since a browser will not let an insecure answer clear a secure cookie.
#[tokio::test]
async fn the_session_cookie_is_secure_when_the_browser_came_over_https() {
    use axum::http::header;
    use tower::ServiceExt;

    let (app, _dir) = forms_app("secure").await;
    let body = serde_json::json!({ "username": "admin", "password": generated_password(&app) });

    let plain = Request::post("/api/v1/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.router.clone().oneshot(plain).await.unwrap();
    let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap().to_string();
    assert!(!cookie.contains("Secure"), "a plain http sign-in got a Secure cookie: {cookie}");

    let tls = Request::post("/api/v1/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-forwarded-proto", "https")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.router.clone().oneshot(tls).await.unwrap();
    let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap().to_string();
    assert!(
        cookie.contains("; Secure"),
        "a sign-in over https got a cookie without Secure: {cookie}"
    );
    let session = cookie.split(';').next().unwrap().to_string();

    let logout = Request::post("/api/v1/auth/logout")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, &session)
        .header("x-forwarded-proto", "https")
        .body(Body::from("{}"))
        .unwrap();
    let response = app.router.clone().oneshot(logout).await.unwrap();
    let cleared = response.headers()[header::SET_COOKIE].to_str().unwrap().to_string();
    assert!(cleared.contains("; Secure"), "the clearing cookie lost Secure: {cleared}");
    assert!(cleared.contains("Max-Age=0"), "{cleared}");
}

/// Over TLS at the root of the host the session cookie is named `__Host-`, which no other
/// subdomain and no plain http page can set, and is read under that name alone. Under a mount
/// point the prefix cannot be, and the name stays.
#[tokio::test]
async fn a_session_over_tls_at_the_root_takes_the_host_prefix() {
    use axum::http::header;

    for (label, base, name) in [
        ("host-prefix", "", "__Host-routarr_session"),
        ("host-prefix-sub", "/r", "routarr_session"),
    ] {
        let (app, _dir) = forms_app_under(label, base).await;
        let body = serde_json::json!({ "username": "admin", "password": generated_password(&app) });
        let login = Request::post(format!("{base}/api/v1/auth/login"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-forwarded-proto", "https")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = app.send_raw(login).await;
        let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap().to_string();
        assert!(cookie.starts_with(&format!("{name}=")), "under {base:?}: {cookie}");
        assert!(cookie.contains("; Secure") && !cookie.contains("Domain"), "{cookie}");
        let id = cookie.split(';').next().unwrap().split_once('=').unwrap().1.to_string();

        let status = |cookie: String| {
            let app = &app;
            async move {
                let request = Request::get(format!("{base}/api/v1/auth/me"))
                    .header(header::COOKIE, cookie)
                    .header("x-forwarded-proto", "https");
                app.send(request.body(Body::empty()).unwrap()).await.status
            }
        };
        assert_eq!(status(format!("{name}={id}")).await, StatusCode::OK, "under {base:?}");
        if base.is_empty() {
            let unprefixed = format!("routarr_session={id}");
            assert_eq!(status(unprefixed).await, StatusCode::UNAUTHORIZED, "read unprefixed");
        }
    }
}

/// What the database holds of a session opens nothing: a copy of the file, a
/// backup or a stolen disk, yields no live session. The cookie does, and the
/// row is only its digest.
#[tokio::test]
async fn a_session_row_read_from_the_database_opens_nothing() {
    let (app, _dir) = forms_app("stored-sessions").await;
    let cookie = open_session(&app).await;
    let stored: String =
        sqlx::query_scalar("SELECT id FROM sessions").fetch_one(&app.state.pool).await.unwrap();

    let copied = format!("routarr_session={stored}");
    let (status, _) =
        with_session(&app, "GET", "/api/v1/status", &copied, serde_json::json!({})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "the stored id opened a session");
    let (status, _) =
        with_session(&app, "GET", "/api/v1/status", &cookie, serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK, "the control: the cookie itself still opens it");
}

/// Signing out ends the session on the server, not only in the browser: the
/// same cookie, copied before, answers 401 afterwards, and no row is left.
#[tokio::test]
async fn signing_out_ends_the_session_a_copied_cookie_carries() {
    let (app, _dir) = forms_app("sign-out").await;
    let session = open_session(&app).await;
    let (before, _) =
        with_session(&app, "GET", "/api/v1/status", &session, serde_json::json!({})).await;
    assert_eq!(before, StatusCode::OK, "the control: the session answers before");

    let (signed_out, _) =
        with_session(&app, "POST", "/api/v1/auth/logout", &session, serde_json::json!({})).await;
    assert!(signed_out.is_success(), "{signed_out}");

    let (after, _) =
        with_session(&app, "GET", "/api/v1/status", &session, serde_json::json!({})).await;
    assert_eq!(after, StatusCode::UNAUTHORIZED);
    assert_eq!(app.count("SELECT COUNT(*) FROM sessions").await, 0);
}

/// A page of another site can post to the sign-out route with the browser's
/// cookie, and would end a session it never held. Refused as any write from
/// another origin is.
#[tokio::test]
async fn a_page_of_another_site_cannot_sign_the_operator_out() {
    use axum::body::Body;
    use axum::http::{Request, header};
    use tower::ServiceExt;

    let (app, _dir) = forms_app("forced-sign-out").await;
    let session = open_session(&app).await;

    let forced = Request::post("/api/v1/auth/logout")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, &session)
        .header(header::ORIGIN, "https://evil.example")
        .header(header::HOST, "routarr.local")
        .body(Body::from("{}"))
        .unwrap();
    let response = app.router.clone().oneshot(forced).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(response.headers().get(header::SET_COOKIE).is_none(), "the cookie was cleared");

    let (after, _) =
        with_session(&app, "GET", "/api/v1/status", &session, serde_json::json!({})).await;
    assert_eq!(after, StatusCode::OK, "the session was ended");
}

/// A session lives as long as its cookie says, a week, on the server too: a
/// row outliving it would keep a copied cookie valid long after the browser
/// forgot it.
#[tokio::test]
async fn a_session_expires_on_the_server_when_its_cookie_does() {
    let (app, _dir) = forms_app("lifetime").await;
    open_session(&app).await;

    let expires: String = sqlx::query_scalar("SELECT expires_at FROM sessions")
        .fetch_one(&app.state.pool)
        .await
        .unwrap();
    let expires = crate::services::routing::parse_timestamp(&expires).expect(&expires);
    let left = expires.duration_since(jiff::Timestamp::now()).as_mins();
    let week = crate::services::accounts::SESSION_DAYS * 24 * 60;
    assert!((week - 5..=week).contains(&left), "{left} minutes left");
}

/// A decision has to name whoever asked for it, or "who moved my files" has no
/// answer past "somebody, manually", which is the answer a session mode exists
/// to improve on.
#[tokio::test]
async fn a_decision_names_the_account_that_asked_for_it() {
    use axum::http::header;

    let (app, _dir) = forms_app("attribution").await;
    app.seed_library().await;

    let session = open_session(&app).await;

    let simulate = Request::post("/api/v1/simulate")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, &session)
        .body(Body::from(r#"{"persist": true, "persist_unchanged": true}"#))
        .unwrap();
    app.send(simulate).await.assert_status(StatusCode::OK);

    let stored: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT actor, subject FROM decisions")
            .fetch_all(&app.state.pool)
            .await
            .unwrap();
    assert!(!stored.is_empty(), "the run stored nothing to attribute");
    for (actor, subject) in stored {
        assert_eq!(actor, "manual", "the trigger still says what caused the run");
        assert_eq!(subject.as_deref(), Some("admin"), "the account is not recorded");
    }
}

/// The other half of the same contract: a mode where everybody shares one
/// anonymous subject must store no name at all. A word that names nobody reads,
/// on the History screen, exactly like an attribution.
#[tokio::test]
async fn a_mode_that_names_nobody_stores_nobody() {
    let app = TestApp::new().await;
    app.seed_library().await;

    app.post("/api/v1/simulate", serde_json::json!({ "persist": true, "persist_unchanged": true }))
        .await
        .assert_ok();

    let subjects: Vec<Option<String>> = sqlx::query_scalar("SELECT subject FROM decisions")
        .fetch_all(&app.state.pool)
        .await
        .unwrap();
    assert!(!subjects.is_empty(), "the run stored nothing to attribute");
    assert!(subjects.iter().all(Option::is_none), "an anonymous caller was recorded as one");
}

/// A machine client cannot hold a cookie, so the key keeps working beside the
/// session, which is also how Servarr separates the two.
#[tokio::test]
async fn the_api_key_still_opens_the_door_in_forms_mode() {
    use crate::config::AuthMode;

    let mut config = crate::config::Config::for_tests();
    config.auth_mode = AuthMode::Forms;
    config.api_key = Some("s3cret".into());
    let state = crate::state::AppState::for_tests().await.with_config(config);
    let app = TestApp::around(state);

    assert_eq!(get_with_key(&app, "/api/v1/status", "s3cret").await, StatusCode::OK);
    assert_eq!(get_with_key(&app, "/api/v1/status", "wrong").await, StatusCode::UNAUTHORIZED);
}

/// A generated password that can never be changed is not a credential anybody
/// can live with. Proving the current one matters even behind a session: a
/// browser left open on a shared machine is the case this exists for.
#[tokio::test]
async fn the_password_changes_only_against_the_current_one() {
    let (app, _dir) = forms_app("password").await;
    let current = generated_password(&app);
    let session = sign_in(&app, &current).await;

    let (status, _) = with_session(
        &app,
        "PUT",
        "/api/v1/auth/password",
        &session,
        serde_json::json!({ "current": "not it", "new_password": "a much longer one" }),
    )
    .await;
    // Forbidden, not 401: the session is good, and a 401 reads to the
    // interface as a credential gone, which puts the sign-in gate up.
    assert_eq!(status, StatusCode::FORBIDDEN, "a wrong current password was accepted");

    let (status, _) = with_session(
        &app,
        "PUT",
        "/api/v1/auth/password",
        &session,
        serde_json::json!({ "current": current.clone(), "new_password": "short" }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a five-character password was accepted");

    let (status, _) = with_session(
        &app,
        "PUT",
        "/api/v1/auth/password",
        &session,
        serde_json::json!({ "current": current.clone(), "new_password": "a much longer one" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // The session the old password opened is gone with it.
    let (status, _) =
        with_session(&app, "GET", "/api/v1/status", &session, serde_json::Value::Null).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "the old session survived the change");

    // The file the first password was written to no longer holds the password,
    // so it goes: read later, it would hand out one that opens nothing.
    assert!(!app.state.config.password_path().exists(), "the first password stayed on disk");

    // The old password no longer opens anything, the new one does.
    app.post("/api/v1/auth/login", serde_json::json!({ "username": "admin", "password": current }))
        .await
        .assert_status(StatusCode::UNAUTHORIZED);
    app.post(
        "/api/v1/auth/login",
        serde_json::json!({ "username": "admin", "password": "a much longer one" }),
    )
    .await
    .assert_ok();

    // Outside `forms` no sign-in reads the account, whatever row an earlier run left behind.
    let key = "a-key-long-enough-for-the-api-key-mode";
    let keyed = TestApp::with_api_key(key).await;
    sqlx::query("INSERT INTO users (id, username, password_hash) VALUES ('u-1', 'admin', ?)")
        .bind(crate::services::accounts::hash_password("a much longer one").unwrap())
        .execute(&keyed.state.pool)
        .await
        .unwrap();
    let change =
        serde_json::json!({ "current": "a much longer one", "new_password": "another long one" });
    let request = Request::put("/api/v1/auth/password")
        .header("x-api-key", key)
        .header("content-type", "application/json")
        .body(Body::from(change.to_string()))
        .unwrap();
    keyed.send(request).await.assert_status(StatusCode::NOT_FOUND);
}

/// Behind a session the current password is a guess like a sign-in's, from a cookie left on a
/// shared machine or copied: five wrong ones hold the address back here and at the sign-in.
#[tokio::test]
async fn wrong_current_passwords_count_toward_the_wait_of_their_address() {
    let (app, _dir) = forms_app("password-guesses").await;
    let password = generated_password(&app);
    let session = sign_in(&app, &password).await;
    let change = |current: &str| {
        let body = serde_json::json!({ "current": current, "new_password": "a guess of length" });
        let mut request = Request::put("/api/v1/auth/password")
            .header("content-type", "application/json")
            .header("cookie", &session)
            .body(Body::from(body.to_string()))
            .unwrap();
        request
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from(([198, 51, 100, 7], 1))));
        request
    };
    for _ in 0..5 {
        app.send(change("not the password at all")).await.assert_status(StatusCode::FORBIDDEN);
    }

    let held = app.send_raw(change(&password)).await;
    assert_eq!(held.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(held.headers().contains_key(axum::http::header::RETRY_AFTER));
    let (_, hash) = crate::services::accounts::account(&app.state.pool).await.unwrap().unwrap();
    assert!(crate::services::accounts::verify_password(&password, &hash), "it was changed");
    let login = app.send(sign_in_from([198, 51, 100, 7], &password)).await;
    assert_eq!(login.status, StatusCode::TOO_MANY_REQUESTS, "{}", login.json);
}

/// The shell has to learn which gate to show before it can show one.
#[tokio::test]
async fn the_mode_is_readable_without_a_session() {
    let (app, _dir) = forms_app("mode").await;
    assert_eq!(app.get("/api/v1/auth/mode").await.assert_ok()["mode"], "forms");
}

/// In `forms` and `oidc` a key exists only if somebody set one, and the screen
/// that offers to store one has no other way to know. Answering `true` where
/// there is nothing to present is what puts a dead field on that screen.
#[tokio::test]
async fn the_mode_says_whether_a_key_exists_at_all() {
    let (app, _dir) = forms_app("mode-key").await;
    assert_eq!(app.get("/api/v1/auth/mode").await.assert_ok()["api_key_configured"], false);

    let mut config = (*app.state.config).clone();
    config.api_key = Some("k".into());
    let state = app.state.clone().with_config(config);
    let with_key = TestApp::around(state);
    let response = with_key.get("/api/v1/auth/mode").await;
    let mode = response.assert_ok();
    assert_eq!(mode["api_key_configured"], true);
    // Set through the environment, so the interface must not offer to replace
    // it: the new one would last exactly until the next restart.
    assert_eq!(mode["api_key_pinned"], true);
}

/// The first-run screen names the command that prints the key, which only the installation
/// knows, before any key is held.
#[tokio::test]
async fn the_mode_says_how_routarr_was_installed() {
    let (app, _dir) = forms_app("mode-install").await;
    assert_eq!(app.get("/api/v1/auth/mode").await.assert_ok()["install"], serde_json::Value::Null);

    let mut config = (*app.state.config).clone();
    config.install = Some(crate::install::Install::Deb);
    let packaged = TestApp::around(app.state.clone().with_config(config));
    assert_eq!(packaged.get("/api/v1/auth/mode").await.assert_ok()["install"], "deb");
}

/// Without a catch layer a panic drops the connection, with no status and no `X-Request-Id` to
/// find its line in the log. The handler sits inside `request_layers`, so this pins the catch
/// layer inside the request-id layers.
#[tokio::test]
async fn a_panicking_handler_answers_five_hundred_with_its_request_id() {
    use axum::routing::get;
    use tower::ServiceExt;

    // A declared return type, or the handler's response type is `!` and axum
    // cannot infer one.
    async fn boom() -> String {
        panic!("a handler that panics is a bug, not a disconnection")
    }

    let router = crate::request_layers(axum::Router::new().route("/boom", get(boom)), &[]);

    let response = router
        .oneshot(Request::get("/boom").body(Body::empty()).unwrap())
        .await
        .expect("the connection must survive the panic");

    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        response.headers().contains_key("x-request-id"),
        "the id the log recorded has to reach the caller"
    );

    let body = response.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value =
        serde_json::from_slice(&body).expect("a JSON body like any other error");
    assert_eq!(json["error"], "internal_error");
}

/// The panic itself reaches the log, in the request's span: the id a user
/// reads from the response headers finds the line, and under
/// `ROUTARR_LOG_FORMAT=json` that line is JSON like every other.
#[tokio::test]
async fn a_panicking_handler_is_logged_under_its_request_id() {
    use axum::routing::get;
    use tower::ServiceExt;

    async fn boom() -> String {
        panic!("the sweep found a row it cannot read")
    }

    crate::log_panics();
    let captured = LogCapture::default();
    let subscriber = tracing_subscriber::fmt().json().with_writer(captured.clone()).finish();
    let logging = tracing::subscriber::set_default(subscriber);

    let router = crate::request_layers(axum::Router::new().route("/boom", get(boom)), &[]);
    let request = Request::get("/boom").body(Body::empty());
    let response = router.oneshot(request.unwrap()).await.unwrap();
    // A failed assertion below panics through the same hook, and while the
    // capture is the default its message would go there instead of the report.
    drop(logging);
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let id = response.headers()["x-request-id"].to_str().unwrap().to_string();

    let log = captured.contents();
    let line = log
        .lines()
        .find(|line| line.contains("the sweep found a row it cannot read"))
        .unwrap_or_else(|| panic!("the panic is not in the log: {log}"));
    let line: serde_json::Value = serde_json::from_str(line).expect("a JSON line");
    assert_eq!(line["level"], "ERROR", "{line}");
    assert_eq!(line["span"]["id"], id.as_str(), "{line}");
}

/// An `apikey` installation whose key is the stored one rather than a pinned
/// variable, which is the ordinary case, and the only one that can rotate.
pub(super) async fn stored_key_app(label: &str, key: &str) -> (TestApp, super::TempDir) {
    let dir = super::TempDir::new(&format!("key-{label}"));

    let mut config = crate::config::Config::for_tests();
    config.auth_mode = crate::config::AuthMode::ApiKey;
    config.data_dir = dir.to_path_buf();
    crate::crypto::write_api_key(&config.api_key_path(), key).unwrap();

    let state = crate::state::AppState::for_tests().await.with_config(config);
    (TestApp::around(state), dir)
}

/// A key that cannot be replaced without stopping the service is a key that
/// stays valid for as long as it takes somebody to notice it leaked.
#[tokio::test]
async fn rotating_refuses_the_old_key_from_the_very_next_request() {
    let (app, _dir) = stored_key_app("rotate", "first").await;
    assert_eq!(get_with_key(&app, "/api/v1/status", "first").await, StatusCode::OK);

    let response = post_with_key(&app, "/api/v1/auth/api-key", "first").await;
    let body = response.assert_ok();
    let minted = body["api_key"].as_str().expect("the new key is returned once").to_string();
    assert_ne!(minted, "first");

    // No restart in between: the router and the state are the same objects.
    assert_eq!(get_with_key(&app, "/api/v1/status", "first").await, StatusCode::UNAUTHORIZED);
    assert_eq!(get_with_key(&app, "/api/v1/status", &minted).await, StatusCode::OK);

    // A script sending the key in a header has nothing more to prove, and may send no body.
    let bare = Request::post("/api/v1/auth/api-key").header("x-api-key", &minted);
    let bare = app.send(bare.body(Body::empty()).unwrap()).await;
    let again = bare.assert_ok()["api_key"].as_str().unwrap().to_string();
    // A body the route does not read is refused, never taken for no proof at all.
    let foreign = Request::post("/api/v1/auth/api-key")
        .header("x-api-key", &again)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{ "password": "first" }"#))
        .unwrap();
    app.send(foreign).await.assert_status(StatusCode::BAD_REQUEST);
}

/// It has to survive the restart too, or the rotation is undone by the next
/// deploy and the old key comes back. And a session mode is where minting one
/// is a *feature*: a script gets a credential without being given the password.
#[tokio::test]
async fn a_key_minted_in_a_session_mode_is_the_one_on_disk() {
    use axum::http::header;

    let (app, _dir) = forms_app("mint").await;
    let session = open_session(&app).await;
    let proof = serde_json::json!({ "current_password": generated_password(&app) }).to_string();

    // Nothing to present yet: the mode does not generate one.
    assert_eq!(crate::crypto::read_api_key(&app.state.config.api_key_path()), None);

    let minted = app
        .send(
            Request::post("/api/v1/auth/api-key")
                .header(header::COOKIE, &session)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(proof.clone()))
                .unwrap(),
        )
        .await
        .assert_ok()["api_key"]
        .as_str()
        .unwrap()
        .to_string();

    let on_disk = crate::crypto::read_api_key(&app.state.config.api_key_path());
    assert_eq!(on_disk.as_deref(), Some(minted.as_str()), "the file holds another key");
    assert_eq!(get_with_key(&app, "/api/v1/status", &minted).await, StatusCode::OK);

    // And withdrawing it takes the file with it, since the session remains.
    let removed = app
        .send(
            Request::delete("/api/v1/auth/api-key")
                .header(header::COOKIE, &session)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(proof))
                .unwrap(),
        )
        .await;
    assert_eq!(removed.assert_ok()["deleted"], true);
    assert_eq!(crate::crypto::read_api_key(&app.state.config.api_key_path()), None);
    assert_eq!(get_with_key(&app, "/api/v1/status", &minted).await, StatusCode::UNAUTHORIZED);
}

/// Removing the only credential locks everybody out, including whoever would
/// put it back. The refusal is the guardrail.
#[tokio::test]
async fn the_key_cannot_be_withdrawn_when_it_is_the_only_way_in() {
    let (app, _dir) = stored_key_app("withdraw", "only").await;

    let refused = delete_with_key(&app, "/api/v1/auth/api-key", "only").await;
    refused.assert_status(StatusCode::CONFLICT);
    assert_eq!(get_with_key(&app, "/api/v1/status", "only").await, StatusCode::OK);
}

/// A key the environment states cannot be changed here: the replacement would
/// live until the next restart and then be silently overwritten again.
#[tokio::test]
async fn a_key_the_environment_pins_is_not_rotated_here() {
    let app = TestApp::with_api_key("pinned").await;

    let refused = post_with_key(&app, "/api/v1/auth/api-key", "pinned").await;
    refused.assert_status(StatusCode::CONFLICT);
    assert_eq!(get_with_key(&app, "/api/v1/status", "pinned").await, StatusCode::OK);
}

/// The token is the one guard on the one unauthenticated route. A prefix accepted would make it
/// one character long, found in a few dozen tries, and each refusal is a 404 that confirms no
/// instance.
#[tokio::test]
async fn a_webhook_token_fails_closed() {
    let app = TestApp::new().await;
    app.seed_library().await; // inst-1, token "tok"

    let body = serde_json::json!({ "eventType": "Download", "movie": { "id": 1 } });
    // The control: the right token is let through, so a 404 below is the
    // token's doing and not the route's.
    let accepted = app.post("/api/v1/webhook/inst-1/tok", body.clone()).await;
    assert_ne!(accepted.status, StatusCode::NOT_FOUND, "the right token was refused");

    for (instance, token) in [
        ("inst-1", "wrong"),
        ("inst-1", ""),
        ("inst-1", "t"),        // a prefix
        ("inst-1", "to"),       // a longer prefix
        ("inst-1", "tokX"),     // the token extended
        ("inst-1", "TOK"),      // wrong case
        ("inst-1", "tok%20"),   // decodes to "tok ", with a trailing space
        ("nonexistent", "tok"), // right token shape, unknown instance
    ] {
        let path = format!("/api/v1/webhook/{instance}/{token}");
        let response = app.post(&path, body.clone()).await;
        assert_eq!(response.status, StatusCode::NOT_FOUND, "{instance}/{token} should fail closed");
        // The same body whether the id or the token is wrong: a different
        // sentence would confirm which instance ids exist. An empty token is
        // a path the route does not match at all, answered by the router.
        if !token.is_empty() {
            assert_eq!(response.message(), "Unknown webhook", "{instance}/{token}");
        }
    }

    // The same in a header, with no token or a wrong one, as either header.
    use base64::Engine as _;
    let basic = |password: &str| {
        let encoded =
            base64::engine::general_purpose::STANDARD.encode(format!("radarr:{password}"));
        ("authorization", format!("Basic {encoded}"))
    };
    let headers = [
        None,
        Some(("x-routarr-token", "wrong".to_string())),
        Some(("x-routarr-token", "to".to_string())),
        Some(basic("wrong")),
        Some(basic("")),
    ];
    for header in headers {
        let mut request =
            Request::post("/api/v1/webhook/inst-1").header("content-type", "application/json");
        if let Some((name, value)) = &header {
            request = request.header(*name, value);
        }
        let response = app.send(request.body(Body::from(body.to_string())).unwrap()).await;
        assert_eq!(response.status, StatusCode::NOT_FOUND, "{header:?} should fail closed");
        assert_eq!(response.message(), "Unknown webhook", "{header:?}");
    }
}

/// Percent-encode a query value. Small and dependency-free: only the bytes that
/// actually break a query string are escaped.
fn urlencode(input: &str) -> String {
    let mut out = String::new();
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// A disabled instance is one the user switched off. The scheduler already
/// skips it, and the webhook must not be the back door that keeps syncing it,
/// re-routing it and, with automatic application armed, writing to it.
#[tokio::test]
async fn a_webhook_for_a_disabled_instance_changes_nothing() {
    let arr = super::fake_arr::FakeArr::start().await;
    let app = TestApp::new().await;
    app.seed_instance_at("inst-1", "radarr", &arr.base_url).await;

    sqlx::query("UPDATE instances SET enabled = 0 WHERE id = 'inst-1'")
        .execute(&app.state.pool)
        .await
        .unwrap();

    let body = serde_json::json!({ "eventType": "Download", "movie": { "id": 10 } });
    let response = app.post("/api/v1/webhook/inst-1/tok", body).await;

    // Acknowledged, so the Arr does not retry something it cannot fix, but
    // acted on in no way whatsoever.
    response.assert_ok();
    assert_eq!(response.json["ignored"], "instance is disabled");

    let media: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM media").fetch_one(&app.state.pool).await.unwrap();
    assert_eq!(media, 0, "a disabled instance was synced through its webhook");
    assert!(arr.recorded().api_keys.is_empty(), "a disabled instance was contacted");
}

/// An injected script acts with the page's session, so the policy keeps scripts to the origin.
#[tokio::test]
async fn every_response_carries_a_content_security_policy() {
    let app = TestApp::new().await;

    let response = app.raw("/api/v1/ping").await;
    let csp = response
        .headers()
        .get("content-security-policy")
        .expect("no CSP on the response")
        .to_str()
        .unwrap()
        .to_string();

    assert!(csp.contains("script-src 'self'"), "scripts are not locked to the origin: {csp}");
    // The interface sets its computed styles through the CSSOM, which the policy does not govern.
    assert!(!csp.contains("'unsafe-inline'"), "markup may carry its own styles: {csp}");
    // No framing, no plugin objects, no form posting elsewhere.
    assert!(csp.contains("frame-ancestors 'none'"));
    assert!(csp.contains("object-src 'none'"));
    assert!(csp.contains("form-action 'self'"));

    assert_eq!(response.headers().get("x-content-type-options").unwrap(), "nosniff");
    assert!(response.headers().get("referrer-policy").is_some());
    // Severs `window.opener` both ways, so a page on either side of an
    // `open()` cannot reach into this one's window.
    assert_eq!(response.headers().get("cross-origin-opener-policy").unwrap(), "same-origin");
    // Another port's page is same-site: its `<img>` would load an archive with the owner's cookie.
    let resource = response.headers().get("cross-origin-resource-policy");
    assert_eq!(resource.map(|v| v.to_str().unwrap()), Some("same-origin"));
}

/// A self-hosted application that fetches anything from a third party tells that
/// third party the address of every homelab running it, and breaks on the
/// air-gapped NAS a Servarr stack often lives on. `connect-src 'self'` is only
/// honest if the interface really makes no outbound request.
#[tokio::test]
async fn the_policy_permits_no_external_origin() {
    let app = TestApp::new().await;
    let response = app.raw("/api/v1/ping").await;
    let csp = response.headers().get("content-security-policy").unwrap().to_str().unwrap();

    assert!(!csp.contains("http://"), "an external origin is allowed: {csp}");
    assert!(!csp.contains("https://"), "an external origin is allowed: {csp}");
}

/// A Discord or Slack webhook URL carries its secret in the path: whoever reads
/// it can post to the channel. A notification that fails is logged at every
/// attempt and once more when the retries run out, and no line names the
/// address.
#[tokio::test]
async fn a_failed_notification_leaves_its_webhook_secret_out_of_the_log() {
    use tracing_subscriber::layer::SubscriberExt;

    let app = TestApp::new().await;
    let secret = "hook-secret-8d2e";
    // Nothing listens on port 1, so the send fails in the transport.
    let url = format!("http://127.0.0.1:1/api/webhooks/123/{secret}");
    app.store_setting("notification_webhook_url", &url).await;

    let capture = LogCapture::default();
    let subscriber = tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_ansi(false).with_writer(capture.clone()));
    // For the thread, not the future: the retries run on a task of their own,
    // which the test's single-threaded runtime runs on this same thread.
    let _logging = tracing::subscriber::set_default(subscriber);
    let event = crate::services::notify::Event::InstanceRecovered {
        instance_id: "inst-1".into(),
        instance: "Radarr".into(),
    };
    crate::services::notify::send(&app.state, event).await;

    // The control: the last line the retries write, so every attempt is in.
    let retried = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !capture.contents().contains("after every retry") {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await;
    let log = capture.contents();
    assert!(retried.is_ok(), "the retries never ran out:\n{log}");
    assert!(!log.contains(secret), "the webhook secret is in the log:\n{log}");
}

/// A proxy's password in an Arr's address is a password: a sync logs where it
/// reads the library from, and the line names the address masked.
#[tokio::test]
async fn the_credentials_in_an_arr_address_never_reach_the_log() {
    use tracing::instrument::WithSubscriber;
    use tracing_subscriber::layer::SubscriberExt;

    let arr = super::fake_arr::FakeArr::start().await;
    let app = TestApp::new().await;
    let address = arr.base_url.replacen("http://", "http://proxy-user:proxy-pass-5f1c@", 1);
    app.seed_instance_at("inst-1", "radarr", &address).await;

    let capture = LogCapture::default();
    let subscriber = tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_ansi(false).with_writer(capture.clone()));
    crate::services::sync::sync_instance(
        &app.state,
        "inst-1",
        &crate::jobs::Attribution::manual(None),
    )
    .with_subscriber(tracing::Dispatch::new(subscriber))
    .await
    .unwrap();

    let log = capture.contents();
    let shown = arr.base_url.replacen("http://", "http://***@", 1);
    assert!(log.contains(&shown), "positive control: the address was logged at all:\n{log}");
    assert!(!log.contains("proxy-pass-5f1c"), "the password is in the log:\n{log}");
}

/// The request span is on every line a delivery logs, so a token in it would let anyone reading
/// the log trigger a sync, and a write when automatic application is armed.
#[tokio::test]
async fn the_webhook_token_never_reaches_the_log() {
    use tracing::instrument::WithSubscriber;
    use tracing_subscriber::layer::SubscriberExt;

    let app = TestApp::new().await;
    app.seed_library().await;
    let token = "hook-secret-4f9c";
    sqlx::query("UPDATE instances SET webhook_token = ? WHERE id = 'inst-1'")
        .bind(token)
        .execute(&app.state.pool)
        .await
        .unwrap();

    let capture = LogCapture::default();
    let subscriber = tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_ansi(false).with_writer(capture.clone()));
    let dispatch = tracing::Dispatch::new(subscriber);

    let path = format!("/api/v1/webhook/inst-1/{token}");
    // The fixture's Radarr is unreachable, so the delivery fails: that is the
    // error line, and the one worth checking.
    let delivered = app
        .post(&path, serde_json::json!({ "eventType": "Download", "movie": { "id": 10 } }))
        .with_subscriber(dispatch.clone())
        .await;
    assert_eq!(delivered.status, StatusCode::BAD_GATEWAY);
    // A wrong method still names the path it refused.
    let refused = app.get(&path).with_subscriber(dispatch).await;
    assert_eq!(refused.status, StatusCode::METHOD_NOT_ALLOWED);

    let log = capture.contents();
    assert!(
        log.contains("webhook") && log.contains("502"),
        "positive control: the delivery and its failure were logged at all:\n{log}"
    );
    assert!(!log.contains(token), "the webhook token is in the log:\n{log}");
}

/// `routarr reset-account` is how a locked-out operator gets back in: the
/// image has no `sqlite3`, and the server can keep running. The account takes
/// a new password, printed and written beside the database, the old one stops
/// working, and every session it had opened is closed.
#[tokio::test]
async fn resetting_the_account_gives_a_new_password_and_closes_every_session() {
    use crate::services::accounts;

    let app = TestApp::new().await;
    let dir = super::TempDir::new("security-reset-account");
    let password_path = dir.join("routarr.password");
    accounts::ensure_account(&app.state.pool, &password_path).await.unwrap();
    let old = std::fs::read_to_string(&password_path).unwrap();
    sqlx::query(
        "INSERT INTO sessions (id, subject, source, expires_at)
         VALUES ('s-1', 'admin', 'forms', datetime('now', '+7 days'))",
    )
    .execute(&app.state.pool)
    .await
    .unwrap();

    let new = accounts::reset_account(&app.state.pool, &password_path).await.unwrap();

    assert_ne!(new, old);
    assert_eq!(std::fs::read_to_string(&password_path).unwrap(), new);
    let (username, hash) = accounts::account(&app.state.pool).await.unwrap().expect("an account");
    assert_eq!(username, accounts::DEFAULT_USERNAME);
    assert!(accounts::verify_password(&new, &hash), "the new password does not sign in");
    assert!(!accounts::verify_password(&old, &hash), "the old password still signs in");
    let sessions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions")
        .fetch_one(&app.state.pool)
        .await
        .unwrap();
    assert_eq!(sessions, 0, "a session survived the reset");
}

/// A source client printed whole, in a log line or a failed assertion, names
/// its address and never its key.
#[test]
fn no_source_client_prints_its_key() {
    use crate::integrations::{
        omdb::OmdbClient, radarr::RadarrClient, sonarr::SonarrClient, tmdb::TmdbClient,
        tvdb::TvdbClient,
    };

    let http = reqwest::Client::new();
    let key = "a-key-nobody-may-read";
    let printed = [
        format!("{:?}", RadarrClient::new(http.clone(), "http://radarr:7878", key)),
        format!("{:?}", SonarrClient::new(http.clone(), "http://sonarr:8989", key)),
        format!("{:?}", TmdbClient::new(http.clone(), key, "http://tmdb.example")),
        format!("{:?}", OmdbClient::new(http.clone(), key, "http://omdb.example", 1000)),
        format!(
            "{:?}",
            TvdbClient::new(http, key, Some("a-pin"), "http://tvdb.example", Default::default())
        ),
    ];
    for client in printed {
        assert!(!client.contains(key) && !client.contains("a-pin"), "{client}");
        assert!(client.contains("http://"), "{client}");
    }
}
