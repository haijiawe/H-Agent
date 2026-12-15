//! Compatibility wrapper for the old `cargo run --example eval` entry point.
//!
//! The implementation lives in `haijiawe_cli::evalcmd`, so the example and
//! `haijiawe eval` cannot drift. The product command is the one the gates run.

use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    let code = haijiawe_cli::evalcmd::run(&args, &mut stdout, &mut stderr);
    let _ = stdout.flush();
    let _ = stderr.flush();
    std::process::exit(code);
}
