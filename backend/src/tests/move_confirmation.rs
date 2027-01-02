//! Whether a move the Arr took was made: Radarr and Sonarr answer a move with
//! files once they have queued it, and carry the files in a command of their
//! own.

use std::time::Duration;

use crate::jobs::Attribution;
use crate::services::{executor, sync};

use super::fake_arr::FakeArr;
use super::{TestApp, one_move_ready};

/// Totoro's folder before the move, and where the move puts it.
const BEFORE: &str = "/movies/standard/My Neighbor Totoro (1988)";
const AFTER: &str = "/movies/anime/My Neighbor Totoro (1988)";

/// Longer than `CEILING_ROUNDS` rounds of a 1 ms `move_wait`, so the run stops waiting.
const STALLED: Duration = Duration::from_millis(800);

async fn apply_with_files(app: &TestApp, decision_id: &str) -> executor::ApplyReport {
    executor::apply_decisions(
        &app.state,
        &[decision_id.to_string()],
        true,
        &executor::Confirmed::all(),
        &Attribution::manual(None),
    )
    .await
    .unwrap()
}

/// The decision's status and its error, as an English reader reads it.
async fn decision(app: &TestApp, decision_id: &str) -> (String, Option<String>) {
    let (status, stored): (String, Option<String>) =
        sqlx::query_as("SELECT status, error_message FROM decisions WHERE id = ?")
            .bind(decision_id)
            .fetch_one(&app.state.pool)
            .await
            .unwrap();
    let english = crate::localization::Localizer::new("en");
    (status, stored.map(|stored| crate::localization::said(&stored, &english)))
}

async fn totoro_path(app: &TestApp) -> String {
    sqlx::query_scalar("SELECT current_path FROM media WHERE id = 'm-1'")
        .fetch_one(&app.state.pool)
        .await
        .unwrap()
}

async fn sync(app: &TestApp) {
    sync::sync_instance(&app.state, "inst-1", &Attribution::manual(None)).await.unwrap();
}

/// Every row a move with files writes waits for the disk: under the pool's `synchronous =
/// NORMAL` a power cut can roll back the record of a move the Arr made.
#[tokio::test]
async fn every_record_of_a_move_with_files_is_written_durably() {
    let arr = FakeArr::start().await;
    let (app, decision_id) = one_move_ready(&arr).await;
    app.execute(&[
        // As `db::init_pool` sets it, where the test pool keeps SQLite's FULL.
        "PRAGMA synchronous = NORMAL",
        "CREATE TEMP TABLE written (tbl TEXT, level INTEGER)",
        "CREATE TEMP TRIGGER durable_decisions AFTER UPDATE ON decisions BEGIN
             INSERT INTO written SELECT 'decisions', synchronous FROM pragma_synchronous;
         END",
        "CREATE TEMP TRIGGER durable_media AFTER UPDATE ON media BEGIN
             INSERT INTO written SELECT 'media', synchronous FROM pragma_synchronous;
         END",
        "CREATE TEMP TRIGGER durable_logs AFTER INSERT ON execution_logs BEGIN
             INSERT INTO written SELECT 'execution_logs', synchronous FROM pragma_synchronous;
         END",
    ])
    .await;

    let report = apply_with_files(&app, &decision_id).await;

    assert_eq!(report.applied, 1, "{report:?}");
    let written: Vec<(String, i64)> =
        sqlx::query_as("SELECT tbl, level FROM written").fetch_all(&app.state.pool).await.unwrap();
    assert!(written.len() >= 3, "{written:?}");
    let normal: Vec<_> = written.iter().filter(|(_, level)| *level != 2).collect();
    assert!(normal.is_empty(), "written under NORMAL: {normal:?}");
}

/// The move fails on disk and the Arr puts the old path back.
#[tokio::test]
async fn a_move_the_arr_rolls_back_is_recorded_as_failed() {
    let arr = FakeArr::start().await;
    arr.rolling_back(10);
    let (app, decision_id) = one_move_ready(&arr).await;

    let report = apply_with_files(&app, &decision_id).await;

    assert_eq!((report.applied, report.failed), (0, 1), "{report:?}");
    let (status, reason) = decision(&app, &decision_id).await;
    assert_eq!(status, "failed");
    let reason = reason.unwrap_or_default();
    assert!(reason.contains("Fake radarr") && reason.contains(BEFORE), "{reason}");
    assert_eq!(totoro_path(&app).await, BEFORE, "the row kept a move the Arr undid");
}

