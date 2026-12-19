//! macOS containment through `sandbox-exec`.
//!
//! Seatbelt profiles are the only unprivileged sandboxing mechanism the system
//! exposes to a process that is already running. The profile is written before
//! the command starts and handed to `/usr/bin/sandbox-exec`, which applies it to
//! itself and then executes the real command. Read access is deliberately open:
//! the requested mode is about writes and network, and a read restriction that
//! is not asked for would break ordinary builds in surprising ways.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use h_agent_core::{Error, ErrorKind, Result as CoreResult};

use crate::{Mode, Platform, Spec, Support, ERR_CLOSED, ERR_UNAVAILABLE};

pub(crate) static PLATFORM: DarwinPlatform = DarwinPlatform;

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

pub(crate) struct DarwinPlatform;

impl Platform for DarwinPlatform {
    fn support(&self) -> Support {
        match std::fs::metadata(SANDBOX_EXEC) {
            Ok(_) => Support {
                filesystem: true,
                network: true,
                process_tree: false,
                enforced: false,
                detail: format!(
                    "darwin: {SANDBOX_EXEC} available (Seatbelt profile can confine filesystem writes and network). \
                     Process-tree teardown is internal/exec's job."
                ),
            },
            Err(error) => Support {
                filesystem: false,
                network: false,
                process_tree: false,
                enforced: false,
                detail: format!(
                    "darwin: {SANDBOX_EXEC} is missing ({error}); filesystem writes cannot be confined. \
                    "
                ),
            },
        }
    }

    fn install(
        &self,
        spec: &Spec,
        _logger: &dyn crate::Logger,
    ) -> CoreResult<Box<dyn crate::Enforcer>> {
        std::fs::metadata(SANDBOX_EXEC).map_err(|error| {
            Error::new(
                ErrorKind::Refused,
                format!("sandbox: darwin: {SANDBOX_EXEC} unavailable: {error}: {ERR_UNAVAILABLE}"),
            )
        })?;
        // A host allowlist is enforced by routing outbound traffic through the
        // same loopback allowlisting proxy Linux uses, and allowing Seatbelt
        // sockets to reach nothing but that proxy. Starting it before writing
        // the profile means a proxy failure refuses installation instead of
        // leaving a profile that promises a restriction it does not apply.
        let proxy = if spec.allow_net && !spec.net_allowlist.is_empty() {
            Some(
                crate::proxy::AllowlistProxy::start(spec.net_allowlist.clone()).map_err(
                    |error| {
                        Error::new(
                            ErrorKind::Refused,
                            format!(
                                "sandbox: darwin: cannot start the network allowlist proxy: {error}: {ERR_UNAVAILABLE}"
                            ),
                        )
                    },
                )?,
            )
        } else {
            None
        };
        let proxy_url = proxy.as_ref().and_then(|proxy| proxy.tcp_url());
        let profile_path =
            write_profile(&seatbelt_profile(spec, proxy.as_ref().map(|p| p.port())))?;
        Ok(Box::new(SeatbeltEnforcer {
            profile_path,
            proxy_url,
            proxy: Mutex::new(proxy),
            closed: Mutex::new(false),
        }))
    }
}

fn write_profile(profile: &str) -> CoreResult<PathBuf> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let path =
        std::env::temp_dir().join(format!("agent-sandbox-{}-{stamp}.sb", std::process::id()));
    std::fs::write(&path, profile).map_err(|error| {
        Error::new(
            ErrorKind::Refused,
            format!(
                "sandbox: darwin: cannot write seatbelt profile {}: {error}: {ERR_UNAVAILABLE}",
                path.display()
            ),
        )
    })?;
    Ok(path)
}

fn escape_profile_string(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            other => escaped.push(other),
        }
    }
    escaped
}

