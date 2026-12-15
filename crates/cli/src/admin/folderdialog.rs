//! The native folder chooser behind `POST /api/workspaces/pick`.
//!
//! A browser may open a file picker, but it cannot tell this side where the
//! user went: the File System Access API returns a handle whose `name` is a
//! single component, and `webkitdirectory` returns file entries with
//! `webkitRelativePath` only. The web app therefore asks *this* process, which
//! runs on the same desktop, to put the platform's own chooser on screen.
//!
//! Each platform is one command, and each is treated the same way:
//!
//! * Windows — `powershell.exe` in STA mode with a `FolderBrowserDialog` owned
//!   by an invisible topmost form, so the dialog cannot end up behind the
//!   browser window that opened it.
//! * macOS — `osascript` running `choose folder`, cancelled by its own `-128`.
//! * Linux — `zenity --file-selection --directory`, cancelled by exit code 1.
//!
//! The answer is checked here, not trusted: a pick that is not an existing
//! directory is reported as `failed`, because a workspace that does not exist
//! would only fail again at `POST /api/sessions`.
//!
//! One dialog at a time. A second request joins nothing and waits for nothing:
//! it is refused with 409, because two native modal loops stacked on one
//! screen cannot both be answered.

use std::collections::HashMap;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use haijiawe_server::folder_route::{Admin, PickRequest, PickStart, PickStatus};
use haijiawe_server::providers_route::AdminError;

/// Long enough for someone to browse a slow network drive and still short
/// enough that a forgotten dialog does not hold a job forever.
const MAX_WAIT: Duration = Duration::from_secs(600);

/// The number in a temp script's name. Two dialogs cannot overlap, but two
/// processes can, and a leftover file from a crash must not be reused.
#[cfg(target_os = "windows")]
static SCRIPT_SEQ: AtomicU64 = AtomicU64::new(0);

/// Whether this process can even try. Asked before a job is created so the
/// panel can say "type the path instead" rather than opening a job that can
/// only fail.
pub fn supported() -> bool {
    #[cfg(target_os = "windows")]
    {
        true
    }
    #[cfg(target_os = "macos")]
    {
        true
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // A machine without a display has no dialog to show; `zenity` also
        // needs a GTK display even when installed.
        std::env::var_os("DISPLAY").is_some() && which("zenity")
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", unix)))]
    {
        false
    }
}

#[derive(Default)]
pub struct FolderDialog {
    jobs: Mutex<HashMap<String, Arc<Mutex<PickStatus>>>>,
    next: AtomicU64,
}

impl FolderDialog {
    /// The bookkeeping half of a pick, with the dialog injected. Tests use it
    /// to walk `waiting → done/cancelled/failed` without a desktop.
    fn begin_with(
        &self,
        start: String,
        pick: impl FnOnce(&str) -> Result<Option<String>, String> + Send + 'static,
    ) -> Result<PickStart, AdminError> {
        let id = format!(
            "{}-{}",
            std::process::id(),
            self.next.fetch_add(1, Ordering::Relaxed)
        );
        let status = Arc::new(Mutex::new(PickStatus {
            id: id.clone(),
            state: "waiting".to_string(),
            path: String::new(),
            message: "正在等待系统文件夹对话框".to_string(),
        }));
        {
            let mut jobs = self
                .jobs
                .lock()
                .map_err(|_| AdminError::internal("the folder pick job lock is poisoned"))?;
            if jobs
                .values()
                .any(|job| job.lock().map(|state| !state.finished()).unwrap_or(false))
            {
                return Err(AdminError::conflict(
                    "已经有一个文件夹对话框在等待选择；先把它关闭再打开新的".to_string(),
                ));
            }
            jobs.insert(id.clone(), Arc::clone(&status));
        }

        std::thread::spawn(move || {
            let answer = pick(start.as_str());
            let (state, path, message) = match answer {
                Ok(Some(path)) if Path::new(&path).is_dir() => {
                    ("done".to_string(), path.clone(), "已选择文件夹".to_string())
                }
                Ok(Some(path)) => (
                    "failed".to_string(),
                    String::new(),
                    format!("{path} 不是一个可用的文件夹"),
                ),
                Ok(None) => (
                    "cancelled".to_string(),
                    String::new(),
                    "已取消选择".to_string(),
                ),
                Err(message) => ("failed".to_string(), String::new(), message),
            };
            if let Ok(mut current) = status.lock() {
                current.state = state;
                current.path = path;
                current.message = message;
            }
        });

        Ok(PickStart {
            id,
            state: "waiting".to_string(),
        })
    }
}

impl Admin for FolderDialog {
    fn begin_pick(&self, request: PickRequest) -> Result<PickStart, AdminError> {
        if !supported() {
            return Err(AdminError::unavailable(
                "这个进程所在的系统没有可用的文件夹对话框；请直接输入路径".to_string(),
            ));
        }
        self.begin_with(request.start, native)
    }

    fn pick_status(&self, id: &str) -> Result<PickStatus, AdminError> {
        let jobs = self
            .jobs
            .lock()
            .map_err(|_| AdminError::internal("the folder pick job lock is poisoned"))?;
        let job = jobs
            .get(id)
            .ok_or_else(|| AdminError::not_found("no such folder pick".to_string()))?;
        job.lock()
            .map(|status| status.clone())
            .map_err(|_| AdminError::internal("the folder pick status lock is poisoned"))
    }
}

/// One native chooser. `Ok(None)` means the user closed it without choosing;
/// `Err` carries the platform's own complaint.
fn native(start: &str) -> Result<Option<String>, String> {
    #[cfg(target_os = "windows")]
    {
        windows_pick(start)
    }
    #[cfg(target_os = "macos")]
    {
        macos_pick(start)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        zenity_pick(start)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", unix)))]
    {
        let _ = start;
        Err("这个系统还没有实现文件夹对话框".to_string())
    }
}

/// Waits for one child, but not forever: a dialog left open on another desktop
/// is killed at [`MAX_WAIT`] instead of keeping a job in `waiting` for the rest
/// of the process's life.
fn await_child(mut child: Child) -> Result<(String, String), String> {
    let deadline = Instant::now() + MAX_WAIT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("文件夹对话框超时未关闭".to_string());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(80)),
            Err(error) => return Err(format!("等待文件夹对话框失败：{error}")),
        }
    }
    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stdout.take() {
        use std::io::Read;
        let _ = pipe.read_to_string(&mut stdout);
    }
    if let Some(mut pipe) = child.stderr.take() {
        use std::io::Read;
        let _ = pipe.read_to_string(&mut stderr);
    }
    Ok((stdout.trim().to_string(), stderr.trim().to_string()))
}

