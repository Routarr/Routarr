//! A move as Radarr and Sonarr both take it: the title's record pointed at
//! another root folder, then, with its files, a command the Arr queues to
//! carry them there.

use reqwest::Client;
use serde::Deserialize;
use serde_json::Value;

use super::{DirectoryListing, Listed, send_json, send_ok};
use crate::error::AppResult;
use crate::paths::same;

/// One Arr's API, as a move reaches it.
pub(crate) struct Api<'a> {
    pub service: &'static str,
    pub client: &'a Client,
    pub base_url: &'a str,
    pub api_key: &'a str,
}

impl Api<'_> {
    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.client.get(format!("{}{path}", self.base_url)).header("X-Api-Key", self.api_key)
    }

    /// Point the title `resource/id` (`movie/10`, `series/20`) at `root` under its folder name,
    /// and answer its path before and after. The whole record goes back, since a PUT drops the
    /// fields it leaves out. The path is written in full, not through the editors: they rename
    /// the folder on disk from the naming format, and Radarr's refuses a root folder it does not
    /// list, which a declared destination never is.
    pub async fn repoint(
        &self,
        resource: &str,
        id: i64,
        root: &str,
        move_files: bool,
    ) -> AppResult<Repointed> {
        let mut record: Value =
            send_json(self.service, self.get(&format!("/api/v3/{resource}/{id}"))).await?;
        // Assigning a key of a non-object `Value` panics, and a proxy's cached `[]` is one.
        if !record.is_object() {
            let said = format!("{resource} {id} came back as {}, not an object", kind_of(&record));
            return Err(super::upstream(self.service, 0, crate::error::Upstream::Unreadable, said));
        }
        let from = record.get("path").and_then(Value::as_str).map(str::to_string);
        // An Arr skips a move from a folder it cannot see, keeps the new path and reports it done.
        if let Some(from) = from.as_deref().filter(|_| move_files && holds_files(&record)) {
            let filesystem = self.get("/api/v3/filesystem");
            if !super::directory_exists(self.service, filesystem, from).await? {
                let unseen = crate::error::Upstream::SourceUnseen;
                return Err(super::upstream(self.service, 0, unseen, from.to_string()));
            }
        }
        let path = join_path(root, &folder_name(&record));
        // An Arr deletes a file of the destination to write one of the same name over it.
        if let Some(from) = from.as_deref().filter(|from| move_files && !same(from, &path))
            && let Some(file) = self.written_over(from, &path).await?
        {
            let taken = crate::error::Upstream::DestinationTaken;
            return Err(super::upstream(self.service, 0, taken, file));
        }
        record["rootFolderPath"] = Value::String(root.to_string());
        record["path"] = Value::String(path.clone());

        send_ok(
            self.service,
            self.client
                .put(format!("{}/api/v3/{resource}/{id}?moveFiles={move_files}", self.base_url))
                .header("X-Api-Key", self.api_key)
                .json(&record),
        )
        .await?;
        Ok(Repointed { from, to: path })
    }

    /// The first file folder `to` holds that a move of folder `from` onto it would write over,
    /// however deep. A destination not there yet, the usual one, costs one request.
    async fn written_over(&self, from: &str, to: &str) -> AppResult<Option<String>> {
        let mut folders = vec![(from.to_string(), to.to_string())];
        while let Some((from, to)) = folders.pop() {
            let held = self.contents(&to).await?;
            if held.files.is_empty() && held.directories.is_empty() {
                continue;
            }
            let moved = self.contents(&from).await?;
            let met = |listed: &[Listed], moved: &Listed| {
                let there = join_path(&to, &moved.name);
                listed.iter().any(|held| same(&held.path, &there)).then_some(there)
            };
            if let Some(file) = moved.files.iter().find_map(|file| met(&held.files, file)) {
                return Ok(Some(file));
            }
            folders.extend(moved.directories.iter().filter_map(|folder| {
                met(&held.directories, folder).map(|there| (folder.path.clone(), there))
            }));
        }
        Ok(None)
    }

    /// Whether folder `path` holds a file, however deep. One the Arr cannot see holds none.
    pub async fn holds_a_file(&self, path: &str) -> AppResult<bool> {
        let mut folders = vec![path.to_string()];
        while let Some(folder) = folders.pop() {
            let held = self.contents(&folder).await?;
            if !held.files.is_empty() {
                return Ok(true);
            }
            folders.extend(held.directories.into_iter().map(|folder| folder.path));
        }
        Ok(false)
    }

    /// What folder `path` holds, its closing separator kept: both Arrs cut the query after the
    /// last one and list what is left.
    async fn contents(&self, path: &str) -> AppResult<DirectoryListing> {
        let query = [("path", join_path(path, "")), ("includeFiles", "true".to_string())];
        send_json(self.service, self.get("/api/v3/filesystem").query(&query)).await
    }

    /// The moves among the commands the Arr lists: queued, running, and
    /// those ended in the last few minutes, which it keeps that long.
    pub async fn move_commands(&self) -> AppResult<Vec<MoveCommand>> {
        let listed: Vec<CommandDto> = send_json(self.service, self.get("/api/v3/command")).await?;
        Ok(listed.iter().flat_map(CommandDto::moves).collect())
    }

    /// Whether the Arr has a refresh, a rescan or a move of title `item` queued or running. Each
    /// writes back the whole record it read as it began, old path included, over a move made
    /// meanwhile. A refresh of the whole library is left out: it holds every title for minutes
    /// or hours, and rewrites one only when its tags change or a file comes in.
    pub async fn title_in_hand(&self, item: i64) -> AppResult<bool> {
        let listed: Vec<CommandDto> = send_json(self.service, self.get("/api/v3/command")).await?;
        Ok(listed.iter().any(|command| command.holds(item)))
    }
}

