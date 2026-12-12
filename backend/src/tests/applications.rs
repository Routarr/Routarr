//! Application keys: what each one reaches, what it may answer, and what it
//! leaves its name on.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};

use super::fake_arr::FakeArr;
use super::security::{OPEN, declared_routes, route_template};
use super::{TestApp, TestResponse};
use crate::api::applications::scope_for;
use crate::config::{AuthMode, Config, normalise_base_path};
use crate::services::applications::Scope;
use crate::state::AppState;

const MASTER: &str = "master-key-for-the-owner";

/// The id a token names, the one its key writes beside its name.
fn key_id(token: &str) -> String {
    token.strip_prefix("rtr_").and_then(|rest| rest.split_once('_')).unwrap().0.to_string()
}

async fn mint(app: &TestApp, owner_key: Option<&str>, body: Value) -> String {
    let response = send(app, "POST", "/api/v1/applications", owner_key, Some(body)).await;
    response.assert_ok()["token"].as_str().expect("a token").to_string()
}

async fn send(
    app: &TestApp,
    method: &str,
    path: &str,
    key: Option<&str>,
    body: Option<Value>,
) -> TestResponse {
    let mut request = Request::builder().method(method).uri(path);
    if let Some(key) = key {
        request = request.header("x-api-key", key);
    }
    let request = match body {
        Some(body) => request
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string())),
        None => request.body(Body::empty()),
    };
    app.send(request.unwrap()).await
}

/// Every route but the open few, walked with `token`: each answers as the
/// scopes decide, and a route `GRANTS` does not name is refused whatever the
/// key holds.
async fn walk(app: &TestApp, token: &str, holds: &[Scope]) {
    let routes = declared_routes();
    assert!(routes.len() > 40, "only {} route(s) parsed out of main.rs", routes.len());
    let mut reached = 0;
    for (method, path) in routes {
        if OPEN.contains(&(method, path.as_str())) {
            continue;
        }
        let method_name: axum::http::Method = method.parse().unwrap();
        let granted = scope_for(&method_name, &route_template(&path))
            .is_some_and(|scope| scope == Scope::Read || holds.contains(&scope));
        app.state.key_rates.refill();
        let status = send(app, method, &path, Some(token), Some(json!({}))).await.status;
        if granted {
            reached += 1;
            assert!(
                status != StatusCode::FORBIDDEN && status != StatusCode::UNAUTHORIZED,
                "{method} {path} answered {status} to a key holding {holds:?}"
            );
        } else {
            assert_eq!(
                status,
                StatusCode::FORBIDDEN,
                "{method} {path} let a key holding {holds:?} in"
            );
        }
    }
    assert!(reached > 5, "the walk reached only {reached} route(s): it proves nothing");
}

#[tokio::test]
async fn a_read_key_reaches_the_read_routes_and_nothing_else() {
    let app = TestApp::with_api_key(MASTER).await;
    let token = mint(&app, Some(MASTER), json!({ "name": "homepage" })).await;
    walk(&app, &token, &[]).await;
}

#[tokio::test]
async fn a_key_with_every_scope_still_reaches_no_route_of_the_owner() {
    let app = TestApp::with_api_key(MASTER).await;
    let every = json!({ "name": "cron", "scopes": ["operate", "write", "configure"] });
    let token = mint(&app, Some(MASTER), every).await;
    walk(&app, &token, &[Scope::Operate, Scope::Write, Scope::Configure]).await;
}

/// Configuring the rules is a scope of its own: it reaches neither a move nor
/// a pin.
#[tokio::test]
async fn a_configuring_key_reaches_the_configuration_and_nothing_else() {
    let app = TestApp::with_api_key(MASTER).await;
    let token =
        mint(&app, Some(MASTER), json!({ "name": "gitops", "scopes": ["configure"] })).await;
    walk(&app, &token, &[Scope::Configure]).await;
}

/// The webhook's address carries a token that lets anyone post events as the
/// Arr, and an application reads the instances to name one, not to impersonate
/// it.
#[tokio::test]
async fn an_application_reads_the_instances_without_their_webhook_or_key() {
    let app = TestApp::with_api_key(MASTER).await;
    app.seed_library().await;
    let token = mint(&app, Some(MASTER), json!({ "name": "homepage" })).await;

    let owner = send(&app, "GET", "/api/v1/instances", Some(MASTER), None).await;
    let listed = &owner.assert_ok()[0];
    for field in ["webhook_url", "webhook_path", "webhook_token"] {
        assert!(listed[field].is_string(), "{field}: {listed}");
    }
    for path in ["/api/v1/instances", "/api/v1/instances/inst-1"] {
        let read = send(&app, "GET", path, Some(&token), None).await;
        let instance = if read.json.is_array() { &read.json[0] } else { &read.json };
        read.assert_ok();
        assert_eq!(instance["id"], "inst-1", "{:?}", read.json);
        for field in ["webhook_url", "webhook_path", "webhook_token"] {
            assert!(instance[field].is_null(), "{path} {field}: {:?}", read.json);
        }
        assert_eq!(instance["api_key_masked"], "", "{path}: {:?}", read.json);
        // When the Arr last called is no credential, and a monitor alerts on it.
        assert!(instance.as_object().unwrap().contains_key("last_webhook_at"), "{path}");
    }
}

/// What a key holding only `read` is refused, written by hand: a grant lowered to `read` in
/// `GRANTS` moves the walk above with it, and leaves this list behind.
const BEYOND_READ: &[(&str, &str)] = &[
    ("GET", "/api/v1/health?probe=true"),
    ("POST", "/api/v1/instances/sync"),
    ("POST", "/api/v1/instances/probe/sync"),
    ("POST", "/api/v1/simulate"),
    ("POST", "/api/v1/decisions/apply"),
    ("POST", "/api/v1/decisions/apply-all"),
    ("POST", "/api/v1/decisions/revert"),
    ("POST", "/api/v1/decisions/revert-all"),
    ("POST", "/api/v1/exceptions"),
    ("DELETE", "/api/v1/exceptions/probe"),
    ("PUT", "/api/v1/exceptions/external"),
    ("DELETE", "/api/v1/exceptions/external"),
    ("POST", "/api/v1/rule-tests/run"),
    ("POST", "/api/v1/backups"),
    ("POST", "/api/v1/rules"),
    ("PUT", "/api/v1/rules/probe"),
    ("DELETE", "/api/v1/rules/probe"),
    ("POST", "/api/v1/rules/probe/duplicate"),
    ("POST", "/api/v1/rules/reorder"),
    ("POST", "/api/v1/rules/import"),
    ("POST", "/api/v1/rules/validate"),
    ("POST", "/api/v1/rules/preview"),
    ("POST", "/api/v1/rule-tests"),
    ("DELETE", "/api/v1/rule-tests/probe"),
    ("POST", "/api/v1/categories"),
    ("PUT", "/api/v1/categories/probe"),
    ("DELETE", "/api/v1/categories/probe"),
    ("POST", "/api/v1/root-folders"),
    ("DELETE", "/api/v1/root-folders/probe"),
    ("PUT", "/api/v1/root-folders/probe/category"),
];

