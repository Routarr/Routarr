//! An Arr running on a Mac writes `/Volumes/Media/Movies` as one on Linux would, but its disks
//! read a name whatever its case and Unicode form: `/volumes/media/movies` is that folder on a
//! Mac and another one on Linux. The Arr says which on `/system/status` (`isOsx`). Each journey
//! here runs against an Arr saying it runs on a Mac, beside one on Linux where the two part.

use super::TestApp;
use super::fake_arr::FakeArr;
use crate::jobs::Attribution;
use axum::http::StatusCode;
use serde_json::json;

/// A Radarr's library synced, from an Arr saying it runs on a Mac when `on_mac`.
async fn synced(on_mac: bool) -> (FakeArr, TestApp) {
    let arr = FakeArr::start().await;
    if on_mac {
        arr.running_on_a_mac();
    }
    let app = TestApp::synced_from("radarr", &arr).await;
    (arr, app)
}

async fn declare(app: &TestApp, path: &str) -> super::TestResponse {
    app.post("/api/v1/root-folders", json!({ "instance_id": "inst-1", "path": path })).await
}

async fn sync(app: &TestApp, by: &Attribution) {
    crate::services::sync::sync_instance(&app.state, "inst-1", by).await.unwrap();
}

#[tokio::test]
async fn a_sync_learns_whether_the_arr_runs_on_a_mac() {
    for on_mac in [false, true] {
        let (_arr, app) = synced(on_mac).await;
        let stored: bool =
            sqlx::query_scalar("SELECT arr_on_mac FROM instances WHERE id = 'inst-1'")
                .fetch_one(&app.state.pool)
                .await
                .unwrap();
        assert_eq!(stored, on_mac);
    }
}

#[tokio::test]
async fn a_destination_typed_in_another_case_is_stored_as_the_mac_arr_spells_it() {
    let (_arr, app) = synced(true).await;

    let declared = declare(&app, "/MOVIES/Anime/films/").await;
    let declared = declared.assert_ok();
    assert_eq!(declared["path"], "/movies/anime/films", "{declared}");
    assert_eq!(declared["verified"], true, "the Arr sees the folder whatever its case");

    declare(&app, "/Movies/Standard").await.assert_status(StatusCode::CONFLICT);
    declare(&app, "/movies/ANIME/Films").await.assert_status(StatusCode::CONFLICT);
}

