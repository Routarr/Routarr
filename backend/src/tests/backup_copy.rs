//! The copy of each archive into `ROUTARR_BACKUP_COPY_DIR`: whole, private, level with the
//! backup folder, and never on the way of a backup when the share sleeps or hangs.

use axum::http::StatusCode;
use serde_json::json;

use super::backup::app_with_files;
use super::{TempDir, TestApp};
use crate::jobs::Attribution;
use crate::services::backup;

const MARKER: &str = ".routarr-backup-copy";

/// A harness whose archives are copied into a folder of the test's own, which `copy_folder`
/// creates first when asked.
async fn app_copying(label: &str, copy_folder: bool) -> (TestApp, TempDir, TempDir) {
    let (app, data) = app_with_files(&format!("copy-{label}")).await;
    let copies = TempDir::new(&format!("copies-{label}"));
    if !copy_folder {
        std::fs::remove_dir(&copies.0).unwrap();
    }
    let mut config = (*app.state.config).clone();
    config.backup_copy_dir = Some(copies.0.clone());
    (TestApp::around(app.state.clone().with_config(config)), data, copies)
}

/// The copy tasks once `count` have ended, newest first, with their detail keys.
async fn copies_ended(app: &TestApp, count: i64) -> Vec<(String, Option<String>)> {
    let ended = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM jobs WHERE kind = 'backup_copy' AND status != 'running'",
        )
        .fetch_one(&app.state.pool)
        .await
        .unwrap()
            >= count
    };
    super::until(ended).await;
    sqlx::query_as(
        "SELECT status, detail_key FROM jobs WHERE kind = 'backup_copy'
          ORDER BY started_at DESC, rowid DESC",
    )
    .fetch_all(&app.state.pool)
    .await
    .unwrap()
}

/// The archives in `dir`, by name, the marker and leftovers left out.
fn archives_in(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| backup::is_valid_backup_name(name))
        .collect();
    names.sort();
    names
}

async fn take_backup(app: &TestApp) -> backup::BackupFile {
    backup::create(&app.state, &Attribution::manual(None)).await.unwrap()
}

/// `folder` as an earlier copy of this database left it: marked, and recorded as its own.
async fn copied_into_before(app: &TestApp, folder: &std::path::Path) {
    std::fs::write(folder.join(MARKER), b"").unwrap();
    sqlx::query("INSERT INTO backup_copy_folders (path) VALUES (?)")
        .bind(folder.to_string_lossy())
        .execute(&app.state.pool)
        .await
        .unwrap();
}

/// An archive of `name` holding `bytes`, written where a backup would be.
fn archive(dir: &std::path::Path, name: &str, bytes: &[u8]) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(name), bytes).unwrap();
}

#[tokio::test]
async fn each_archive_is_copied_whole_and_private_under_its_own_name() {
    let (app, data, copies) = app_copying("whole", true).await;

    let file = take_backup(&app).await;
    let ended = copies_ended(&app, 1).await;

    assert_eq!(ended[0], ("success".to_string(), Some("JobDetailBackupsCopied".to_string())));
    assert_eq!(archives_in(&copies), std::slice::from_ref(&file.name));
    let (original, copy) = (data.join("backups").join(&file.name), copies.join(&file.name));
    assert_eq!(std::fs::read(&original).unwrap(), std::fs::read(&copy).unwrap());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&copy).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "the copy carries the master key and is open: {mode:o}");
    }
    assert!(copies.join(MARKER).exists(), "the first copy left no marker");

    let listed = app.get("/api/v1/backups").await;
    let listed = listed.assert_ok();
    assert_eq!(listed["backups"][0]["copied"], true, "{listed}");
    assert_eq!(listed["copy"]["state"], "copied", "{listed}");
    assert_eq!(listed["copy"]["folder"], copies.0.display().to_string(), "{listed}");
}