#[tokio::test]
async fn a_read_key_changes_nothing_whatever_the_table_says() {
    let app = TestApp::with_api_key(MASTER).await;
    let token = mint(&app, Some(MASTER), json!({ "name": "homepage" })).await;

    let writes: Vec<_> = declared_routes()
        .into_iter()
        .filter(|(method, path)| *method != "GET" && !OPEN.contains(&(*method, path.as_str())))
        .collect();
    assert!(writes.len() > 10, "only {} write route(s) parsed out of main.rs", writes.len());
    let named = BEYOND_READ.iter().map(|(method, path)| (*method, path.to_string()));
    for (method, path) in writes.into_iter().chain(named) {
        app.state.key_rates.refill();
        let status = send(&app, method, &path, Some(&token), Some(json!({}))).await.status;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path} answered a read key {status}");
    }
}

/// An operator chooses the master key, and one that starts like an
/// application key is still the owner's.
#[tokio::test]
async fn a_master_key_shaped_like_an_application_key_keeps_the_owners_reach() {
    let master = "rtr_the_owner_chose_this";
    let app = TestApp::with_api_key(master).await;
    let token = mint(&app, Some(master), json!({ "name": "homepage" })).await;

    send(&app, "GET", "/api/v1/applications", Some(master), None).await.assert_ok();
    let refused = send(&app, "GET", "/api/v1/applications", Some(&token), None).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{:?}", refused.json);
}

#[tokio::test]
async fn an_application_key_sent_as_a_bearer_token_is_held_to_its_scopes() {
    let app = TestApp::with_api_key(MASTER).await;
    let token = mint(&app, Some(MASTER), json!({ "name": "homepage" })).await;
    let bearer = |method: &str, path: &str| {
        Request::builder()
            .method(method)
            .uri(path)
            .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .unwrap()
    };

    assert_eq!(app.send(bearer("GET", "/api/v1/status")).await.status, StatusCode::OK);
    for (method, path) in [("POST", "/api/v1/decisions/apply"), ("GET", "/api/v1/applications")] {
        let status = app.send(bearer(method, path)).await.status;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path} answered a bearer read key");
    }
}

/// A key already stored is admitted by its token: the row below is built by
/// hand, its hash written out from SHA-256 itself, so a change to the label,
/// the encoding or the hex case of the digest refuses every key in service.
#[tokio::test]
async fn a_key_stored_by_hand_is_admitted_by_its_token() {
    let app = TestApp::with_api_key(MASTER).await;
    app.execute(&["INSERT INTO api_keys (id, name, secret_hash, scopes, may_confirm,
                                         may_move_files, created_by)
           VALUES ('k-1', 'homepage', 'a5c025dbc98bb2ecde41b35bcc38bf4a1229caba397033a9aa76a47ec604ce7b', '[\"read\"]', '[]', 0, 'apikey')"])
        .await;

    let admitted = send(&app, "GET", "/api/v1/status", Some("rtr_k-1_already-stored"), None).await;
    assert_eq!(admitted.status, StatusCode::OK, "{}", admitted.json);
    let refused = send(&app, "GET", "/api/v1/status", Some("rtr_k-1_already-storeD"), None).await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED, "the control: another secret");
}

/// Under a mount point the matched route carries the prefix, and the grant
/// is still found by the part after `/api/v1`.
#[tokio::test]
async fn an_application_key_is_held_to_its_scopes_under_a_mount_point() {
    let mut config = Config::for_tests();
    config.api_key = Some(MASTER.to_string());
    config.auth_mode = AuthMode::ApiKey;
    config.base_path = normalise_base_path("/routarr");
    let app = TestApp::around(AppState::for_tests().await.with_config(config));
    let body = json!({ "name": "homepage" });
    let minted = send(&app, "POST", "/routarr/api/v1/applications", Some(MASTER), Some(body)).await;
    let token = minted.assert_ok()["token"].as_str().expect("a token").to_string();

    send(&app, "GET", "/routarr/api/v1/status", Some(&token), None).await.assert_ok();
    let one = send(&app, "GET", "/routarr/api/v1/library/probe", Some(&token), None).await;
    assert_eq!(one.status, StatusCode::NOT_FOUND, "{:?}", one.json);
    for (method, path) in
        [("POST", "/routarr/api/v1/instances/probe/sync"), ("GET", "/routarr/api/v1/applications")]
    {
        let status = send(&app, method, path, Some(&token), Some(json!({}))).await.status;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path} answered a read key {status}");
    }
}

/// A pinning bot cannot apply, and an applying cron cannot pin.
#[tokio::test]
async fn each_scope_is_granted_on_its_own() {
    let app = TestApp::with_api_key(MASTER).await;
    let pinning = mint(&app, Some(MASTER), json!({ "name": "bot", "scopes": ["write"] })).await;
    let operating =
        mint(&app, Some(MASTER), json!({ "name": "cron", "scopes": ["operate"] })).await;

    let apply = json!({ "decision_ids": [] });
    let pin = json!({ "media_id": "m-1", "target_category": "anime" });
    let refused = send(&app, "POST", "/api/v1/decisions/apply", Some(&pinning), Some(apply)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{:?}", refused.json);
    assert!(refused.message().contains("operate"), "{}", refused.message());
    let refused = send(&app, "POST", "/api/v1/exceptions", Some(&operating), Some(pin)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{:?}", refused.json);
    assert!(refused.message().contains("write"), "{}", refused.message());
}

#[tokio::test]
async fn a_revoked_or_unknown_key_is_refused_even_where_nothing_is_asked() {
    // `none`: a request with no key at all is let through.
    let app = TestApp::new().await;
    let token = mint(&app, None, json!({ "name": "old-script" })).await;
    let id = send(&app, "GET", "/api/v1/applications", None, None).await.assert_ok()[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    send(&app, "GET", "/api/v1/status", Some(&token), None).await.assert_ok();

    let revoked = send(&app, "DELETE", &format!("/api/v1/applications/{id}"), None, None).await;
    assert_eq!(revoked.assert_ok()["deleted"], true);
    let listed = send(&app, "GET", "/api/v1/applications", None, None).await;
    assert_eq!(listed.assert_ok().as_array().unwrap().len(), 0, "a revoked key is still listed");
    let again = send(&app, "DELETE", &format!("/api/v1/applications/{id}"), None, None).await;
    assert_eq!(again.status, StatusCode::NOT_FOUND, "a key was revoked twice");

    let refused = send(&app, "GET", "/api/v1/status", Some(&token), None).await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED, "a revoked key fell through");
    let forged = format!("{}_{}", &token[..token.rfind('_').unwrap()], "0".repeat(64));
    let refused = send(&app, "GET", "/api/v1/status", Some(&forged), None).await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED, "a wrong secret was accepted");
    let refused = send(&app, "GET", "/api/v1/status", Some("rtr_nothing"), None).await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED, "a malformed key was accepted");
    send(&app, "GET", "/api/v1/status", None, None).await.assert_ok();
}