#[tokio::test]
async fn a_linux_arr_has_no_folder_typed_in_another_case() {
    let (_arr, app) = synced(false).await;

    declare(&app, "/MOVIES/Anime/films").await.assert_status(StatusCode::BAD_REQUEST);
    declare(&app, "/Movies/Standard").await.assert_status(StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_rule_names_a_mac_folder_in_any_case() {
    for (condition, value) in [
        ("current_root_folder", "/Movies/STANDARD"),
        ("current_root_folder_starts_with", "/MOVIES"),
    ] {
        let rule = json!({ "type": condition, "value": value });
        let (_arr, app) = synced(true).await;
        app.seed_rule_on(rule.clone()).await;
        assert_eq!(app.decided_category().await, "anime", "{rule}");

        let (_arr, app) = synced(false).await;
        app.seed_rule_on(rule.clone()).await;
        assert_ne!(app.decided_category().await, "anime", "Linux matched {rule}");
    }
}

/// A declared destination stored in another case than the Arr's, as one typed before Routarr
/// knew the Arr runs on a Mac, is the folder the Arr reports later: one row, its category kept.
#[tokio::test]
async fn a_folder_the_mac_arr_adopts_in_another_case_stays_one_row_and_its_category() {
    let (arr, app) = synced(true).await;
    app.execute(&[
        "INSERT INTO categories (id, name) VALUES ('cat-4k', '4k')",
        "INSERT INTO root_folders (id, instance_id, path, accessible, origin, category)
         VALUES ('rf-declared-4k', 'inst-1', '/MOVIES/4K', 1, 'declared', '4k')",
    ])
    .await;

    arr.report_root_folder(json!({
        "id": 9, "path": "/movies/4k/", "freeSpace": 512, "accessible": true
    }));
    sync(&app, &Attribution::manual(None)).await;

    let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT path, origin, category FROM root_folders WHERE lower(path) LIKE '/movies/4k%'",
    )
    .fetch_all(&app.state.pool)
    .await
    .unwrap();
    assert_eq!(rows, [("/movies/4k/".into(), "arr".into(), Some("4k".into()))]);
}

/// The free space and reachability of a Mac's folder come from the folder or the mount holding
/// it, whatever case each is written in.
#[tokio::test]
async fn a_mac_folder_written_in_another_case_inherits_its_free_space() {
    let (arr, app) = synced(true).await;
    app.execute(&["INSERT INTO root_folders (id, instance_id, path, accessible, origin)
         VALUES ('rf-declared-young', 'inst-1', '/MOVIES/Kids/young', 1, 'declared')"])
        .await;
    arr.report_root_folder(json!({
        "id": 9, "path": "/MOVIES/Extra/", "freeSpace": null, "accessible": true
    }));
    sync(&app, &Attribution::manual(None)).await;
    assert_eq!(free_space(&app, "rf-declared-young").await, Some(4096), "that of /movies/kids");

    // A scheduled sync within the day reads the mounts: `/movies` holds 777 bytes, `/` 100.
    sync(&app, &Attribution::unattended("schedule")).await;
    assert_eq!(free_space(&app, "rf-inst-1-9").await, Some(777), "that of the /movies mount");
}

async fn free_space(app: &TestApp, folder: &str) -> Option<i64> {
    sqlx::query_scalar("SELECT free_space FROM root_folders WHERE id = ?")
        .bind(folder)
        .fetch_one(&app.state.pool)
        .await
        .unwrap()
}

/// The explanation traces each rule as the run decides, and a pinned case replays it so.
#[tokio::test]
async fn the_explanation_and_a_pinned_case_read_a_mac_folder_as_the_run_does() {
    let (_arr, app) = synced(true).await;
    app.seed_rule_on(json!({ "type": "current_root_folder", "value": "/Movies/STANDARD" })).await;

    let explanation = app.get("/api/v1/library/m-inst-1-10/explain").await;
    let trace = &explanation.assert_ok()["rule_traces"][0];
    assert_eq!(trace["matched"], true, "{trace}");

    let pinned = json!({ "name": "Totoro in standard", "media_id": "m-inst-1-10" });
    let case = app.post("/api/v1/rule-tests", pinned).await;
    assert_eq!(case.assert_ok()["expected_category"], "anime");
    let run = app.post("/api/v1/rule-tests/run", json!({})).await;
    assert_eq!(run.assert_ok()["failed"], 0, "{}", run.assert_ok());
}

/// A bundle written on another machine names a Mac's folders in the case it was typed in there.
#[tokio::test]
async fn an_imported_bundle_finds_a_mac_folder_whatever_its_case() {
    let (_arr, app) = synced(true).await;
    app.execute(&["INSERT INTO categories (id, name) VALUES ('cat-anime', 'anime')"]).await;
    let mut bundle = app.get("/api/v1/config/export").await.assert_ok().clone();
    bundle["root_folders"] = json!([
        { "instance_name": "Fake radarr", "path": "/MOVIES/Anime/films", "category": "anime",
          "declared": true },
        { "instance_name": "Fake radarr", "path": "/Movies/Kids/", "category": "anime" },
    ]);

    let report = app.post("/api/v1/config/import", json!({ "bundle": bundle })).await;
    assert_eq!(report.assert_ok()["root_folders"], 2, "{}", report.assert_ok());

    let mapped: Vec<(String, String)> = sqlx::query_as(
        "SELECT path, origin FROM root_folders WHERE category = 'anime' ORDER BY path",
    )
    .fetch_all(&app.state.pool)
    .await
    .unwrap();
    let expected = [("/movies/anime/films", "declared"), ("/movies/kids", "arr")];
    assert_eq!(mapped, expected.map(|(path, origin)| (path.to_string(), origin.to_string())));
}
