//! The CLI half of `GET /api/doctor`.
//!
//! The check list lives in [`crate::doctor`], which already owns config, the data
//! dir and every bounded probe. This adapter runs the same `doctor --json` path
//! the terminal uses, so the panel and `haijiawe doctor` can never disagree about
//! what was checked or what a SKIP means.
//!
//! It runs that path in a child process, not in the server. The doctor builds a
//! sandbox enforcer to report what a turn would get; the web server already
//! holds one for its terminal, and constructing a second one inside the same
//! process hung on Windows (measured: `GET /api/doctor` never answered while
//! `haijiawe doctor` from a shell took 186 ms). The child gets a clean process,
//! just as the terminal command does.

use serde_json::Value;

/// Runs the doctor on demand and hands the report to the server.
pub struct DoctorAdmin;

impl haijiawe_server::doctor_route::Admin for DoctorAdmin {
    fn report(&self) -> Result<Value, String> {
        let exe = std::env::current_exe()
            .map_err(|error| format!("cannot locate the h binary: {error}"))?;
        let output = std::process::Command::new(exe)
            .arg("doctor")
            .arg("--json")
            .output()
            .map_err(|error| format!("cannot run haijiawe doctor: {error}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stderr = stderr.trim();
            return Err(if stderr.is_empty() {
                format!("haijiawe doctor exited with {}", output.status)
            } else {
                format!("haijiawe doctor exited with {}: {stderr}", output.status)
            });
        }
        serde_json::from_slice::<Value>(&output.stdout)
            .map_err(|error| format!("haijiawe doctor did not return JSON: {error}"))
    }
}