#[tokio::test]
async fn in_an_open_mode_a_presented_key_is_held_to_its_scopes() {
    let app = TestApp::new().await;
    let token = mint(&app, None, json!({ "name": "homepage" })).await;

    let refused = send(&app, "POST", "/api/v1/simulate", Some(&token), Some(json!({}))).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    send(&app, "POST", "/api/v1/simulate", None, Some(json!({}))).await.assert_ok();
}

#[tokio::test]
async fn the_token_is_shown_once_and_only_its_hash_is_kept() {
    let app = TestApp::new().await;
    let token = mint(&app, None, json!({ "name": "n8n", "scopes": ["operate"] })).await;
    assert!(token.starts_with("rtr_"), "{token}");
    let secret = token.rsplit_once('_').unwrap().1;
    assert_eq!(secret.len(), 64);

    let listed = send(&app, "GET", "/api/v1/applications", None, None).await;
    let listed = listed.assert_ok().to_string();
    assert!(!listed.contains(secret), "the list gave the secret again: {listed}");
    assert!(listed.contains("\"scopes\":[\"operate\"]"), "{listed}");
    let path = format!("/api/v1/applications/{}", key_id(&token));
    let one = send(&app, "GET", &path, None, None).await;
    let one = one.assert_ok();
    assert_eq!(one["name"], "n8n");
    assert!(!one.to_string().contains(secret), "the key read alone gave the secret: {one}");
    let unknown = send(&app, "GET", "/api/v1/applications/unknown", None, None).await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);

    // A key just made, printed in a log line or a failed assertion, names its application alone.
    let new = crate::services::applications::NewApplication {
        name: "printed".into(),
        scopes: Vec::new(),
        may_confirm: Vec::new(),
        may_move_files: false,
        expires_in_days: None,
    };
    let minted = crate::services::applications::create(&app.state, new, None).await.unwrap();
    let printed = format!("{minted:?}");
    assert!(printed.contains("printed") && !printed.contains(&minted.token), "{printed}");

    let stored: String = sqlx::query_scalar("SELECT secret_hash FROM api_keys")
        .fetch_one(&app.state.pool)
        .await
        .unwrap();
    assert_ne!(stored, secret);
    assert_eq!(stored.len(), 64);
}