/// The Arr records the new path but leaves the files where they were.
#[tokio::test]
async fn a_move_whose_command_fails_is_recorded_as_failed() {
    let arr = FakeArr::start().await;
    arr.failing_the_move_of(10);
    let (app, decision_id) = one_move_ready(&arr).await;

    let report = apply_with_files(&app, &decision_id).await;

    assert_eq!((report.applied, report.failed), (0, 1), "{report:?}");
    let (status, reason) = decision(&app, &decision_id).await;
    assert_eq!(status, "failed");
    assert!(reason.unwrap_or_default().contains("Access to the path is denied"));
}

/// Both Arrs skip a move whose source folder they cannot see, keep the new path and end the
/// command completed, and their next scan drops the title's file records.
#[tokio::test]
async fn a_move_whose_folder_the_arr_cannot_see_is_not_recorded_as_moved() {
    let arr = FakeArr::start().await;
    arr.missing_source(10);
    let (app, decision_id) = one_move_ready(&arr).await;

    let report = apply_with_files(&app, &decision_id).await;

    assert_eq!((report.applied, report.failed), (0, 1), "{report:?}");
    let (status, reason) = decision(&app, &decision_id).await;
    assert_eq!(status, "failed");
    let reason = reason.unwrap_or_default();
    assert!(reason.contains("Fake radarr cannot see") && reason.contains(BEFORE), "{reason}");
    assert!(arr.recorded().writes.is_empty(), "{:?}", arr.recorded().query_strings);
    assert_eq!(totoro_path(&app).await, BEFORE);
}

/// A kind of Arr holding one title whose move to its anime folder is ready, and the folders the
/// move leaves and reaches.
struct Ready {
    app: TestApp,
    decision: String,
    /// The title's id in the Arr.
    item: i64,
    before: &'static str,
    after: &'static str,
}

/// Cowboy Bebop on a Sonarr, its move ready.
async fn series_ready(arr: &FakeArr) -> Ready {
    let app = TestApp::new().await;
    app.seed_instance_at("inst-1", "sonarr", &arr.base_url).await;
    app.execute(&[
        "INSERT INTO categories (id, name) VALUES ('cat-anime', 'anime')",
        "INSERT INTO root_folders (id, instance_id, arr_id, path, accessible, category)
         VALUES ('rf-ts', 'inst-1', 1, '/tv/standard', 1, 'standard'),
                ('rf-ta', 'inst-1', 2, '/tv/anime', 1, 'anime')",
        "INSERT INTO media (id, instance_id, arr_id, media_type, title, current_path,
                            current_root_folder, monitored, has_files)
         VALUES ('m-1', 'inst-1', 20, 'series', 'Cowboy Bebop',
                 '/tv/standard/Cowboy Bebop (1998)', '/tv/standard', 1, 1)",
        "INSERT INTO overrides (id, media_id, target_category) VALUES ('o-20', 'm-1', 'anime')",
    ])
    .await;
    app.store_setting("global_dry_run", "false").await;
    app.simulate().await;
    let decision = pending_move(&app).await.expect("a move proposed");
    let (before, after) = ("/tv/standard/Cowboy Bebop (1998)", "/tv/anime/Cowboy Bebop (1998)");
    Ready { app, decision, item: 20, before, after }
}

/// One title ready to move on a Radarr, then one on a Sonarr.
async fn ready_on(kind: &str, arr: &FakeArr) -> Ready {
    if kind == "sonarr" {
        return series_ready(arr).await;
    }
    let (app, decision) = one_move_ready(arr).await;
    Ready { app, decision, item: 10, before: BEFORE, after: AFTER }
}

/// The move the last simulation proposes for the one title, if any.
async fn pending_move(app: &TestApp) -> Option<String> {
    sqlx::query_scalar(
        "SELECT id FROM decisions WHERE media_id = 'm-1' AND action = 'move'
            AND status = 'pending' AND superseded = 0",
    )
    .fetch_optional(&app.state.pool)
    .await
    .unwrap()
}

async fn revert_with_files(app: &TestApp, decision_id: &str) -> executor::ApplyReport {
    executor::revert_decisions(
        &app.state,
        &[decision_id.to_string()],
        true,
        &executor::Confirmed::all(),
        &Attribution::manual(None),
    )
    .await
    .unwrap()
}

