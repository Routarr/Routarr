//! Whether a move the Arr took was made: both Arrs carry files in a command
//! they queue after answering.

use std::time::Duration;
use tracing::warn;

use super::record::{count_failure, record_confirmed, record_failure};
use super::{ApplyReport, MoveDirection, Moved, PendingMove, Sending, StopReason};
use crate::error::AppResult;
use crate::integrations::adapter::{ArrAdapter, ArrMedia};
use crate::integrations::arr_moves::{CommandState, MoveCommand, under};
use crate::jobs::Attribution;
use crate::localization::Told;
use crate::services::connection::Said;
use crate::state::AppState;

/// A move with files the Arr took, carried in a command of its own.
pub(super) struct Sent {
    pub(super) mv: PendingMove,
    pub(super) path: String,
    /// Where the Arr held the title before the move.
    pub(super) from: Option<String>,
}

impl Sent {
    /// The folder the files were in, named as a move names one when the Arr gave none.
    fn source(&self) -> Option<String> {
        self.from.clone().or_else(|| self.mv.from.as_deref().map(|root| under(root, &self.path)))
    }

    pub(super) fn moved(&self, instance: &str, status: &'static str) -> Moved {
        let to = (status != "failed").then(|| self.path.clone());
        Moved::of(&self.mv, Some(instance), self.from.clone(), to, status)
    }
}

/// How following one move ended for its run.
pub(super) enum Followed {
    /// Applied or failed, as the Arr's command and the title read back say.
    Settled,
    /// Still in the Arr's hands, the title left `requested` for a later sync to settle.
    Stopped(StopReason),
}

/// An Arr unread for this many times `move_wait` stops the run, counted on a failed read
/// alone: one read a moment ago is not unreachable, whatever the wait.
const UNREAD_ROUNDS: u32 = 5;

/// A move, or a command holding the title before it, still running past this many times
/// `move_wait` stops the run: the Arr's queue is stuck, and a next move would only wait behind it.
const CEILING_ROUNDS: u32 = 360;

/// How often an Arr is asked again: quickly for `move_wait`, then every quarter of it, 15 s at
/// most, since a copy across disks takes minutes per film.
fn cadence(wait: Duration) -> (Duration, Duration) {
    let quick = (wait / 20).clamp(Duration::from_millis(50), Duration::from_secs(2));
    let slow = (wait / 4).clamp(Duration::from_millis(50), Duration::from_secs(15));
    (quick, slow)
}

/// Wait while the Arr refreshes, rescans or moves the title: each writes back the record it read
/// as it began, the old path over the move. A command list that cannot be read lets the move go,
/// as it went before Routarr read one. `Some` when the run stops first.
pub(super) async fn until_free(
    sending: Sending<'_>,
    adapter: &ArrAdapter,
    arr: &str,
    mv: &PendingMove,
) -> Option<StopReason> {
    let Sending { state, stop, tally, .. } = sending;
    let wait = state.config.move_wait;
    let (quick, slow) = cadence(wait);
    let started = tokio::time::Instant::now();
    let mut told = false;
    loop {
        match adapter.title_in_hand(mv.arr_id).await {
            Ok(false) => return None,
            Ok(true) if !told => {
                told = true;
                let waiting = crate::jobs::Detail::new("JobDetailWaitingForArr")
                    .with("title", &mv.media_title)
                    .with("arr", arr);
                tally.progress.say(waiting).await;
            }
            Ok(true) => {}
            Err(e) => {
                warn!(arr = %arr, "The Arr's commands could not be read, the move goes now: {e}");
                return None;
            }
        }
        let stopped = match super::stop_reason(state, stop).await {
            Some(reason) => Some(reason),
            None if started.elapsed() >= wait * CEILING_ROUNDS => Some(StopReason::Stalled),
            None => None,
        };
        if stopped.is_some() {
            return stopped;
        }
        tokio::time::sleep(if started.elapsed() < wait { quick } else { slow }).await;
    }
}

/// Follow one move of files until its command ends, then read the title back: in its target the
/// move is applied, anywhere else the Arr undid it.
pub(super) async fn follow_one(
    sending: Sending<'_>,
    adapter: &ArrAdapter,
    arr: &str,
    mut sent: Sent,
    report: &mut ApplyReport,
) -> Followed {
    let Sending { state, stop, .. } = sending;
    let wait = state.config.move_wait;
    let (quick, slow) = cadence(wait);
    let started = tokio::time::Instant::now();
    let mut read_at = started;
    loop {
        let read_now = match adapter.move_commands().await {
            Ok(commands) => {
                read_at = tokio::time::Instant::now();
                match settle(sending, adapter, arr, sent, &commands, report).await {
                    None => return Followed::Settled,
                    Some(running) => sent = running,
                }
                true
            }
            Err(e) => {
                warn!(arr = %arr, "The Arr's commands could not be read: {e}");
                false
            }
        };
        let stopped = match super::stop_reason(state, stop).await {
            Some(reason) => Some(reason),
            None if !read_now && read_at.elapsed() >= wait * UNREAD_ROUNDS => {
                Some(StopReason::Unreachable)
            }
            None if started.elapsed() >= wait * CEILING_ROUNDS => Some(StopReason::Stalled),
            None => None,
        };
        if let Some(reason) = stopped {
            report.moving += 1;
            report.note(sent.moved(arr, "moving"));
            return Followed::Stopped(reason);
        }
        tokio::time::sleep(if started.elapsed() < wait { quick } else { slow }).await;
    }
}

