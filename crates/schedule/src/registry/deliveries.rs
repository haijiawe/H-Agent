//! One row per fire, so "did the 09:00 tick run" is a fold, not a guess.
//!
//! `tasks.json` says what should happen. It cannot say what did: `runs` is a
//! counter and `lastRunMs` a single instant, so a day later a schedule that
//! fired eleven times and one that fired once look the same shape. This file is
//! the answer — append-only JSON lines next to `tasks.json`, one per delivery,
//! each naming the session the turn ran in so the row can be joined to the log
//! that actually holds the work.
//!
//! The cap is a bound, not a summary: past [`MAX_ROWS`] the oldest rows go, and
//! the file says how many did (the newest row cannot, so the reader counts what
//! it was given). A tick every minute for a year would otherwise be a 300 000-row
//! file nobody can read in one go.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use agent_evolution_core::{Error, ErrorKind, Result};
use serde::{Deserialize, Serialize};

/// The file a registry keeps beside `tasks.json`.
pub const FILE_NAME: &str = "deliveries.jsonl";

/// How many rows survive. Enough for a week of a five-minute schedule, small
/// enough that `cat` is still a reasonable way to read it.
pub const MAX_ROWS: usize = 200;

/// One delivery: which task, which occurrence, when it actually ran, where.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Delivery {
    /// The task that was owed.
    pub task_id: String,
    /// The occurrence that was due (the scheduled instant, not the firing one).
    pub at_ms: i64,
    /// When the tick opened the turn. `fired_ms - at_ms` is how late it was.
    pub fired_ms: i64,
    /// The session the turn ran in; the join key to the session log.
    pub session: String,
    /// Whether the turn finished cleanly.
    pub ok: bool,
    /// The turn's exit code, so a failure can be told from a refusal.
    pub code: i32,
}

/// The deliveries file for one registry root.
pub fn path(root: &Path) -> PathBuf {
    root.join(FILE_NAME)
}

/// Append one row, trimming the file to [`MAX_ROWS`] when it grows past that.
///
/// `Err` is returned, never swallowed: a tick that ran a turn has to be able to
/// say that its own record of doing so could not be written.
pub fn record(root: &Path, row: &Delivery) -> Result<()> {
    fs::create_dir_all(root).map_err(|error| io_error(root, error))?;
    let file = path(root);
    let line = serde_json::to_string(row).map_err(|error| {
        Error::new(
            ErrorKind::Json,
            format!("schedule: cannot encode a delivery row: {error}"),
        )
        .with_source(error)
    })?;
    let mut handle = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
        .map_err(|error| io_error(&file, error))?;
    handle
        .write_all(format!("{line}\n").as_bytes())
        .map_err(|error| io_error(&file, error))?;
    // Flushed before returning: the point of the row is to survive the process
    // that wrote it.
    handle.flush().map_err(|error| io_error(&file, error))?;
    drop(handle);

    let rows = read_all(root)?;
    if rows.len() > MAX_ROWS {
        let kept: Vec<Delivery> = rows[rows.len() - MAX_ROWS..].to_vec();
        rewrite(root, &kept)?;
    }
    Ok(())
}

/// The last `limit` rows, oldest first. `limit` 0 means "everything kept".
pub fn history(root: &Path, limit: usize) -> Result<Vec<Delivery>> {
    let mut rows = read_all(root)?;
    if limit > 0 && rows.len() > limit {
        rows = rows[rows.len() - limit..].to_vec();
    }
    Ok(rows)
}

/// The rows for one task, newest last.
pub fn for_task(root: &Path, task_id: &str) -> Result<Vec<Delivery>> {
    Ok(read_all(root)?
        .into_iter()
        .filter(|row| row.task_id == task_id)
        .collect())
}

fn read_all(root: &Path) -> Result<Vec<Delivery>> {
    let file = path(root);
    let text = match fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(io_error(&file, error)),
    };
    let mut rows = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        // One unreadable line is a row somebody truncated, not a reason to lose
        // the other two hundred: skip it, and a reader that cares can see the
        // file. Rows are appended, so a bad line is at the end where a crash
        // left it.
        match serde_json::from_str::<Delivery>(line) {
            Ok(row) => rows.push(row),
            Err(_) => {
                let _ = index;
            }
        }
    }
    Ok(rows)
}

fn rewrite(root: &Path, rows: &[Delivery]) -> Result<()> {
    let file = path(root);
    let mut text = String::new();
    for row in rows {
        let line = serde_json::to_string(row).map_err(|error| {
            Error::new(
                ErrorKind::Json,
                format!("schedule: cannot encode a delivery row: {error}"),
            )
            .with_source(error)
        })?;
        text.push_str(&line);
        text.push('\n');
    }
    let temp = root.join(format!("{FILE_NAME}.{}.tmp", std::process::id()));
    fs::write(&temp, text.as_bytes()).map_err(|error| io_error(&temp, error))?;
    if let Err(error) = fs::rename(&temp, &file) {
        let _ = fs::remove_file(&temp);
        return Err(io_error(&file, error));
    }
    Ok(())
}

fn io_error(path: &Path, error: std::io::Error) -> Error {
    Error::new(
        ErrorKind::Io,
        format!("schedule: cannot use {}: {error}", path.display()),
    )
    .with_source(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let root = std::env::temp_dir()
            .join("agent-evolution-deliveries")
            .join(format!("{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        root
    }

    fn row(task: &str, at: i64) -> Delivery {
        Delivery {
            task_id: task.to_string(),
            at_ms: at,
            fired_ms: at + 2_000,
            session: format!("s_{at}"),
            ok: true,
            code: 0,
        }
    }

    #[test]
    fn a_missing_file_is_no_deliveries_and_a_recorded_row_comes_back() {
        let root = scratch("basic");
        assert_eq!(history(&root, 0).expect("empty"), Vec::new());
        record(&root, &row("t1", 1_000)).expect("record");
        record(&root, &row("t1", 2_000)).expect("record");
        let rows = history(&root, 0).expect("history");
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[1].at_ms, 2_000, "newest last");
        assert_eq!(rows[1].session, "s_2000");
        assert_eq!(for_task(&root, "t1").expect("by task").len(), 2);
        assert!(for_task(&root, "other").expect("by task").is_empty());
        assert_eq!(history(&root, 1).expect("tail").len(), 1);
    }

    #[test]
    fn the_file_stops_at_the_cap_and_keeps_the_newest_rows() {
        let root = scratch("cap");
        for index in 0..(MAX_ROWS as i64 + 5) {
            record(&root, &row("t1", index)).expect("record");
        }
        let rows = history(&root, 0).expect("history");
        assert_eq!(rows.len(), MAX_ROWS, "the cap is a bound: {}", rows.len());
        assert_eq!(rows[0].at_ms, 5, "the oldest five were dropped: {rows:?}");
        assert_eq!(
            rows[rows.len() - 1].at_ms,
            MAX_ROWS as i64 + 4,
            "the newest row survives"
        );
        let raw = fs::read_to_string(path(&root)).expect("file");
        assert_eq!(raw.lines().count(), MAX_ROWS, "{raw}");
    }
}