#[tokio::test]
async fn a_name_is_required_short_and_unique_among_live_keys() {
    let app = TestApp::new().await;
    let blank = send(&app, "POST", "/api/v1/applications", None, Some(json!({ "name": "  " })));
    assert_eq!(blank.await.status, StatusCode::BAD_REQUEST);
    let long = json!({ "name": "x".repeat(65) });
    let long = send(&app, "POST", "/api/v1/applications", None, Some(long)).await;
    assert_eq!(long.status, StatusCode::BAD_REQUEST);
    let unknown = json!({ "name": "bot", "may_confirm": ["everything"] });
    let unknown = send(&app, "POST", "/api/v1/applications", None, Some(unknown)).await;
    assert_eq!(unknown.status, StatusCode::BAD_REQUEST);

    mint(&app, None, json!({ "name": "bot" })).await;
    let taken = send(&app, "POST", "/api/v1/applications", None, Some(json!({ "name": " bot " })));
    let taken = taken.await;
    assert_eq!(taken.status, StatusCode::CONFLICT);
    assert!(taken.message().contains("bot"), "{}", taken.message());

    let id = send(&app, "GET", "/api/v1/applications", None, None).await.assert_ok()[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    send(&app, "DELETE", &format!("/api/v1/applications/{id}"), None, None).await;
    mint(&app, None, json!({ "name": "bot" })).await;
}

#[tokio::test]
async fn an_application_leaves_its_name_on_the_tasks_and_decisions_it_starts() {
    let arr = FakeArr::start().await;
    let app = TestApp::films_to_move(&arr, 2).await;
    let token = mint(&app, None, json!({ "name": "n8n", "scopes": ["operate"] })).await;

    let body = json!({ "persist": true });
    send(&app, "POST", "/api/v1/simulate", Some(&token), Some(body)).await.assert_ok();

    let job: (String, Option<String>) =
        sqlx::query_as("SELECT trigger, subject FROM jobs WHERE kind = 'simulate'")
            .fetch_one(&app.state.pool)
            .await
            .unwrap();
    assert_eq!(job, ("api".to_string(), Some("n8n".to_string())));
    let jobs = send(&app, "GET", "/api/v1/tasks", Some(&token), None).await;
    assert_eq!(jobs.assert_ok()["data"][0]["subject"], "n8n", "{:?}", jobs.json);

    let decisions: Vec<(Option<String>, Option<String>)> =
        sqlx::query_as("SELECT actor, subject FROM decisions")
            .fetch_all(&app.state.pool)
            .await
            .unwrap();
    assert!(!decisions.is_empty());
    for decision in decisions {
        assert_eq!(decision, (Some("api".to_string()), Some("n8n".to_string())));
    }
}

/// A key that may move files stops a run it started, as a script finding it moves the wrong
/// titles must. Another key's cancel of it is refused, and both go to the security log.
#[tokio::test]
async fn an_application_key_stops_the_run_it_started_and_no_other() {
    let arr = FakeArr::start().await;
    arr.moving_for(std::time::Duration::from_secs(60));
    let app = TestApp::films_to_move(&arr, 1).await;
    app.simulate().await;
    let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM decisions WHERE status = 'pending'")
        .fetch_all(&app.state.pool)
        .await
        .unwrap();
    let mover = json!({ "name": "cron", "scopes": ["operate"], "may_move_files": true });
    let started = mint(&app, None, mover).await;
    let other = mint(&app, None, json!({ "name": "other", "scopes": ["operate"] })).await;
    let body = json!({ "decision_ids": ids, "move_files": true });
    let mut request = super::preferring_async("/api/v1/decisions/apply", body);
    request.headers_mut().insert("x-api-key", started.parse().unwrap());

    let accepted = app.send(request).await;
    assert_eq!(accepted.status, StatusCode::ACCEPTED, "{:?}", accepted.json);
    let task = accepted.json["task_id"].as_str().expect("a task").to_string();
    arr.written(1).await;
    let cancel = format!("/api/v1/tasks/{task}/cancel");

    let refused = send(&app, "POST", &cancel, Some(&other), None).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{:?}", refused.json);
    let stopped = send(&app, "POST", &cancel, Some(&started), None).await;
    assert_eq!(stopped.status, StatusCode::ACCEPTED, "{:?}", stopped.json);
    assert_eq!(super::finished(&app, &task).await["status"], "cancelled");
    app.state.audit.flush().await;
    let logged: Vec<(String, String, Option<String>)> =
        sqlx::query_as("SELECT outcome, message, subject FROM security_events ORDER BY id")
            .fetch_all(&app.state.pool)
            .await
            .unwrap();
    let on_tasks: Vec<_> =
        logged.iter().filter(|(_, message, _)| message.contains("Task")).collect();
    assert_eq!(
        on_tasks,
        [
            &("refused".into(), "AuditTaskNotItsOwn".into(), Some("other".into())),
            &("allowed".into(), "AuditTaskStopped".into(), Some("cron".into())),
        ],
        "{logged:?}"
    );
}

/// The three routes that move files, with the guardrail each asks first.
const MOVING: [(&str, &str); 3] =
    [("apply", "threshold"), ("apply-all", "batch"), ("revert", "threshold")];

/// Two films a simulation proposes, and the body `route` moves them with. The revert's films
/// are applied beforehand, and a threshold of one makes moving both ask it.
async fn ready_to_move(arr: &FakeArr, route: &str) -> (TestApp, Value) {
    let app = TestApp::films_to_move(arr, 2).await;
    let simulation = app.simulate().await;
    let ids: Vec<String> =
        sqlx::query_scalar("SELECT id FROM decisions WHERE simulation_id = ? ORDER BY id")
            .bind(&simulation)
            .fetch_all(&app.state.pool)
            .await
            .unwrap();
    let body = match route {
        "apply-all" => json!({ "simulation_id": simulation }),
        "apply" => json!({ "decision_ids": ids }),
        _ => {
            let all = json!({ "simulation_id": simulation, "confirm": ["batch"] });
            let applied = send(&app, "POST", "/api/v1/decisions/apply-all", None, Some(all)).await;
            assert_eq!(applied.assert_ok()["applied"], 2);
            json!({ "decision_ids": ids })
        }
    };
    app.store_setting("confirmation_threshold", "1").await;
    (app, body)
}

/// Sending the name back does not answer it. The owner sees it answerable, and a key given the
/// name moves.
#[tokio::test]
async fn every_route_that_moves_refers_a_guardrail_the_key_was_not_given() {
    for (route, asked) in MOVING {
        let arr = FakeArr::start().await;
        let (app, body) = ready_to_move(&arr, route).await;
        let path = format!("/api/v1/decisions/{route}");
        let before = arr.recorded().writes.len();
        let bare = mint(&app, None, json!({ "name": "cron", "scopes": ["operate"] })).await;
        let mut answered = body.clone();
        answered["confirm"] = json!([asked]);

        let referred = send(&app, "POST", &path, Some(&bare), Some(answered.clone())).await;
        let referred = referred.assert_status(StatusCode::CONFLICT);
        assert_eq!(referred["confirm"], asked, "{route}");
        assert_eq!(referred["answerable"], false, "{route}");
        assert_eq!(arr.recorded().writes.len(), before, "{route}: a refused key moved something");

        let asked_owner = send(&app, "POST", &path, None, Some(body)).await;
        let asked_owner = asked_owner.assert_status(StatusCode::CONFLICT);
        assert_eq!(asked_owner["answerable"], true, "{route}");

        let given = json!({ "name": "trusted", "scopes": ["operate"], "may_confirm": [asked] });
        let given = mint(&app, None, given).await;
        let moved = send(&app, "POST", &path, Some(&given), Some(answered)).await;
        assert_eq!(moved.status, StatusCode::OK, "{route}: {:?}", moved.json);
        assert!(
            arr.recorded().writes.len() > before,
            "{route}: the key given the name moved nothing"
        );
    }
}

/// Refused before anything runs, however many questions it may answer. The same key leaving the
/// files where they are moves the titles.
#[tokio::test]
async fn every_route_that_moves_refuses_files_to_a_key_not_allowed_them() {
    for (route, _) in MOVING {
        let arr = FakeArr::start().await;
        let (app, body) = ready_to_move(&arr, route).await;
        let path = format!("/api/v1/decisions/{route}");
        let before = arr.recorded().writes.len();
        let every = ["batch", "threshold", "capacity", "unreachable"];
        let key = json!({ "name": "cron", "scopes": ["operate"], "may_confirm": every });
        let key = mint(&app, None, key).await;
        let mut sent = body.clone();
        sent["confirm"] = json!(every);
        sent["move_files"] = json!(true);

        let refused = send(&app, "POST", &path, Some(&key), Some(sent.clone())).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{route}: {:?}", refused.json);
        assert_eq!(refused.json["error"], "forbidden");
        assert_eq!(arr.recorded().writes.len(), before, "{route}: files moved");

        sent["move_files"] = json!(false);
        let moved = send(&app, "POST", &path, Some(&key), Some(sent)).await;
        assert_eq!(moved.status, StatusCode::OK, "{route}: {:?}", moved.json);
        assert!(arr.recorded().writes.len() > before, "{route}: nothing moved");
    }
}

/// A key's moves are logged under its name on the three routes that move, so the Move log
/// screen tells them from the owner's.
#[tokio::test]
async fn a_keys_apply_and_revert_are_logged_under_its_name() {
    let arr = FakeArr::start().await;
    let (app, body) = ready_to_move(&arr, "apply").await;
    let every = ["batch", "threshold", "capacity", "unreachable"];
    let key = json!({ "name": "cron", "scopes": ["operate"], "may_confirm": every });
    let key = mint(&app, None, key).await;
    let mut sent = body.clone();
    sent["confirm"] = json!(every);

    send(&app, "POST", "/api/v1/decisions/apply", Some(&key), Some(sent.clone())).await.assert_ok();
    send(&app, "POST", "/api/v1/decisions/revert", Some(&key), Some(sent)).await.assert_ok();

    let logged: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT action, actor, subject FROM execution_logs WHERE media_id = 'm-0'
          ORDER BY executed_at, rowid",
    )
    .fetch_all(&app.state.pool)
    .await
    .unwrap();
    let as_cron =
        |action: &str| (action.to_string(), Some("api".to_string()), Some("cron".to_string()));
    assert_eq!(logged, [as_cron("move"), as_cron("revert")]);

    let arr = FakeArr::start().await;
    let (app, mut body) = ready_to_move(&arr, "apply-all").await;
    let key =
        mint(&app, None, json!({ "name": "cron", "scopes": ["operate"], "may_confirm": every }))
            .await;
    body["confirm"] = json!(every);
    send(&app, "POST", "/api/v1/decisions/apply-all", Some(&key), Some(body)).await.assert_ok();
    let logged: Vec<(Option<String>, Option<String>)> =
        sqlx::query_as("SELECT DISTINCT actor, subject FROM execution_logs")
            .fetch_all(&app.state.pool)
            .await
            .unwrap();
    assert_eq!(logged, [(Some("api".to_string()), Some("cron".to_string()))]);
}