/// Record how the move of `sent` ended, as `commands` and the title read back say, or hand it
/// back while it runs or cannot be read.
async fn settle(
    sending: Sending<'_>,
    adapter: &ArrAdapter,
    arr: &str,
    sent: Sent,
    commands: &[MoveCommand],
    report: &mut ApplyReport,
) -> Option<Sent> {
    let Sending { state, direction, by, localizer, .. } = sending;
    let command = latest_move(commands, sent.mv.arr_id, Some(&sent.path));
    let held = match command.map(|c| &c.state) {
        Some(CommandState::Running) => return Some(sent),
        Some(CommandState::Ended(_)) => None,
        _ => match adapter.get_media_one(sent.mv.arr_id).await {
            Ok(held) => Some(held),
            Err(_) => return Some(sent),
        },
    };
    let (failure, held) = match undone(arr, command, held.as_ref(), &sent.mv.to, UNDONE) {
        Some(reason) => (Some(reason), held.flatten()),
        // Held in its target, as its row already says.
        None => {
            match left_behind(adapter, arr, command, sent.source().as_deref(), &sent.path).await {
                Ok(reason) => (reason, None),
                Err(_) => return Some(sent),
            }
        }
    };
    match failure {
        None => {
            record_confirmed(&state.pool, &sent.mv, direction).await;
            report.applied += 1;
            report.note(sent.moved(arr, "applied"));
        }
        Some(reason) => {
            let failed = Said::told(&reason, localizer);
            record_failure(state, &sent.mv, &failed, held.as_ref(), direction, by).await;
            count_failure(report, &sent.mv, &failed);
            report.note(sent.moved(arr, "failed"));
        }
    }
    None
}

/// The latest command moving title `item`, to `path` when it names one: a
/// title moved and moved back within minutes has both commands listed.
pub(super) fn latest_move<'a>(
    commands: &'a [MoveCommand],
    item: i64,
    path: Option<&str>,
) -> Option<&'a MoveCommand> {
    commands
        .iter()
        .filter(|command| command.item == item)
        .filter(|command| match (&command.destination, path) {
            (Some(destination), Some(path)) => crate::paths::same(destination, path),
            _ => true,
        })
        .max_by_key(|command| command.id)
}

/// Why a move the Arr took did not happen, `None` when it did: its command failed, or the title
/// is gone or elsewhere than `target`, worded by `elsewhere`. `held` is the title as the Arr
/// holds it, `Some(None)` once it holds it no more.
pub(super) fn undone(
    arr: &str,
    command: Option<&MoveCommand>,
    held: Option<&Option<ArrMedia>>,
    target: &str,
    elsewhere: &str,
) -> Option<Told> {
    if let Some(MoveCommand { state: CommandState::Ended(status), message, .. }) = command {
        let ended = Told::new("ErrorMoveCommandEnded").with("arr", arr).with("status", status);
        return Some(match message.as_deref().map(str::trim).filter(|said| !said.is_empty()) {
            Some(said) => ended.with("message", said),
            None => Told { key: "ErrorMoveCommandEndedSilent".into(), ..ended },
        });
    }
    match held {
        Some(None) => Some(Told::new("ErrorMoveTitleGone").with("arr", arr)),
        Some(Some(media)) => {
            let path = media.path.as_deref().unwrap_or_default();
            (!crate::paths::within(path, target))
                .then(|| Told::new(elsewhere).with("arr", arr).with("path", path))
        }
        None => None,
    }
}

/// Why a move with files is not done though the Arr holds the title in its target, `path`: files
/// are still in the folder it left, `from`. An Arr writes the new path before it copies, and one
/// killed meanwhile neither resumes the move nor lists its command, so a move with no command
/// seen to complete is judged on its files.
async fn left_behind(
    adapter: &ArrAdapter,
    arr: &str,
    command: Option<&MoveCommand>,
    from: Option<&str>,
    path: &str,
) -> AppResult<Option<Told>> {
    let completed = command.is_some_and(|command| command.state == CommandState::Completed);
    let Some(from) = from.filter(|from| !completed && !crate::paths::same(from, path)) else {
        return Ok(None);
    };
    Ok(adapter.holds_a_file(from).await?.then(|| {
        Told::new("ErrorMoveInterrupted").with("arr", arr).with("folder", from).with("path", path)
    }))
}

/// How a move the Arr took and then undid is worded: its files could not follow.
pub(super) const UNDONE: &str = "ErrorMoveUndone";

/// How a sync words a requested move it finds undone: it cannot tell whether it was ever made.
pub(super) const NOT_MADE: &str = "ErrorMoveNotMade";

