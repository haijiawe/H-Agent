//! Handshake and lifecycle for the `h-agent web` child process.
//!
//! The shell starts the server as a child, records the child *before* waiting
//! for the URL, continuously drains its output, and reaps it on exit. The window
//! code stays in `main.rs`; everything here is ordinary std and therefore
//! covered by `cargo test --lib` on a headless runner.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long to wait for the server to print the URL it is serving.
///
/// Starting the server is milliseconds of work; this bound exists so a wedged
/// start ends with a sentence instead of a process that never shows anything.
pub const START_TIMEOUT: Duration = Duration::from_secs(30);

/// The line `h-agent web` writes once it is listening. The prefix, not the whole
/// line, because the URL after it is what the shell needs and the server owns
/// its own spelling of the rest.
const READY_PREFIX: &str = "h-agent web: open ";

/// When stderr is a pipe, `h-agent web` keeps the token out of the log and
/// prints the path to a 0600 file holding the URL instead.
const READY_FILE_PREFIX: &str = "h-agent web: open-url-file ";

/// The child plus the stderr line stream used for the readiness handshake.
pub struct SpawnedServer {
    pub child: Child,
    pub lines: Receiver<String>,
}

/// Holds the server child so it can be stopped when the window closes or the
/// startup handshake fails. `stop` is idempotent: only the first caller takes
/// and reaps the child.
#[derive(Default)]
pub struct ServerProcess(Mutex<Option<Child>>);

impl ServerProcess {
    fn lock(&self) -> MutexGuard<'_, Option<Child>> {
        // A poisoned mutex must still surrender the child: leaking a server
        // process is worse than accepting a recovered guard.
        self.0.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    /// Register the child as early as possible. Replacing an existing child
    /// stops and reaps the old one instead of leaking it.
    pub fn remember(&self, child: Child) {
        let previous = self.lock().replace(child);
        if let Some(mut previous) = previous {
            reap(&mut previous);
        }
    }

    /// Take the child and stop + reap it. Returns whether this call owned it.
    pub fn stop(&self) -> bool {
        let child = self.lock().take();
        match child {
            Some(mut child) => {
                reap(&mut child);
                true
            }
            None => false,
        }
    }
}

fn reap(child: &mut Child) {
    // `kill` after the child already exited returns an error; `wait` is what
    // actually reaps it, so always run both.
    let _ = child.kill();
    let _ = child.wait();
}

/// Where the H-Agent binary is.
///
/// `H_AGENT_BIN` wins, then a sibling of this executable (the layout the
/// installer scripts produce), then whatever is on `PATH`. A shell that guessed
/// wrong silently would start a *different* build than the one beside it, which
/// is the kind of bug that makes a fixed defect look unfixed.
pub fn server_program() -> String {
    if let Ok(explicit) = std::env::var("H_AGENT_BIN") {
        if !explicit.trim().is_empty() {
            return explicit;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let name = if cfg!(windows) {
                "h-agent.exe"
            } else {
                "h-agent"
            };
            let sibling = dir.join(name);
            if sibling.is_file() {
                return sibling.to_string_lossy().into_owned();
            }
        }
    }
    "h-agent".to_string()
}

/// The command line for `h-agent web`, with `--no-browser` appended because
/// the window is the browser.
pub fn server_command(program: &str, args: &[String]) -> Command {
    let mut command = Command::new(program);
    command.arg("web").args(args).arg("--no-browser");
    command
}

/// Start `h-agent web`, forwarding the shell's own arguments.
pub fn spawn_server(args: &[String]) -> Result<SpawnedServer, String> {
    spawn_with(server_command(&server_program(), args))
}