#[tokio::test]
async fn a_pin_by_external_id_names_the_application_that_set_it() {
    let arr = FakeArr::start().await;
    let app = TestApp::films_to_move(&arr, 1).await;
    let token = mint(&app, None, json!({ "name": "request-bot", "scopes": ["write"] })).await;

    let path = "/api/v1/exceptions/external?type=movie&tmdb=8392";
    let pinned =
        send(&app, "PUT", path, Some(&token), Some(json!({ "target_category": "anime" }))).await;

    assert_eq!(pinned.assert_ok()[0]["subject"], "request-bot");
    let stored: Option<String> = sqlx::query_scalar("SELECT subject FROM overrides")
        .fetch_one(&app.state.pool)
        .await
        .unwrap();
    assert_eq!(stored.as_deref(), Some("request-bot"));
}

/// Mark a folder as not answering, as a sync that found the NAS asleep does.
async fn asleep(app: &TestApp, path: &str) {
    sqlx::query(
        "UPDATE root_folders SET accessible = 0, last_accessible_at = '2026-09-05 03:00:00'
         WHERE rtrim(path, '/') = ?",
    )
    .bind(path)
    .execute(&app.state.pool)
    .await
    .unwrap();
}

/// The batch question states a sleeping destination rather than asking it apart. A key given
/// the batch question alone meets it marked for a person, and a key given both answers it.
#[tokio::test]
async fn the_batch_question_does_not_answer_a_guardrail_it_states() {
    let arr = FakeArr::start().await;
    let app = TestApp::films_to_move(&arr, 2).await;
    let simulation = app.simulate().await;
    asleep(&app, "/movies/anime").await;
    let batch_only = json!({ "name": "cron", "scopes": ["operate"], "may_confirm": ["batch"] });
    let batch_only = mint(&app, None, batch_only).await;
    let apply_all = |confirm: Value| json!({ "simulation_id": simulation, "confirm": confirm });

    let referred = send(
        &app,
        "POST",
        "/api/v1/decisions/apply-all",
        Some(&batch_only),
        Some(apply_all(json!(["batch"]))),
    )
    .await;
    let referred = referred.assert_status(StatusCode::CONFLICT);
    assert_eq!(referred["confirm"], "batch");
    assert_eq!(referred["includes"], json!(["unreachable"]));
    assert_eq!(referred["answerable"], false);
    assert!(arr.recorded().writes.is_empty(), "a key moved titles into a sleeping folder");

    // The owner is asked the one question, and the names it states go back with it.
    let asked = apply_all(json!([]));
    let asked = send(&app, "POST", "/api/v1/decisions/apply-all", None, Some(asked)).await;
    let asked = asked.assert_status(StatusCode::CONFLICT);
    assert_eq!(asked["includes"], json!(["unreachable"]));
    assert_eq!(asked["answerable"], true);
    let half = apply_all(json!(["batch"]));
    let half = send(&app, "POST", "/api/v1/decisions/apply-all", None, Some(half)).await;
    assert_eq!(half.assert_status(StatusCode::CONFLICT)["confirm"], "batch");

    let both = json!({ "name": "trusted", "scopes": ["operate"], "may_confirm": ["batch", "unreachable"] });
    let both = mint(&app, None, both).await;
    let whole = apply_all(json!(["batch", "unreachable"]));
    let applied = send(&app, "POST", "/api/v1/decisions/apply-all", Some(&both), Some(whole)).await;
    assert_eq!(applied.assert_ok()["candidates"], 2, "{:?}", applied.json);
}