/// Both Arrs write the new path before they copy, and one killed meanwhile neither resumes the
/// move nor lists it again: the path alone reads as a move made.
#[tokio::test]
async fn a_move_the_arr_was_killed_during_is_recorded_as_failed() {
    for kind in ["radarr", "sonarr"] {
        let arr = FakeArr::start().await;
        let Ready { app, decision: id, item, before, after } = ready_on(kind, &arr).await;
        arr.dying_while_it_moves(item);

        let report = apply_with_files(&app, &id).await;

        assert_eq!((report.applied, report.failed), (0, 1), "{kind}: {report:?}");
        let (status, reason) = decision(&app, &id).await;
        assert_eq!(status, "failed", "{kind}");
        let reason = reason.unwrap_or_default();
        assert!(reason.contains(before) && reason.contains(after), "{kind}: {reason}");
        assert_eq!(totoro_path(&app).await, after, "{kind}: the row left where the Arr holds it");

        let reverted = revert_with_files(&app, &id).await;
        assert_eq!((reverted.applied, reverted.skipped), (0, 1), "{kind}: {reverted:?}");
        assert_eq!(arr.recorded().writes.len(), 1, "{kind}: the files left were written over");
    }
}

/// The same once the run stopped following the move, which the next sync settles.
#[tokio::test]
async fn a_requested_move_the_arr_was_killed_during_is_failed_by_the_next_sync() {
    for kind in ["radarr", "sonarr"] {
        let arr = FakeArr::start().await;
        arr.moving_for(STALLED);
        let Ready { app, decision: id, item, before, .. } = ready_on(kind, &arr).await;
        arr.dying_while_it_moves(item);
        let app = app.with_move_wait(Duration::from_millis(1));
        let report = apply_with_files(&app, &id).await;
        assert_eq!(report.moving, 1, "{kind}: {report:?}");
        tokio::time::sleep(STALLED).await;

        sync(&app).await;

        let (status, reason) = decision(&app, &id).await;
        assert_eq!(status, "failed", "{kind}: {reason:?}");
        assert!(reason.unwrap_or_default().contains(before), "{kind}");
    }
}

/// An Arr lists a command for a few minutes once ended, and none from before it started: a move
/// it no longer speaks of is made when its files left.
#[tokio::test]
async fn a_move_the_arr_lists_no_more_is_confirmed_once_its_files_left() {
    for kind in ["radarr", "sonarr"] {
        let arr = FakeArr::start().await;
        arr.forget_ended_commands();
        let Ready { app, decision: id, .. } = ready_on(kind, &arr).await;

        let report = apply_with_files(&app, &id).await;

        assert_eq!((report.applied, report.failed), (1, 0), "{kind}: {report:?}");
        assert_eq!(decision(&app, &id).await.0, "applied", "{kind}");
    }

    let arr = FakeArr::start().await;
    arr.forget_ended_commands();
    arr.moving_for(STALLED);
    let Ready { app, decision: id, .. } = ready_on("sonarr", &arr).await;
    let app = app.with_move_wait(Duration::from_millis(1));
    assert_eq!(apply_with_files(&app, &id).await.moving, 1);
    tokio::time::sleep(STALLED).await;
    sync(&app).await;
    assert_eq!(decision(&app, &id).await.0, "applied", "settled by the sync");
}

/// A title moved in the Arr since the last sync is where the move puts it, with its own files.
#[tokio::test]
async fn a_title_the_arr_already_moved_is_recorded_as_moved() {
    let arr = FakeArr::start().await;
    arr.forget_ended_commands();
    let (app, id) = one_move_ready(&arr).await;
    arr.edit_movie(serde_json::json!({ "path": AFTER, "rootFolderPath": "/movies/anime" }));

    let report = apply_with_files(&app, &id).await;

    assert_eq!((report.applied, report.failed), (1, 0), "{report:?}");
    assert_eq!(totoro_path(&app).await, AFTER);
}

/// A title repointed without its files leaves them in the old folder, and a sync settling it
/// takes that for the move asked.
#[tokio::test]
async fn a_requested_repoint_is_confirmed_with_its_files_where_they_were() {
    let arr = FakeArr::start().await;
    let (app, id) = one_move_ready(&arr).await;
    arr.hold_file(&format!("{BEFORE}/My Neighbor Totoro (1988).mkv"));
    // As a stop between the Arr's answer and the record leaves it.
    arr.edit_movie(serde_json::json!({ "path": AFTER, "rootFolderPath": "/movies/anime" }));
    app.execute(&["UPDATE decisions SET status = 'requested', applied_at = datetime('now')"]).await;

    sync(&app).await;

    assert_eq!(decision(&app, &id).await.0, "applied");
}

