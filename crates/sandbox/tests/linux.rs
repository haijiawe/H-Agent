//! Linux sandbox tests that exercise the bwrap/Landlock runner chain against
//! the running kernel.
//!
//! These are the Linux counterpart of the Windows AppContainer tests in
//! `sandbox_test.rs`. They start the helper binary as the child, let the runner
//! apply its policy, and then observe what that child can actually do. A policy
//! that only compiles proves nothing: the kernel either installed the policy or
//! it did not, and only the child can report which.
//!
//! A kernel without either runner is not a failure. `available()` says so, and
//! the mode matrix then asserts that the crate refuses a mode it cannot enforce
//! instead of quietly running unrestricted.

#![cfg(target_os = "linux")]

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use haijiawe_sandbox::{available, new, Enforcement, ErrorKind, Mode, Spec};

fn scratch(name: &str) -> PathBuf {
    scratch_at(std::env::temp_dir(), name)
}

/// A path outside both the workspace and the `/tmp` grant that the DSH-style
/// Landlock fallback deliberately allows. `/var/tmp` is writable by the test
/// user but is not part of either sandbox profile.
fn scratch_outside(name: &str) -> PathBuf {
    scratch_at(Path::new("/var/tmp"), name)
}

fn scratch_at(base: impl AsRef<Path>, name: &str) -> PathBuf {
    let path = base.as_ref().join("haijiawe-sandbox-linux-it").join(name);
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("create scratch directory");
    std::fs::canonicalize(path).expect("canonical scratch directory")
}

fn helper() -> &'static str {
    env!("CARGO_BIN_EXE_haijiawe-sandbox-helper")
}

fn spec_in(mode: Mode, workspace: &Path) -> Spec {
    let mut spec = Spec::new(mode);
    spec.workspace = workspace.display().to_string();
    // The wrapper must be a program whose first statement is `maybe_exec_helper`;
    // in production that is `haijiawe`, and here it is the helper child. The test
    // binary itself would answer its own argument parser instead.
    spec.wrapper = Some(helper().to_string());
    spec
}

fn run(
    mode: Mode,
    workspace: &Path,
    extra_write: &[&Path],
    allow_net: bool,
    args: &[&str],
) -> Output {
    let mut spec = spec_in(mode, workspace);
    spec.allow_net = allow_net;
    spec.extra_write = extra_write
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    let enforcer =
        new(spec, None).expect("the Linux runner chain must install on a supported host");
    let mut command = Command::new(helper());
    command.args(args);
    enforcer.apply(&mut command).expect("apply the wrapper");
    let output = command.output().expect("run the helper");
    enforcer.close().expect("close the enforcer");
    output
}

#[test]
fn the_mode_matrix_matches_what_the_kernel_can_do() {
    let support = available();
    let workspace = scratch("matrix");
    if support.filesystem {
        assert!(
            new(spec_in(Mode::ReadOnly, &workspace), None).is_ok(),
            "read-only must be enforceable when landlock reports filesystem support"
        );
        let enforcer =
            new(spec_in(Mode::WorkspaceWrite, &workspace), None).expect("workspace-write");
        assert!(enforcer.support().enforced);
        assert!(enforcer.support().filesystem);
        assert!(
            !enforcer.support().detail.contains("unverified"),
            "the Linux enforcer is exercised by this file now, so it must not call itself unverified"
        );
    } else {
        let error = new(spec_in(Mode::ReadOnly, &workspace), None)
            .err()
            .expect("read-only must be refused without landlock");
        assert_eq!(error.kind(), ErrorKind::Refused);
        assert!(error.message().contains("landlock"));
        assert!(
            new(spec_in(Mode::WorkspaceWrite, &workspace), None).is_err(),
            "workspace-write has no real dimension to enforce here and must be refused"
        );
    }
}

#[test]
fn workspace_write_can_write_inside_and_not_outside() {
    if !available().filesystem {
        return;
    }
    let workspace = scratch("write-scope");
    let outside = scratch_outside("write-scope-outside");
    let inside = workspace.join("inside.txt");
    let outside_file = outside.join("outside.txt");

    let output = run(
        Mode::WorkspaceWrite,
        &workspace,
        &[],
        false,
        &["write", inside.to_str().expect("utf-8 path")],
    );
    assert!(
        output.status.success(),
        "a write inside the workspace must succeed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(&inside).expect("read back"),
        "written"
    );

    let output = run(
        Mode::WorkspaceWrite,
        &workspace,
        &[],
        false,
        &["write", outside_file.to_str().expect("utf-8 path")],
    );
    assert!(
        !output.status.success(),
        "a write outside the workspace must be refused by the kernel"
    );
    assert!(
        !outside_file.exists(),
        "the refused write must not leave a file behind"
    );
}

