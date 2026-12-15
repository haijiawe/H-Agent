//! Manual smoke test for the SSH execution surface.
//!
//! Run with a real host in the operator's `~/.ssh/config`:
//!
//! ```text
//! set HAIJIWE_SSH_TARGET=build-box
//! set HAIJIWE_SSH_WORKSPACE=/srv/repo
//! cargo run -p haijiawe-tool --example ssh_check -- "uname -a"
//! ```
//!
//! It prints the exact argv and environment the tool would launch, then runs
//! OpenSSH through the same `Pipe` the shell tool uses. It is manual because a
//! machine without a reachable SSH host cannot pass it.

use std::time::Duration;

use haijiawe_exec::Pipe;
use haijiawe_tool::RemoteShell;

fn main() {
    let target = std::env::var("HAIJIWE_SSH_TARGET").unwrap_or_default();
    let workspace = std::env::var("HAIJIWE_SSH_WORKSPACE").unwrap_or_default();
    let command = std::env::args().skip(1).collect::<Vec<_>>().join(" ");
    let command = if command.trim().is_empty() {
        "printf 'ssh-check:%s\\n' \"$(pwd)\"".to_string()
    } else {
        command
    };
    let remote = match RemoteShell::new(target, workspace) {
        Ok(remote) => remote,
        Err(err) => {
            eprintln!("ssh_check: {err}");
            std::process::exit(2);
        }
    };
    let exec = remote.command(&command, Duration::from_secs(20));
    println!("path: {}", exec.path);
    println!("args: {:?}", exec.args);
    println!("env: {:?}", exec.env);
    match Pipe.run(exec) {
        Ok(result) => {
            println!("exit: {}", result.exit_code);
            println!("stdout: {}", String::from_utf8_lossy(&result.stdout));
            println!("stderr: {}", String::from_utf8_lossy(&result.stderr));
        }
        Err(err) => {
            eprintln!("ssh_check: {}", err.message());
            std::process::exit(1);
        }
    }
}