/// One title an Arr's move command carries.
#[derive(Debug, Clone, PartialEq)]
pub struct MoveCommand {
    /// The command's id, higher for a later command.
    pub id: i64,
    /// The title's id in the Arr.
    pub item: i64,
    /// The folder the files go to. A bulk command names only the root folder,
    /// and leaves the folder to the naming format.
    pub destination: Option<String>,
    pub state: CommandState,
    /// What the Arr last said about it.
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CommandState {
    /// Queued or started.
    Running,
    Completed,
    /// Failed, aborted, cancelled or orphaned, in the Arr's word.
    Ended(String),
}

#[derive(Deserialize)]
struct CommandDto {
    id: i64,
    name: String,
    status: String,
    message: Option<String>,
    #[serde(default)]
    body: Value,
}

impl CommandDto {
    fn state(&self) -> CommandState {
        match self.status.to_ascii_lowercase().as_str() {
            "completed" => CommandState::Completed,
            "failed" | "aborted" | "cancelled" | "orphaned" => {
                CommandState::Ended(self.status.to_ascii_lowercase())
            }
            // Queued, started, or a state a later release adds: still the Arr's to settle.
            _ => CommandState::Running,
        }
    }

    /// Each title the command moves, with the folder it goes to when the command names one.
    fn carried(&self) -> Vec<(i64, Option<&str>)> {
        let one = |key: &str| {
            self.body[key].as_i64().map(|item| (item, self.body["destinationPath"].as_str()))
        };
        let bulk = |list: &str, key: &str| -> Vec<(i64, Option<&str>)> {
            let titles = self.body[list].as_array().map(Vec::as_slice).unwrap_or_default();
            titles.iter().filter_map(|title| title[key].as_i64()).map(|item| (item, None)).collect()
        };
        match self.name.as_str() {
            "MoveMovie" => one("movieId").into_iter().collect(),
            "MoveSeries" => one("seriesId").into_iter().collect(),
            "BulkMoveMovie" => bulk("movies", "movieId"),
            "BulkMoveSeries" => bulk("series", "seriesId"),
            _ => Vec::new(),
        }
    }

    fn moves(&self) -> Vec<MoveCommand> {
        let state = self.state();
        self.carried()
            .into_iter()
            .map(|(item, destination)| MoveCommand {
                id: self.id,
                item,
                destination: destination.map(str::to_string),
                state: state.clone(),
                message: self.message.clone(),
            })
            .collect()
    }