/// A move an apply left `requested`, as a sync settles it.
#[derive(sqlx::FromRow)]
pub(super) struct RequestedRow {
    decision_id: String,
    media_id: String,
    media_title: String,
    current_root_folder: Option<String>,
    target_root_folder: Option<String>,
    reverting: bool,
    /// `None` once the sync has removed the title the Arr no longer holds.
    arr_id: Option<i64>,
    current_path: Option<String>,
    media_type: Option<String>,
    tmdb_id: Option<i64>,
    tvdb_id: Option<i64>,
    imdb_id: Option<String>,
    /// Whether the Arr took the move with its files, which its log line tells: a repoint writes
    /// one only once applied.
    with_files: bool,
}

/// Settle the moves an apply left `requested` on `instance` after a sync: one in its target with
/// no move running is applied, one elsewhere or gone failed. Each title is read from the Arr
/// rather than from its row, which keeps a move made within the second of the sync's read.
pub async fn settle_requested(
    state: &AppState,
    instance: &crate::models::Instance,
    by: &Attribution,
) -> AppResult<()> {
    let rows: Vec<RequestedRow> = sqlx::query_as(
        "SELECT d.id AS decision_id, d.media_id, d.media_title, d.current_root_folder,
                d.target_root_folder, d.reverted_at IS NOT NULL AS reverting, m.arr_id,
                m.current_path, m.media_type, m.tmdb_id, m.tvdb_id, m.imdb_id,
                EXISTS (SELECT 1 FROM execution_logs sent
                         WHERE sent.decision_id = d.id AND sent.success = 1
                           AND sent.action = CASE WHEN d.reverted_at IS NULL
                                                  THEN 'move' ELSE 'revert' END) AS with_files
           FROM decisions d
           LEFT JOIN media m ON m.id = d.media_id
          WHERE d.instance_id = ? AND d.status = 'requested'",
    )
    .bind(&instance.id)
    .fetch_all(&state.pool)
    .await?;
    if rows.is_empty() {
        return Ok(());
    }
    // An apply running follows the moves it requested itself.
    let Some(_turn) = state.jobs.try_lock("apply") else {
        return Ok(());
    };
    let adapter = state.adapter(instance)?;
    let commands = adapter.move_commands().await?;
    let localizer = state.localizer().await;
    let mut settled = Vec::new();

    for row in rows {
        let (direction, from, to) = if row.reverting {
            (MoveDirection::Revert, row.target_root_folder, row.current_root_folder)
        } else {
            (MoveDirection::Forward, row.current_root_folder, row.target_root_folder)
        };
        let Some(to) = to else { continue };
        let mv = PendingMove {
            decision_id: row.decision_id,
            media_id: row.media_id,
            media_title: row.media_title,
            instance_id: instance.id.clone(),
            arr_id: row.arr_id.unwrap_or_default(),
            from,
            to,
            media_type: row.media_type.unwrap_or_default(),
            tmdb_id: row.tmdb_id,
            tvdb_id: row.tvdb_id,
            imdb_id: row.imdb_id,
        };
        // The row holds the path the move wrote, and the title left its folder under `from`.
        let to_path = row.current_path;
        let from_path =
            mv.from.as_deref().zip(to_path.as_deref()).map(|(root, at)| under(root, at));
        let named = Some(instance.name.as_str());
        let command = row.arr_id.and_then(|item| latest_move(&commands, item, None));
        let held = match (row.arr_id, command.map(|c| &c.state)) {
            (_, Some(CommandState::Running)) => continue,
            (_, Some(CommandState::Ended(_))) => None,
            (None, _) => Some(None),
            (Some(item), _) => match adapter.get_media_one(item).await {
                Ok(held) => Some(held),
                Err(e) => {
                    warn!(instance = %instance.name, "A requested move could not be read: {e}");
                    continue;
                }
            },
        };
        let (failure, held) = match undone(&instance.name, command, held.as_ref(), &mv.to, NOT_MADE)
        {
            Some(reason) => (Some(reason), held.flatten()),
            None => {
                let from = from_path.as_deref().filter(|_| row.with_files);
                let to = to_path.as_deref().unwrap_or(&mv.to);
                match left_behind(&adapter, &instance.name, command, from, to).await {
                    Ok(reason) => (reason, None),
                    Err(e) => {
                        warn!(instance = %instance.name, "The files of a requested move could not be looked for: {e}");
                        continue;
                    }
                }
            }
        };
        match failure {
            None => {
                record_confirmed(&state.pool, &mv, direction).await;
                settled.push(Moved::of(&mv, named, from_path, to_path, "applied"));
            }
            Some(reason) => {
                let failed = Said::told(&reason, &localizer);
                record_failure(state, &mv, &failed, held.as_ref(), direction, by).await;
                settled.push(Moved::of(&mv, named, from_path, None, "failed"));
            }
        }
    }
    if !settled.is_empty() {
        let total = settled.len();
        settled.truncate(super::MOVED_LISTED);
        crate::services::notify::send_later(
            state,
            crate::services::notify::Event::MovesSettled { total, moves: settled },
        );
    }
    Ok(())
}