fn seatbelt_profile(spec: &Spec, proxy_port: Option<u16>) -> String {
    let mut profile = String::from(
        "(version 1)\n\
         (deny default)\n\
         (allow process-exec* process-fork signal)\n\
         (allow sysctl-read)\n\
         (allow mach-lookup)\n\
         (allow file-read*)\n\
         (allow file-write* (literal \"/dev/null\") (literal \"/dev/stdout\") \
         (literal \"/dev/stderr\") (literal \"/dev/stdin\") (literal \"/dev/tty\"))\n",
    );
    if spec.mode == Mode::WorkspaceWrite {
        profile.push_str(&format!(
            "(allow file-write* (subpath \"{}\"))\n",
            escape_profile_string(&spec.workspace)
        ));
        for path in &spec.extra_write {
            profile.push_str(&format!(
                "(allow file-write* (subpath \"{}\"))\n",
                escape_profile_string(path)
            ));
        }
    }
    if spec.allow_net {
        match proxy_port {
            // Only outbound sockets to the loopback allowlist proxy are
            // permitted. The profile cannot express hostname filtering itself,
            // so it must never fall back to `(allow network*)` when the caller
            // supplied an allowlist; the proxy checks every CONNECT/absolute
            // URI, and direct outbound connections are denied by Seatbelt.
            Some(port) => {
                // SBPL only accepts the hostname "localhost" in an ip
                // filter (a numeric 127.0.0.1 literal makes sandbox-exec
                // reject the whole profile), and localhost covers the
                // loopback address the proxy listens on.
                profile.push_str(&format!(
                    "(allow network-outbound (remote ip \"localhost:{port}\"))\n"
                ));
            }
            None => profile.push_str("(allow network*)\n"),
        }
    }
    profile
}

struct SeatbeltEnforcer {
    profile_path: PathBuf,
    proxy_url: Option<String>,
    proxy: Mutex<Option<crate::proxy::AllowlistProxy>>,
    closed: Mutex<bool>,
}

fn apply_proxy_env(command: &mut std::process::Command, url: &str) {
    for key in [
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
    ] {
        command.env(key, url);
    }
    // An inherited exemption would let a client bypass the proxy, and since
    // only the proxy port is reachable the connection would fail confusingly.
    command.env_remove("no_proxy");
    command.env_remove("NO_PROXY");
}

impl crate::Enforcer for SeatbeltEnforcer {
    fn name(&self) -> &str {
        "darwin-sandbox-exec"
    }

    fn support(&self) -> Support {
        let detail = if self.proxy_url.is_some() {
            "darwin sandbox-exec: seatbelt profile confines filesystem writes, and outbound network \
             is confined to the allowlist proxy so only listed hosts are reachable. \
             Process-tree teardown is internal/exec's job."
        } else {
            "darwin sandbox-exec: seatbelt profile confines filesystem writes and network. \
             Process-tree teardown is internal/exec's job."
        };
        Support {
            filesystem: true,
            network: true,
            process_tree: false,
            enforced: true,
            detail: detail.to_string(),
        }
    }

    fn apply(&self, command: &mut std::process::Command) -> CoreResult<()> {
        {
            let closed = self
                .closed
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if *closed {
                return Err(Error::new(
                    ErrorKind::Conflict,
                    format!("sandbox: apply on \"{}\": {}", self.name(), ERR_CLOSED),
                ));
            }
        }
        let profile = self.profile_path.to_string_lossy().into_owned();
        crate::wrap_command(command, Path::new(SANDBOX_EXEC), &["-f", profile.as_str()])?;
        if let Some(url) = &self.proxy_url {
            apply_proxy_env(command, url);
        }
        Ok(())
    }

    fn denial_signatures(&self) -> &'static [&'static str] {
        &["operation not permitted"]
    }

    fn runner_failure_signatures(&self) -> &'static [&'static str] {
        &["sandbox-exec:"]
    }

    fn close(&self) -> CoreResult<()> {
        let mut closed = self
            .closed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *closed {
            return Ok(());
        }
        *closed = true;
        drop(closed);
        let proxy = self
            .proxy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(proxy) = proxy {
            proxy.stop();
        }
        match std::fs::remove_file(&self.profile_path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(Error::new(
                ErrorKind::Io,
                format!(
                    "sandbox: darwin: cannot remove seatbelt profile {}: {error}",
                    self.profile_path.display()
                ),
            )),
        }
    }
}
