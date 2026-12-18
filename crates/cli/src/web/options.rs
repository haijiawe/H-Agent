//! CLI flags, approval mode and config loading for `h-agent web`.

use super::*;

#[derive(Debug, Default)]
pub(crate) struct WebOptions {
    pub(crate) addr: String,
    pub(crate) model: String,
    pub(crate) workspace: String,
    pub(crate) no_browser: bool,
    pub(crate) sandbox: String,
    pub(crate) ssh: String,
    pub(crate) ssh_workspace: String,
    pub(crate) ssh_fs: bool,
    pub(crate) ssh_sandbox: bool,
    pub(crate) ssh_port: Option<u16>,
    pub(crate) ssh_identity: String,
    pub(crate) approve: String,
    pub(crate) workbench: String,
    pub(crate) positionals: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WebApproveMode {
    Web,
    Auto,
    Never,
    Always,
}

impl WebApproveMode {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            WebApproveMode::Web => "web",
            WebApproveMode::Auto => "auto",
            WebApproveMode::Never => "never",
            WebApproveMode::Always => "always",
        }
    }

    pub(super) fn parse(value: &str) -> Option<Self> {
        match value {
            "web" => Some(WebApproveMode::Web),
            "auto" => Some(WebApproveMode::Auto),
            "never" => Some(WebApproveMode::Never),
            "always" => Some(WebApproveMode::Always),
            _ => None,
        }
    }

    /// Strictness order: `never` is the narrowest, `always` the widest. A
    /// session may only choose at or below the process's startup cap. `auto`
    /// sits beside `web`: both escalate a denied/ask call to the browser
    /// approver, and `auto` adds a model review in front.
    pub(super) fn rank(self) -> u8 {
        match self {
            WebApproveMode::Never => 0,
            WebApproveMode::Web | WebApproveMode::Auto => 1,
            WebApproveMode::Always => 2,
        }
    }

    /// Modes a new session may choose under this process cap, narrowest first.
    pub(super) fn allowed(self) -> Vec<String> {
        ["never", "web", "auto", "always"]
            .into_iter()
            .filter(|mode| {
                WebApproveMode::parse(mode)
                    .map(|candidate| candidate.rank() <= self.rank())
                    .unwrap_or(false)
            })
            .map(str::to_string)
            .collect()
    }
}

pub(crate) fn parse_web_flags(
    args: &[String],
    stderr: &mut dyn Write,
) -> std::result::Result<WebOptions, i32> {
    let reordered = reorder_flags(args, WEB_VALUE_FLAGS);
    let mut opts = WebOptions {
        addr: DEFAULT_ADDR.to_string(),
        ..WebOptions::default()
    };
    let mut i = 0;
    let mut end_flags = false;
    while i < reordered.len() {
        let arg = &reordered[i];
        if end_flags {
            opts.positionals.push(arg.clone());
            i += 1;
            continue;
        }
        if arg == "--" {
            end_flags = true;
            i += 1;
            continue;
        }
        if arg == "-h" || arg == "--help" {
            let _ = write!(stderr, "{WEB_USAGE}");
            return Err(EXIT_OK);
        }
        if !arg.starts_with('-') || arg == "-" {
            opts.positionals.push(arg.clone());
            i += 1;
            continue;
        }
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) => (n.trim_start_matches('-'), Some(v.to_string())),
            None => (arg.trim_start_matches('-'), None),
        };
        let value = if let Some(v) = inline {
            Some(v)
        } else if WEB_VALUE_FLAGS.contains(&name) && i + 1 < reordered.len() {
            i += 1;
            Some(reordered[i].clone())
        } else {
            None
        };
        match name {
            "addr" | "model" | "workspace" | "sandbox" | "ssh" | "ssh-workspace" | "ssh-port"
            | "ssh-identity" | "approve" | "workbench" => {
                let val = value.ok_or_else(|| {
                    let _ = writeln!(stderr, "h-agent web: flag needs an argument: -{name}");
                    EXIT_USAGE
                })?;
                match name {
                    "addr" => opts.addr = val,
                    "model" => opts.model = val,
                    "workspace" => opts.workspace = val,
                    "sandbox" => opts.sandbox = val,
                    "ssh" => opts.ssh = val,
                    "ssh-workspace" => opts.ssh_workspace = val,
                    "ssh-port" => {
                        opts.ssh_port = Some(crate::remote::parse_port(&val).map_err(|err| {
                            let _ = writeln!(stderr, "h-agent web: {err}");
                            EXIT_USAGE
                        })?)
                    }
                    "ssh-identity" => opts.ssh_identity = val,
                    "approve" => opts.approve = val,
                    "workbench" => opts.workbench = val,
                    _ => unreachable!(),
                }
            }
            "no-browser" => opts.no_browser = true,
            "ssh-fs" => opts.ssh_fs = true,
            "ssh-sandbox" => opts.ssh_sandbox = true,
            _ => {
                let _ = writeln!(stderr, "h-agent web: unknown flag -{name}");
                let _ = write!(stderr, "{WEB_USAGE}");
                return Err(EXIT_USAGE);
            }
        }
        i += 1;
    }
    Ok(opts)
}

pub(super) fn usage_error(stderr: &mut dyn Write, message: &str) -> i32 {
    let _ = writeln!(stderr, "h-agent web: {message}");
    let _ = write!(stderr, "{WEB_USAGE}");
    EXIT_USAGE
}

pub(super) fn runtime_error(stderr: &mut dyn Write, message: &str) -> i32 {
    let _ = writeln!(stderr, "h-agent web: {message}");
    EXIT_FAILURE
}

pub(super) fn web_approve_mode(
    raw: &str,
    stderr: &mut dyn Write,
) -> std::result::Result<WebApproveMode, i32> {
    match raw {
        "" | "web" => Ok(WebApproveMode::Web),
        "auto" => Ok(WebApproveMode::Auto),
        "never" => Ok(WebApproveMode::Never),
        "always" => Ok(WebApproveMode::Always),
        "prompt" => Err(usage_error(
            stderr,
            "--approve=prompt reads stdin, which `h-agent web` does not ask on: use --approve=web to answer in the browser",
        )),
        other => Err(usage_error(
            stderr,
            &format!("unknown --approve value {other:?}: use web, auto, never or always"),
        )),
    }
}

pub(super) fn load_config(
    stderr: &mut dyn Write,
) -> std::result::Result<(Config, std::path::PathBuf), i32> {
    let path = h_agent_config::default_path()
        .map_err(|e| runtime_error(stderr, &format!("config: {e}")))?;
    let cfg = Config::load(&path).map_err(|e| runtime_error(stderr, &format!("config: {e}")))?;
    if let Err(err) = cfg.validate() {
        if !err.message().contains("mcp") {
            return Err(runtime_error(stderr, &format!("config: {err}")));
        }
        let _ = writeln!(
            stderr,
            "h-agent web: {err} (continuing without those servers)"
        );
    }
    crate::adopt_store_policy(&cfg);
    Ok((cfg, path))
}