    /// Whether the command, queued or running, works on title `item` by its id. An empty list or
    /// no id is the whole library.
    fn holds(&self, item: i64) -> bool {
        if self.state() != CommandState::Running {
            return false;
        }
        let listed = |key: &str| {
            self.body[key]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|id| id.as_i64() == Some(item)))
        };
        match self.name.as_str() {
            "RefreshMovie" => listed("movieIds"),
            "RefreshSeries" => listed("seriesIds"),
            "RescanMovie" => self.body["movieId"].as_i64() == Some(item),
            "RescanSeries" => self.body["seriesId"].as_i64() == Some(item),
            _ => self.carried().iter().any(|(carried, _)| *carried == item),
        }
    }
}

/// Whether the title's record counts files: Radarr's `hasFile`, or a file count among the
/// `statistics` Radarr and Sonarr send.
fn holds_files(record: &Value) -> bool {
    let counted = |field: &str| record["statistics"][field].as_i64().is_some_and(|n| n > 0);
    record["hasFile"].as_bool() == Some(true)
        || counted("movieFileCount")
        || counted("episodeFileCount")
}

/// A payload's shape, for a message that says what came back instead.
fn kind_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

/// The last segment of the title's folder, the name the user or the Arr's
/// naming format chose. A title never scanned has no folder yet, and its slug
/// or title names it.
fn folder_name(record: &Value) -> String {
    let current = record["path"].as_str().map(|path| path.trim_end_matches(['/', '\\']));
    current
        .and_then(|path| path.rsplit(['/', '\\']).next())
        .filter(|name| !name.is_empty())
        .or_else(|| record["titleSlug"].as_str())
        .or_else(|| record["title"].as_str())
        .unwrap_or("unknown")
        .to_string()
}

/// Where a title now at `path` stood under `root`: a move keeps its folder name.
pub fn under(root: &str, path: &str) -> String {
    let name = path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or_default();
    join_path(root, name)
}