/// Configure a command as the server child and start pumping its output.
///
/// `stdout` is `/dev/null`: the handshake is on stderr only, and an unread
/// pipe would eventually fill and block the server. `stderr` is read by a
/// dedicated thread that keeps draining for the whole life of the child, even
/// after the readiness receiver has been dropped.
pub fn spawn_with(mut command: Command) -> Result<SpawnedServer, String> {
    let program = command.get_program().to_string_lossy().into_owned();
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let mut child = command.spawn().map_err(|error| {
        format!(
            "could not start {program}: {error}. Set H_AGENT_BIN to the path of the H-Agent binary."
        )
    })?;
    let stderr = match child.stderr.take() {
        Some(stderr) => stderr,
        None => {
            reap(&mut child);
            return Err(format!("{program} started without a stderr pipe"));
        }
    };
    let (sender, receiver) = channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut buf = Vec::new();
        let mut sender = Some(sender);
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let line = String::from_utf8_lossy(&buf)
                        .trim_end_matches(['\r', '\n'])
                        .to_string();
                    if let Some(active) = &sender {
                        if active.send(line).is_err() {
                            // The handshake is over. Keep draining the pipe
                            // until EOF so later server logs can never block.
                            sender = None;
                        }
                    }
                }
            }
        }
    });
    Ok(SpawnedServer {
        child,
        lines: receiver,
    })
}

/// Read the server's stderr until it says where it is serving.
pub fn wait_for_url(lines: &Receiver<String>) -> Result<String, String> {
    wait_for_url_within(lines, START_TIMEOUT)
}

/// `wait_for_url` with an explicit deadline, for bounded tests.
pub fn wait_for_url_within(lines: &Receiver<String>, timeout: Duration) -> Result<String, String> {
    let deadline = Instant::now() + timeout;
    let mut seen: Vec<String> = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(format!(
                "the server did not say where it was serving within {} seconds{}{}",
                timeout.as_secs(),
                if seen.is_empty() { "" } else { "; it said: " },
                seen.join("; ")
            ));
        }
        match lines.recv_timeout(left) {
            Ok(line) => {
                if let Some(result) = ready_url_from_line(&line) {
                    return result;
                }
                // Kept for the failure message: a server that refuses to start
                // prints why on the same stream, and that sentence is the whole
                // diagnosis.
                if seen.len() < 8 {
                    seen.push(line.trim().to_string());
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err(format!(
                    "the server exited before saying where it was serving{}",
                    if seen.is_empty() {
                        String::new()
                    } else {
                        format!(": {}", seen.join("; "))
                    }
                ))
            }
        }
    }
}

