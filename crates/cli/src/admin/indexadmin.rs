//! Runs `haijiawe index` for the HTTP panel and hands the totals to the server.
//!
//! The server cannot open the index itself (that would make L3 depend on the
//! store layer), so this adapter is the CLI half of the same split as
//! `doctoradmin`: resolve the data directory here, run the one command the
//! terminal runs, and map its JSON into the wire shape the route documents.
//!
//! A missing index is not an error: `GET /api/index` reports `available:false`
//! and the panel offers the rebuild. Only a command that actually failed —
//! unreadable logs, a locked database, bad config — becomes an `Err`.

use serde::Deserialize;
use std::sync::{Mutex, MutexGuard};

use haijiawe_server::index_route::{Admin, Report, Stats};

/// The part of `haijiawe index --json` this panel needs. The command also lists
/// the newest sessions; the panel does not render them, and serde ignores them.
#[derive(Deserialize)]
struct CliReport {
    db: String,
    mode: String,
    stats: Stats,
}

/// Serializes the panel's reads and rebuilds. Two tabs can press the button at
/// the same time; without this guard they would race the same SQLite writer and
/// one would report a lock failure the other did not cause. Reads wait for a
/// rebuild too, so a panel never shows a half-finished projection.
#[derive(Default)]
pub struct IndexAdmin {
    gate: Mutex<()>,
}

impl IndexAdmin {
    fn gate(&self) -> Result<MutexGuard<'_, ()>, String> {
        self.gate
            .lock()
            .map_err(|_| "the index panel lock was poisoned by an earlier panic".to_owned())
    }

    fn run(args: &[&str]) -> Result<Report, String> {
        let argv: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = crate::indexcmd::run(&argv, &mut out, &mut err);
        if code != crate::EXIT_OK {
            let message = String::from_utf8_lossy(&err).trim().to_owned();
            return Err(if message.is_empty() {
                format!("haijiawe index exited with {code}")
            } else {
                message
            });
        }
        let cli: CliReport = serde_json::from_slice(&out)
            .map_err(|error| format!("haijiawe index printed invalid JSON: {error}"))?;
        Ok(Report {
            available: true,
            db: cli.db,
            mode: Some(cli.mode),
            stats: Some(cli.stats),
            message: None,
        })
    }
}

impl Admin for IndexAdmin {
    fn stats(&self) -> Result<Report, String> {
        let _gate = self.gate()?;
        // `haijiawe index` deliberately refuses to open a missing file, because
        // opening would create an empty index and answer "0 sessions" for a
        // directory full of logs. The panel needs the same distinction, so the
        // existence check happens before the command, not by parsing its error.
        let (db, _data) = crate::indexcmd::resolve_paths("")
            .map_err(|error| format!("could not resolve the index path: {error}"))?;
        if !db.exists() {
            return Ok(Report::missing(db.display().to_string()));
        }
        Self::run(&["--json"])
    }

    fn rebuild(&self) -> Result<Report, String> {
        let _gate = self.gate()?;
        Self::run(&["--rebuild", "--json"])
    }
}