/// `subject` holds a person's user name in `forms` and often an e-mail
/// address in `oidc`. An application reads its own name and no one else's,
/// on every list that carries it, while the owner reads them all.
#[tokio::test]
async fn an_application_reads_its_own_name_and_no_one_elses() {
    let app = TestApp::new().await;
    app.seed_library().await;
    app.simulate().await;
    let person = "alice@example.com";
    let token = mint(&app, None, json!({ "name": "dashboard" })).await;
    let key = key_id(&token);
    for (id, trigger, subject, by) in
        [("j-person", "manual", person, None), ("j-app", "api", "dashboard", Some(&key))]
    {
        sqlx::query(
            "INSERT INTO jobs (id, kind, status, trigger, subject, subject_key)
             VALUES (?, 'sync', 'success', ?, ?, ?)",
        )
        .bind(id)
        .bind(trigger)
        .bind(subject)
        .bind(by)
        .execute(&app.state.pool)
        .await
        .unwrap();
    }
    sqlx::query("UPDATE decisions SET actor = 'manual', subject = ?")
        .bind(person)
        .execute(&app.state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO overrides (id, media_id, target_category, subject) VALUES ('o-1', 'm-1', 'anime', ?)")
        .bind(person)
        .execute(&app.state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO execution_logs (id, action, success, media_title, actor, subject)
         VALUES ('l-1', 'move', 1, 'Akira', 'manual', ?)",
    )
    .bind(person)
    .execute(&app.state.pool)
    .await
    .unwrap();

    let jobs = send(&app, "GET", "/api/v1/tasks", Some(&token), None).await;
    let jobs = jobs.assert_ok()["data"].as_array().unwrap().clone();
    let named = |id: &str| jobs.iter().find(|job| job["id"] == id).unwrap()["subject"].clone();
    assert_eq!(named("j-person"), Value::Null, "a key read who runs Routarr");
    assert_eq!(named("j-app"), "dashboard");
    let one = send(&app, "GET", "/api/v1/tasks/j-person", Some(&token), None).await;
    assert_eq!(one.assert_ok()["subject"], Value::Null);
    let decisions = send(&app, "GET", "/api/v1/decisions", Some(&token), None).await;
    assert_eq!(decisions.assert_ok()["data"][0]["subject"], Value::Null);
    let pins = send(&app, "GET", "/api/v1/exceptions", Some(&token), None).await;
    let pin = &pins.assert_ok()["data"][0];
    assert_eq!((&pin["id"], &pin["subject"]), (&json!("o-1"), &Value::Null), "{pin}");
    let log = send(&app, "GET", "/api/v1/move-log", Some(&token), None).await;
    assert_eq!(log.assert_ok()["data"][0]["subject"], Value::Null);
    let export = Request::get("/api/v1/move-log/export").header("x-api-key", &token);
    let export = app.send_raw(export.body(Body::empty()).unwrap()).await;
    let csv = export.into_body().collect().await.unwrap().to_bytes();
    let csv = String::from_utf8_lossy(&csv);
    assert!(csv.contains("Akira"), "{csv}");
    assert!(!csv.contains(person), "the export named who runs Routarr: {csv}");

    let owner = send(&app, "GET", "/api/v1/tasks/j-person", None, None).await;
    assert_eq!(owner.assert_ok()["subject"], person, "the owner lost sight of who asked");
    let owner = send(&app, "GET", "/api/v1/exceptions", None, None).await;
    assert_eq!(owner.assert_ok()["data"][0]["subject"], person);
    let owner = send(&app, "GET", "/api/v1/move-log", None, None).await;
    assert_eq!(owner.assert_ok()["data"][0]["subject"], person);
}

/// `/auth/me` is how a script learns which key it holds, in every mode that
/// admits one.
#[tokio::test]
async fn an_application_asking_who_it_is_reads_its_own_name() {
    for (app, owner) in
        [(TestApp::new().await, None), (TestApp::with_api_key(MASTER).await, Some(MASTER))]
    {
        let token = mint(&app, owner, json!({ "name": "dashboard" })).await;
        let me = send(&app, "GET", "/api/v1/auth/me", Some(&token), None).await;
        assert_eq!(me.assert_ok()["subject"], "dashboard", "owner key {owner:?}");
    }
}

/// `enrich=true` asks every metadata source now, on the owner's quotas, and a probe of
/// `/health` every Arr and every source. A read key places from what is cached and reads the
/// last probe's findings, and asking now takes `operate`.
#[tokio::test]
async fn asking_the_sources_or_the_arrs_now_takes_the_operate_scope() {
    let app = TestApp::new().await;
    app.seed_library().await;
    let reader = mint(&app, None, json!({ "name": "dashboard" })).await;
    let operator = mint(&app, None, json!({ "name": "cron", "scopes": ["operate"] })).await;
    let path = "/api/v1/route?type=movie&tmdb=1";
    let enriched = "/api/v1/route?type=movie&tmdb=1&enrich=true";

    let refused = send(&app, "GET", enriched, Some(&reader), None).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{:?}", refused.json);
    assert_ne!(send(&app, "GET", path, Some(&reader), None).await.status, StatusCode::FORBIDDEN);
    assert_ne!(
        send(&app, "GET", enriched, Some(&operator), None).await.status,
        StatusCode::FORBIDDEN
    );
    assert_ne!(send(&app, "GET", enriched, None, None).await.status, StatusCode::FORBIDDEN);

    let read = send(&app, "GET", "/api/v1/health", Some(&reader), None).await;
    assert_ne!(read.status, StatusCode::FORBIDDEN, "{:?}", read.json);
    assert_eq!(read.json["instances"][0]["status"], "unchecked", "a read key probed the Arr");
    let probe = "/api/v1/health?probe=true";
    let refused = send(&app, "GET", probe, Some(&reader), None).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{:?}", refused.json);
    let probed = send(&app, "GET", probe, Some(&operator), None).await;
    assert_ne!(probed.json["instances"][0]["status"], "unchecked", "{:?}", probed.json);
}

#[tokio::test]
async fn a_pin_names_the_application_that_set_it() {
    let app = TestApp::new().await;
    app.seed_library().await;
    let token = mint(&app, None, json!({ "name": "request-bot", "scopes": ["write"] })).await;

    let pin = json!({ "media_id": "m-1", "target_category": "anime" });
    let set = send(&app, "POST", "/api/v1/exceptions", Some(&token), Some(pin)).await;
    assert_eq!(set.assert_ok()["subject"], "request-bot");
    let listed = send(&app, "GET", "/api/v1/exceptions", Some(&token), None).await;
    assert_eq!(listed.assert_ok()["data"][0]["subject"], "request-bot");
}

#[tokio::test]
async fn a_rule_test_names_the_application_that_pinned_it() {
    let app = TestApp::new().await;
    app.seed_library().await;
    let token = mint(&app, None, json!({ "name": "ci", "scopes": ["configure"] })).await;

    let case = json!({ "name": "Totoro", "media_id": "m-1" });
    let pinned = send(&app, "POST", "/api/v1/rule-tests", Some(&token), Some(case)).await;
    assert_eq!(pinned.assert_ok()["subject"], "ci");
    let listed = send(&app, "GET", "/api/v1/rule-tests", Some(&token), None).await;
    assert_eq!(listed.assert_ok()["data"][0]["subject"], "ci");
}

/// A key names who made it: the master key is `apikey`, and an open mode,
/// where nobody signed in, names nobody.
#[tokio::test]
async fn a_key_names_who_made_it() {
    let keyed = TestApp::with_api_key(MASTER).await;
    mint(&keyed, Some(MASTER), json!({ "name": "homepage" })).await;
    let listed = send(&keyed, "GET", "/api/v1/applications", Some(MASTER), None).await;
    assert_eq!(listed.assert_ok()[0]["created_by"], "apikey");

    let open = TestApp::new().await;
    mint(&open, None, json!({ "name": "homepage" })).await;
    let listed = send(&open, "GET", "/api/v1/applications", None, None).await;
    assert_eq!(listed.assert_ok()[0]["created_by"], Value::Null);
}

/// A key's first use is recorded, and so is a use past the minute of the one
/// before. Which use is due is `last_use_due`'s to say, and proven beside it.
#[tokio::test]
async fn the_last_use_of_a_key_is_recorded() {
    let app = TestApp::new().await;
    let token = mint(&app, None, json!({ "name": "homepage" })).await;
    let before = send(&app, "GET", "/api/v1/applications", None, None).await;
    assert_eq!(before.assert_ok()[0]["last_used_at"], Value::Null);
    let last_use = || async {
        sqlx::query_scalar::<_, Option<String>>("SELECT last_used_at FROM api_keys")
            .fetch_one(&app.state.pool)
            .await
            .unwrap()
    };

    send(&app, "GET", "/api/v1/status", Some(&token), None).await.assert_ok();
    // Written off the request, so it lands a moment later.
    let last_use = &last_use;
    super::until(move || async move { last_use().await.is_some() }).await;
    assert!(last_use().await.is_some(), "the first use was never recorded");

    app.execute(&["UPDATE api_keys SET last_used_at = datetime('now', '-2 minutes')"]).await;
    let old = last_use().await;
    send(&app, "GET", "/api/v1/status", Some(&token), None).await.assert_ok();
    let moved = &old;
    super::until(move || async move { last_use().await != *moved }).await;
    assert_ne!(last_use().await, old, "a use past the minute was not recorded");
}

/// The owner routes are the owner's: a key cannot list, make or revoke keys,
/// however many scopes it holds.
#[tokio::test]
async fn no_key_can_mint_another() {
    let app = TestApp::new().await;
    let token = mint(&app, None, json!({ "name": "all", "scopes": ["operate", "write"] })).await;
    let body = Some(json!({ "name": "escalated", "scopes": ["operate"] }));
    let refused = send(&app, "POST", "/api/v1/applications", Some(&token), body).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert!(refused.message().contains("owner"), "{}", refused.message());
}

/// HEAD answers the headers GET would, so it asks what GET does: a read key
/// may ask it, and a route the owner keeps stays the owner's.
#[tokio::test]
async fn a_read_key_may_ask_head() {
    let app = TestApp::with_api_key(MASTER).await;
    let token = mint(&app, Some(MASTER), json!({ "name": "monitor" })).await;
    assert_eq!(
        send(&app, "HEAD", "/api/v1/library", Some(&token), None).await.status,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, "HEAD", "/api/v1/settings", Some(&token), None).await.status,
        StatusCode::FORBIDDEN
    );
}