fn join_path(root: &str, name: &str) -> String {
    let separator = if root.contains('\\') && !root.contains('/') { '\\' } else { '/' };
    format!("{}{separator}{name}", root.trim_end_matches(['/', '\\']))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_folder_keeps_its_name() {
        let record =
            json!({ "path": "/tv/standard/Cowboy Bebop (1998)", "titleSlug": "cowboy-bebop" });
        assert_eq!(folder_name(&record), "Cowboy Bebop (1998)");
        assert_eq!(folder_name(&json!({ "path": "/tv/standard/Dark/" })), "Dark");
        assert_eq!(folder_name(&json!({ "path": "D:\\Media\\Akira" })), "Akira");
    }

    #[test]
    fn a_title_never_scanned_is_named_by_its_slug() {
        assert_eq!(folder_name(&json!({ "titleSlug": "cowboy-bebop" })), "cowboy-bebop");
        assert_eq!(folder_name(&json!({ "path": "", "title": "Dark" })), "Dark");
    }

    #[test]
    fn the_root_takes_the_separator_it_is_written_with() {
        assert_eq!(join_path("/tv/anime/", "Dark"), "/tv/anime/Dark");
        assert_eq!(join_path("/tv/anime", "Dark"), "/tv/anime/Dark");
        assert_eq!(join_path("D:\\tv\\anime", "Dark"), "D:\\tv\\anime\\Dark");
    }

    /// Commands that move nothing are left out. The first two entries are in full, as Radarr and
    /// Sonarr list them on `/api/v3/command`.
    #[test]
    fn every_title_a_move_command_carries_is_read() {
        let listed: Vec<CommandDto> = serde_json::from_value(json!([
            { "name": "MoveMovie", "commandName": "Move Movie",
              "message": "Moving My Neighbor Totoro (1988)",
              "body": { "movieId": 10, "sourcePath": "/movies/standard/Totoro",
                "destinationPath": "/movies/anime/Totoro", "sendUpdatesToClient": true,
                "updateScheduledTask": true, "completionMessage": "Completed",
                "requiresDiskAccess": true, "isExclusive": false, "isTypeExclusive": false,
                "isLongRunning": false, "name": "MoveMovie", "trigger": "unspecified",
                "suppressMessages": false },
              "priority": "normal", "status": "started", "queued": "2026-10-07T19:02:11Z",
              "started": "2026-10-07T19:02:11Z", "trigger": "unspecified",
              "stateChangeTime": "2026-10-07T19:02:11Z", "sendUpdatesToClient": true,
              "updateScheduledTask": true, "id": 7 },
            { "name": "BulkMoveSeries", "commandName": "Bulk Move Series", "message": "disk full",
              "body": { "series": [{ "seriesId": 20, "sourcePath": "/tv/standard/Dark" },
                  { "seriesId": 21, "sourcePath": "/tv/standard/Mushi-Shi" }],
                "destinationRootFolder": "/tv/anime", "sendUpdatesToClient": true,
                "requiresDiskAccess": true, "name": "BulkMoveSeries", "trigger": "manual" },
              "priority": "normal", "status": "failed", "result": "unsuccessful",
              "queued": "2026-10-07T19:03:00Z", "started": "2026-10-07T19:03:00Z",
              "ended": "2026-10-07T19:03:02Z", "duration": "00:00:01.9934120",
              "exception": "System.IO.IOException: No space left on device",
              "trigger": "manual", "stateChangeTime": "2026-10-07T19:03:00Z",
              "lastExecutionTime": "2026-10-07T19:03:02Z", "id": 8 },
            { "id": 9, "name": "RefreshMovie", "status": "completed", "body": { "movieIds": [10] } },
            { "id": 10, "name": "MoveSeries", "status": "Completed", "body": { "seriesId": 22 } },
        ]))
        .unwrap();
        let moves: Vec<MoveCommand> = listed.iter().flat_map(CommandDto::moves).collect();

        let summary: Vec<(i64, i64, Option<&str>, &CommandState)> =
            moves.iter().map(|m| (m.id, m.item, m.destination.as_deref(), &m.state)).collect();
        let failed = CommandState::Ended("failed".into());
        assert_eq!(
            summary,
            [
                (7, 10, Some("/movies/anime/Totoro"), &CommandState::Running),
                (8, 20, None, &failed),
                (8, 21, None, &failed),
                (10, 22, None, &CommandState::Completed),
            ]
        );
        assert_eq!(moves[1].message.as_deref(), Some("disk full"));
    }

    /// The bodies as Radarr 6.4 and Sonarr 4.0 list them on `/api/v3/command`.
    #[test]
    fn a_title_is_in_hand_while_a_command_naming_it_is_unfinished() {
        let command = |name: &str, status: &str, body: Value| -> CommandDto {
            serde_json::from_value(json!({ "id": 1, "name": name, "status": status, "body": body }))
                .unwrap()
        };
        let holding = [
            command("RefreshMovie", "started", json!({ "movieIds": [10], "isNewMovie": true })),
            command("RefreshMovie", "queued", json!({ "movieIds": [3, 10] })),
            command("RescanMovie", "started", json!({ "movieId": 10 })),
            command("RefreshSeries", "started", json!({ "seriesIds": [10], "isNewSeries": true })),
            command("RescanSeries", "queued", json!({ "seriesId": 10 })),
            command("MoveMovie", "started", json!({ "movieId": 10, "destinationPath": "/m/a" })),
            command(
                "BulkMoveMovie",
                "started",
                json!({ "movies": [{ "movieId": 3 }, { "movieId": 10 }] }),
            ),
            command("BulkMoveSeries", "queued", json!({ "series": [{ "seriesId": 10 }] })),
        ];
        for held in &holding {
            assert!(held.holds(10), "{} {} {}", held.name, held.status, held.body);
        }
        let free = [
            command("RefreshMovie", "completed", json!({ "movieIds": [10] })),
            command("RefreshMovie", "failed", json!({ "movieIds": [10] })),
            command("RefreshMovie", "started", json!({ "movieIds": [11] })),
            // The whole library, on the Arr's schedule.
            command("RefreshMovie", "started", json!({ "movieIds": [] })),
            command("RescanMovie", "started", json!({ "movieId": null })),
            command("RefreshSeries", "started", json!({ "seriesIds": [] })),
            command("RssSync", "started", json!({})),
        ];
        for free in &free {
            assert!(!free.holds(10), "{} {} {}", free.name, free.status, free.body);
        }
    }
}

/// Where a moved title was and where it now is, as the Arr holds it.
#[derive(Debug, Clone, PartialEq)]
pub struct Repointed {
    /// `None` when the Arr's record named no path.
    pub from: Option<String>,
    pub to: String,
}