#[cfg(target_os = "windows")]
fn windows_pick(start: &str) -> Result<Option<String>, String> {
    // A script file instead of `-Command`: the body has braces, quotes and
    // `$` in it, and one more shell-quoting layer is one more way to get it
    // wrong. The file is removed after the run, whatever the answer.
    const SCRIPT: &str = r#"$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$start = $env:AE_FOLDER_START
$dialog = New-Object System.Windows.Forms.FolderBrowserDialog
$dialog.Description = '选择作为工作区的文件夹'
$dialog.ShowNewFolderButton = $true
if ($start -and (Test-Path -LiteralPath $start -PathType Container)) {
  $dialog.SelectedPath = $start
}
$owner = New-Object System.Windows.Forms.Form
$owner.Text = '选择工作区'
$owner.TopMost = $true
$owner.ShowInTaskbar = $false
$owner.FormBorderStyle = 'None'
$owner.StartPosition = 'Manual'
$owner.Size = New-Object System.Drawing.Size(1, 1)
$owner.Location = New-Object System.Drawing.Point(-32000, -32000)
$owner.Show()
[System.Windows.Forms.Application]::DoEvents()
try {
  $answer = $dialog.ShowDialog($owner)
} finally {
  $owner.Close()
}
if ($answer -eq [System.Windows.Forms.DialogResult]::OK) {
  [Console]::Out.WriteLine($dialog.SelectedPath)
}
"#;

    let script = std::env::temp_dir().join(format!(
        "ae-folder-pick-{}-{}.ps1",
        std::process::id(),
        SCRIPT_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&script, SCRIPT).map_err(|error| format!("写入对话框脚本失败：{error}"))?;
    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-STA",
            "-WindowStyle",
            "Hidden",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(&script)
        .env("AE_FOLDER_START", start)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let picked = match output {
        Ok(child) => await_child(child),
        Err(error) => Err(format!("无法启动 powershell.exe：{error}")),
    };
    let _ = std::fs::remove_file(&script);
    let (stdout, stderr) = picked?;
    if stdout.is_empty() {
        if stderr.is_empty() {
            Ok(None)
        } else {
            // PowerShell writes a banner per line; the first one is the actual
            // complaint and the rest is where it happened.
            Err(stderr.lines().next().unwrap_or_default().to_string())
        }
    } else {
        // A path is one line; anything else means the script printed an error
        // banner this code has no business decoding.
        Ok(stdout.lines().last().map(|line| line.trim().to_string()))
    }
}

#[cfg(target_os = "macos")]
fn macos_pick(start: &str) -> Result<Option<String>, String> {
    const SCRIPT: &[&str] = &[
        "set startPath to system attribute \"AE_FOLDER_START\"",
        "set startFolder to POSIX file \"/\"",
        "if startPath is not \"\" then",
        "  try",
        "    set startFolder to POSIX file startPath",
        "  end try",
        "end if",
        "try",
        "  set chosen to choose folder with prompt \"选择工作区文件夹\" default location startFolder",
        "  return POSIX path of chosen",
        "on error number -128",
        "  return \"\"",
        "end try",
    ];
    let mut command = Command::new("osascript");
    for line in SCRIPT {
        command.args(["-e", line]);
    }
    let child = command
        .env("AE_FOLDER_START", start)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("无法启动 osascript：{error}"))?;
    let (stdout, stderr) = await_child(child)?;
    if stdout.is_empty() {
        if stderr.is_empty() {
            Ok(None)
        } else {
            Err(stderr)
        }
    } else {
        Ok(Some(stdout.trim().trim_end_matches('/').to_string()))
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn zenity_pick(start: &str) -> Result<Option<String>, String> {
    let mut command = Command::new("zenity");
    command.args([
        "--file-selection",
        "--directory",
        "--title=选择工作区文件夹",
    ]);
    if !start.is_empty() && Path::new(start).is_dir() {
        command.arg(format!("--filename={start}/"));
    }
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("无法启动 zenity：{error}"))?;
    let (stdout, stderr) = await_child(child)?;
    // zenity exits 1 when the user cancels; `await_child` does not keep the
    // code, so an empty answer is read as a cancel and a non-empty stderr as a
    // complaint from the toolkit.
    if stdout.is_empty() {
        if stderr.is_empty() {
            Ok(None)
        } else {
            Err(stderr)
        }
    } else {
        Ok(Some(stdout.trim().to_string()))
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn which(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(dialog: &FolderDialog, id: &str) -> PickStatus {
        dialog.pick_status(id).expect("the job is there")
    }

    fn wait_until_finished(dialog: &FolderDialog, id: &str) -> PickStatus {
        for _ in 0..400 {
            let current = status(dialog, id);
            if current.finished() {
                return current;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("the job never finished");
    }

    #[test]
    fn starts_waiting_and_settles_on_a_real_directory() {
        let dir = std::env::temp_dir();
        let dialog = FolderDialog::default();
        let picked = dir.to_string_lossy().to_string();
        let start = dialog
            .begin_with(String::new(), move |_| Ok(Some(picked)))
            .expect("a job starts");
        assert_eq!(start.state, "waiting");
        let done = wait_until_finished(&dialog, &start.id);
        assert_eq!(done.state, "done");
        assert_eq!(done.path, dir.to_string_lossy());
    }

    #[test]
    fn cancel_is_a_state_not_an_error() {
        let dialog = FolderDialog::default();
        let start = dialog
            .begin_with(String::new(), |_| Ok(None))
            .expect("a job starts");
        let done = wait_until_finished(&dialog, &start.id);
        assert_eq!(done.state, "cancelled");
        assert!(done.path.is_empty());
    }

    #[test]
    fn a_path_that_is_not_a_directory_is_a_failure() {
        let dialog = FolderDialog::default();
        let start = dialog
            .begin_with(String::new(), |_| {
                Ok(Some("C:/definitely/not/here".to_string()))
            })
            .expect("a job starts");
        let done = wait_until_finished(&dialog, &start.id);
        assert_eq!(done.state, "failed");
        assert!(done.path.is_empty());
        assert!(done.message.contains("不是一个可用的文件夹"));
    }

    #[test]
    fn a_platform_complaint_is_kept_as_the_message() {
        let dialog = FolderDialog::default();
        let start = dialog
            .begin_with(String::new(), |_| Err("no display".to_string()))
            .expect("a job starts");
        let done = wait_until_finished(&dialog, &start.id);
        assert_eq!(done.state, "failed");
        assert_eq!(done.message, "no display");
    }

    #[test]
    fn one_dialog_at_a_time() {
        let dialog = FolderDialog::default();
        // Held open until this test lets it go.
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let held = Arc::clone(&gate);
        dialog
            .begin_with(String::new(), move |_| {
                let (lock, cvar) = &*held;
                let mut open = lock.lock().expect("the gate is not poisoned");
                while !*open {
                    open = cvar.wait(open).expect("the gate is not poisoned");
                }
                Ok(None)
            })
            .expect("the first job starts");
        let second = dialog.begin_with(String::new(), |_| Ok(None));
        match second {
            Err(error) => {
                assert_eq!(
                    error.kind,
                    haijiawe_server::providers_route::AdminErrorKind::Conflict
                )
            }
            Ok(_) => panic!("a second dialog was allowed while one was open"),
        }
        let (lock, cvar) = &*gate;
        *lock.lock().expect("the gate is not poisoned") = true;
        cvar.notify_all();
    }

    #[test]
    fn unknown_job_is_not_found() {
        let dialog = FolderDialog::default();
        let error = dialog.pick_status("nope").expect_err("no such job");
        assert_eq!(
            error.kind,
            haijiawe_server::providers_route::AdminErrorKind::NotFound
        );
    }
}