/// The fallback category is a setting, which no key reaches. A key that may
/// configure the categories creates one, and cannot make it the fallback.
#[tokio::test]
async fn a_configure_key_cannot_change_the_fallback_category() {
    let app = TestApp::with_api_key(MASTER).await;
    let token =
        mint(&app, Some(MASTER), json!({ "name": "editor", "scopes": ["configure"] })).await;
    let before = AppState::default_category(&app.state.pool).await.unwrap();

    let refused = send(
        &app,
        "POST",
        "/api/v1/categories",
        Some(&token),
        Some(json!({ "name": "hijack", "is_default": true })),
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.json);
    assert_eq!(AppState::default_category(&app.state.pool).await.unwrap(), before);
    assert!(app.count("SELECT COUNT(*) FROM categories WHERE name = 'hijack'").await == 0);

    send(&app, "POST", "/api/v1/categories", Some(&token), Some(json!({ "name": "concerts" })))
        .await
        .assert_ok();
}

/// A name is given again once its key is revoked. The new key is another
/// application, and what the revoked one wrote is not its own: a pin made by
/// the first reads, to the second, as anybody else's.
#[tokio::test]
async fn a_new_key_under_a_revoked_name_does_not_read_the_old_ones_records_as_its_own() {
    let app = TestApp::new().await;
    app.seed_library().await;
    let first = mint(&app, None, json!({ "name": "homepage", "scopes": ["write"] })).await;
    let pin = json!({ "media_id": "m-1", "target_category": "anime" });
    send(&app, "POST", "/api/v1/exceptions", Some(&first), Some(pin)).await.assert_ok();
    let own = send(&app, "GET", "/api/v1/exceptions", Some(&first), None).await;
    assert_eq!(own.assert_ok()["data"][0]["subject"], "homepage", "a key lost sight of its pin");

    let revoked = format!("/api/v1/applications/{}", key_id(&first));
    send(&app, "DELETE", &revoked, None, None).await.assert_ok();
    let second = mint(&app, None, json!({ "name": "homepage" })).await;

    let read = send(&app, "GET", "/api/v1/exceptions", Some(&second), None).await;
    assert_eq!(read.assert_ok()["data"][0]["subject"], Value::Null, "the new key read the old pin");
}

/// The account, the master key and the open modes write these names on what
/// they ask for. A key carrying one would read, on History, as them.
#[tokio::test]
async fn a_key_cannot_be_named_like_the_account() {
    let app = TestApp::new().await;
    for name in ["admin", "APIKEY", " anonymous "] {
        let refused =
            send(&app, "POST", "/api/v1/applications", None, Some(json!({ "name": name }))).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{name}: {}", refused.json);
    }
}

/// A preview's task keeps the proposals it returned, and any key reads the
/// task. The row names who asked as each reader may see it, and the proposals
/// in its report name nobody.
#[tokio::test]
async fn a_preview_result_names_no_other_subject() {
    let app = TestApp::with_api_key(MASTER).await;
    app.seed_library().await;
    let preview = json!({ "persist": false });
    send(&app, "POST", "/api/v1/simulate", Some(MASTER), Some(preview)).await.assert_ok();
    let token = mint(&app, Some(MASTER), json!({ "name": "monitor" })).await;

    let tasks =
        send(&app, "GET", "/api/v1/tasks?kind=preview&include=result", Some(&token), None).await;
    let task = tasks.assert_ok()["data"][0].clone();
    let decisions = task["result"]["decisions"].as_array().expect("the preview's proposals");
    assert!(!decisions.is_empty(), "{task}");
    assert!(decisions.iter().all(|d| d["subject"].is_null()), "{decisions:?}");
}