/// Both Arrs delete a file of the destination to write one of the same name.
#[tokio::test]
async fn a_move_onto_a_file_of_the_same_name_is_not_sent() {
    for (kind, file) in [
        ("radarr", "/movies/anime/My Neighbor Totoro (1988)/My Neighbor Totoro (1988).mkv"),
        ("sonarr", "/tv/anime/Cowboy Bebop (1998)/Season 01/Cowboy Bebop (1998).mkv"),
    ] {
        let arr = FakeArr::start().await;
        let Ready { app, decision: id, before, after, .. } = ready_on(kind, &arr).await;
        arr.hold_file(file);

        let report = apply_with_files(&app, &id).await;

        assert_eq!((report.applied, report.failed), (0, 1), "{kind}: {report:?}");
        assert!(arr.recorded().writes.is_empty(), "{kind}: the file was written over");
        let (status, reason) = decision(&app, &id).await;
        assert_eq!(status, "failed", "{kind}");
        let reason = reason.unwrap_or_default();
        assert!(reason.contains(&format!("Fake {kind}")) && reason.contains(file), "{reason}");
        assert_eq!(totoro_path(&app).await, before, "{kind}");

        // Out of the way, and other files of the folder in no one's.
        arr.remove_file(file);
        arr.hold_file(&format!("{after}/Season 01/notes.txt"));
        app.simulate().await;
        let id = pending_move(&app).await.expect("proposed again");
        let report = apply_with_files(&app, &id).await;
        assert_eq!((report.applied, report.failed), (1, 0), "{kind}: {report:?}");
    }
}

/// A revert carries files as a move does, back to a folder that may hold the title's own.
#[tokio::test]
async fn a_revert_onto_a_file_of_the_same_name_is_not_sent() {
    for (kind, name) in [
        ("radarr", "My Neighbor Totoro (1988).mkv"),
        ("sonarr", "Season 01/Cowboy Bebop (1998).mkv"),
    ] {
        let arr = FakeArr::start().await;
        let Ready { app, decision: id, before, after, .. } = ready_on(kind, &arr).await;
        assert_eq!(apply_with_files(&app, &id).await.applied, 1, "{kind}");
        let file = format!("{before}/{name}");
        arr.hold_file(&file);

        let report = revert_with_files(&app, &id).await;

        assert_eq!((report.applied, report.failed), (0, 1), "{kind}: {report:?}");
        assert!(report.errors[0].message.contains(&file), "{kind}: {report:?}");
        assert_eq!(arr.recorded().writes.len(), 1, "{kind}: the file was written over");
        assert_eq!(decision(&app, &id).await.0, "applied", "{kind}: the move still stands");
        assert_eq!(totoro_path(&app).await, after, "{kind}");

        arr.remove_file(&file);
        let report = revert_with_files(&app, &id).await;
        assert_eq!((report.applied, report.failed), (1, 0), "{kind}: {report:?}");
    }
}

/// A title with no file yet has no folder to see, and moves.
#[tokio::test]
async fn a_title_without_files_moves_whatever_the_arr_sees_of_its_folder() {
    let arr = FakeArr::with_unimported_movie().await;
    arr.missing_source(10);
    let (app, decision_id) = one_move_ready(&arr).await;

    let report = apply_with_files(&app, &decision_id).await;

    assert_eq!((report.applied, report.failed), (1, 0), "{report:?}");
    assert_eq!(totoro_path(&app).await, AFTER);
}

/// Radarr's refresh after an add writes back the record it read as it began once a file comes
/// in: a move made meanwhile would leave the files at the destination and the title pointing at
/// its old folder.
#[tokio::test]
async fn a_move_waits_for_the_arr_to_finish_refreshing_the_title() {
    let arr = FakeArr::start().await;
    let (app, decision_id) = one_move_ready(&arr).await;
    arr.moving_for(Duration::from_millis(500));
    arr.refreshing(10, Duration::from_millis(200), (BEFORE, "/movies/standard"));

    let report = apply_with_files(&app, &decision_id).await;

    assert_eq!((report.applied, report.failed), (1, 0), "{report:?}");
    assert_eq!(totoro_path(&app).await, AFTER);
}