/// A copy folder on the data folder's own disk saves nothing from that disk's loss, which the
/// Backups card says, the copy going on all the same.
#[cfg(unix)]
#[tokio::test]
async fn a_copy_folder_on_the_data_disk_is_said_to_share_it() {
    let (app, _data, copies) = app_copying("same-disk", true).await;

    let file = take_backup(&app).await;
    copies_ended(&app, 1).await;

    assert_eq!(archives_in(&copies), [file.name]);
    let listed = app.get("/api/v1/backups").await;
    let listed = listed.assert_ok();
    assert_eq!(listed["copy"]["state"], "copied", "{listed}");
    assert_eq!(listed["copy"]["same_disk"], true, "{listed}");
}

/// The card follows the newest copy task: one under way reads as running, not as the copy that
/// last ended well, whose time it still gives.
#[tokio::test]
async fn a_copy_under_way_is_shown_running() {
    let (app, _data, _copies) = app_copying("running", true).await;
    app.execute(&["INSERT INTO jobs (id, kind, status, started_at, finished_at)
         VALUES ('copied', 'backup_copy', 'success', '2026-12-01 03:00:00', '2026-12-01 03:01:00'),
                ('copying', 'backup_copy', 'running', '2026-12-02 03:00:00', NULL)"])
        .await;

    let listed = app.get("/api/v1/backups").await;
    let copy = &listed.assert_ok()["copy"];
    assert_eq!(copy["state"], "running", "{copy}");
    assert!(copy["copied_at"].as_str().is_some_and(|at| at.starts_with("2026-12-01")), "{copy}");
}

#[tokio::test]
async fn without_a_copy_folder_nothing_is_copied_or_shown() {
    let (app, _data) = app_with_files("copy-none").await;

    take_backup(&app).await;

    let listed = app.get("/api/v1/backups").await;
    let listed = listed.assert_ok();
    assert!(listed["copy"].is_null(), "{listed}");
    assert_eq!(listed["backups"][0]["copied"], false, "{listed}");
    assert_eq!(app.count("SELECT COUNT(*) FROM jobs WHERE kind = 'backup_copy'").await, 0);
}

#[tokio::test]
async fn a_missing_folder_fails_the_copy_and_never_the_backup() {
    let (app, data, copies) = app_copying("missing", false).await;

    let file = take_backup(&app).await;
    let ended = copies_ended(&app, 1).await;

    assert!(data.join("backups").join(&file.name).exists());
    assert_eq!(ended[0], ("failed".to_string(), Some("JobDetailBackupCopyMissing".to_string())));
    assert!(!copies.0.exists(), "the copy folder was created where no share was mounted");
    assert_eq!(app.last_job_status("backup").await, "success");
    let status = app.get("/api/v1/status").await;
    let codes: Vec<&str> = status.assert_ok()["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|warning| warning["code"].as_str())
        .collect();
    assert!(codes.contains(&"backup_copy_failed"), "{codes:?}");
    assert!(!codes.contains(&"backup_failed"), "{codes:?}");
}

/// A folder that had a copy and lost its marker is the empty mount point of a share not mounted.
#[tokio::test]
async fn a_folder_that_lost_its_marker_takes_nothing_until_taken_as_it_is() {
    let (app, _data, copies) = app_copying("unmounted", true).await;
    take_backup(&app).await;
    copies_ended(&app, 1).await;
    // The share gone: its mount point is an empty folder of the local disk.
    std::fs::remove_dir_all(&copies.0).unwrap();
    std::fs::create_dir(&copies.0).unwrap();

    backup::copy_in_background(&app.state, Attribution::manual(None));
    let ended = copies_ended(&app, 2).await;

    assert_eq!(ended[0], ("failed".to_string(), Some("JobDetailBackupCopyUnmounted".to_string())));
    assert!(archives_in(&copies).is_empty(), "an archive went to the local disk");
    let listed = app.get("/api/v1/backups").await;
    assert_eq!(listed.assert_ok()["copy"]["state"], "unmounted", "{}", listed.json);

    // A task as any other: a caller that does not wait follows it.
    let adopting = super::preferring_async("/api/v1/backups/copy/adopt", json!({}));
    let adopted = app.send(adopting).await;
    adopted.assert_status(StatusCode::ACCEPTED);
    let location = adopted.location().unwrap_or_default();
    assert!(location.starts_with("/api/v1/tasks/"), "{location}");
    let ended = copies_ended(&app, 3).await;

    assert_eq!(ended[0].0, "success", "{ended:?}");
    assert_eq!(archives_in(&copies).len(), 1);
    assert!(copies.join(MARKER).exists());
}

/// A pass that marks a new folder and then fails leaves it this database's: read as another
/// database's, it would take nothing more until the owner took it as it is.
#[tokio::test]
async fn a_folder_marked_by_a_copy_that_failed_stays_this_databases() {
    let (app, data, copies) = app_copying("marked-failed", true).await;
    let backups = data.join("backups");
    // A folder under an archive's name, which no copy can read.
    let unreadable = backups.join("routarr-backup-20260901-020000.zip");
    std::fs::create_dir_all(&unreadable).unwrap();

    backup::copy_in_background(&app.state, Attribution::manual(None));
    let ended = copies_ended(&app, 1).await;
    assert_eq!(ended[0], ("failed".to_string(), Some("JobDetailBackupCopyFailed".to_string())));
    assert!(copies.join(MARKER).exists(), "the copy failed before marking the folder");

    std::fs::remove_dir(&unreadable).unwrap();
    archive(&backups, "routarr-backup-20260902-020000.zip", b"this database's");
    backup::copy_in_background(&app.state, Attribution::manual(None));
    let ended = copies_ended(&app, 2).await;

    assert_eq!(ended[0], ("success".to_string(), Some("JobDetailBackupsCopied".to_string())));
    assert_eq!(archives_in(&copies), ["routarr-backup-20260902-020000.zip"]);
}

/// The adoption holds whatever spelling names the folder: respelled with a trailing separator,
/// the empty mount point of a share not mounted still takes nothing.
#[tokio::test]
async fn a_folder_adopted_once_stays_adopted_however_it_is_spelled() {
    let (app, _data, copies) = app_copying("spelled", true).await;
    take_backup(&app).await;
    copies_ended(&app, 1).await;
    let mut config = (*app.state.config).clone();
    config.backup_copy_dir = Some(std::path::PathBuf::from(format!("{}/", copies.0.display())));
    let app = TestApp::around(app.state.clone().with_config(config));
    std::fs::remove_dir_all(&copies.0).unwrap();
    std::fs::create_dir(&copies.0).unwrap();

    backup::copy_in_background(&app.state, Attribution::manual(None));
    let ended = copies_ended(&app, 2).await;

    assert_eq!(ended[0], ("failed".to_string(), Some("JobDetailBackupCopyUnmounted".to_string())));
    let left = std::fs::read_dir(&copies.0).unwrap().count();
    assert_eq!(left, 0, "the copy wrote into the empty mount point");
}

#[tokio::test]
async fn a_folder_is_taken_as_it_is_only_where_there_is_one() {
    let (app, _data) = app_with_files("copy-adopt-unset").await;
    app.post("/api/v1/backups/copy/adopt", json!({})).await.assert_status(StatusCode::BAD_REQUEST);

    let (app, _data, _copies) = app_copying("adopt-missing", false).await;
    let refused = app.post("/api/v1/backups/copy/adopt", json!({})).await;
    refused.assert_status(StatusCode::CONFLICT);
    assert_eq!(refused.json["reason"], "backup_copy_unreachable", "{}", refused.json);
}

#[tokio::test]
async fn the_next_copy_sweeps_a_partial_one_and_catches_up_on_what_was_missed() {
    let (app, data, copies) = app_copying("catch-up", true).await;
    let backups = data.join("backups");
    archive(&backups, "routarr-backup-20260901-020000.zip", b"first");
    archive(&backups, "routarr-backup-20260902-020000.zip", b"second");
    copied_into_before(&app, &copies).await;
    std::fs::write(copies.join(".routarr-backup-20260901-020000.zip.partial"), b"fir").unwrap();

    backup::copy_in_background(&app.state, Attribution::manual(None));
    copies_ended(&app, 1).await;

    assert_eq!(
        archives_in(&copies),
        ["routarr-backup-20260901-020000.zip", "routarr-backup-20260902-020000.zip"]
    );
    assert!(!copies.join(".routarr-backup-20260901-020000.zip.partial").exists());
    assert_eq!(std::fs::read(copies.join("routarr-backup-20260901-020000.zip")).unwrap(), b"first");
}

/// The retention count prunes the copies this database wrote as it prunes the backups, and never
/// an archive another database left: a folder holding one is refused until taken as it is.
#[tokio::test]
async fn the_retention_count_prunes_the_copies_as_it_prunes_the_backups() {
    let (app, data, copies) = app_copying("retention", true).await;
    app.store_setting("backup_retention_count", "1").await;
    std::fs::write(copies.join(MARKER), b"").unwrap();
    let foreign = [
        "routarr-backup-20260901-020000.zip",
        "routarr-backup-20260901-030000-app.zip",
        "routarr-backup-20260902-020000.zip",
        "routarr-backup-20260902-030000-app.zip",
    ];
    for name in foreign {
        archive(&copies, name, b"another database's archive");
    }

    backup::copy_in_background(&app.state, Attribution::manual(None));
    let ended = copies_ended(&app, 1).await;

    assert_eq!(ended[0], ("failed".to_string(), Some("JobDetailBackupCopyForeign".to_string())));
    assert_eq!(archives_in(&copies), foreign, "a foreign archive was removed");
    let listed = app.get("/api/v1/backups").await;
    assert_eq!(listed.assert_ok()["copy"]["state"], "foreign", "{}", listed.json);

    archive(&data.join("backups"), "routarr-backup-20260903-020000.zip", b"this database's");
    // A caller that waits reads what the copy did.
    let adopted = app.post("/api/v1/backups/copy/adopt", json!({})).await;
    assert_eq!(adopted.assert_ok()["copied"], json!(["routarr-backup-20260903-020000.zip"]));
    copies_ended(&app, 2).await;
    let newest = take_backup(&app).await;
    copies_ended(&app, 3).await;

    let mut kept: Vec<String> = foreign.iter().map(|name| name.to_string()).collect();
    kept.push(newest.name);
    kept.sort();
    assert_eq!(archives_in(&copies), kept);
}

/// A start on a new disk finds the copy folder the lost installation filled: nothing in it is
/// removed, whatever the retention count, before or after the first backup.
#[tokio::test]
async fn a_fresh_database_never_prunes_the_archives_it_finds_in_the_copy_folder() {
    let (app, _data, copies) = app_copying("fresh", true).await;
    std::fs::write(copies.join(MARKER), b"").unwrap();
    let lost: Vec<String> =
        (1..=9).map(|day| format!("routarr-backup-202610{day:02}-030000.zip")).collect();
    for name in &lost {
        archive(&copies, name, b"the lost installation's archive");
    }

    backup::copy_in_background(&app.state, Attribution::manual(None));
    copies_ended(&app, 1).await;
    take_backup(&app).await;
    copies_ended(&app, 2).await;

    assert_eq!(archives_in(&copies), lost, "an archive of the lost installation was removed");
}

/// The copies of an earlier library's archives stay as the archives do: the two folders hold the
/// same ones, and a copy pruned alone would be written again at every backup.
#[tokio::test]
async fn the_copies_of_an_earlier_librarys_archives_are_not_pruned() {
    let (app, data, copies) = app_copying("earlier-library", true).await;
    app.store_setting("backup_retention_count", "1").await;
    let earlier = ["routarr-backup-20251230-030000.zip", "routarr-backup-20251231-030000.zip"];
    for name in earlier {
        archive(&data.join("backups"), name, b"an earlier library's archive");
    }

    backup::copy_in_background(&app.state, Attribution::manual(None));
    copies_ended(&app, 1).await;
    let newest = take_backup(&app).await;
    copies_ended(&app, 2).await;

    assert_eq!(archives_in(&copies), [earlier[0], earlier[1], &newest.name]);
}

/// The sealed archive has another name, and the copy in the clear must not stay beside it.
#[tokio::test]
async fn a_passphrase_set_later_seals_the_copies_too() {
    let (app, _data, copies) = app_copying("sealed-later", true).await;
    let file = take_backup(&app).await;
    copies_ended(&app, 1).await;

    let body = json!({ "passphrase": "a long passphrase for the archives" });
    app.put("/api/v1/backups/passphrase", body).await.assert_status(StatusCode::NO_CONTENT);
    copies_ended(&app, 2).await;

    assert_eq!(archives_in(&copies), [format!("{}.enc", file.name)]);
    assert!(backup::is_sealed_file(&copies.join(format!("{}.enc", file.name))));
}

#[tokio::test]
async fn deleting_an_archive_deletes_its_copy() {
    let (app, _data, copies) = app_copying("delete", true).await;
    let file = take_backup(&app).await;
    copies_ended(&app, 1).await;

    app.delete(&format!("/api/v1/backups/{}", file.name)).await.assert_ok();

    super::until(|| async { !copies.join(&file.name).exists() }).await;
    assert!(archives_in(&copies).is_empty());
}

/// A pipe nobody writes to, named as an archive of the copy folder: listing the folder opens it
/// and waits, as a share that hangs does. Let go once dropped, failed test or not, since a
/// runtime waits for its blocking threads.
#[cfg(target_os = "linux")]
struct Hanging(std::path::PathBuf);

#[cfg(target_os = "linux")]
impl Hanging {
    fn at(path: std::path::PathBuf) -> Self {
        let made = std::process::Command::new("mkfifo").arg(&path).status().unwrap();
        assert!(made.success());
        Self(path)
    }

    /// The pipe opened for writing once a reader opens it. The reader then waits for a first
    /// byte, which never comes, until the file returned is dropped.
    async fn reached(&self) -> std::fs::File {
        let (opened, reached) = tokio::sync::oneshot::channel();
        let pipe = self.0.clone();
        // An open for writing waits for a reader, on a thread no runtime waits for.
        std::thread::spawn(move || opened.send(std::fs::OpenOptions::new().write(true).open(pipe)));
        let opened = tokio::time::timeout(std::time::Duration::from_secs(10), reached).await;
        opened.expect("nothing read the pipe").unwrap().unwrap()
    }
}

#[cfg(target_os = "linux")]
impl Drop for Hanging {
    fn drop(&mut self) {
        // Opened for reading and writing, which Linux never holds, the pipe lets its reader go.
        // A plain file takes its name meanwhile, so the reader never meets it again.
        let pipe = std::fs::OpenOptions::new().read(true).write(true).open(&self.0);
        let plain = self.0.with_extension("plain");
        if std::fs::write(&plain, b"").is_ok() {
            std::fs::rename(&plain, &self.0).ok();
        }
        drop(pipe);
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_copy_that_hangs_holds_back_nothing_but_itself() {
    let (app, _data, copies) = app_copying("hangs", true).await;
    let _hanging = Hanging::at(copies.join("routarr-backup-20260901-020000.zip"));

    backup::copy_in_background(&app.state, Attribution::manual(None));
    super::until(|| async {
        app.count("SELECT COUNT(*) FROM jobs WHERE kind = 'backup_copy'").await == 1
    })
    .await;
    let started = std::time::Instant::now();
    take_backup(&app).await;
    assert!(started.elapsed() < std::time::Duration::from_secs(1), "the backup waited");

    super::until(|| async {
        app.count(
            "SELECT COUNT(*) FROM jobs WHERE kind = 'backup_copy'
              AND detail_key = 'JobDetailBackupCopyTimedOut'",
        )
        .await
            == 1
    })
    .await;
    let ended = copies_ended(&app, 2).await;
    assert_eq!(
        ended.last().unwrap(),
        &("failed".to_string(), Some("JobDetailBackupCopyTimedOut".to_string())),
        "{ended:?}"
    );
}

/// A copy reported hung goes on, and an archive it copies once the share answers again is
/// recorded as this database's, or the retention count would never prune it.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_archive_copied_after_its_copy_was_reported_hung_is_recorded() {
    let (app, data, copies) = app_copying("hung-then-copied", true).await;
    copied_into_before(&app, &copies).await;
    let late = "routarr-backup-20260902-020000.zip";
    archive(&data.join("backups"), late, b"copied once the share answers");
    let hanging = Hanging::at(copies.join("routarr-backup-20260901-020000.zip"));

    backup::copy_in_background(&app.state, Attribution::manual(None));
    let ended = copies_ended(&app, 1).await;
    assert_eq!(ended[0], ("failed".to_string(), Some("JobDetailBackupCopyTimedOut".to_string())));
    drop(hanging);

    let recorded = || async {
        sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM backup_copies WHERE name = ?)")
            .bind(late)
            .fetch_one(&app.state.pool)
            .await
            .unwrap()
    };
    super::until(recorded).await;
    assert!(copies.join(late).exists(), "the copy did not go on once the share answered");
    assert!(recorded().await, "the archive copied once the share answered was not recorded");
}

/// A share that drops before the last listing of a pass is no empty folder: the copies this
/// database recorded there stay its own, or the retention count would never prune them.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_folder_that_cannot_be_listed_forgets_none_of_its_copies() {
    let (app, data, copies) = app_copying("unlisted", true).await;
    copied_into_before(&app, &copies).await;
    let (held, gone) = ("routarr-backup-20260902-020000.zip", "routarr-backup-20260830-020000.zip");
    archive(&data.join("backups"), held, b"this database's");
    archive(&copies, held, b"this database's");
    for name in [held, gone] {
        sqlx::query("INSERT INTO backup_copies (name) VALUES (?)")
            .bind(name)
            .execute(&app.state.pool)
            .await
            .unwrap();
    }
    let recorded = || async {
        sqlx::query_scalar::<_, String>("SELECT name FROM backup_copies ORDER BY name DESC")
            .fetch_all(&app.state.pool)
            .await
            .unwrap()
    };
    let hanging = Hanging::at(copies.join("routarr-backup-20260901-020000.zip"));

    backup::copy_in_background(&app.state, Attribution::manual(None));
    // The pass reads the folder, then the share goes before it reads it again.
    let reached = hanging.reached().await;
    let away = data.join("share-away");
    std::fs::rename(&copies.0, &away).unwrap();
    drop(reached);
    let ended = copies_ended(&app, 1).await;

    assert_eq!(recorded().await, [held, gone], "a folder that did not answer was read as empty");
    assert_eq!(ended[0].0, "failed", "{ended:?}");

    // The share back, a pass that reads it whole forgets the copy it no longer holds.
    std::fs::rename(&away, &copies.0).unwrap();
    std::fs::remove_file(&hanging.0).unwrap();
    backup::copy_in_background(&app.state, Attribution::manual(None));
    let ended = copies_ended(&app, 2).await;
    assert_eq!(ended[0].0, "success", "{ended:?}");
    assert_eq!(recorded().await, [held]);
}