/// A loop must not run the owner's Arrs and sources hot. Past its rate the key waits, and
/// another key does not.
#[tokio::test]
async fn a_key_past_its_rate_answers_429_with_retry_after() {
    let app = TestApp::new().await;
    let token = mint(&app, None, json!({ "name": "loop" })).await;
    let other = mint(&app, None, json!({ "name": "dashboard" })).await;
    for _ in 0..crate::services::applications::BURST {
        assert!(app.state.key_rates.take(&key_id(&token)).is_ok());
    }

    let held = Request::get("/api/v1/status").header("x-api-key", &token);
    let held = app.send_raw(held.body(Body::empty()).unwrap()).await;
    assert_eq!(held.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(held.headers()[axum::http::header::RETRY_AFTER], "1");
    send(&app, "GET", "/api/v1/status", Some(&other), None).await.assert_ok();
}

/// A key's burst comes back at its rate, never past it.
#[tokio::test(start_paused = true)]
async fn a_keys_burst_comes_back_at_its_rate() {
    use crate::services::applications::{BURST, PER_SECOND, Rates};
    let rates = Rates::default();
    for _ in 0..BURST {
        assert!(rates.take("k").is_ok());
    }
    assert!(rates.take("k").is_err());
    tokio::time::advance(std::time::Duration::from_millis(1000 / u64::from(PER_SECOND))).await;
    assert!(rates.take("k").is_ok(), "nothing came back after a tenth of a second");
    assert!(rates.take("k").is_err());
    tokio::time::advance(std::time::Duration::from_secs(3600)).await;
    for _ in 0..BURST {
        assert!(rates.take("k").is_ok());
    }
    assert!(rates.take("k").is_err(), "an hour of quiet gave more than the burst");
}

/// A pin's reason is a line on a screen, and a rule list is read whole by
/// every pass: each has a size past which it is refused, whoever asks.
#[tokio::test]
async fn a_reason_or_a_rule_past_its_limit_is_refused() {
    let app = TestApp::new().await;
    app.seed_library().await;
    let pin =
        |reason: String| json!({ "media_id": "m-1", "target_category": "anime", "reason": reason });
    let long = send(&app, "POST", "/api/v1/exceptions", None, Some(pin("r".repeat(501)))).await;
    assert_eq!(long.status, StatusCode::BAD_REQUEST, "{}", long.json);
    send(&app, "POST", "/api/v1/exceptions", None, Some(pin("r".repeat(500)))).await.assert_ok();

    app.execute(&["WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1000)
         INSERT INTO rules (id, name, priority, enabled, media_type, conditions, exclusions,
                            match_mode, target_category)
         SELECT 'r-' || i, 'Rule ' || i, i, 0, 'movie', '[]', '[]', 'all', 'anime' FROM n"])
        .await;
    let rule = json!({
        "name": "One more", "target_category": "anime", "media_type": "movie",
        "conditions": [{ "type": "genre_contains", "value": ["Animation"] }]
    });
    app.execute(&["DELETE FROM rules WHERE id = 'r-1000'"]).await;
    send(&app, "POST", "/api/v1/rules", None, Some(rule.clone())).await.assert_ok();
    let refused = send(&app, "POST", "/api/v1/rules", None, Some(rule)).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.json);
    assert!(refused.json["message"].as_str().unwrap().contains("1000"), "{}", refused.json);
    assert_eq!(app.count("SELECT COUNT(*) FROM rules").await, 1000);
}

/// A key that may operate takes a backup, which prunes past the retention count. Its archives
/// are counted apart, one per ten minutes at most, so a loop removes none of the owner's and
/// does not hold off the schedule.
#[tokio::test]
async fn an_operating_key_cannot_push_the_owners_backups_out() {
    let (app, _dir) = super::backup::app_with_files("key-backups").await;
    let backups = crate::services::backup::backup_dir(&app.state);
    std::fs::create_dir_all(&backups).unwrap();
    let owners: Vec<String> =
        (1..=7).map(|day| format!("routarr-backup-202601{day:02}-030000.zip")).collect();
    let keys: Vec<String> =
        (1..=7).map(|day| format!("routarr-backup-202602{day:02}-030000-app.zip")).collect();
    for name in owners.iter().chain(&keys) {
        std::fs::write(backups.join(name), b"an archive").unwrap();
    }
    let token = mint(&app, None, json!({ "name": "nightly", "scopes": ["operate"] })).await;

    send(&app, "POST", "/api/v1/backups", Some(&token), None).await.assert_ok();
    for _ in 0..2 {
        let again = send(&app, "POST", "/api/v1/backups", Some(&token), None).await;
        assert_eq!(again.status, StatusCode::TOO_MANY_REQUESTS, "{}", again.json);
    }

    for name in &owners {
        assert!(backups.join(name).exists(), "{name}, the owner's, was pruned");
    }
    assert!(!backups.join(&keys[0]).exists(), "the key's oldest stayed past the count");
    let schedule = crate::services::backup::newest_taken(&app.state).expect("the owner's newest");
    assert!(
        schedule.elapsed() > std::time::Duration::from_secs(3600),
        "the schedule counts the key's"
    );
}

/// A key may be given a life of a few days to ten years, and keeps none unless asked. The date
/// is on the list, and on `/auth/me` for the key itself.
#[tokio::test]
async fn a_key_carries_the_expiry_it_was_given_and_reads_it_back() {
    let app = TestApp::new().await;
    let lasting = mint(&app, None, json!({ "name": "forever" })).await;
    let token = mint(&app, None, json!({ "name": "quarterly", "expires_in_days": 90 })).await;

    let listed = send(&app, "GET", "/api/v1/applications", None, None).await;
    let listed = listed.assert_ok().as_array().unwrap().clone();
    let quarterly = listed.iter().find(|key| key["name"] == "quarterly").unwrap();
    let expires_at = quarterly["expires_at"].as_str().unwrap();
    let in_90_days = jiff::Timestamp::now() + jiff::SignedDuration::from_hours(24 * 90);
    assert_eq!(&expires_at[..10], in_90_days.strftime("%Y-%m-%d").to_string(), "{quarterly}");
    assert_eq!(quarterly["expired"], false);
    let forever = listed.iter().find(|key| key["name"] == "forever").unwrap();
    assert!(forever["expires_at"].is_null(), "{forever}");

    let me = send(&app, "GET", "/api/v1/auth/me", Some(&token), None).await;
    assert_eq!(me.assert_ok()["expires_at"], expires_at);
    let me = send(&app, "GET", "/api/v1/auth/me", Some(&lasting), None).await;
    assert!(me.assert_ok()["expires_at"].is_null());

    for days in [0, 3651] {
        let refused = send(
            &app,
            "POST",
            "/api/v1/applications",
            None,
            Some(json!({ "name": format!("bad-{days}"), "expires_in_days": days })),
        )
        .await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{days} days were accepted");
    }
}

/// Past its expiry a key is refused with a reason a script reads, said only once the secret
/// matched, and listed as expired until it is revoked.
#[tokio::test]
async fn an_expired_key_is_refused_as_expired_and_listed_until_revoked() {
    let app = TestApp::new().await;
    let token = mint(&app, None, json!({ "name": "monthly", "expires_in_days": 30 })).await;
    send(&app, "GET", "/api/v1/status", Some(&token), None).await.assert_ok();
    app.execute(&["UPDATE api_keys SET expires_at = datetime('now', '-1 minute')"]).await;

    let refused = send(&app, "GET", "/api/v1/status", Some(&token), None).await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert_eq!(refused.json["reason"], "key_expired", "{}", refused.json);
    let forged = format!("{}_{}", &token[..token.rfind('_').unwrap()], "0".repeat(64));
    let guessed = send(&app, "GET", "/api/v1/status", Some(&forged), None).await;
    assert_eq!(guessed.status, StatusCode::UNAUTHORIZED);
    assert!(guessed.json["reason"].is_null(), "a wrong secret learnt the key expired");

    let listed = send(&app, "GET", "/api/v1/applications", None, None).await;
    assert_eq!(listed.assert_ok()[0]["expired"], true);
    let id = key_id(&token);
    send(&app, "DELETE", &format!("/api/v1/applications/{id}"), None, None).await.assert_ok();
    let revoked = send(&app, "GET", "/api/v1/status", Some(&token), None).await;
    assert_eq!(revoked.status, StatusCode::UNAUTHORIZED);
    assert!(revoked.json["reason"].is_null(), "a revoked key is still told it expired");
}