/// Read the URL from either credential handoff the server can emit.
///
/// `open <url>` is used on an interactive terminal; a piped stderr gets
/// `open-url-file <path>` so the bearer token never lands in a captured log.
pub fn ready_url_from_line(line: &str) -> Option<Result<String, String>> {
    if let Some(url) = line.strip_prefix(READY_PREFIX) {
        let url = url.trim();
        return Some(if url.is_empty() {
            Err("the server printed an empty URL".to_string())
        } else {
            Ok(url.to_string())
        });
    }
    let path = line.strip_prefix(READY_FILE_PREFIX)?.trim();
    if path.is_empty() {
        return Some(Err("the server printed an empty URL file path".to_string()));
    }
    Some(
        std::fs::read_to_string(path)
            .map(|url| url.trim().to_string())
            .map_err(|error| format!("could not read the server URL file {path}: {error}"))
            .and_then(|url| {
                if url.is_empty() {
                    Err(format!("the server URL file {path} is empty"))
                } else {
                    Ok(url)
                }
            }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    static NEXT_TEST: AtomicU32 = AtomicU32::new(0);

    fn scratch_dir(name: &str) -> PathBuf {
        let index = NEXT_TEST.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "h-agent-desktop-{name}-{}-{index}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create test scratch dir");
        dir
    }

    fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if condition() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[cfg(windows)]
    fn powershell(script: &str) -> Command {
        let mut command = Command::new("powershell.exe");
        command
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("H_AGENT_DESKTOP_TEST", "1");
        command
    }

    #[cfg(windows)]
    fn process_visible(pid: u32) -> bool {
        let output = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .expect("run tasklist");
        String::from_utf8_lossy(&output.stdout).contains(&pid.to_string())
    }

    #[test]
    fn ready_url_from_line_reads_direct_and_file_handoffs() {
        assert_eq!(
            ready_url_from_line("h-agent web: open http://127.0.0.1:9/?token=abc")
                .expect("direct handoff")
                .expect("url"),
            "http://127.0.0.1:9/?token=abc"
        );
        assert!(ready_url_from_line("h-agent web: open ")
            .expect("empty")
            .is_err());
        assert!(ready_url_from_line("unrelated").is_none());

        let dir = scratch_dir("url-file");
        let file = dir.join("url");
        std::fs::write(&file, "http://127.0.0.1:10/?token=file\n").expect("write url file");
        let line = format!("h-agent web: open-url-file {}", file.display());
        assert_eq!(
            ready_url_from_line(&line)
                .expect("file handoff")
                .expect("url"),
            "http://127.0.0.1:10/?token=file"
        );
    }

    #[cfg(windows)]
    #[test]
    fn startup_traffic_is_drained_and_stop_reaps_the_child() {
        let dir = scratch_dir("traffic");
        let marker = dir.join("marker.txt");
        let script = r#"
[Console]::Out.WriteLine(("o" * 20000));
[Console]::Error.WriteLine("h-agent web: open http://127.0.0.1:9/?token=secret");
for ($i = 0; $i -lt 800; $i++) {
  [Console]::Error.WriteLine("noise-" + $i + "-" + ("s" * 256));
}
[IO.File]::WriteAllText($env:H_AGENT_DESKTOP_MARKER, "done")
Start-Sleep -Seconds 30
"#;
        let mut command = powershell(script);
        command.env("H_AGENT_DESKTOP_MARKER", &marker);
        let SpawnedServer { child, lines } = spawn_with(command).expect("spawn fake server");
        let pid = child.id();
        let state = ServerProcess::default();
        // Registration happens before the handshake, exactly like main.rs.
        state.remember(child);

        let url = wait_for_url_within(&lines, Duration::from_secs(10)).expect("ready url");
        assert_eq!(url, "http://127.0.0.1:9/?token=secret");
        // Dropping the handshake receiver must not stop the stderr drain: the
        // fake server writes ~200 KiB afterwards and only then touches marker.
        drop(lines);
        assert!(
            wait_until(Duration::from_secs(15), || marker.is_file()),
            "fake server blocked on stderr/stdout after the readiness line"
        );
        assert!(
            process_visible(pid),
            "child should still be running before stop"
        );
        assert!(state.stop(), "first stop owns the child");
        assert!(!state.stop(), "second stop is a no-op");
        assert!(!process_visible(pid), "child {pid} was not reaped");
    }

    #[cfg(windows)]
    #[test]
    fn exit_before_ready_reports_stderr_and_reaps_the_child() {
        let script = r#"
[Console]::Error.WriteLine("no model configured: pass --model fake");
exit 7
"#;
        let SpawnedServer { child, lines } =
            spawn_with(powershell(script)).expect("spawn fake server");
        let pid = child.id();
        let state = ServerProcess::default();
        state.remember(child);

        let error = wait_for_url_within(&lines, Duration::from_secs(10))
            .expect_err("exited child cannot become ready");
        assert!(error.contains("no model configured"), "{error}");
        assert!(state.stop(), "dead child is still owned until reaped");
        assert!(!process_visible(pid), "child {pid} was not reaped");
    }

    #[cfg(windows)]
    #[test]
    fn stop_during_startup_kills_the_child_before_it_is_ready() {
        let SpawnedServer { child, lines } =
            spawn_with(powershell("Start-Sleep -Seconds 30")).expect("spawn sleeping fake server");
        let pid = child.id();
        let state = ServerProcess::default();
        state.remember(child);
        assert!(
            wait_until(Duration::from_secs(5), || process_visible(pid)),
            "child {pid} never appeared"
        );

        assert!(state.stop(), "stop takes ownership during startup");
        assert!(!state.stop(), "stop is idempotent");
        assert!(!process_visible(pid), "child {pid} survived startup stop");
        assert!(
            wait_for_url_within(&lines, Duration::from_secs(5)).is_err(),
            "a stopped child disconnects the handshake"
        );
    }
}