/// A repoint is overwritten as a move of files is, and a refresh that never ends stops the run
/// with the title still to move.
#[tokio::test]
async fn nothing_is_sent_while_the_arr_refreshes_the_title() {
    for move_files in [true, false] {
        let arr = FakeArr::start().await;
        let (app, decision_id) = one_move_ready(&arr).await;
        let app = app.with_move_wait(Duration::from_millis(1));
        arr.refreshing(10, STALLED, (BEFORE, "/movies/standard"));

        let report = executor::apply_decisions(
            &app.state,
            std::slice::from_ref(&decision_id),
            move_files,
            &executor::Confirmed::all(),
            &Attribution::manual(None),
        )
        .await
        .unwrap();

        assert_eq!(report.stopped, Some(executor::StopReason::Stalled), "{report:?}");
        assert!(arr.recorded().writes.is_empty(), "sent with move_files {move_files}");
        assert_eq!(decision(&app, &decision_id).await.0, "pending");
    }
}

/// An Arr whose command list cannot be read is repointed as it was before Routarr read one.
#[tokio::test]
async fn a_repoint_goes_when_the_arr_lists_no_command() {
    let arr = FakeArr::start().await;
    let (app, decision_id) = one_move_ready(&arr).await;
    arr.break_command_listing();

    let report = executor::apply_decisions(
        &app.state,
        std::slice::from_ref(&decision_id),
        false,
        &executor::Confirmed::all(),
        &Attribution::manual(None),
    )
    .await
    .unwrap();

    assert_eq!((report.applied, report.failed), (1, 0), "{report:?}");
    assert_eq!(totoro_path(&app).await, AFTER);
}

/// A refresh of the whole library holds every title for minutes or hours, and rewrites one only
/// when its tags change or a file comes in.
#[tokio::test]
async fn a_refresh_of_the_whole_library_does_not_hold_a_move() {
    let arr = FakeArr::start().await;
    let (app, decision_id) = one_move_ready(&arr).await;
    let lasts = Duration::from_secs(30);
    arr.refreshing_the_library(lasts);
    let started = std::time::Instant::now();

    let report = apply_with_files(&app, &decision_id).await;

    assert_eq!((report.applied, report.failed), (1, 0), "{report:?}");
    assert!(started.elapsed() < lasts, "the move waited for the library's refresh");
}

#[tokio::test]
async fn a_move_still_running_when_the_run_stops_waiting_is_confirmed_by_the_next_sync() {
    let arr = FakeArr::start().await;
    arr.moving_for(STALLED);
    let (app, decision_id) = one_move_ready(&arr).await;
    let app = app.with_move_wait(Duration::from_millis(1));

    let report = apply_with_files(&app, &decision_id).await;

    assert_eq!((report.applied, report.moving), (0, 1), "{report:?}");
    assert_eq!(report.stopped, Some(executor::StopReason::Stalled));
    assert_eq!(decision(&app, &decision_id).await.0, "requested");
    assert_eq!(totoro_path(&app).await, AFTER);

    sync(&app).await;
    assert_eq!(decision(&app, &decision_id).await.0, "requested", "settled while still moving");

    tokio::time::sleep(STALLED).await;
    sync(&app).await;
    assert_eq!(decision(&app, &decision_id).await.0, "applied");
}

#[tokio::test]
async fn a_requested_move_the_arr_undid_is_failed_by_the_next_sync() {
    let arr = FakeArr::start().await;
    arr.moving_for(STALLED);
    arr.rolling_back(10);
    let (app, decision_id) = one_move_ready(&arr).await;
    let app = app.with_move_wait(Duration::from_millis(1));
    apply_with_files(&app, &decision_id).await;
    tokio::time::sleep(STALLED).await;

    sync(&app).await;

    let (status, reason) = decision(&app, &decision_id).await;
    assert_eq!(status, "failed", "{reason:?}");
    assert!(reason.unwrap_or_default().contains(BEFORE));
    assert_eq!(totoro_path(&app).await, BEFORE);
}

#[tokio::test]
async fn a_requested_move_whose_title_is_gone_is_failed_by_the_next_sync() {
    let arr = FakeArr::start().await;
    arr.moving_for(STALLED);
    let app = TestApp::films_to_move(&arr, 1).await.with_move_wait(Duration::from_millis(1));
    app.simulate().await;
    let decision_id: String =
        sqlx::query_scalar("SELECT id FROM decisions WHERE media_id = 'm-0' AND superseded = 0")
            .fetch_one(&app.state.pool)
            .await
            .unwrap();
    apply_with_files(&app, &decision_id).await;
    tokio::time::sleep(STALLED).await;
    arr.forget_movie(100);

    sync(&app).await;

    let (status, reason) = decision(&app, &decision_id).await;
    assert_eq!(status, "failed", "{reason:?}");
    assert!(reason.unwrap_or_default().contains("no longer holds"));
}