#[test]
fn read_only_refuses_a_write_inside_the_workspace() {
    if !available().filesystem {
        return;
    }
    let workspace = scratch("read-only");
    let inside = workspace.join("inside.txt");
    let output = run(
        Mode::ReadOnly,
        &workspace,
        &[],
        false,
        &["write", inside.to_str().expect("utf-8 path")],
    );
    assert!(
        !output.status.success(),
        "read-only must refuse every write, including one inside the workspace"
    );
    assert!(!inside.exists());
}

#[test]
fn allowlist_refuses_a_direct_connect_that_bypasses_the_proxy() {
    if !available().filesystem {
        return;
    }
    let workspace = scratch("network-allowlist");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a listener");
    let address = listener.local_addr().expect("listener address");
    let marker = workspace.join("connect-outcome.txt");
    let mut spec = spec_in(Mode::WorkspaceWrite, &workspace);
    spec.allow_net = true;
    spec.net_allowlist = vec!["api.example.com".to_string()];
    let enforcer = match new(spec, None) {
        Ok(enforcer) => enforcer,
        Err(error) => {
            // A kernel without Landlock ABI 4 cannot enforce a host allowlist;
            // the crate must refuse instead of silently granting all network.
            assert!(
                error.message().contains("allowlist") || error.message().contains("landlock"),
                "{}",
                error.message()
            );
            return;
        }
    };
    let strict = enforcer
        .support()
        .detail
        .contains("isolated in its own namespace");
    assert!(
        enforcer.support().detail.contains("CONNECT proxy"),
        "the allowlist must be enforced by the proxy path: {}",
        enforcer.support().detail
    );
    assert_eq!(
        enforcer.enforcement(),
        if strict {
            Enforcement::Full
        } else {
            Enforcement::Partial
        },
        "bwrap strict mode has no outside route; the Landlock fallback is TCP-only: {}",
        enforcer.support().detail
    );
    let mut command = Command::new(helper());
    command.args([
        "connect",
        &address.to_string(),
        marker.to_str().expect("utf-8 path"),
    ]);
    enforcer.apply(&mut command).expect("apply the allowlist");
    let output = command.output().expect("run the helper");
    enforcer.close().expect("close the enforcer");
    assert!(
        output.status.success(),
        "the helper must report its outcome rather than fail: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let outcome = std::fs::read_to_string(&marker).expect("read the connect outcome");
    assert!(
        outcome.starts_with("refused"),
        "a direct connection to a non-proxy port must be refused by Landlock: {outcome}"
    );
}

#[test]
fn allowlist_proxy_reaches_an_allowed_host() {
    if !available().filesystem {
        return;
    }
    use std::io::{Read, Write};
    let workspace = scratch("network-allowlist-proxy");
    let upstream = TcpListener::bind("127.0.0.1:0").expect("bind an upstream HTTP server");
    let port = upstream.local_addr().expect("upstream address").port();
    let upstream_worker = std::thread::spawn(move || {
        let (mut stream, _) = upstream.accept().expect("accept the proxied request");
        let mut request = [0u8; 1024];
        let read = stream.read(&mut request).expect("read the request");
        assert!(
            String::from_utf8_lossy(&request[..read]).starts_with("GET /"),
            "the proxy must rewrite the absolute URI to origin form"
        );
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .expect("write the response");
    });
    let marker = workspace.join("proxy-outcome.txt");
    let mut spec = spec_in(Mode::WorkspaceWrite, &workspace);
    spec.allow_net = true;
    spec.net_allowlist = vec!["localhost".to_string()];
    let enforcer = new(spec, None).expect("install the allowlist sandbox");
    let mut command = Command::new(helper());
    command.args([
        "proxy",
        &format!("http://localhost:{port}/"),
        marker.to_str().expect("utf-8 path"),
    ]);
    enforcer.apply(&mut command).expect("apply the allowlist");
    let output = command.output().expect("run the proxy helper");
    enforcer.close().expect("close the enforcer");
    upstream_worker.join().expect("join the upstream server");
    assert!(
        output.status.success(),
        "the proxy helper must report its outcome: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let outcome = std::fs::read_to_string(&marker).expect("read the proxy outcome");
    assert!(
        outcome.starts_with("HTTP/1.1 200"),
        "an allowed host must be reachable through the proxy: {outcome}; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn strict_allowlist_has_no_udp_or_direct_dns_route() {
    if !available().filesystem {
        return;
    }
    let workspace = scratch("network-allowlist-udp");
    let listener = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind a host UDP listener");
    listener
        .set_read_timeout(Some(std::time::Duration::from_millis(300)))
        .expect("set a UDP timeout");
    let address = listener.local_addr().expect("listener address");
    let marker = workspace.join("udp-outcome.txt");
    let mut spec = spec_in(Mode::WorkspaceWrite, &workspace);
    spec.allow_net = true;
    spec.net_allowlist = vec!["localhost".to_string()];
    let enforcer = new(spec, None).expect("install the allowlist sandbox");
    if !enforcer
        .support()
        .detail
        .contains("isolated in its own namespace")
    {
        enforcer.close().expect("close the fallback enforcer");
        eprintln!("skipping the UDP assertion: this host fell back to TCP-only Landlock");
        return;
    }
    let mut command = Command::new(helper());
    command.args([
        "udp",
        &address.to_string(),
        marker.to_str().expect("utf-8 path"),
    ]);
    enforcer.apply(&mut command).expect("apply the allowlist");
    let output = command.output().expect("run the UDP helper");
    enforcer.close().expect("close the enforcer");
    assert!(
        output.status.success(),
        "the UDP helper must report its outcome: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let outcome = std::fs::read_to_string(&marker).expect("read the UDP outcome");
    assert!(
        outcome.starts_with("refused"),
        "strict mode must have no UDP route to the host: {outcome}"
    );
    let mut datagram = [0u8; 8];
    assert!(
        listener.recv_from(&mut datagram).is_err(),
        "a host UDP listener must not receive a datagram from the sandbox"
    );
}

#[test]
fn extra_write_paths_are_granted_by_name() {
    if !available().filesystem {
        return;
    }
    let workspace = scratch("extra-workspace");
    let granted = scratch("extra-granted");
    let file = granted.join("granted.txt");
    let output = run(
        Mode::WorkspaceWrite,
        &workspace,
        &[granted.as_path()],
        false,
        &["write", file.to_str().expect("utf-8 path")],
    );
    assert!(
        output.status.success(),
        "an explicitly granted path must be writable: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(&file).expect("read back"),
        "written"
    );
}

#[test]
fn network_is_confined_only_when_the_kernel_can_confine_it() {
    let support = available();
    if !support.filesystem {
        return;
    }
    if !support.network {
        eprintln!(
            "skipping the network half: landlock ABI < 4, so TCP bind/connect cannot be confined here"
        );
        return;
    }
    let workspace = scratch("network");

    // Denied direction: allow_net = false must make the connect fail.
    let denied_marker = workspace.join("denied.txt");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a listener");
    let address = listener.local_addr().expect("local address").to_string();
    let _ = std::thread::spawn(move || {
        let _ = listener.accept();
    });
    let output = run(
        Mode::WorkspaceWrite,
        &workspace,
        &[],
        false,
        &[
            "connect",
            &address,
            denied_marker.to_str().expect("utf-8 path"),
        ],
    );
    assert!(
        output.status.success(),
        "the helper itself must run: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let outcome = std::fs::read_to_string(&denied_marker).expect("read the outcome");
    assert_ne!(
        outcome, "connected",
        "allow_net = false must not reach a host listener, got {outcome:?}"
    );

    // Allowed direction: without this half, a policy that broke all networking
    // would still pass the test above.
    let allowed_marker = workspace.join("allowed.txt");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a listener");
    let address = listener.local_addr().expect("local address").to_string();
    let _ = std::thread::spawn(move || {
        let _ = listener.accept();
    });
    let output = run(
        Mode::WorkspaceWrite,
        &workspace,
        &[],
        true,
        &[
            "connect",
            &address,
            allowed_marker.to_str().expect("utf-8 path"),
        ],
    );
    assert!(
        output.status.success(),
        "the helper itself must run: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let outcome = std::fs::read_to_string(&allowed_marker).expect("read the outcome");
    assert_eq!(
        outcome, "connected",
        "allow_net = true must leave the socket usable"
    );
}
