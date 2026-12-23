//! Behaviour tests for the sandbox crate on the host that runs them.
//!
//! The mode matrix is asserted against the real platform. On this Windows host a
//! write-restricted token plus a Low integrity label makes `read-only` and
//! `workspace-write` enforceable for writes, and the job object adds the process
//! tree and memory caps on top. The measured job-object tests start the helper
//! binary so a grandchild is a real grandchild, not a mock.
//!
//! Every child here runs inside the sandbox, so a path it writes has to be a path
//! the sandbox may write: the markers live in the workspace, and the program
//! itself is copied into the workspace first, because the build directory is
//! outside the granted root.
//!
//! Each test gets its own scratch directory. Sharing one would make the profile
//! (named after the workspace) and the copied helper common property, and two tests
//! creating a profile or replacing an executable at the same moment is a race the
//! sandbox is not responsible for.

#[cfg(windows)]
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::time::{Duration, Instant};

#[cfg(windows)]
use h_agent_sandbox::available;
use h_agent_sandbox::{new, ErrorKind, Mode, Spec};

// Only the Windows job-object tests start a child process, so these helpers would
// be dead code when the test binary is cross-compiled to Linux or macOS.
#[cfg(windows)]
fn clear_scratch(path: &Path) {
    if !path.exists() {
        return;
    }
    if std::fs::remove_dir_all(path).is_ok() {
        return;
    }
    // Sandboxed children write Low-integrity files. A Medium-integrity test
    // process cannot delete them until their mandatory label is raised again.
    let _ = std::process::Command::new("icacls")
        .arg(path)
        .args(["/setintegritylevel", "Medium", "/T", "/C", "/Q"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    if std::fs::remove_dir_all(path).is_ok() {
        return;
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("scratch");
    let stale = path.with_file_name(format!("{name}.stale-{}-{stamp}", std::process::id()));
    std::fs::rename(path, &stale).expect("move aside stale scratch directory");
}

#[cfg(windows)]
fn scratch(name: &str) -> PathBuf {
    // No pid in the path on purpose. The package identity is derived from the
    // workspace path, so a stable path keeps the grants (and the profile) across
    // runs: a random one would pay the one-time ACL cost of its ancestors every
    // single run, which measured tens of seconds per directory.
    // `%TEMP%` carries hundreds of inherited AppContainer ACEs on this host,
    // and a Low restricted token cannot create files under it even with an
    // Everyone full-control ACE. `%LOCALAPPDATA%` does not carry that ACL.
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let path = base.join("agent-sandbox-it").join(name);
    clear_scratch(&path);
    std::fs::create_dir_all(&path).expect("create scratch directory");
    std::fs::canonicalize(path).expect("canonical scratch directory")
}

#[cfg(windows)]
fn spec_in(mode: Mode, workspace: &Path) -> Spec {
    let mut spec = Spec::new(mode);
    spec.workspace = workspace.display().to_string();
    // The wrapper must be a program whose first statement is `maybe_exec_helper`;
    // in production that is `h-agent`, and in these tests it is the helper child.
    spec.wrapper = Some(helper().to_string());
    spec
}

#[cfg(windows)]
fn helper() -> &'static str {
    env!("CARGO_BIN_EXE_h-agent-sandbox-helper")
}

/// The helper as the *sandbox* sees it: a copy inside the workspace, because the
/// build directory is outside the granted root and may not be writable.
#[cfg(windows)]
fn contained_helper(workspace: &Path) -> String {
    let source = Path::new(helper());
    let destination = workspace.join(source.file_name().expect("helper file name"));
    std::fs::copy(source, &destination).expect("copy the helper into the workspace");
    destination.display().to_string()
}

/// A marker path inside the workspace, which is the only place a contained child
/// may write.
#[cfg(windows)]
fn marker(workspace: &Path, name: &str) -> PathBuf {
    let path = workspace.join(format!("marker-{name}.txt"));
    let _ = std::fs::remove_file(&path);
    path
}

#[cfg(windows)]
fn wait_for(path: &Path, timeout: Duration) -> bool {
    // Wait for a non-empty marker, not merely an existing file. The helper creates
    // the file before it connects and writes the verdict after, so under parallel
    // load an empty file can exist for a moment; treating that as "ready" would read
    // a blank verdict and report a false failure. The assertion still requires the
    // real outcome, so this only removes the race, it does not weaken the check.
    let start = Instant::now();
    while start.elapsed() < timeout {
        if let Ok(text) = std::fs::read_to_string(path) {
            if !text.trim().is_empty() {
                return true;
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    false
}

#[test]
fn full_access_installs_the_noop_enforcer() {
    let enforcer = new(Spec::new(Mode::FullAccess), None).expect("full access is always available");
    assert_eq!(enforcer.name(), "none");
    let support = enforcer.support();
    assert!(!support.enforced);
    assert!(!support.filesystem);
    assert!(enforcer.close().is_ok());
}

#[test]
fn invalid_spec_is_an_invalid_error() {
    let mut spec = Spec::new(Mode::ReadOnly);
    spec.workspace = "not-absolute".to_string();
    let error = new(spec, None).err().expect("invalid spec must fail");
    assert_eq!(error.kind(), ErrorKind::Invalid);
}

#[cfg(windows)]
#[test]
fn windows_mode_matrix_on_this_host() {
    // The claim and the mechanism must agree. AppContainer is preferred when
    // available; the restricted token is the fallback. A host with neither has
    // to say filesystem=false rather than claim a boundary.
    let support = available();
    let backend =
        h_agent_sandbox::appcontainer_available() || h_agent_sandbox::windows_acl_available();
    assert_eq!(
        support.filesystem, backend,
        "filesystem containment must be claimed exactly when a container or restricted token can be built"
    );
    assert!(support.process_tree, "job objects always contain the tree");
    assert!(
        h_agent_sandbox::appcontainer_available() == support.network,
        "network containment must be claimed exactly when AppContainer is available"
    );

    let workspace = scratch("matrix");
    if !support.filesystem {
        let error = new(spec_in(Mode::ReadOnly, &workspace), None)
            .err()
            .expect("read-only must be refused without a container");
        assert_eq!(error.kind(), ErrorKind::Refused);
        assert!(error.message().contains("filesystem"));
        let enforcer = new(spec_in(Mode::WorkspaceWrite, &workspace), None)
            .expect("partial enforcement is accepted");
        assert!(!enforcer.support().filesystem);
        assert!(enforcer.support().detail.contains("NOT confined"));
        let _ = enforcer.close();
        return;
    }

    let enforcer = new(spec_in(Mode::WorkspaceWrite, &workspace), None)
        .expect("workspace-write is enforcible");
    let installed = enforcer.support();
    assert!(installed.enforced);
    assert!(installed.filesystem);
    assert!(installed.process_tree);
    if h_agent_sandbox::appcontainer_available() {
        assert!(installed.network);
        assert!(installed.detail.contains("AppContainer"));
        assert_eq!(enforcer.enforcement(), h_agent_sandbox::Enforcement::Full);
    } else {
        assert!(!installed.network);
        assert!(installed.detail.contains("NOT confined"));
        assert_eq!(
            enforcer.enforcement(),
            h_agent_sandbox::Enforcement::Partial
        );
    }
    assert!(enforcer.close().is_ok());

    let read_only =
        new(spec_in(Mode::ReadOnly, &workspace), None).expect("read-only is enforcible");
    assert!(read_only.support().filesystem);
    assert!(read_only.close().is_ok());
}

#[cfg(windows)]
#[test]
fn windows_job_starts_suspended_and_resumes_after_adoption() {
    let workspace = scratch("resume");
    let marker = marker(&workspace, "resume");

    let enforcer = new(spec_in(Mode::WorkspaceWrite, &workspace), None).expect("install");
    let mut command = std::process::Command::new(contained_helper(&workspace));
    command.args(["emit", marker.to_str().expect("marker path")]);
    enforcer.apply(&mut command).expect("apply");
    let mut child = command.spawn().expect("spawn suspended child");

    std::thread::sleep(Duration::from_millis(800));
    assert!(
        !marker.exists(),
        "the child executed before AfterStart; CREATE_SUSPENDED was lost"
    );

    enforcer.after_start(child.id()).expect("adopt");
    assert!(
        wait_for(&marker, Duration::from_secs(5)),
        "the child never resumed after job adoption"
    );

    let _ = enforcer.close();
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(windows)]
#[test]
fn windows_job_close_kills_grandchildren() {
    let workspace = scratch("grandchildren");
    let parent_marker = marker(&workspace, "parent");
    let grandchild_marker = marker(&workspace, "grandchild");

    let enforcer = new(spec_in(Mode::WorkspaceWrite, &workspace), None).expect("install");
    let mut command = std::process::Command::new(contained_helper(&workspace));
    command.args([
        "spawn",
        parent_marker.to_str().expect("parent marker"),
        grandchild_marker.to_str().expect("grandchild marker"),
    ]);
    enforcer.apply(&mut command).expect("apply");
    let mut child = command.spawn().expect("spawn");
    enforcer.after_start(child.id()).expect("adopt");

    let spawned = PathBuf::from(format!("{}.grandchild", parent_marker.display()));
    assert!(
        wait_for(&spawned, Duration::from_secs(5)),
        "the helper never reported its grandchild"
    );

    enforcer.close().expect("close job");
    std::thread::sleep(Duration::from_millis(2500));
    assert!(
        !grandchild_marker.exists(),
        "the grandchild outlived the job; process-tree containment is broken"
    );
    let _ = child.wait();
}

#[cfg(windows)]
#[test]
fn windows_job_caps_active_processes() {
    let workspace = scratch("active-processes");
    let marker = marker(&workspace, "count");

    let enforcer = new(spec_in(Mode::WorkspaceWrite, &workspace), None).expect("install");
    let mut command = std::process::Command::new(contained_helper(&workspace));
    command.args(["spawn-many", "80", marker.to_str().expect("marker path")]);
    enforcer.apply(&mut command).expect("apply");
    let mut child = command.spawn().expect("spawn");
    enforcer.after_start(child.id()).expect("adopt");

    assert!(
        wait_for(&marker, Duration::from_secs(30)),
        "the helper never finished spawning"
    );
    let spawned: usize = std::fs::read_to_string(&marker)
        .expect("read marker")
        .trim()
        .parse()
        .expect("parse count");
    assert!(
        spawned < 80,
        "the job's 64-process cap did not reject any of 80 spawns (spawned {spawned})"
    );

    let _ = enforcer.close();
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(windows)]
#[test]
fn windows_job_caps_process_memory() {
    let workspace = scratch("memory");
    let enforcer = new(spec_in(Mode::WorkspaceWrite, &workspace), None).expect("install");
    let mut command = std::process::Command::new(contained_helper(&workspace));
    command.args(["allocate", "1536"]);
    enforcer.apply(&mut command).expect("apply");
    let mut child = command.spawn().expect("spawn");
    enforcer.after_start(child.id()).expect("adopt");

    let start = Instant::now();
    let status = loop {
        match child.try_wait().expect("wait") {
            Some(status) => break status,
            None if start.elapsed() > Duration::from_secs(60) => {
                let _ = child.kill();
                panic!("a 1.5 GiB allocation under a 1 GiB per-process cap did not terminate");
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    assert!(
        !status.success(),
        "a 1.5 GiB allocation succeeded under a 1 GiB job-object memory cap"
    );
    let _ = enforcer.close();
}

#[cfg(windows)]
#[test]
fn windows_abort_apply_releases_the_queued_job() {
    let workspace = scratch("abort");
    let enforcer = new(spec_in(Mode::WorkspaceWrite, &workspace), None).expect("install");

    let mut abandoned = std::process::Command::new(contained_helper(&workspace));
    abandoned.args(["sleep", "60000"]);
    enforcer.apply(&mut abandoned).expect("apply first");
    enforcer.abort_apply();

    let marker = marker(&workspace, "abort");
    let mut command = std::process::Command::new(contained_helper(&workspace));
    command.args(["emit", marker.to_str().expect("marker path")]);
    enforcer.apply(&mut command).expect("apply after abort");
    let mut child = command.spawn().expect("spawn");
    enforcer.after_start(child.id()).expect("adopt");
    assert!(
        wait_for(&marker, Duration::from_secs(5)),
        "the run after AbortApply adopted the stale job or never resumed"
    );

    let _ = enforcer.close();
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(windows)]
#[test]
fn windows_reads_are_confined_by_default() {
    if !h_agent_sandbox::appcontainer_available() {
        return;
    }
    // AppContainer starts with no read grant outside the workspace and the
    // named read set. A file outside both must be denied; the old restricted
    // token left every read open, which is exactly the boundary this test now
    // pins down.
    let workspace = scratch("reads");
    let outside = scratch("reads-outside");
    let denied_path = outside.join("allowed.txt");
    std::fs::write(&denied_path, "outside-contents").expect("write outside file");

    let enforcer = new(spec_in(Mode::WorkspaceWrite, &workspace), None).expect("install");
    let marker = marker(&workspace, "read-outside");
    let mut command = std::process::Command::new(contained_helper(&workspace));
    command.args([
        "read",
        denied_path.to_str().expect("read path"),
        marker.to_str().expect("marker path"),
    ]);
    enforcer.apply(&mut command).expect("apply");
    let mut child = command.spawn().expect("spawn");
    enforcer.after_start(child.id()).expect("adopt");
    assert!(
        wait_for(&marker, Duration::from_secs(20)),
        "the contained child never reported a read result"
    );
    let outcome = std::fs::read_to_string(&marker).expect("read marker");
    assert!(
        outcome.starts_with("denied:"),
        "a read outside the workspace and the named read set must be denied: {outcome}"
    );
    let _ = enforcer.close();
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(windows)]
#[test]
fn windows_extra_read_grants_are_readable() {
    if !h_agent_sandbox::appcontainer_available() {
        return;
    }
    // The read set is a real grant, not a no-op: a path named in `extra_read`
    // must become readable even though it sits outside the workspace.
    let workspace = scratch("reads-granted");
    let outside = scratch("reads-granted-outside");
    let allowed = outside.join("allowed.txt");
    std::fs::write(&allowed, "outside-contents").expect("write outside file");

    let mut spec = spec_in(Mode::WorkspaceWrite, &workspace);
    spec.extra_read = vec![outside.display().to_string()];
    let enforcer = new(spec, None).expect("install");
    let marker = marker(&workspace, "read-granted");
    let mut command = std::process::Command::new(contained_helper(&workspace));
    command.args([
        "read",
        allowed.to_str().expect("read path"),
        marker.to_str().expect("marker path"),
    ]);
    enforcer.apply(&mut command).expect("apply");
    let mut child = command.spawn().expect("spawn");
    enforcer.after_start(child.id()).expect("adopt");
    assert!(
        wait_for(&marker, Duration::from_secs(20)),
        "the contained child never reported a granted read result"
    );
    let outcome = std::fs::read_to_string(&marker).expect("read marker");
    assert!(
        outcome.starts_with("read: outside-contents"),
        "a path in extra_read must be readable: {outcome}"
    );
    let _ = enforcer.close();
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(windows)]
#[test]
fn windows_writes_outside_the_workspace_are_denied() {
    let workspace = scratch("write-denied");
    let outside = scratch("write-denied-outside");
    let denied = outside.join("should-not-exist.txt");
    let allowed = marker(&workspace, "write-inside");

    let run = |path: &Path| -> bool {
        let enforcer = new(spec_in(Mode::WorkspaceWrite, &workspace), None).expect("install");
        let mut command = std::process::Command::new(contained_helper(&workspace));
        command.args(["write", path.to_str().expect("write path")]);
        enforcer.apply(&mut command).expect("apply");
        let mut child = command.spawn().expect("spawn");
        enforcer.after_start(child.id()).expect("adopt");
        let status = child.wait().expect("wait");
        let _ = enforcer.close();
        status.success()
    };

    assert!(
        !run(&denied),
        "a write outside the workspace succeeded: {}",
        denied.display()
    );
    assert!(!denied.exists(), "the denied write created a file anyway");
    assert!(
        run(&allowed),
        "a write inside the workspace was denied: {}",
        allowed.display()
    );
}

#[cfg(windows)]
#[test]
fn windows_existing_files_are_writable() {
    // Files that existed before the sandbox was installed must become writable.
    // The root grant is inheritable, but Windows does not propagate the Low label
    // through a second security-descriptor call, so the backend labels the
    // existing tree explicitly when it had to add the user's FullControl ACE.
    let workspace = scratch("existing");
    let flat = workspace.join("existing.txt");
    let nested_dir = workspace.join("nested").join("deep");
    std::fs::create_dir_all(&nested_dir).expect("create nested directory");
    let nested = nested_dir.join("nested.txt");
    std::fs::write(&flat, "before").expect("create existing file");
    std::fs::write(&nested, "nested-before").expect("create nested file");

    let run = |path: &Path| -> bool {
        let enforcer = new(spec_in(Mode::WorkspaceWrite, &workspace), None).expect("install");
        let mut command = std::process::Command::new(contained_helper(&workspace));
        command.args(["write", path.to_str().expect("write path")]);
        enforcer.apply(&mut command).expect("apply");
        let mut child = command.spawn().expect("spawn");
        enforcer.after_start(child.id()).expect("adopt");
        let status = child.wait().expect("wait");
        let _ = enforcer.close();
        status.success()
    };

    assert!(run(&flat), "an existing top-level file stayed read-only");
    assert_eq!(
        std::fs::read_to_string(&flat).expect("read flat"),
        "written"
    );
    assert!(run(&nested), "an existing nested file stayed read-only");
    assert_eq!(
        std::fs::read_to_string(&nested).expect("read nested"),
        "written"
    );
}

#[cfg(windows)]
#[test]
fn windows_net_allowlist_is_not_silently_widened() {
    // Windows has no host-level allowlist. Rather than attach the all-or-nothing
    // `internetClient` capability and call it an allowlist, the enforcer must
    // fall back to the write-only backend and say that network stayed open.
    if !h_agent_sandbox::appcontainer_available() {
        return;
    }
    let workspace = scratch("net-allowlist");
    let mut spec = spec_in(Mode::WorkspaceWrite, &workspace);
    spec.allow_net = true;
    spec.net_allowlist = vec!["api.example.com".to_string()];
    let enforcer = new(spec, None).expect("install");
    let support = enforcer.support();
    assert!(support.filesystem);
    assert!(!support.network);
    assert!(
        support.detail.contains("host allowlist") && support.detail.contains("NOT confined"),
        "the fallback must explain the host allowlist: {}",
        support.detail
    );
    assert_eq!(
        enforcer.enforcement(),
        h_agent_sandbox::Enforcement::Partial
    );
    assert!(enforcer.close().is_ok());
}

#[cfg(windows)]
#[test]
fn windows_network_is_denied_without_allow_net() {
    // AppContainer has no outbound socket capability unless `allow_net` adds
    // `internetClient`. A process that can otherwise start must still fail to
    // connect; that is the network half of the Windows boundary.
    if !h_agent_sandbox::appcontainer_available() {
        return;
    }
    let workspace = scratch("net-deny");
    let marker = marker(&workspace, "net-deny");
    let enforcer = new(spec_in(Mode::WorkspaceWrite, &workspace), None).expect("install");
    let mut command = std::process::Command::new(contained_helper(&workspace));
    command.args([
        "connect",
        "8.8.8.8:53",
        marker.to_str().expect("marker path"),
    ]);
    enforcer.apply(&mut command).expect("apply");
    let mut child = command.spawn().expect("spawn");
    enforcer.after_start(child.id()).expect("adopt");
    assert!(
        wait_for(&marker, Duration::from_secs(10)),
        "the contained child never reported a network result"
    );
    let outcome = std::fs::read_to_string(&marker).expect("read marker");
    assert!(
        outcome.starts_with("refused:"),
        "an AppContainer without internetClient must not connect: {outcome}"
    );
    let _ = enforcer.close();
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(windows)]
#[test]
fn windows_temp_is_private_and_writable() {
    // The child's TMP/TEMP point at a private directory, never the ambient
    // `%TEMP%`. AppContainer uses its package's own `AC\Temp`; the restricted-token
    // fallback rewrites both variables to an env scratch directory.
    let workspace = scratch("temp");
    let marker = marker(&workspace, "temp");

    let mut spec = spec_in(Mode::WorkspaceWrite, &workspace);
    spec.extra_write = vec![std::env::temp_dir().display().to_string()];
    let enforcer = new(spec, None).expect("install");
    let mut command = std::process::Command::new(contained_helper(&workspace));
    command.args(["temp", marker.to_str().expect("marker path")]);
    enforcer.apply(&mut command).expect("apply");
    let mut child = command.spawn().expect("spawn");
    enforcer.after_start(child.id()).expect("adopt");
    assert!(
        wait_for(&marker, Duration::from_secs(20)),
        "the contained child never reported a temp result"
    );
    let outcome = std::fs::read_to_string(&marker).expect("read marker");
    assert!(
        outcome.contains("h-agent-scratch") || outcome.contains(r"Packages\h-agent.sandbox"),
        "the child did not get a private TEMP: {outcome}"
    );
    assert!(
        outcome.starts_with("wrote:"),
        "the child could not write its private TEMP: {outcome}"
    );
    let _ = enforcer.close();
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(windows)]
#[test]
fn windows_apply_after_close_is_refused() {
    let workspace = scratch("closed");
    let enforcer = new(spec_in(Mode::WorkspaceWrite, &workspace), None).expect("install");
    enforcer.close().expect("close");
    let mut command = std::process::Command::new(contained_helper(&workspace));
    command.args(["sleep", "1000"]);
    let error = enforcer.apply(&mut command).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Conflict);
}