/// Once the Arr holds the title back where it came from, the decision reads `skipped`.
#[tokio::test]
async fn a_requested_revert_is_settled_by_the_next_sync() {
    let arr = FakeArr::start().await;
    let (app, decision_id) = one_move_ready(&arr).await;
    let app = app.with_move_wait(Duration::from_millis(1));
    executor::apply_decisions(
        &app.state,
        std::slice::from_ref(&decision_id),
        false,
        &executor::Confirmed::all(),
        &Attribution::manual(None),
    )
    .await
    .unwrap();
    arr.moving_for(STALLED);

    let reverted = executor::revert_decisions(
        &app.state,
        std::slice::from_ref(&decision_id),
        true,
        &executor::Confirmed::all(),
        &Attribution::manual(None),
    )
    .await
    .unwrap();

    assert_eq!(reverted.moving, 1, "{reverted:?}");
    assert_eq!(decision(&app, &decision_id).await.0, "requested");
    tokio::time::sleep(STALLED).await;
    sync(&app).await;
    assert_eq!(decision(&app, &decision_id).await.0, "skipped");
    assert_eq!(totoro_path(&app).await, BEFORE);
}

/// A crash between the Arr's answer and the record then leaves a move the next sync settles.
#[tokio::test]
async fn a_move_is_recorded_as_requested_before_it_is_sent() {
    // Within the outbound timeout of `Config::for_tests`.
    let arr = FakeArr::holding_edits(Duration::from_millis(100)).await;
    let (app, decision_id) = one_move_ready(&arr).await;
    let (confirmed, by) = (executor::Confirmed::all(), Attribution::manual(None));

    let applying = executor::apply_decisions(
        &app.state,
        std::slice::from_ref(&decision_id),
        false,
        &confirmed,
        &by,
    );
    let watching = async {
        let reached = tokio::time::timeout(Duration::from_secs(5), async {
            while arr.recorded().writes.is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        reached.await.expect("the move never reached the Arr");
        decision(&app, &decision_id).await.0
    };
    let (applied, while_sending) = tokio::join!(applying, watching);

    assert_eq!(while_sending, "requested");
    assert_eq!(applied.unwrap().applied, 1);
    assert_eq!(decision(&app, &decision_id).await.0, "applied");
}

/// A move whose answer never came may have been made all the same.
#[tokio::test]
async fn a_move_answered_after_the_timeout_is_recorded_from_what_the_arr_holds() {
    let arr = FakeArr::start().await;
    arr.answering_updates_after(Duration::from_millis(400));
    let (app, decision_id) = one_move_ready(&arr).await;
    let app = app.with_http_budget(Duration::from_millis(150));

    let report = executor::apply_decisions(
        &app.state,
        std::slice::from_ref(&decision_id),
        false,
        &executor::Confirmed::all(),
        &Attribution::manual(None),
    )
    .await
    .unwrap();

    assert_eq!((report.applied, report.failed), (1, 0), "{report:?}");
    assert_eq!(decision(&app, &decision_id).await.0, "applied");
    assert_eq!(totoro_path(&app).await, AFTER);
}

/// The upgraded table also accepts the `requested` status.
#[tokio::test]
async fn an_upgrade_keeps_every_decision_and_its_log() {
    let pool = super::database_of_0_1_5().await;
    for statement in [
        "INSERT INTO decisions (id, media_id, media_title, media_type, instance_id,
                                target_category, action, status)
         VALUES ('d-1', 'm-1', 'Totoro', 'movie', 'inst-1', 'anime', 'move', 'applied')",
        "INSERT INTO execution_logs (id, decision_id, action, success)
         VALUES ('l-1', 'd-1', 'move', 1)",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }

    crate::db::run_migrations(&pool).await.unwrap();

    let kept: (String, String) = sqlx::query_as(
        "SELECT d.status, l.id FROM decisions d JOIN execution_logs l ON l.decision_id = d.id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kept, ("applied".to_string(), "l-1".to_string()));
    sqlx::query("UPDATE decisions SET status = 'requested' WHERE id = 'd-1'")
        .execute(&pool)
        .await
        .expect("a decision cannot be requested");
}
