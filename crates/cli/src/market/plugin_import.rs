//! Import plugins written for other coding agents into H-Agent's native
//! extension directories.
//!
//! Supported package layouts:
//!
//! - H-Agent native (`plugin.json` with `runtime` and `entry`/`command`) —
//!   copied as-is;
//! - Agent Plugins 1.0 / OpenAI Codex portable (`plugin.json`,
//!   `.codex-plugin/plugin.json`, `skills/`, `mcp.json`, `hooks/hooks.json`);
//! - Claude Code (`.claude-plugin/plugin.json` or auto-discovered `commands/`,
//!   `agents/`, `skills/`, `hooks/hooks.json`, `.mcp.json`);
//! - Gemini CLI extensions (`gemini-extension.json`, `commands/*.toml`,
//!   `contextFileName`, inline `mcpServers` with per-server tool filters);
//! - DSH / Cordis bundles (`package.json` with `dsh.bundle`, `dsh.server` or
//!   `dsh.client`): declarative assets plus an out-of-process Cordis runtime
//!   subset (bundle patch YAML, `apply(ctx)` / Service, `ctx.tools.register`,
//!   `tools/pre-execute`, `tools/post-execute`, `agent/pre-step`).
//! - Cursor plugins (`.cursor-plugin/plugin.json`, `rules/*.mdc`,
//!   `commands/`, `agents/`, `skills/`, `hooks/hooks.json`, `mcp.json`);
//! - OpenCode (`opencode.json(c)`, inline `command`/`agent`/`mcp`, `.opencode/`
//!   components and TypeScript/JavaScript plugin entries);
//! - Windsurf / Devin (`.windsurf/{workflows,rules,skills}`,
//!   `.devin/{workflows,rules,skills}`, `.windsurfrules`);
//! - Continue (`.continue/{config.json,config.yaml,prompts,rules,skills,
//!   mcpServers}`);
//! - Roo Code (`.roo/`, `.roomodes`, `.roorules`);
//! - Cline (`package.json` `cline.plugins`, `.cline/plugins/*.ts|js`,
//!   `.clinerules`, `.cline/` components and an AgentPlugin runtime subset);
//! - GitHub Copilot / VS Code customizations (`.github/plugin/plugin.json`,
//!   `.github/{prompts,agents,instructions,skills}`, `com.github.copilot/`);
//! - VS Code native extensions (`package.json` `engines.vscode` plus
//!   `contributes.languageModelTools` / `chatParticipants`) through a Node
//!   compatibility shim for `vscode.lm` tools;
//! - JetBrains plugins (`META-INF/plugin.xml` metadata and actions, imported as
//!   reference context because JVM bytecode cannot run in the Node adapter);
//! - Dify app/workflow YAML and Coze bot/workflow JSON exports, converted into
//!   a generated skill carrying their prompts and workflow outline.
//!
//! Everything that H-Agent already models natively stays native: skills go
//! under `<dataDir>/skills/`, MCP servers are merged into `config.json`'s
//! `mcp.servers`, and a generated Node adapter carries context prompts, vendor
//! `commands`/`agents` (commands as tools with argument expansion and
//! allowed-tools restrictions, agents as role skills), the three hook phases
//! (`UserPromptSubmit -> before_turn` can block a turn or append context),
//! Gemini `excludeTools` / MCP tool filters, DSH Cordis runtime entries, and
//! Cline/OpenCode runtime entries. Nothing in the source package is executed
//! during import.
//!
//! DSH runtime is a compatibility subset, not the full service graph. Unbuilt
//! `.ts/.mts/.cts/.tsx` are handled by Node 22.15+ directly, and Node 22.13–22.14
//! through `module.register` with its built-in stripper; Node 22.12 falls back
//! to a plugin-local `typescript`/`esbuild`. `.tsx` is lowered by the bundled
//! JSX transform and prefers the
//! plugin's own React runtime, falling back to plain element descriptors when
//! none is installed. Unknown Cordis services degrade to inert proxies;
//! `tools.restrict`, `presentAs` and `ask` approvals are enforced; `!!js`
//! config expressions are evaluated by the runtime when an entry mounts.
//! Vendor commands get external slash-menu entries in the Web composer.
//! Imports accept local directories and `.tar/.tar.gz/.tgz` archives, plus
//! remote specs (`npm:<pkg>[@version]`, `github:owner/repo#ref`, `git+<url>`,
//! or an archive URL); npm tarballs are checksum-verified before unpacking.
//! Web DSH client bundles are mounted through the native slot adapter, with
//! bare ESM imports rewritten to generated shims backed by its module table.
//! Unknown client modules degrade to inert compatibility proxies and are
//! recorded in diagnostics; only non-web `dsh.client` platforms stay `partial`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use h_agent_config::MCPServerConfig;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::configio;

const ADAPTER_TEMPLATE: &str = include_str!("../../templates/plugin/compat_adapter.mjs");
const DSH_RUNTIME_TEMPLATE: &str = include_str!("../../templates/plugin/cordis_runtime.mjs");
const DSH_TSX_TEMPLATE: &str = include_str!("../../templates/plugin/cordis_tsx.mjs");
const DSH_TS_LOADER_TEMPLATE: &str = include_str!("../../templates/plugin/cordis_ts_loader.mjs");
const DSH_SUCRASE_TEMPLATE: &str = include_str!("../../templates/plugin/sucrase.bundle.cjs");
const DSH_CLIENT_TEMPLATE: &str = include_str!("../../templates/plugin/dsh_client_adapter.mjs");
const VENDOR_RUNTIME_TEMPLATE: &str = include_str!("../../templates/plugin/vendor_runtime.mjs");
const VSCODE_SHIM_CJS: &str = include_str!("../../templates/plugin/vscode_shim.cjs");
const VSCODE_SHIM_ESM: &str = include_str!("../../templates/plugin/vscode_shim.mjs");
const DSH_SHIM_TOOLS: &str = include_str!("../../templates/plugin/dsh_shims/dsh_tools.mjs");
const DSH_SHIM_CORDIS: &str = include_str!("../../templates/plugin/dsh_shims/dsh_cordis.mjs");
const DSH_SHIM_SCHEMASTERY: &str =
    include_str!("../../templates/plugin/dsh_shims/dsh_schemastery.mjs");
const DSH_SHIM_ERROR: &str = include_str!("../../templates/plugin/dsh_shims/dsh_error.mjs");
const DSH_SHIM_TYPERT_PROTOCOL: &str =
    include_str!("../../templates/plugin/dsh_shims/dsh_typert_protocol.mjs");
const DSH_SHIM_FS_ENV: &str = include_str!("../../templates/plugin/dsh_shims/dsh_fs_env.mjs");
const DSH_SHIM_FS_EXEC_HOST: &str =
    include_str!("../../templates/plugin/dsh_shims/dsh_fs_exec_host.mjs");
const DSH_SHIM_ENVIRONMENT: &str =
    include_str!("../../templates/plugin/dsh_shims/dsh_environment.mjs");
const DSH_SHIM_ENVIRONMENT_SSH_CONFIG: &str =
    include_str!("../../templates/plugin/dsh_shims/dsh_environment_ssh_config.mjs");
const DSH_SHIM_TOOL_ENVIRONMENT: &str =
    include_str!("../../templates/plugin/dsh_shims/dsh_tool_environment.mjs");
const DSH_SHIM_EXEC_HOST: &str = include_str!("../../templates/plugin/dsh_shims/dsh_exec_host.mjs");
const DSH_SHIM_EXEC_HOST_SSH_CONFIG: &str =
    include_str!("../../templates/plugin/dsh_shims/dsh_exec_host_ssh_config.mjs");
const DSH_SHIM_TOOL_EXEC_HOST: &str =
    include_str!("../../templates/plugin/dsh_shims/dsh_tool_exec_host.mjs");

/// Host-side DSH modules that H-Agent emulates locally when a bundle's Cordis
/// patch references the companion npm packages without vendoring them. The
/// entries are written under the imported plugin's `node_modules` by
/// `write_dsh_shims`, just like the Cordis compatibility packages.
const DSH_BUILTIN_HOST_MODULES: &[(&str, &str)] = &[
    (
        "@deepseek-ai/dsh-error",
        "node_modules/@deepseek-ai/dsh-error/index.mjs",
    ),
    (
        "@deepseek-ai/dsh-typert-protocol",
        "node_modules/@deepseek-ai/dsh-typert-protocol/index.mjs",
    ),
    (
        "@deepseek-ai/dsh-fs-env",
        "node_modules/@deepseek-ai/dsh-fs-env/index.mjs",
    ),
    (
        "@deepseek-ai/dsh-fs-exec-host",
        "node_modules/@deepseek-ai/dsh-fs-exec-host/index.mjs",
    ),
    (
        "@deepseek-ai/dsh-environment",
        "node_modules/@deepseek-ai/dsh-environment/index.mjs",
    ),
    (
        "@deepseek-ai/dsh-environment-ssh-config",
        "node_modules/@deepseek-ai/dsh-environment-ssh-config/index.mjs",
    ),
    (
        "@deepseek-ai/dsh-tool-environment",
        "node_modules/@deepseek-ai/dsh-tool-environment/index.mjs",
    ),
    (
        "@deepseek-ai/dsh-exec-host",
        "node_modules/@deepseek-ai/dsh-exec-host/index.mjs",
    ),
    (
        "@deepseek-ai/dsh-exec-host-ssh-config",
        "node_modules/@deepseek-ai/dsh-exec-host-ssh-config/index.mjs",
    ),
    (
        "@deepseek-ai/dsh-tool-exec-host",
        "node_modules/@deepseek-ai/dsh-tool-exec-host/index.mjs",
    ),
];
const MARKER: &str = ".h-agent-import.json";
const MAX_SOURCE_FILES: usize = 5000;
const MAX_SOURCE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_SCAN_DEPTH: usize = 6;

#[derive(Debug, Clone)]
pub struct ImportOptions {
    pub source: PathBuf,
    pub plugin_root: PathBuf,
    pub data_dir: PathBuf,
    pub config_path: PathBuf,
    pub name_override: String,
    pub force: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub source: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub plugin_dir: String,
    pub dry_run: bool,
    pub partial: bool,
    pub skills: Vec<String>,
    pub experts: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub hooks: Vec<String>,
    pub context: Option<String>,
    pub skipped: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HookRecord {
    event: String,
    phase: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    matcher: Option<String>,
    command: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ImportedCommand {
    name: String,
    description: String,
    body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    argument_hint: Option<String>,
    #[serde(default)]
    allowed_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct McpToolFilter {
    server: String,
    #[serde(default)]
    include: Vec<String>,
    #[serde(default)]
    exclude: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct DshRuntimeEntry {
    id: String,
    path: String,
    #[serde(default)]
    config: Value,
    /// DSH accepts boolean `disabled` and dynamic expressions such as
    /// `!!js/...`. Static `true` entries are dropped at import time; any
    /// other non-false value is carried to the runtime so the expression can
    /// be evaluated in the plugin context before mounting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    disabled: Option<Value>,
}

#[derive(Debug, Clone, Default)]
struct DshClientPlan {
    /// Package identity DSH registers with `window.__ModuleLoader__.load`.
    package_name: String,
    /// Relative path of the built browser bundle inside the source package.
    relative: String,
    /// Extra files next to the bundle (relative to its directory) copied
    /// alongside `h-agent-dsh-bundle.js` so relative ESM chunks, styles and
    /// assets still resolve under `/api/periphery/client/<plugin>/`.
    sidecars: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ImportRecord {
    source: String,
    source_path: String,
    name: String,
    version: String,
    description: String,
    imported_at_unix: u64,
    #[serde(default)]
    skills: Vec<String>,
    #[serde(default)]
    experts: Vec<String>,
    #[serde(default)]
    mcp_servers: Vec<String>,
    #[serde(default)]
    hooks: Vec<HookRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    context: Option<String>,
    #[serde(default)]
    skipped: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    exclude_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    mcp_tool_filters: Vec<McpToolFilter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    commands: Vec<ImportedCommand>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    dsh_runtime: Vec<DshRuntimeEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vendor_runtime: Option<VendorRuntimePlan>,
}

#[derive(Debug, Clone)]
enum SkillPayload {
    CopyDir(PathBuf),
    Generated { description: String, body: String },
}

#[derive(Debug, Clone)]
struct SkillPlan {
    install_name: String,
    payload: SkillPayload,
}

/// One imported external agent role, installed as a native H-Agent expert so
/// the runtime (not prose) enforces its tool allow-list and model override.
#[derive(Debug, Clone)]
struct ExpertPlan {
    install_name: String,
    markdown: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct VendorRuntimePlan {
    /// `cline` or `opencode`; selects which compatibility runtime loads the
    /// entry modules after import.
    kind: String,
    /// Paths relative to the imported plugin root.
    entries: Vec<String>,
    /// Per-entry plugin options (currently OpenCode `[spec, options]` rows).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    options: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceKind {
    Native,
    AgentPlugins,
    Codex,
    ClaudeCode,
    GeminiCli,
    Dsh,
    Cursor,
    OpenCode,
    Windsurf,
    Continue,
    RooCode,
    Cline,
    Copilot,
    QwenCode,
    KimiCode,
    Kiro,
    Goose,
    OpenHands,
    GenericAgent,
    Vscode,
    JetBrains,
    Dify,
    Coze,
}

impl SourceKind {
    fn id(self) -> &'static str {
        match self {
            SourceKind::Native => "h-agent",
            SourceKind::AgentPlugins => "agent-plugins",
            SourceKind::Codex => "codex",
            SourceKind::ClaudeCode => "claude-code",
            SourceKind::GeminiCli => "gemini-cli",
            SourceKind::Dsh => "dsh",
            SourceKind::Cursor => "cursor",
            SourceKind::OpenCode => "opencode",
            SourceKind::Windsurf => "windsurf",
            SourceKind::Continue => "continue",
            SourceKind::RooCode => "roo-code",
            SourceKind::Cline => "cline",
            SourceKind::Copilot => "copilot",
            SourceKind::QwenCode => "qwen-code",
            SourceKind::KimiCode => "kimi-code",
            SourceKind::Kiro => "kiro",
            SourceKind::Goose => "goose",
            SourceKind::OpenHands => "openhands",
            SourceKind::GenericAgent => "generic-agent",
            SourceKind::Vscode => "vscode",
            SourceKind::JetBrains => "jetbrains",
            SourceKind::Dify => "dify",
            SourceKind::Coze => "coze",
        }
    }
}

#[derive(Debug, Clone)]
struct Plan {
    kind: SourceKind,
    name: String,
    version: String,
    description: String,
    homepage: String,
    skills: Vec<SkillPlan>,
    experts: Vec<ExpertPlan>,
    mcp: Vec<MCPServerConfig>,
    hooks: Vec<HookRecord>,
    context: Option<String>,
    /// Synthetic context assembled from vendor rule files; written to
    /// `context` in the staged plugin before commit.
    generated_context: Option<String>,
    excluded_tools: Vec<String>,
    mcp_tool_filters: Vec<McpToolFilter>,
    commands: Vec<ImportedCommand>,
    dsh_runtime: Vec<DshRuntimeEntry>,
    dsh_client: Option<DshClientPlan>,
    vendor_runtime: Option<VendorRuntimePlan>,
    skipped: Vec<String>,
    warnings: Vec<String>,
    partial: bool,
}

/// Import `options.source` and return what was planned or installed.
///
/// `options.source` may be a plugin directory, or a local `.tar` / `.tar.gz` /
/// `.tgz` archive. Archives are unpacked into a temporary directory under the
/// data dir; the import record still points at the archive so `update` re-reads
/// the same local artifact.
pub fn import_plugin(options: &ImportOptions) -> Result<ImportReport, String> {
    let (source, recorded_source, scratch) = prepare_import_source(options)?;
    let _scratch = scratch.map(ScratchArchive);
    import_plugin_from(options, &source, &recorded_source)
}

struct ScratchArchive(PathBuf);

impl Drop for ScratchArchive {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Whether `path` can be passed to [`import_plugin`] (a directory or a local
/// `.tar` / `.tar.gz` / `.tgz` archive).
pub fn is_supported_import_source(path: &Path) -> bool {
    path.is_dir()
        || (path.is_file()
            && (is_tar_archive(path) || is_vsix_archive(path) || is_single_document_file(path)))
}

fn is_vsix_archive(path: &Path) -> bool {
    path.file_name()
        .and_then(|value| value.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().ends_with(".vsix"))
}

fn is_single_document_file(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|value| value.to_str())
            .map(|value| value.to_ascii_lowercase())
            .as_deref(),
        Some("yml" | "yaml" | "json")
    )
}

fn is_tar_archive(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    name.ends_with(".tgz") || name.ends_with(".tar.gz") || name.ends_with(".tar")
}

fn archive_package_root(extracted: &Path) -> Result<PathBuf, String> {
    if extracted.join("package.json").is_file() || extracted.join("plugin.json").is_file() {
        return Ok(extracted.to_path_buf());
    }
    // VSIX archives keep the extension payload under `extension/` next to the
    // manifest and content-types files.
    if extracted.join("extension").join("package.json").is_file() {
        return Ok(extracted.join("extension"));
    }
    let mut dirs = Vec::new();
    let entries = fs::read_dir(extracted)
        .map_err(|err| format!("read extracted archive {}: {err}", extracted.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name != "__MACOSX" {
                dirs.push(path);
            }
        }
    }
    if dirs.len() == 1 {
        return Ok(dirs.remove(0));
    }
    Err(format!(
        "archive does not contain a single plugin root (found {} top-level directories)",
        dirs.len()
    ))
}

fn extract_vsix_to(bytes: &[u8], destination: &Path) -> Result<(), String> {
    fs::create_dir_all(destination)
        .map_err(|err| format!("create {}: {err}", destination.display()))?;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|err| format!("read VSIX zip: {err}"))?;
    let mut files = 0usize;
    let mut total = 0u64;
    for index in 0..archive.len() {
        let mut file = archive
            .by_index(index)
            .map_err(|err| format!("read VSIX entry {index}: {err}"))?;
        let name = file
            .name()
            .map_err(|err| format!("read VSIX entry {index} name: {err}"))?
            .replace('\\', "/");
        if name.ends_with('/') {
            continue;
        }
        let relative = Path::new(&name);
        if relative.is_absolute()
            || relative
                .components()
                .any(|component| !matches!(component, Component::Normal(_)))
        {
            continue;
        }
        if file
            .unix_mode()
            .is_some_and(|mode| mode & 0o170000 == 0o120000)
        {
            continue;
        }
        files += 1;
        if files > MAX_SOURCE_FILES {
            return Err(format!("VSIX contains more than {MAX_SOURCE_FILES} files"));
        }
        let remaining = MAX_SOURCE_BYTES.saturating_sub(total);
        let mut buffer = Vec::new();
        file.by_ref()
            .take(remaining + 1)
            .read_to_end(&mut buffer)
            .map_err(|err| format!("unpack VSIX entry {name}: {err}"))?;
        if buffer.len() as u64 > remaining {
            return Err(format!(
                "VSIX expands beyond the {MAX_SOURCE_BYTES} byte import limit"
            ));
        }
        total += buffer.len() as u64;
        let output = destination.join(relative);
        if let Some(parent) = output.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("create {}: {err}", parent.display()))?;
        }
        fs::write(&output, &buffer).map_err(|err| format!("write {}: {err}", output.display()))?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RemoteSource {
    Npm {
        name: String,
        selector: String,
        registry: Option<String>,
    },
    Git {
        url: String,
        reference: Option<String>,
    },
    Archive {
        url: String,
    },
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let high = (bytes[index + 1] as char).to_digit(16);
            let low = (bytes[index + 2] as char).to_digit(16);
            if let (Some(high), Some(low)) = (high, low) {
                output.push((high * 16 + low) as u8);
                index += 3;
                continue;
            }
        }
        output.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&output).into_owned()
}

fn is_http_url(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let rest = if let Some(rest) = lower.strip_prefix("https://") {
        rest
    } else if let Some(rest) = lower.strip_prefix("http://") {
        rest
    } else {
        return false;
    };
    !rest.is_empty() && !rest.starts_with('/')
}

fn split_git_fragment(value: &str) -> (String, Option<String>) {
    match value.rsplit_once('#') {
        Some((url, reference)) if !reference.trim().is_empty() => {
            (url.trim().to_string(), Some(reference.trim().to_string()))
        }
        _ => (value.trim().to_string(), None),
    }
}

fn is_archive_url_path(url: &str) -> bool {
    let path = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .to_ascii_lowercase();
    path.ends_with(".tgz") || path.ends_with(".tar.gz") || path.ends_with(".tar")
}

fn url_host(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let authority = rest.split('/').next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    authority
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn is_git_host(host: &str) -> bool {
    host == "github.com"
        || host.ends_with(".github.com")
        || host == "gitlab.com"
        || host == "bitbucket.org"
        || host == "codeberg.org"
        || host == "gitee.com"
}

fn parse_npm_spec_parts(value: &str) -> Option<(String, String)> {
    let value = value.trim();
    if value.is_empty() || value.chars().any(char::is_whitespace) {
        return None;
    }
    let (name, selector) = if let Some(rest) = value.strip_prefix('@') {
        let (scope, package_and_selector) = rest.split_once('/')?;
        if scope.is_empty() || package_and_selector.is_empty() {
            return None;
        }
        let (package, selector) = match package_and_selector.rsplit_once('@') {
            Some((package, selector)) if !package.is_empty() => (package, selector),
            _ => (package_and_selector, ""),
        };
        if package.is_empty() || package.contains('/') {
            return None;
        }
        (format!("@{scope}/{package}"), selector.to_string())
    } else {
        match value.rsplit_once('@') {
            Some((name, selector)) if !name.is_empty() => (name.to_string(), selector.to_string()),
            _ => (value.to_string(), String::new()),
        }
    };
    let valid_name = !name.is_empty()
        && (name.starts_with('@') || !name.contains('/'))
        && (name.starts_with('@') || !name.contains('@'))
        && !name.contains('\\')
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '@' | '/' | '.' | '_' | '-'));
    let valid_selector = selector.is_empty()
        || selector.chars().all(|ch| {
            ch.is_ascii_alphanumeric()
                || matches!(
                    ch,
                    '.' | '_' | '-' | '+' | '^' | '~' | '>' | '<' | '=' | '*' | '|'
                )
        });
    if !valid_name || !valid_selector {
        return None;
    }
    Some((name, selector))
}

fn remote_source_from_spec(raw: &str) -> Option<RemoteSource> {
    let value = raw.trim();
    if value.is_empty() {
        return None;
    }
    if let Some(rest) = value.strip_prefix("npm:") {
        let (package_part, registry) = match rest.rsplit_once("?registry=") {
            Some((package_part, encoded)) => {
                let registry = percent_decode(encoded);
                if !is_http_url(&registry) {
                    return None;
                }
                (package_part, Some(registry))
            }
            None => (rest, None),
        };
        return parse_npm_spec_parts(package_part).map(|(name, selector)| RemoteSource::Npm {
            name,
            selector,
            registry,
        });
    }
    if let Some(rest) = value.strip_prefix("github:") {
        let (repo, reference) = split_git_fragment(rest);
        let repo = repo.trim_end_matches('/');
        if repo.is_empty() || repo.matches('/').count() != 1 {
            return None;
        }
        let suffix = if repo.ends_with(".git") { "" } else { ".git" };
        return Some(RemoteSource::Git {
            url: format!("https://github.com/{repo}{suffix}"),
            reference,
        });
    }
    if let Some(rest) = value.strip_prefix("git+") {
        let (url, reference) = split_git_fragment(rest);
        if url.is_empty() {
            return None;
        }
        return Some(RemoteSource::Git { url, reference });
    }
    if value.starts_with("git@") {
        let (url, reference) = split_git_fragment(value);
        return Some(RemoteSource::Git { url, reference });
    }
    if value.starts_with("http://") || value.starts_with("https://") || value.starts_with("ssh://")
    {
        if is_archive_url_path(value) {
            return Some(RemoteSource::Archive {
                url: value.to_string(),
            });
        }
        if value.starts_with("ssh://")
            || value
                .split(['?', '#'])
                .next()
                .unwrap_or(value)
                .to_ascii_lowercase()
                .ends_with(".git")
            || is_git_host(&url_host(value))
        {
            let (url, reference) = split_git_fragment(value);
            return Some(RemoteSource::Git { url, reference });
        }
        return Some(RemoteSource::Archive {
            url: value.to_string(),
        });
    }
    if value.starts_with('.')
        || value.starts_with('/')
        || value.starts_with('\\')
        || value.contains(':')
        || value.contains('\\')
    {
        return None;
    }
    parse_npm_spec_parts(value).map(|(name, selector)| RemoteSource::Npm {
        name,
        selector,
        registry: None,
    })
}

fn npm_package_candidates(name: &str) -> Vec<String> {
    let mut candidates = vec![name.to_string()];
    if !name.starts_with('@') {
        for (index, _) in name.match_indices('-') {
            let scope = &name[..index];
            let package = &name[index + 1..];
            if !scope.is_empty() && !package.is_empty() {
                candidates.push(format!("@{scope}/{package}"));
            }
        }
        // H-Agent plugin ids replace `/` in scoped npm names with `-`;
        // longer scopes such as `@deepseek-ai/...` should be tried before
        // shorter accidental splits.
        candidates[1..].sort_by(|left, right| {
            let left_scope = left.split('/').next().unwrap_or(left).len();
            let right_scope = right.split('/').next().unwrap_or(right).len();
            right_scope.cmp(&left_scope).then_with(|| left.cmp(right))
        });
    }
    candidates
}

fn npm_registries() -> Result<Vec<String>, String> {
    for key in [
        "H_AGENT_NPM_REGISTRY",
        "NPM_CONFIG_REGISTRY",
        "npm_config_registry",
    ] {
        if let Ok(value) = std::env::var(key) {
            let trimmed = value.trim().trim_end_matches('/').to_string();
            if trimmed.is_empty() {
                continue;
            }
            if !is_http_url(&trimmed) {
                return Err(format!(
                    "{key} is not an absolute http(s) registry URL: {trimmed:?}"
                ));
            }
            return Ok(vec![trimmed]);
        }
    }
    Ok(vec![
        "https://registry.npmjs.org".to_string(),
        "https://registry.npmmirror.com".to_string(),
    ])
}

fn percent_encode_component(value: &str) -> String {
    let mut output = String::with_capacity(value.len() + 8);
    for byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'~') {
            output.push(*byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(output, "%{byte:02X}");
        }
    }
    output
}

fn parse_npm_manifest(
    bytes: &[u8],
    selector: &str,
) -> Result<(String, String, Option<String>, Option<String>), String> {
    let document: Value = serde_json::from_slice(bytes)
        .map_err(|err| format!("invalid npm registry response: {err}"))?;
    let versions = document
        .get("versions")
        .and_then(Value::as_object)
        .ok_or_else(|| "npm registry response has no versions map".to_string())?;
    let version = if selector.is_empty() {
        document
            .get("dist-tags")
            .and_then(|tags| tags.get("latest"))
            .and_then(Value::as_str)
            .ok_or_else(|| "npm package has no latest dist-tag".to_string())?
            .to_string()
    } else if let Some(tag) = document
        .get("dist-tags")
        .and_then(|tags| tags.get(selector))
        .and_then(Value::as_str)
    {
        tag.to_string()
    } else if versions.contains_key(selector) {
        selector.to_string()
    } else {
        return Err(format!(
            "version or dist-tag {selector:?} was not found in the npm registry response"
        ));
    };
    let manifest = versions
        .get(&version)
        .ok_or_else(|| format!("npm registry response has no manifest for version {version:?}"))?;
    let dist = manifest
        .get("dist")
        .and_then(Value::as_object)
        .ok_or_else(|| format!("npm manifest for {version:?} has no dist object"))?;
    let tarball = dist
        .get("tarball")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("npm manifest for {version:?} has no dist.tarball"))?
        .to_string();
    if !is_http_url(&tarball) {
        return Err(format!(
            "npm manifest for {version:?} names a non-http tarball URL: {tarball:?}"
        ));
    }
    let shasum = dist
        .get("shasum")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_ascii_lowercase());
    let mut sha256 = None;
    if let Some(integrity) = dist.get("integrity").and_then(Value::as_str) {
        for part in integrity.split_whitespace() {
            if let Some(encoded) = part.strip_prefix("sha256-") {
                if let Some(bytes) = base64_decode(encoded) {
                    sha256 = Some(h_agent_market::sha256_hex(&bytes));
                }
            }
        }
    }
    Ok((version, tarball, shasum, sha256))
}

fn base64_decode(value: &str) -> Option<Vec<u8>> {
    let mut output = Vec::new();
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in value.bytes() {
        if byte == b'=' {
            break;
        }
        let digit = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return None,
        } as u32;
        buffer = (buffer << 6) | digit;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push(((buffer >> bits) & 0xff) as u8);
        }
    }
    Some(output)
}

fn sha1_hex(data: &[u8]) -> String {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in message.as_chunks::<64>().0 {
        let mut words = [0u32; 80];
        for (index, word) in words.iter_mut().take(16).enumerate() {
            let offset = index * 4;
            *word = u32::from_be_bytes([
                chunk[offset],
                chunk[offset + 1],
                chunk[offset + 2],
                chunk[offset + 3],
            ]);
        }
        for index in 16..80 {
            words[index] =
                (words[index - 3] ^ words[index - 8] ^ words[index - 14] ^ words[index - 16])
                    .rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (index, word) in words.iter().enumerate() {
            let (function, constant) = match index {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(function)
                .wrapping_add(e)
                .wrapping_add(constant)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }
    format!("{h0:08x}{h1:08x}{h2:08x}{h3:08x}{h4:08x}")
}

struct NpmResolved {
    registry: String,
    package: String,
    version: String,
    tarball: String,
    shasum: Option<String>,
    sha256: Option<String>,
}

fn resolve_npm_package(
    name: &str,
    selector: &str,
    registry_override: Option<&str>,
) -> Result<NpmResolved, String> {
    let registries = match registry_override {
        Some(registry) if !registry.trim().is_empty() => {
            if !is_http_url(registry.trim()) {
                return Err(format!(
                    "npm registry is not an absolute http(s) URL: {registry:?}"
                ));
            }
            vec![registry.trim().trim_end_matches('/').to_string()]
        }
        _ => npm_registries()?,
    };
    let client = h_agent_net::Client::new(h_agent_net::ClientOptions {
        timeout: Duration::from_secs(30),
        max_bytes: 32 << 20,
        user_agent: concat!("h-agent/", env!("CARGO_PKG_VERSION")).to_string(),
        ..h_agent_net::ClientOptions::default()
    })
    .map_err(|err| format!("create npm registry HTTP client: {err}"))?;
    let candidates = npm_package_candidates(name);
    let mut failures = Vec::new();
    for registry in &registries {
        for candidate in &candidates {
            let url = format!(
                "{}/{}",
                registry.trim_end_matches('/'),
                percent_encode_component(candidate)
            );
            let response = match client.get(&url) {
                Ok(response) => response,
                Err(error) => {
                    failures.push(format!("{registry}: {error}"));
                    break;
                }
            };
            if response.status == 404 || response.status == 403 || response.status == 401 {
                continue;
            }
            if !response.is_success() {
                failures.push(format!(
                    "{registry} ({candidate}): {}",
                    response.error_summary()
                ));
                continue;
            }
            if response.truncated {
                failures.push(format!(
                    "{registry} ({candidate}): metadata exceeded the {} byte limit",
                    32 << 20
                ));
                continue;
            }
            match parse_npm_manifest(&response.body, selector) {
                Ok((version, tarball, shasum, sha256)) => {
                    return Ok(NpmResolved {
                        registry: registry.clone(),
                        package: candidate.clone(),
                        version,
                        tarball,
                        shasum,
                        sha256,
                    });
                }
                Err(error) => failures.push(format!("{registry} ({candidate}): {error}")),
            }
        }
    }
    let spec = if selector.is_empty() {
        name.to_string()
    } else {
        format!("{name}@{selector}")
    };
    Err(format!(
        "could not resolve npm package {spec:?}: {}",
        if failures.is_empty() {
            "package was not found in any configured npm registry".to_string()
        } else {
            failures.join("; ")
        }
    ))
}

fn download_bounded(url: &str, label: &str) -> Result<Vec<u8>, String> {
    let client = h_agent_net::Client::new(h_agent_net::ClientOptions {
        timeout: Duration::from_secs(120),
        max_bytes: usize::try_from(MAX_SOURCE_BYTES).unwrap_or(usize::MAX),
        user_agent: concat!("h-agent/", env!("CARGO_PKG_VERSION")).to_string(),
        ..h_agent_net::ClientOptions::default()
    })
    .map_err(|err| format!("create HTTP client for {label}: {err}"))?;
    let response = client
        .get(url)
        .map_err(|err| format!("download {label} from {url}: {err}"))?;
    if !response.is_success() {
        return Err(format!(
            "download {label} from {url}: {}",
            response.error_summary()
        ));
    }
    if response.truncated || response.body.len() as u64 > MAX_SOURCE_BYTES {
        return Err(format!(
            "{label} is larger than the {MAX_SOURCE_BYTES} byte plugin import limit"
        ));
    }
    Ok(response.body)
}

fn extract_archive_bytes_to_root(
    bytes: &[u8],
    scratch: &Path,
    label: &str,
) -> Result<PathBuf, String> {
    h_agent_market::extract_to(bytes, scratch)
        .map_err(|err| format!("cannot unpack {label}: {err}"))?;
    let root =
        archive_package_root(scratch).map_err(|err| format!("cannot import {label}: {err}"))?;
    root.canonicalize()
        .map_err(|err| format!("cannot resolve {label}: {err}"))
}

fn tail_text(value: &str, limit: usize) -> String {
    let trimmed = value.trim();
    if trimmed.len() <= limit {
        return trimmed.to_string();
    }
    let mut start = trimmed.len() - limit;
    while !trimmed.is_char_boundary(start) && start < trimmed.len() {
        start += 1;
    }
    format!("…{}", &trimmed[start..])
}

fn clone_git_source(url: &str, reference: Option<&str>, scratch: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(scratch)
        .map_err(|err| format!("create git clone workspace {}: {err}", scratch.display()))?;
    let repo = scratch.join("repo");
    let mut command = std::process::Command::new("git");
    command.arg("clone").arg("--depth").arg("1");
    if let Some(reference) = reference {
        command.arg("--branch").arg(reference);
    }
    command
        .arg("--")
        .arg(url)
        .arg(&repo)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "http:https:ssh:git");
    let output = command
        .output()
        .map_err(|err| format!("run git clone {url}: {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "git clone {url} failed: {}",
            tail_text(&format!("{stderr}\n{stdout}"), 800)
        ));
    }
    let root = archive_package_root(scratch)
        .map_err(|err| format!("cannot import git repository {url}: {err}"))?;
    root.canonicalize()
        .map_err(|err| format!("cannot resolve cloned repository {url}: {err}"))
}

fn materialize_remote_source(
    remote: &RemoteSource,
    scratch: &Path,
    raw: &str,
) -> Result<PathBuf, String> {
    match remote {
        RemoteSource::Npm {
            name,
            selector,
            registry,
        } => {
            if selector
                .chars()
                .any(|ch| matches!(ch, '^' | '~' | '>' | '<' | '=' | '*' | '|'))
            {
                return Err(format!(
                    "npm version range {selector:?} is not supported; specify an exact version or a dist-tag such as `latest`"
                ));
            }
            let resolved = resolve_npm_package(name, selector, registry.as_deref())?;
            let bytes = download_bounded(
                &resolved.tarball,
                &format!("npm package {}@{}", resolved.package, resolved.version),
            )?;
            if let Some(expected) = resolved.shasum.as_deref() {
                let actual = sha1_hex(&bytes);
                if !actual.eq_ignore_ascii_case(expected) {
                    return Err(format!(
                        "npm tarball {}@{} failed SHA-1 verification: expected {expected}, got {actual} (registry {})",
                        resolved.package, resolved.version, resolved.registry
                    ));
                }
            }
            if let Some(expected) = resolved.sha256.as_deref() {
                let actual = h_agent_market::sha256_hex(&bytes);
                if !actual.eq_ignore_ascii_case(expected) {
                    return Err(format!(
                        "npm tarball {}@{} failed SHA-256 integrity verification: expected {expected}, got {actual} (registry {})",
                        resolved.package, resolved.version, resolved.registry
                    ));
                }
            }
            extract_archive_bytes_to_root(&bytes, scratch, raw)
        }
        RemoteSource::Archive { url } => {
            let bytes = download_bounded(url, raw)?;
            extract_archive_bytes_to_root(&bytes, scratch, raw)
        }
        RemoteSource::Git { url, reference } => {
            clone_git_source(url, reference.as_deref(), scratch)
        }
    }
}

fn prepare_import_source(
    options: &ImportOptions,
) -> Result<(PathBuf, PathBuf, Option<PathBuf>), String> {
    let raw_source = options.source.to_string_lossy().trim().to_string();
    let looks_remote = !options.source.exists()
        && !raw_source.starts_with("./")
        && !raw_source.starts_with("../")
        && !raw_source.starts_with(".\\")
        && !raw_source.starts_with("..\\")
        && !raw_source.starts_with('/')
        && !raw_source.starts_with('\\')
        && !raw_source
            .as_bytes()
            .get(1)
            .map(|byte| *byte == b':')
            .unwrap_or(false);
    if looks_remote {
        if let Some(remote) = remote_source_from_spec(&raw_source) {
            let recorded = PathBuf::from(&raw_source);
            let scratch = options.data_dir.join(format!(
                ".import-source-{}-{}.tmp",
                std::process::id(),
                nanos()
            ));
            let prepared = materialize_remote_source(&remote, &scratch, &raw_source);
            let root = match prepared {
                Ok(root) => root,
                Err(err) => {
                    let _ = fs::remove_dir_all(&scratch);
                    return Err(err);
                }
            };
            let root = match root.canonicalize() {
                Ok(root) => root,
                Err(err) => {
                    let _ = fs::remove_dir_all(&scratch);
                    return Err(format!(
                        "cannot resolve downloaded plugin {}: {err}",
                        raw_source
                    ));
                }
            };
            return Ok((root, recorded, Some(scratch)));
        }
    }
    let source = options
        .source
        .canonicalize()
        .map_err(|err| format!("cannot read {}: {err}", options.source.display()))?;
    if source.is_dir() {
        return Ok((source.clone(), source, None));
    }
    if is_single_document_file(&source) {
        let metadata = fs::metadata(&source)
            .map_err(|err| format!("cannot read {}: {err}", source.display()))?;
        if metadata.len() > MAX_SOURCE_BYTES {
            return Err(format!(
                "{} is {} bytes, larger than the {} byte plugin import limit",
                source.display(),
                metadata.len(),
                MAX_SOURCE_BYTES
            ));
        }
        let stamp = format!("{}-{}", std::process::id(), nanos());
        let scratch = options.data_dir.join(format!(".import-source-{stamp}.tmp"));
        fs::create_dir_all(&scratch)
            .map_err(|err| format!("create {}: {err}", scratch.display()))?;
        let file_name = source
            .file_name()
            .ok_or_else(|| format!("{} has no file name", source.display()))?;
        let copy = scratch.join(file_name);
        if let Err(err) = fs::copy(&source, &copy) {
            let _ = fs::remove_dir_all(&scratch);
            return Err(format!("copy {}: {err}", source.display()));
        }
        return Ok((scratch.clone(), source, Some(scratch)));
    }
    if is_vsix_archive(&source) {
        let metadata = fs::metadata(&source)
            .map_err(|err| format!("cannot read {}: {err}", source.display()))?;
        if metadata.len() > MAX_SOURCE_BYTES {
            return Err(format!(
                "{} is {} bytes, larger than the {} byte plugin import limit",
                source.display(),
                metadata.len(),
                MAX_SOURCE_BYTES
            ));
        }
        let bytes = fs::read(&source)
            .map_err(|err| format!("cannot read VSIX {}: {err}", source.display()))?;
        let stamp = format!("{}-{}", std::process::id(), nanos());
        let scratch = options.data_dir.join(format!(".import-source-{stamp}.tmp"));
        if scratch.exists() {
            let _ = fs::remove_dir_all(&scratch);
        }
        extract_vsix_to(&bytes, &scratch).map_err(|err| {
            let _ = fs::remove_dir_all(&scratch);
            format!("cannot unpack VSIX {}: {err}", source.display())
        })?;
        let root = match archive_package_root(&scratch) {
            Ok(root) => root,
            Err(err) => {
                let _ = fs::remove_dir_all(&scratch);
                return Err(format!("cannot import {}: {err}", source.display()));
            }
        };
        let root = match root.canonicalize() {
            Ok(root) => root,
            Err(err) => {
                let _ = fs::remove_dir_all(&scratch);
                return Err(format!(
                    "cannot resolve extracted plugin root in {}: {err}",
                    source.display()
                ));
            }
        };
        return Ok((root, source, Some(scratch)));
    }
    if !is_tar_archive(&source) {
        return Err(format!(
            "{} is not a directory, export file, VSIX or .tar/.tar.gz/.tgz archive",
            source.display()
        ));
    }
    let metadata =
        fs::metadata(&source).map_err(|err| format!("cannot read {}: {err}", source.display()))?;
    if metadata.len() > MAX_SOURCE_BYTES {
        return Err(format!(
            "{} is {} bytes, larger than the {} byte plugin import limit",
            source.display(),
            metadata.len(),
            MAX_SOURCE_BYTES
        ));
    }
    let bytes = fs::read(&source)
        .map_err(|err| format!("cannot read archive {}: {err}", source.display()))?;
    let stamp = format!("{}-{}", std::process::id(), nanos());
    let scratch = options.data_dir.join(format!(".import-source-{stamp}.tmp"));
    if scratch.exists() {
        let _ = fs::remove_dir_all(&scratch);
    }
    h_agent_market::extract_to(&bytes, &scratch).map_err(|err| {
        let _ = fs::remove_dir_all(&scratch);
        format!("cannot unpack {}: {err}", source.display())
    })?;
    let root = match archive_package_root(&scratch) {
        Ok(root) => root,
        Err(err) => {
            let _ = fs::remove_dir_all(&scratch);
            return Err(format!("cannot import {}: {err}", source.display()));
        }
    };
    let root = match root.canonicalize() {
        Ok(root) => root,
        Err(err) => {
            let _ = fs::remove_dir_all(&scratch);
            return Err(format!(
                "cannot resolve extracted plugin root in {}: {err}",
                source.display()
            ));
        }
    };
    Ok((root, source, Some(scratch)))
}

fn import_plugin_from(
    options: &ImportOptions,
    source: &Path,
    recorded_source: &Path,
) -> Result<ImportReport, String> {
    let mut plan = plan_import(source, options)?;
    let target = options.plugin_root.join(&plan.name);
    let existing = read_record(&target);
    let old_mcp = existing
        .as_ref()
        .map(|record| record.mcp_servers.clone())
        .unwrap_or_default();
    if target.exists() {
        if !options.force {
            return Err(format!(
                "{} already exists; pass --force to replace it",
                target.display()
            ));
        }
        if existing.is_none() {
            return Err(format!(
                "{} exists and was not created by `h-agent plugin import`; pass --as <name> to install beside it",
                target.display()
            ));
        }
    }

    // Resolve MCP name collisions before anything touches disk. Imported names
    // are prefixed with the plugin name so two packages never silently take
    // over each other's servers.
    let existing_config = read_json_file(&options.config_path)?;
    let (kept_mcp, mcp_skips) =
        resolve_mcp_conflicts(&mut plan.mcp, &old_mcp, existing_config.as_ref());
    plan.skipped.extend(mcp_skips);

    // Skill directories are global under <dataDir>/skills. Replacing a skill is
    // only allowed when the previous import record owns it.
    let skill_root = options.data_dir.join("skills");
    let mut seen_skills = BTreeSet::new();
    if let Some(base) = existing.as_ref() {
        seen_skills.extend(base.skills.iter().cloned());
    }
    for skill in &plan.skills {
        let skill_dir = skill_root.join(&skill.install_name);
        if skill_dir.exists() && !seen_skills.contains(&skill.install_name) {
            return Err(format!(
                "{} already exists and was not installed by an earlier import of {}; \
                 choose a different --as name or move the skill directory away",
                skill_dir.display(),
                plan.name
            ));
        }
        if !seen_skills.insert(skill.install_name.clone()) && existing.is_none() {
            return Err(format!(
                "planned skill name {} is duplicated",
                skill.install_name
            ));
        }
    }

    // Imported agent roles are installed as native experts under
    // <dataDir>/experts. Replacing one is only allowed when the earlier import
    // record owns it, the same ownership rule as skills above.
    let expert_root = options.data_dir.join("experts");
    let mut seen_experts = BTreeSet::new();
    if let Some(base) = existing.as_ref() {
        seen_experts.extend(base.experts.iter().cloned());
    }
    let mut planned_experts = BTreeSet::new();
    for expert in &plan.experts {
        let final_file = expert_root.join(format!("{}.md", expert.install_name));
        if final_file.exists() && !seen_experts.contains(&expert.install_name) {
            return Err(format!(
                "{} already exists and was not installed by an earlier import of {}; \
                 choose a different --as name or move the expert file away",
                final_file.display(),
                plan.name
            ));
        }
        if !planned_experts.insert(expert.install_name.clone()) {
            return Err(format!(
                "planned expert name {} is duplicated",
                expert.install_name
            ));
        }
    }
    // Imported agent roles are installed as native experts under
    // <dataDir>/experts. Replacing one is only allowed when the earlier import
    // record owns it, the same ownership rule as skills above.
    let expert_root = options.data_dir.join("experts");
    let mut seen_experts = BTreeSet::new();
    if let Some(base) = existing.as_ref() {
        seen_experts.extend(base.experts.iter().cloned());
    }
    let mut planned_experts = BTreeSet::new();
    for expert in &plan.experts {
        let final_file = expert_root.join(format!("{}.md", expert.install_name));
        if final_file.exists() && !seen_experts.contains(&expert.install_name) {
            return Err(format!(
                "{} already exists and was not installed by an earlier import of {}; \
                 choose a different --as name or move the expert file away",
                final_file.display(),
                plan.name
            ));
        }
        if !planned_experts.insert(expert.install_name.clone()) {
            return Err(format!(
                "planned expert name {} is duplicated",
                expert.install_name
            ));
        }
    }
    let stale_experts: Vec<String> = existing
        .as_ref()
        .map(|record| {
            record
                .experts
                .iter()
                .filter(|name| !planned_experts.contains(*name) && is_simple_component(name))
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    let report_mcp: Vec<String> = kept_mcp.iter().map(|server| server.name.clone()).collect();
    let report_hooks: Vec<String> = {
        let mut hooks = BTreeSet::new();
        for hook in &plan.hooks {
            hooks.insert(format!("{} -> {}", hook.event, hook.phase));
        }
        hooks.into_iter().collect()
    };
    let report_skills: Vec<String> = plan
        .skills
        .iter()
        .map(|skill| skill.install_name.clone())
        .collect();
    let report_experts: Vec<String> = plan
        .experts
        .iter()
        .map(|expert| expert.install_name.clone())
        .collect();
    let planned_skill_names: BTreeSet<&str> = report_skills.iter().map(String::as_str).collect();
    // Owned skills that the new version no longer ships are moved aside with
    // the commit (and restored on rollback) instead of lingering forever as
    // orphan directories the next import no longer knows about.
    let stale_skills: Vec<String> = existing
        .as_ref()
        .map(|record| {
            record
                .skills
                .iter()
                .filter(|name| {
                    !planned_skill_names.contains(name.as_str()) && is_simple_component(name)
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    let report = ImportReport {
        source: plan.kind.id().to_string(),
        name: plan.name.clone(),
        version: plan.version.clone(),
        description: plan.description.clone(),
        plugin_dir: target.to_string_lossy().into_owned(),
        dry_run: options.dry_run,
        partial: plan.partial,
        skills: report_skills.clone(),
        experts: report_experts.clone(),
        mcp_servers: report_mcp.clone(),
        hooks: report_hooks,
        context: plan.context.clone(),
        skipped: plan.skipped.clone(),
        warnings: plan.warnings.clone(),
    };

    if options.dry_run {
        return Ok(report);
    }

    // Stage every directory before moving anything, so a bad copy fails while
    // the existing installation is still intact.
    fs::create_dir_all(&options.plugin_root)
        .map_err(|err| format!("create {}: {err}", options.plugin_root.display()))?;
    fs::create_dir_all(&skill_root)
        .map_err(|err| format!("create {}: {err}", skill_root.display()))?;
    fs::create_dir_all(&expert_root)
        .map_err(|err| format!("create {}: {err}", expert_root.display()))?;

    let stamp = format!("{}-{}", std::process::id(), nanos());
    let plugin_staging = options
        .plugin_root
        .join(format!(".import-{}-{stamp}.tmp", plan.name));
    if plugin_staging.exists() {
        let _ = fs::remove_dir_all(&plugin_staging);
    }
    let stage_result = (|| -> Result<(), String> {
        stage_plugin(source, &plugin_staging, &plan)?;
        for skill in &plan.skills {
            let staged = skill_root.join(format!(".import-{}-{stamp}.tmp", skill.install_name));
            if staged.exists() {
                let _ = fs::remove_dir_all(&staged);
            }
            stage_skill(&staged, skill)?;
        }
        for expert in &plan.experts {
            let staged = expert_root.join(format!(".import-{}-{stamp}.tmp", expert.install_name));
            if staged.exists() {
                let _ = fs::remove_file(&staged);
            }
            fs::write(&staged, expert.markdown.as_bytes())
                .map_err(|err| format!("write {}: {err}", staged.display()))?;
        }
        Ok(())
    })();
    if let Err(err) = stage_result {
        cleanup_plugin_staging(&plugin_staging, &skill_root, &expert_root, &plan, &stamp);
        return Err(err);
    }

    // The marker must describe the final MCP names and installed skills, and it
    // is written into the staging directory before anything is moved, so a
    // failure to serialize or write it leaves the old installation untouched.
    let record = ImportRecord {
        source: plan.kind.id().to_string(),
        source_path: recorded_source.to_string_lossy().into_owned(),
        name: plan.name.clone(),
        version: plan.version.clone(),
        description: plan.description.clone(),
        imported_at_unix: unix_now(),
        skills: report_skills,
        experts: report_experts.clone(),
        mcp_servers: report_mcp.clone(),
        hooks: plan.hooks.clone(),
        context: plan.context.clone(),
        skipped: plan.skipped.clone(),
        exclude_tools: plan.excluded_tools.clone(),
        mcp_tool_filters: plan.mcp_tool_filters.clone(),
        commands: plan.commands.clone(),
        dsh_runtime: plan.dsh_runtime.clone(),
        vendor_runtime: plan.vendor_runtime.clone(),
    };
    let marker_path = plugin_staging.join(MARKER);
    let marker_bytes = serde_json::to_vec_pretty(&record)
        .map_err(|err| format!("serialize import marker: {err}"))?;
    if let Err(err) = fs::write(&marker_path, marker_bytes) {
        cleanup_plugin_staging(&plugin_staging, &skill_root, &expert_root, &plan, &stamp);
        return Err(format!("write {}: {err}", marker_path.display()));
    }

    // Commit: move old dirs aside, move staged dirs in, then patch config. Any
    // error restores what was moved.
    let plugin_backup = options
        .plugin_root
        .join(format!(".import-{}-previous-{stamp}.tmp", plan.name));
    let mut plugin_installed = false;
    let mut plugin_had_backup = false;
    let mut installed_skills: Vec<PathBuf> = Vec::new();
    let mut skill_backups: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut installed_experts: Vec<PathBuf> = Vec::new();
    let mut expert_backups: Vec<(PathBuf, PathBuf)> = Vec::new();

    let commit_result = (|| -> Result<(), String> {
        if target.exists() {
            move_path(&target, &plugin_backup)?;
            plugin_had_backup = true;
        }
        move_path(&plugin_staging, &target)?;
        plugin_installed = true;

        for skill in &plan.skills {
            let final_dir = skill_root.join(&skill.install_name);
            let staged = skill_root.join(format!(".import-{}-{stamp}.tmp", skill.install_name));
            if final_dir.exists() {
                let backup = skill_root.join(format!(
                    ".import-{}-previous-{stamp}.tmp",
                    skill.install_name
                ));
                move_path(&final_dir, &backup)?;
                skill_backups.push((final_dir.clone(), backup));
            }
            move_path(&staged, &final_dir)?;
            installed_skills.push(final_dir);
        }
        for name in &stale_skills {
            let final_dir = skill_root.join(name);
            if final_dir.exists() {
                let backup = skill_root.join(format!(".import-{}-previous-{stamp}.tmp", name));
                move_path(&final_dir, &backup)?;
                skill_backups.push((final_dir, backup));
            }
        }
        for expert in &plan.experts {
            let final_file = expert_root.join(format!("{}.md", expert.install_name));
            let staged = expert_root.join(format!(".import-{}-{stamp}.tmp", expert.install_name));
            if final_file.exists() {
                let backup = expert_root.join(format!(
                    ".import-{}-previous-{stamp}.tmp",
                    expert.install_name
                ));
                move_path(&final_file, &backup)?;
                expert_backups.push((final_file.clone(), backup));
            }
            move_path(&staged, &final_file)?;
            installed_experts.push(final_file);
        }
        for name in &stale_experts {
            let final_file = expert_root.join(format!("{name}.md"));
            if final_file.exists() {
                let backup = expert_root.join(format!(".import-{}-previous-{stamp}.tmp", name));
                move_path(&final_file, &backup)?;
                expert_backups.push((final_file, backup));
            }
        }

        let servers_to_add = kept_mcp.clone();
        let remove_names: BTreeSet<String> = old_mcp.into_iter().collect();
        let add_names: BTreeSet<String> = report_mcp.iter().cloned().collect();
        if !remove_names.is_empty() || !servers_to_add.is_empty() {
            let mut server_values = Vec::with_capacity(servers_to_add.len());
            for server in &servers_to_add {
                server_values.push(
                    serde_json::to_value(server)
                        .map_err(|err| format!("serialize MCP server: {err}"))?,
                );
            }
            configio::patch_root_at(&options.config_path, |root| {
                let servers = servers_array(root)?;
                servers.retain(|server| {
                    let name = server.get("name").and_then(Value::as_str).unwrap_or("");
                    !remove_names.contains(name) || add_names.contains(name)
                });
                servers.retain(|server| {
                    let name = server.get("name").and_then(Value::as_str).unwrap_or("");
                    !add_names.contains(name)
                });
                servers.extend(server_values.iter().cloned());
                Ok(())
            })
        } else {
            Ok(())
        }
    })();

    if let Err(err) = commit_result {
        for dir in installed_skills.iter().rev() {
            let _ = fs::remove_dir_all(dir);
        }
        for (final_dir, backup) in skill_backups.iter().rev() {
            let _ = fs::remove_dir_all(final_dir);
            let _ = fs::rename(backup, final_dir);
        }
        for file in installed_experts.iter().rev() {
            let _ = fs::remove_file(file);
        }
        for (final_file, backup) in expert_backups.iter().rev() {
            let _ = fs::remove_file(final_file);
            let _ = fs::rename(backup, final_file);
        }
        if plugin_installed {
            let _ = fs::remove_dir_all(&target);
        }
        if plugin_had_backup {
            let _ = fs::rename(&plugin_backup, &target);
        }
        cleanup_plugin_staging(&plugin_staging, &skill_root, &expert_root, &plan, &stamp);
        return Err(err);
    }

    if plugin_had_backup {
        let _ = fs::remove_dir_all(&plugin_backup);
    }
    for (_, backup) in &skill_backups {
        let _ = fs::remove_dir_all(backup);
    }
    for (_, backup) in &expert_backups {
        let _ = fs::remove_file(backup);
    }
    for skill in &plan.skills {
        let staged = skill_root.join(format!(".import-{}-{stamp}.tmp", skill.install_name));
        if staged.exists() {
            let _ = fs::remove_dir_all(&staged);
        }
    }
    for expert in &plan.experts {
        let staged = expert_root.join(format!(".import-{}-{stamp}.tmp", expert.install_name));
        if staged.exists() {
            let _ = fs::remove_file(&staged);
        }
    }

    Ok(report)
}

fn cleanup_plugin_staging(
    staging: &Path,
    skill_root: &Path,
    expert_root: &Path,
    plan: &Plan,
    stamp: &str,
) {
    let _ = fs::remove_dir_all(staging);
    for skill in &plan.skills {
        let _ = fs::remove_dir_all(
            skill_root.join(format!(".import-{}-{stamp}.tmp", skill.install_name)),
        );
    }
    for expert in &plan.experts {
        let _ = fs::remove_file(
            expert_root.join(format!(".import-{}-{stamp}.tmp", expert.install_name)),
        );
    }
}

fn stage_plugin(source: &Path, staging: &Path, plan: &Plan) -> Result<(), String> {
    fs::create_dir_all(staging).map_err(|err| format!("create {}: {err}", staging.display()))?;
    let mut stats = CopyStats::default();
    copy_tree(source, staging, &mut stats, true)?;

    match plan.kind {
        SourceKind::Native => {
            // Drop a stale marker shipped inside the source so validation reads
            // the upstream manifest, not a copied record from another machine.
            let stale = staging.join(MARKER);
            if stale.is_file() {
                let _ = fs::remove_file(stale);
            }
            h_agent_plugin::manifest::read(staging).map_err(|err| {
                format!(
                    "source plugin.json is not valid for H-Agent: {}",
                    err.message()
                )
            })?;
        }
        _ => {
            let current = staging.join("plugin.json");
            if current.is_file() {
                let preserved = staging.join(".h-agent-upstream-plugin.json");
                fs::copy(&current, &preserved)
                    .map_err(|err| format!("preserve {}: {err}", current.display()))?;
            }
            let version = if plan.version.is_empty() {
                "0.0.0"
            } else {
                plan.version.as_str()
            };
            let commands: Vec<Value> = plan
                .commands
                .iter()
                .map(|command| {
                    let mut item = serde_json::Map::new();
                    item.insert("name".into(), json!(command.name));
                    item.insert("description".into(), json!(command.description));
                    item.insert("tool".into(), json!(command_tool_name(&command.name)));
                    if let Some(hint) = command
                        .argument_hint
                        .as_deref()
                        .filter(|hint| !hint.trim().is_empty())
                    {
                        item.insert("argumentHint".into(), json!(hint));
                    }
                    Value::Object(item)
                })
                .collect();
            let mut manifest = json!({
                "name": plan.name,
                "version": version,
                "description": plan.description,
                "homepage": plan.homepage,
                "runtime": "node",
                "entry": "adapter.mjs",
                "permissions": generated_permissions(plan),
                "commands": commands,
            });
            if plan.dsh_client.is_some() {
                if let Some(object) = manifest.as_object_mut() {
                    object.insert(
                        "contributes".into(),
                        json!({ "client": { "entry": "h-agent-dsh-client.js" } }),
                    );
                }
            }
            let manifest_path = staging.join("plugin.json");
            fs::write(
                &manifest_path,
                serde_json::to_vec_pretty(&manifest)
                    .map_err(|err| format!("serialize {}: {err}", manifest_path.display()))?,
            )
            .map_err(|err| format!("write {}: {err}", manifest_path.display()))?;
            let adapter = staging.join("adapter.mjs");
            fs::write(&adapter, ADAPTER_TEMPLATE)
                .map_err(|err| format!("write {}: {err}", adapter.display()))?;
            if !plan.dsh_runtime.is_empty() {
                for (name, body) in [
                    ("cordis_runtime.mjs", DSH_RUNTIME_TEMPLATE),
                    ("cordis_tsx.mjs", DSH_TSX_TEMPLATE),
                    ("cordis_ts_loader.mjs", DSH_TS_LOADER_TEMPLATE),
                    ("sucrase.bundle.cjs", DSH_SUCRASE_TEMPLATE),
                ] {
                    let path = staging.join(name);
                    fs::write(&path, body)
                        .map_err(|err| format!("write {}: {err}", path.display()))?;
                }
                write_dsh_shims(staging)?;
            }
            if let Some(client) = &plan.dsh_client {
                write_dsh_client(staging, client)?;
            }
            if let Some(context) = &plan.generated_context {
                fs::write(staging.join("h-agent-context.md"), context)
                    .map_err(|err| format!("write generated context: {err}"))?;
            }
            if let Some(runtime) = &plan.vendor_runtime {
                fs::write(staging.join("vendor_runtime.mjs"), VENDOR_RUNTIME_TEMPLATE)
                    .map_err(|err| format!("write vendor runtime: {err}"))?;
                fs::write(staging.join("sucrase.bundle.cjs"), DSH_SUCRASE_TEMPLATE)
                    .map_err(|err| format!("write sucrase bundle: {err}"))?;
                write_vendor_shims(staging, runtime)?;
            }
        }
    }
    Ok(())
}

fn write_dsh_client(staging: &Path, client: &DshClientPlan) -> Result<(), String> {
    let source_path = staging.join(&client.relative);
    let bytes = fs::read(&source_path)
        .map_err(|err| format!("read DSH client bundle {}: {err}", source_path.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    let mode = if text.contains("__ModuleLoader__") {
        "loader"
    } else if text.contains("export ")
        || text.contains("export{")
        || text.contains("export default")
        || text.contains("import ")
        || text.contains("import{")
    {
        "esm"
    } else {
        "loader"
    };
    let client_dir = staging.join("client");
    fs::create_dir_all(&client_dir)
        .map_err(|err| format!("create {}: {err}", client_dir.display()))?;
    let bundle_dir = Path::new(&client.relative)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    for sidecar in &client.sidecars {
        let source = staging.join(&bundle_dir).join(sidecar);
        let destination = client_dir.join(sidecar);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("create {}: {err}", parent.display()))?;
        }
        fs::copy(&source, &destination).map_err(|err| {
            format!(
                "copy DSH client sidecar {} to {}: {err}",
                source.display(),
                destination.display()
            )
        })?;
    }
    let bundle_path = client_dir.join("h-agent-dsh-bundle.js");
    fs::write(&bundle_path, &bytes)
        .map_err(|err| format!("write {}: {err}", bundle_path.display()))?;
    if mode == "esm" {
        rewrite_dsh_esm_assets(&client_dir, &client.package_name)?;
    }
    let package_literal = serde_json::to_string(&client.package_name)
        .map_err(|err| format!("serialize DSH package name: {err}"))?;
    let mode_literal =
        serde_json::to_string(mode).map_err(|err| format!("serialize DSH client mode: {err}"))?;
    let script = DSH_CLIENT_TEMPLATE
        .replace("__HA_DSH_PACKAGE_NAME__", &package_literal)
        .replace("__HA_DSH_BUNDLE_MODE__", &mode_literal);
    let adapter = client_dir.join("h-agent-dsh-client.js");
    fs::write(&adapter, script).map_err(|err| format!("write {}: {err}", adapter.display()))
}

fn write_vendor_shims(staging: &Path, runtime: &VendorRuntimePlan) -> Result<(), String> {
    if runtime.kind == "vscode" {
        let dir = staging.join("node_modules").join("vscode");
        fs::create_dir_all(&dir).map_err(|err| format!("create {}: {err}", dir.display()))?;
        let package_json = serde_json::json!({
            "name": "vscode",
            "version": "0.0.0-h-agent",
            "main": "index.cjs",
            "exports": {
                ".": {
                    "import": "./index.mjs",
                    "require": "./index.cjs",
                    "default": "./index.cjs"
                }
            }
        });
        fs::write(
            dir.join("package.json"),
            serde_json::to_vec_pretty(&package_json)
                .map_err(|err| format!("serialize vscode shim: {err}"))?,
        )
        .map_err(|err| format!("write vscode shim package.json: {err}"))?;
        fs::write(dir.join("index.cjs"), VSCODE_SHIM_CJS)
            .map_err(|err| format!("write vscode shim: {err}"))?;
        fs::write(dir.join("index.mjs"), VSCODE_SHIM_ESM)
            .map_err(|err| format!("write vscode shim ESM facade: {err}"))?;
        return Ok(());
    }
    let shims: Vec<(&str, &str)> = match runtime.kind.as_str() {
        "cline" => vec![(
            "@cline/sdk",
            r#"export function createTool(definition) {
  const tool = definition && typeof definition === "object" ? definition : {};
  if (!tool.inputSchema && tool.parameters) tool.inputSchema = tool.parameters;
  if (!tool.parameters && tool.inputSchema) tool.parameters = tool.inputSchema;
  return tool;
}
export function defineTool(definition) { return createTool(definition); }
export const types = {};
export default { createTool, defineTool, types };
"#,
        )],
        "opencode" => vec![
            (
                "@opencode/plugin",
                r#"export const Plugin = {
  define(definition) { return { ...(definition || {}), __opencodeDefine: true }; },
};
export function define(definition) { return Plugin.define(definition); }
export default { Plugin, define };
"#,
            ),
            (
                "@opencode-ai/plugin",
                r#"export const Plugin = {
  define(definition) { return { ...(definition || {}), __opencodeDefine: true }; },
};
export function define(definition) { return Plugin.define(definition); }
export default { Plugin, define };
"#,
            ),
        ],
        _ => return Ok(()),
    };
    for (package, source) in shims {
        let dir = staging.join("node_modules").join(package);
        fs::create_dir_all(&dir).map_err(|err| format!("create {}: {err}", dir.display()))?;
        let package_json = serde_json::json!({
            "name": package,
            "version": "0.0.0-h-agent",
            "type": "module",
            "main": "index.mjs",
            "exports": { ".": "./index.mjs" }
        });
        fs::write(
            dir.join("package.json"),
            serde_json::to_vec_pretty(&package_json)
                .map_err(|err| format!("serialize {package} shim: {err}"))?,
        )
        .map_err(|err| format!("write {package} shim package.json: {err}"))?;
        fs::write(dir.join("index.mjs"), source)
            .map_err(|err| format!("write {package} shim: {err}"))?;
    }
    Ok(())
}

// ---- native ESM client bundles -------------------------------------------
//
// DSH's own loader bundles use `window.__ModuleLoader__` and receive a
// `require` function, so bare package names resolve through the adapter's
// module table. A plain browser ES module cannot do that: `import ... from
// "react"` asks the browser to fetch `/react`. For ESM bundles we rewrite every
// bare static/dynamic import specifier to a generated shim module that reads
// the same adapter module table at runtime. Relative chunks and assets stay
// untouched and keep resolving through their original paths.

#[derive(Clone, Copy, PartialEq, Eq)]
enum JsTokenKind {
    Ident,
    String,
    Template,
    Punct,
    Regex,
}

#[derive(Clone, Copy)]
struct JsToken {
    kind: JsTokenKind,
    start: usize,
    end: usize,
}

fn js_word_allows_regex(word: &str) -> bool {
    matches!(
        word,
        "return"
            | "throw"
            | "case"
            | "delete"
            | "void"
            | "typeof"
            | "instanceof"
            | "in"
            | "of"
            | "new"
            | "yield"
            | "await"
            | "else"
            | "do"
    )
}

fn js_tokens(source: &str) -> Vec<JsToken> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut tokens = Vec::new();
    let mut index = 0usize;
    while index < len {
        let byte = bytes[index];
        if byte.is_ascii_whitespace() {
            index += 1;
            continue;
        }
        if byte == b'/' && index + 1 < len && bytes[index + 1] == b'/' {
            index += 2;
            while index < len && bytes[index] != b'\n' && bytes[index] != b'\r' {
                index += 1;
            }
            continue;
        }
        if byte == b'/' && index + 1 < len && bytes[index + 1] == b'*' {
            index += 2;
            while index + 1 < len && !(bytes[index] == b'*' && bytes[index + 1] == b'/') {
                index += 1;
            }
            index = (index + 2).min(len);
            continue;
        }
        let start = index;
        if byte == b'\'' || byte == b'"' {
            index += 1;
            while index < len {
                if bytes[index] == b'\\' {
                    index = (index + 2).min(len);
                    continue;
                }
                if bytes[index] == byte {
                    index += 1;
                    break;
                }
                index += 1;
            }
            tokens.push(JsToken {
                kind: JsTokenKind::String,
                start,
                end: index,
            });
            continue;
        }
        if byte == b'`' {
            index += 1;
            while index < len {
                if bytes[index] == b'\\' {
                    index = (index + 2).min(len);
                    continue;
                }
                if bytes[index] == b'`' {
                    index += 1;
                    break;
                }
                index += 1;
            }
            tokens.push(JsToken {
                kind: JsTokenKind::Template,
                start,
                end: index,
            });
            continue;
        }
        if byte == b'/' {
            let regex_allowed = match tokens.last() {
                None => true,
                Some(previous) => match previous.kind {
                    JsTokenKind::Ident => {
                        js_word_allows_regex(&source[previous.start..previous.end])
                    }
                    JsTokenKind::String | JsTokenKind::Template | JsTokenKind::Regex => false,
                    JsTokenKind::Punct => !matches!(
                        &source[previous.start..previous.end],
                        ")" | "]" | "++" | "--" | "."
                    ),
                },
            };
            if regex_allowed {
                index += 1;
                let mut in_class = false;
                while index < len {
                    let current = bytes[index];
                    if current == b'\\' {
                        index = (index + 2).min(len);
                        continue;
                    }
                    if current == b'[' {
                        in_class = true;
                    } else if current == b']' {
                        in_class = false;
                    } else if current == b'/' && !in_class {
                        index += 1;
                        while index < len
                            && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
                        {
                            index += 1;
                        }
                        break;
                    } else if current == b'\n' || current == b'\r' {
                        break;
                    }
                    index += 1;
                }
                tokens.push(JsToken {
                    kind: JsTokenKind::Regex,
                    start,
                    end: index,
                });
                continue;
            }
        }
        if byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$' || byte >= 0x80 {
            index += 1;
            while index < len {
                let current = bytes[index];
                if current.is_ascii_alphanumeric()
                    || current == b'_'
                    || current == b'$'
                    || current >= 0x80
                {
                    index += 1;
                } else {
                    break;
                }
            }
            tokens.push(JsToken {
                kind: JsTokenKind::Ident,
                start,
                end: index,
            });
            continue;
        }
        let width = source[index..]
            .chars()
            .next()
            .map(char::len_utf8)
            .unwrap_or(1);
        index += width;
        tokens.push(JsToken {
            kind: JsTokenKind::Punct,
            start,
            end: index,
        });
    }
    tokens
}

fn js_string_value(source: &str, token: &JsToken) -> Option<String> {
    if token.kind != JsTokenKind::String || token.end <= token.start + 1 {
        return None;
    }
    let inner = source.get(token.start + 1..token.end - 1)?;
    Some(
        inner
            .replace("\\/", "/")
            .replace("\\\"", "\"")
            .replace("\\'", "'"),
    )
}

fn is_bare_esm_specifier(specifier: &str) -> bool {
    let value = specifier.trim();
    if value.is_empty() || value.starts_with('.') || value.starts_with('/') {
        return false;
    }
    if value.starts_with("data:") || value.starts_with("blob:") || value.contains("://") {
        return false;
    }
    true
}

fn esm_shim_file_name(specifier: &str) -> String {
    let mut name = String::from("m-");
    for byte in specifier.as_bytes() {
        use std::fmt::Write as _;
        let _ = write!(name, "{byte:02x}");
    }
    name.push_str(".mjs");
    name
}

fn esm_shim_relative(from_relative: &str, specifier: &str) -> String {
    let depth = Path::new(from_relative)
        .parent()
        .map(|parent| {
            parent
                .components()
                .filter(|component| matches!(component, Component::Normal(_)))
                .count()
        })
        .unwrap_or(0);
    let mut path = String::new();
    if depth == 0 {
        path.push_str("./");
    } else {
        for _ in 0..depth {
            path.push_str("../");
        }
    }
    path.push_str("h-agent-dsh-shims/");
    path.push_str(&esm_shim_file_name(specifier));
    path
}

fn react_namespace_exports(specifier: &str) -> &'static [&'static str] {
    match specifier {
        "react" => &[
            "Children",
            "Component",
            "Fragment",
            "Profiler",
            "PureComponent",
            "StrictMode",
            "Suspense",
            "act",
            "cloneElement",
            "createContext",
            "createElement",
            "createFactory",
            "createRef",
            "forwardRef",
            "isValidElement",
            "lazy",
            "memo",
            "startTransition",
            "use",
            "useActionState",
            "useCallback",
            "useContext",
            "useDebugValue",
            "useDeferredValue",
            "useEffect",
            "useId",
            "useImperativeHandle",
            "useInsertionEffect",
            "useLayoutEffect",
            "useMemo",
            "useOptimistic",
            "useReducer",
            "useRef",
            "useState",
            "useSyncExternalStore",
            "useTransition",
            "version",
        ],
        "react/jsx-runtime" | "react/jsx-dev-runtime" => {
            &["Fragment", "jsx", "jsxs", "jsxDEV", "createElement"]
        }
        "react-dom" => &[
            "createPortal",
            "findDOMNode",
            "flushSync",
            "render",
            "unmountComponentAtNode",
            "unstable_batchedUpdates",
            "version",
        ],
        "react-dom/client" => &["createRoot", "hydrateRoot"],
        _ => &[],
    }
}

type EsmRequests = BTreeMap<String, BTreeSet<String>>;

fn remember_esm_request(requests: &mut EsmRequests, specifier: &str, name: &str) {
    requests
        .entry(specifier.to_string())
        .or_default()
        .insert(name.to_string());
}

fn remember_namespace_exports(requests: &mut EsmRequests, specifier: &str) {
    for name in react_namespace_exports(specifier) {
        remember_esm_request(requests, specifier, name);
    }
}

fn collect_import_clause_names(
    source: &str,
    tokens: &[JsToken],
    start: usize,
    end: usize,
    requests: &mut EsmRequests,
    specifier: &str,
) {
    let mut in_braces = false;
    let mut expect_name = false;
    let mut seen_alias = false;
    let mut default_seen = false;
    let mut namespace = false;
    let mut namespace_as = false;
    let mut index = start;
    while index < end {
        let token = tokens[index];
        let text = &source[token.start..token.end];
        if token.kind == JsTokenKind::Punct && text == "{" {
            in_braces = true;
            expect_name = true;
            seen_alias = false;
        } else if token.kind == JsTokenKind::Punct && text == "}" {
            in_braces = false;
        } else if namespace && !in_braces {
            // `* as ns`: skip `as` and the namespace binding so it is not
            // mistaken for a default import.
            if token.kind == JsTokenKind::Ident && text == "as" {
                namespace_as = true;
            } else if namespace_as {
                namespace_as = false;
            }
        } else if in_braces {
            if token.kind == JsTokenKind::Punct && text == "," {
                expect_name = true;
                seen_alias = false;
            } else if token.kind == JsTokenKind::Ident {
                if text == "as" {
                    seen_alias = true;
                } else if text == "type" && expect_name {
                    // Type-only import specifier; browsers never see one in a
                    // built bundle, but skipping it keeps the parser harmless.
                } else if expect_name && !seen_alias {
                    remember_esm_request(requests, specifier, text);
                    expect_name = false;
                }
            } else if token.kind == JsTokenKind::String && expect_name {
                if let Some(name) = js_string_value(source, &token) {
                    remember_esm_request(requests, specifier, &name);
                }
                expect_name = false;
            }
        } else if token.kind == JsTokenKind::Punct && text == "*" {
            namespace = true;
        } else if token.kind == JsTokenKind::Ident {
            if text == "from" {
                break;
            }
            if !default_seen && text != "as" {
                remember_esm_request(requests, specifier, "default");
                default_seen = true;
            }
        }
        index += 1;
    }
    if namespace {
        remember_namespace_exports(requests, specifier);
        // A namespace-only import may never touch a member in the source that
        // is scanned here (or may only pass the namespace object around). Keep
        // an entry so the rewritten specifier always has a generated shim;
        // an empty set still emits the default export and avoids a dangling
        // `h-agent-dsh-shims/...` import at runtime.
        requests.entry(specifier.to_string()).or_default();
    }
}

fn collect_export_clause_names(
    source: &str,
    tokens: &[JsToken],
    start: usize,
    end: usize,
    requests: &mut EsmRequests,
    specifier: &str,
) {
    let mut expect_name = false;
    let mut seen_alias = false;
    let mut index = start;
    while index < end {
        let token = tokens[index];
        let text = &source[token.start..token.end];
        if token.kind == JsTokenKind::Punct && (text == "{" || text == ",") {
            expect_name = true;
            seen_alias = false;
        } else if token.kind == JsTokenKind::Ident {
            if text == "as" {
                seen_alias = true;
            } else if expect_name && !seen_alias {
                remember_esm_request(requests, specifier, text);
                expect_name = false;
            }
        } else if token.kind == JsTokenKind::String && expect_name {
            if let Some(name) = js_string_value(source, &token) {
                remember_esm_request(requests, specifier, &name);
            }
            expect_name = false;
        }
        index += 1;
    }
}

fn collect_esm_namespace_uses(source: &str, tokens: &[JsToken], requests: &mut EsmRequests) {
    // `import * as ns from 'pkg'` followed by `ns.Component` needs
    // `Component` to exist as a named export in the generated ESM shim,
    // otherwise the browser refuses to link the shim before any code runs.
    // Record the concrete member names the file actually touches.
    let mut namespaces: Vec<(String, String)> = Vec::new();
    let mut index = 0usize;
    while index + 5 < tokens.len() {
        let token = tokens[index];
        if token.kind != JsTokenKind::Ident || &source[token.start..token.end] != "import" {
            index += 1;
            continue;
        }
        let star = tokens[index + 1];
        let kw_as = tokens[index + 2];
        let binding = tokens[index + 3];
        let from = tokens[index + 4];
        let spec = tokens[index + 5];
        if star.kind == JsTokenKind::Punct
            && &source[star.start..star.end] == "*"
            && kw_as.kind == JsTokenKind::Ident
            && &source[kw_as.start..kw_as.end] == "as"
            && binding.kind == JsTokenKind::Ident
            && from.kind == JsTokenKind::Ident
            && &source[from.start..from.end] == "from"
            && spec.kind == JsTokenKind::String
        {
            if let Some(specifier) = js_string_value(source, &spec) {
                if is_bare_esm_specifier(&specifier) {
                    namespaces.push((source[binding.start..binding.end].to_string(), specifier));
                }
            }
        }
        index += 1;
    }
    if namespaces.is_empty() {
        return;
    }
    let mut index = 0usize;
    while index + 2 < tokens.len() {
        let token = tokens[index];
        if token.kind != JsTokenKind::Ident {
            index += 1;
            continue;
        }
        let name = &source[token.start..token.end];
        let Some((_, specifier)) = namespaces.iter().find(|(binding, _)| binding == name) else {
            index += 1;
            continue;
        };
        let dot = tokens[index + 1];
        let property = tokens[index + 2];
        if dot.kind == JsTokenKind::Punct && &source[dot.start..dot.end] == "." {
            if property.kind == JsTokenKind::Ident {
                remember_esm_request(requests, specifier, &source[property.start..property.end]);
            }
        } else if dot.kind == JsTokenKind::Punct
            && &source[dot.start..dot.end] == "["
            && property.kind == JsTokenKind::String
        {
            if let Some(property_name) = js_string_value(source, &property) {
                remember_esm_request(requests, specifier, &property_name);
            }
        }
        index += 1;
    }
}

fn rewrite_esm_source(source: &str, from_relative: &str, requests: &mut EsmRequests) -> String {
    let tokens = js_tokens(source);
    collect_esm_namespace_uses(source, &tokens, requests);
    let mut replacements: Vec<(usize, usize, String)> = Vec::new();
    let mut index = 0usize;
    while index < tokens.len() {
        let token = tokens[index];
        if token.kind != JsTokenKind::Ident {
            index += 1;
            continue;
        }
        let word = &source[token.start..token.end];
        if word == "import" {
            let previous_is_dot = index > 0
                && tokens[index - 1].kind == JsTokenKind::Punct
                && &source[tokens[index - 1].start..tokens[index - 1].end] == ".";
            if previous_is_dot {
                index += 1;
                continue;
            }
            let Some(next) = tokens.get(index + 1).copied() else {
                index += 1;
                continue;
            };
            let next_text = &source[next.start..next.end];
            if next.kind == JsTokenKind::String {
                if let Some(specifier) = js_string_value(source, &next) {
                    if is_bare_esm_specifier(&specifier) {
                        remember_esm_request(requests, &specifier, "default");
                        replacements.push((
                            next.start,
                            next.end,
                            format!("\"{}\"", esm_shim_relative(from_relative, &specifier)),
                        ));
                    }
                }
                index += 1;
                continue;
            }
            if next.kind == JsTokenKind::Punct && next_text == "(" {
                if let Some(spec) = tokens.get(index + 2).copied() {
                    if spec.kind == JsTokenKind::String {
                        if let Some(specifier) = js_string_value(source, &spec) {
                            if is_bare_esm_specifier(&specifier) {
                                remember_esm_request(requests, &specifier, "default");
                                replacements.push((
                                    spec.start,
                                    spec.end,
                                    format!("\"{}\"", esm_shim_relative(from_relative, &specifier)),
                                ));
                            }
                        }
                    }
                }
                index += 1;
                continue;
            }
            if next.kind == JsTokenKind::Punct && next_text == "." {
                index += 1;
                continue;
            }
            // Static import declaration: find `from "<spec>"`.
            let mut cursor = index + 1;
            while cursor + 1 < tokens.len() {
                let candidate = tokens[cursor];
                let candidate_text = &source[candidate.start..candidate.end];
                if candidate.kind == JsTokenKind::Punct && candidate_text == ";" {
                    break;
                }
                if candidate.kind == JsTokenKind::Ident && candidate_text == "from" {
                    let spec_token = tokens[cursor + 1];
                    if spec_token.kind == JsTokenKind::String {
                        if let Some(specifier) = js_string_value(source, &spec_token) {
                            if is_bare_esm_specifier(&specifier) {
                                collect_import_clause_names(
                                    source,
                                    &tokens,
                                    index + 1,
                                    cursor,
                                    requests,
                                    &specifier,
                                );
                                replacements.push((
                                    spec_token.start,
                                    spec_token.end,
                                    format!("\"{}\"", esm_shim_relative(from_relative, &specifier)),
                                ));
                            }
                        }
                        index = cursor + 1;
                        break;
                    }
                }
                cursor += 1;
            }
            if cursor + 1 >= tokens.len() {
                index += 1;
            } else {
                index = index.max(cursor + 1);
            }
            continue;
        }
        if word == "export" {
            let Some(next) = tokens.get(index + 1).copied() else {
                break;
            };
            let next_text = &source[next.start..next.end];
            if next.kind == JsTokenKind::Punct && next_text == "{" {
                // `export { a as b } from "spec"`.
                let mut cursor = index + 2;
                let mut close = None;
                while cursor < tokens.len() {
                    let token = tokens[cursor];
                    let text = &source[token.start..token.end];
                    if token.kind == JsTokenKind::Punct && text == "}" {
                        close = Some(cursor);
                        break;
                    }
                    cursor += 1;
                }
                if let Some(close_index) = close {
                    if close_index + 2 < tokens.len() {
                        let from_token = tokens[close_index + 1];
                        let spec_token = tokens[close_index + 2];
                        if from_token.kind == JsTokenKind::Ident
                            && &source[from_token.start..from_token.end] == "from"
                            && spec_token.kind == JsTokenKind::String
                        {
                            if let Some(specifier) = js_string_value(source, &spec_token) {
                                if is_bare_esm_specifier(&specifier) {
                                    collect_export_clause_names(
                                        source,
                                        &tokens,
                                        index + 1,
                                        close_index + 1,
                                        requests,
                                        &specifier,
                                    );
                                    replacements.push((
                                        spec_token.start,
                                        spec_token.end,
                                        format!(
                                            "\"{}\"",
                                            esm_shim_relative(from_relative, &specifier)
                                        ),
                                    ));
                                }
                            }
                            index = close_index + 2;
                            continue;
                        }
                    }
                    index = close_index + 1;
                    continue;
                }
            } else if next.kind == JsTokenKind::Punct && next_text == "*" {
                let mut cursor = index + 2;
                if cursor < tokens.len()
                    && tokens[cursor].kind == JsTokenKind::Ident
                    && &source[tokens[cursor].start..tokens[cursor].end] == "as"
                {
                    cursor += 1;
                    if cursor < tokens.len() {
                        cursor += 1;
                    }
                }
                if cursor + 1 < tokens.len()
                    && tokens[cursor].kind == JsTokenKind::Ident
                    && &source[tokens[cursor].start..tokens[cursor].end] == "from"
                    && tokens[cursor + 1].kind == JsTokenKind::String
                {
                    let spec_token = tokens[cursor + 1];
                    if let Some(specifier) = js_string_value(source, &spec_token) {
                        if is_bare_esm_specifier(&specifier) {
                            remember_namespace_exports(requests, &specifier);
                            replacements.push((
                                spec_token.start,
                                spec_token.end,
                                format!("\"{}\"", esm_shim_relative(from_relative, &specifier)),
                            ));
                        }
                    }
                    index = cursor + 1;
                    continue;
                }
            }
            index += 1;
            continue;
        }
        index += 1;
    }
    if replacements.is_empty() {
        return source.to_string();
    }
    replacements.sort_by_key(|(start, _, _)| *start);
    let mut output = String::with_capacity(source.len() + 64);
    let mut cursor = 0usize;
    for (start, end, replacement) in replacements {
        if start < cursor || end > source.len() {
            continue;
        }
        output.push_str(&source[cursor..start]);
        output.push_str(&replacement);
        cursor = end;
    }
    output.push_str(&source[cursor..]);
    output
}

fn collect_esm_asset_files(directory: &Path) -> Vec<String> {
    fn walk(root: &Path, current: &Path, files: &mut Vec<String>) {
        let Ok(entries) = fs::read_dir(current) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                if entry.file_name().to_string_lossy() == "h-agent-dsh-shims" {
                    continue;
                }
                walk(root, &path, files);
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let extension = path
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if extension != "js" && extension != "mjs" {
                continue;
            }
            if let Ok(relative) = path.strip_prefix(root) {
                files.push(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut files = Vec::new();
    walk(directory, directory, &mut files);
    files.sort();
    files
}

fn rewrite_dsh_esm_assets(client_dir: &Path, package_name: &str) -> Result<(), String> {
    let mut requests: EsmRequests = BTreeMap::new();
    for relative in collect_esm_asset_files(client_dir) {
        let path = client_dir.join(&relative);
        let bytes = fs::read(&path)
            .map_err(|err| format!("read DSH client asset {}: {err}", path.display()))?;
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        let rewritten = rewrite_esm_source(&text, &relative, &mut requests);
        if rewritten != text {
            fs::write(&path, rewritten)
                .map_err(|err| format!("write {}: {err}", path.display()))?;
        }
    }
    if requests.is_empty() {
        return Ok(());
    }
    let shim_dir = client_dir.join("h-agent-dsh-shims");
    fs::create_dir_all(&shim_dir).map_err(|err| format!("create {}: {err}", shim_dir.display()))?;
    let package_literal = serde_json::to_string(package_name)
        .map_err(|err| format!("serialize DSH package name: {err}"))?;
    for (specifier, names) in requests {
        let spec_literal = serde_json::to_string(&specifier)
            .map_err(|err| format!("serialize module specifier: {err}"))?;
        let mut script = String::new();
        script.push_str(
            "// Generated by h-agent plugin import for a native ESM DSH client bundle.\n",
        );
        script.push_str("const __registry = globalThis.__H_AGENT_DSH_ESM_MODULES__;\n");
        script.push_str("const __resolve = __registry && typeof __registry.get === 'function' ? __registry.get(");
        script.push_str(&package_literal);
        script.push_str(") : undefined;\n");
        script.push_str("const __mod = (typeof __resolve === 'function' ? __resolve(");
        script.push_str(&spec_literal);
        script.push_str(") : undefined) || {};\n");
        let mut counter = 0usize;
        for name in names {
            if name == "default" {
                continue;
            }
            let key_literal = serde_json::to_string(&name)
                .map_err(|err| format!("serialize module export name: {err}"))?;
            let alias = format!("__ha_export_{counter}");
            counter += 1;
            script.push_str(&format!("const {alias} = __mod[{key_literal}];\n"));
            script.push_str(&format!("export {{ {alias} as {name} }};\n"));
        }
        script.push_str("export default __mod.default !== undefined ? __mod.default : __mod;\n");
        let path = shim_dir.join(esm_shim_file_name(&specifier));
        fs::write(&path, script).map_err(|err| format!("write {}: {err}", path.display()))?;
    }
    Ok(())
}

/// Make the Cordis compatibility packages resolvable without overwriting a
/// bundle's own dependencies. Node walks up from an imported module to these
/// `node_modules` directories, so the original plugin files stay untouched.
fn write_dsh_shims(staging: &Path) -> Result<(), String> {
    let root = staging.join("node_modules");
    let files: [(&str, &str); 20] = [
        ("@deepseek-ai/dsh-tools/index.mjs", DSH_SHIM_TOOLS),
        ("@deepseek-ai/cordis/index.mjs", DSH_SHIM_CORDIS),
        ("@deepseek-ai/schemastery/index.mjs", DSH_SHIM_SCHEMASTERY),
        ("@deepseek-ai/dsh-error/index.mjs", DSH_SHIM_ERROR),
        (
            "@deepseek-ai/dsh-typert-protocol/index.mjs",
            DSH_SHIM_TYPERT_PROTOCOL,
        ),
        ("@deepseek-ai/dsh-fs-env/index.mjs", DSH_SHIM_FS_ENV),
        (
            "@deepseek-ai/dsh-fs-exec-host/index.mjs",
            DSH_SHIM_FS_EXEC_HOST,
        ),
        ("@deepseek-ai/dsh-environment/index.mjs", DSH_SHIM_ENVIRONMENT),
        (
            "@deepseek-ai/dsh-environment-ssh-config/index.mjs",
            DSH_SHIM_ENVIRONMENT_SSH_CONFIG,
        ),
        (
            "@deepseek-ai/dsh-tool-environment/index.mjs",
            DSH_SHIM_TOOL_ENVIRONMENT,
        ),
        ("@deepseek-ai/dsh-exec-host/index.mjs", DSH_SHIM_EXEC_HOST),
        (
            "@deepseek-ai/dsh-exec-host-ssh-config/index.mjs",
            DSH_SHIM_EXEC_HOST_SSH_CONFIG,
        ),
        (
            "@deepseek-ai/dsh-tool-exec-host/index.mjs",
            DSH_SHIM_TOOL_EXEC_HOST,
        ),
        (
            "@h-agent/cordis-jsx-runtime/index.mjs",
            r#"// Lightweight automatic JSX runtime for imported .tsx plugins. Uses the
// plugin's own React when it can resolve one; otherwise produces plain element
// descriptors so the module still loads in an out-of-process host that does
// not render React UI.
let runtime = null;
try {
  const mod = await import('react/jsx-runtime');
  if (mod && typeof mod.jsx === 'function') runtime = mod;
  else if (mod && mod.default && typeof mod.default.jsx === 'function') runtime = mod.default;
} catch (error) {
  runtime = null;
}
function fallback(type, props, key) {
  return { $$typeof: Symbol.for('h-agent.jsx'), type, props: props || {}, key: key === undefined ? null : key };
}
export const Fragment = runtime && runtime.Fragment ? runtime.Fragment : Symbol.for('h-agent.fragment');
export function jsx(type, props, key) {
  return runtime && typeof runtime.jsx === 'function' ? runtime.jsx(type, props, key) : fallback(type, props, key);
}
export function jsxs(type, props, key) {
  return runtime && typeof runtime.jsxs === 'function' ? runtime.jsxs(type, props, key) : fallback(type, props, key);
}
export function createElement(type, props, ...children) {
  if (runtime && typeof runtime.createElement === 'function') return runtime.createElement(type, props, ...children);
  const merged = { ...(props || {}) };
  if (children.length === 1) merged.children = children[0];
  else if (children.length > 1) merged.children = children;
  return fallback(type, merged, merged.key);
}
export default { Fragment, jsx, jsxs, createElement };
"#,
        ),
        (
            "@h-agent/cordis-jsx-runtime/jsx-runtime.mjs",
            "export { Fragment, jsx, jsxs, createElement } from './index.mjs';\nexport { jsx as jsxDEV } from './index.mjs';\n",
        ),
        (
            "@h-agent/cordis-jsx-runtime/jsx-dev-runtime.mjs",
            "export { Fragment, jsx, jsxs, createElement } from './index.mjs';\nexport { jsx as jsxDEV } from './index.mjs';\n",
        ),
        (
            "cordis/index.mjs",
            "export * from '@deepseek-ai/cordis';\nexport { default } from '@deepseek-ai/cordis';\n",
        ),
        (
            "schemastery/index.mjs",
            "export * from '@deepseek-ai/schemastery';\nexport { default } from '@deepseek-ai/schemastery';\n",
        ),
        ("@deepseek-ai/cordis/package.json", SHIM_PACKAGE_JSON),
        ("@deepseek-ai/dsh-tools/package.json", SHIM_PACKAGE_JSON),
    ];
    for (relative, body) in files {
        let path = root.join(relative);
        if path.exists() {
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("create {}: {err}", parent.display()))?;
        }
        fs::write(&path, body).map_err(|err| format!("write {}: {err}", path.display()))?;
    }
    // The schema package and the two unscoped aliases need only package.json
    // when they are written; give every shim package the same ESM marker.
    for relative in [
        "@deepseek-ai/schemastery/package.json",
        "cordis/package.json",
        "schemastery/package.json",
        "@deepseek-ai/dsh-error/package.json",
        "@deepseek-ai/dsh-typert-protocol/package.json",
        "@deepseek-ai/dsh-fs-env/package.json",
        "@deepseek-ai/dsh-fs-exec-host/package.json",
        "@deepseek-ai/dsh-environment/package.json",
        "@deepseek-ai/dsh-environment-ssh-config/package.json",
        "@deepseek-ai/dsh-tool-environment/package.json",
        "@deepseek-ai/dsh-exec-host/package.json",
        "@deepseek-ai/dsh-exec-host-ssh-config/package.json",
        "@deepseek-ai/dsh-tool-exec-host/package.json",
    ] {
        let path = root.join(relative);
        if path.exists() {
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("create {}: {err}", parent.display()))?;
        }
        fs::write(&path, SHIM_PACKAGE_JSON)
            .map_err(|err| format!("write {}: {err}", path.display()))?;
    }
    let jsx_package = root.join("@h-agent/cordis-jsx-runtime/package.json");
    if let Some(parent) = jsx_package.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    fs::write(&jsx_package, JSX_SHIM_PACKAGE_JSON)
        .map_err(|err| format!("write {}: {err}", jsx_package.display()))?;
    Ok(())
}

const SHIM_PACKAGE_JSON: &str = r#"{
  "name": "h-agent-dsh-shim",
  "private": true,
  "type": "module",
  "main": "index.mjs",
  "exports": { ".": "./index.mjs" }
}
"#;

const JSX_SHIM_PACKAGE_JSON: &str = r#"{
  "name": "@h-agent/cordis-jsx-runtime",
  "private": true,
  "type": "module",
  "main": "index.mjs",
  "exports": {
    ".": "./index.mjs",
    "./jsx-runtime": "./jsx-runtime.mjs",
    "./jsx-dev-runtime": "./jsx-dev-runtime.mjs"
  }
}
"#;

fn generated_permissions(plan: &Plan) -> Vec<&'static str> {
    let mut permissions = Vec::new();
    let dsh_runtime = !plan.dsh_runtime.is_empty();
    let command_hooks = plan
        .commands
        .iter()
        .any(|command| !command.allowed_tools.is_empty());
    let excluded_tools = !plan.excluded_tools.is_empty() || !plan.mcp_tool_filters.is_empty();
    if dsh_runtime
        || plan.context.is_some()
        || plan.hooks.iter().any(|hook| hook.phase == "before_turn")
    {
        permissions.push("read_prompt");
    }
    if dsh_runtime
        || excluded_tools
        || command_hooks
        || plan.hooks.iter().any(|hook| hook.phase != "before_turn")
    {
        permissions.push("read_tool");
    }
    if !plan.hooks.is_empty() || dsh_runtime || command_hooks || !plan.commands.is_empty() {
        permissions.extend(["filesystem", "spawn", "network"]);
    }
    permissions
}

fn stage_skill(staging: &Path, skill: &SkillPlan) -> Result<(), String> {
    match &skill.payload {
        SkillPayload::CopyDir(source) => {
            fs::create_dir_all(staging)
                .map_err(|err| format!("create {}: {err}", staging.display()))?;
            let mut stats = CopyStats::default();
            copy_tree(source, staging, &mut stats, false)?;
            // The skill scanner identifies a skill by the `name:` in SKILL.md,
            // not by its directory name. Rewrite it to the collision-free
            // install name so two imported packages cannot shadow each other.
            let skill_md = staging.join("SKILL.md");
            let original = fs::read_to_string(&skill_md)
                .map_err(|err| format!("read {}: {err}", skill_md.display()))?;
            let rewritten = rewrite_skill_frontmatter_name(&original, &skill.install_name);
            fs::write(&skill_md, rewritten)
                .map_err(|err| format!("write {}: {err}", skill_md.display()))
        }
        SkillPayload::Generated { description, body } => {
            fs::create_dir_all(staging)
                .map_err(|err| format!("create {}: {err}", staging.display()))?;
            let content = format!(
                "---\nname: {}\ndescription: {}\n---\n\n{}\n",
                skill.install_name,
                yaml_scalar(description),
                body.trim()
            );
            let path = staging.join("SKILL.md");
            fs::write(&path, content).map_err(|err| format!("write {}: {err}", path.display()))
        }
    }
}

fn rewrite_skill_frontmatter_name(text: &str, install_name: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    // Frontmatter and body can use different line endings; normalize before
    // parsing so a trailing CRLF later in the file cannot hide the header.
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let close = lines
        .first()
        .filter(|line| line.trim() == "---")
        .and_then(|_| {
            lines
                .iter()
                .enumerate()
                .skip(1)
                .find(|(_, line)| line.trim() == "---")
                .map(|(index, _)| index)
        });
    let Some(close) = close else {
        return format!(
            "---{newline}name: {install_name}{newline}---{newline}{newline}{normalized}"
        );
    };
    let mut header: Vec<String> = lines[1..close]
        .iter()
        .map(|line| line.to_string())
        .collect();
    let mut replaced = false;
    for line in &mut header {
        if !line.starts_with(' ')
            && !line.starts_with('\t')
            && line.trim_start().starts_with("name:")
        {
            *line = format!("name: {install_name}");
            replaced = true;
            break;
        }
    }
    if !replaced {
        header.insert(0, format!("name: {install_name}"));
    }
    let mut out = String::from("---");
    out.push_str(newline);
    for line in header {
        out.push_str(&line);
        out.push_str(newline);
    }
    out.push_str(&lines[close..].join(newline));
    out
}

fn yaml_scalar(value: &str) -> String {
    let clean: String = value
        .chars()
        .map(|ch| if ch == '\n' || ch == '\r' { ' ' } else { ch })
        .collect();
    let clean = clean.trim();
    if clean.contains(':') || clean.contains('#') || clean.starts_with('-') {
        format!("\"{}\"", clean.replace('"', "'"))
    } else {
        clean.to_string()
    }
}

fn plan_import(source: &Path, options: &ImportOptions) -> Result<Plan, String> {
    let root_manifest = read_json_file(&source.join("plugin.json"))?;
    let root_plugin = root_manifest.as_ref().and_then(Value::as_object);
    let native = root_plugin.is_some_and(|manifest| {
        manifest
            .get("runtime")
            .and_then(Value::as_str)
            .is_some_and(|runtime| !runtime.trim().is_empty())
            && (manifest.get("entry").is_some() || manifest.get("command").is_some())
    });
    if native {
        let manifest = h_agent_plugin::manifest::read(source).map_err(|err| {
            format!(
                "cannot read native plugin {}: {}",
                source.display(),
                err.message()
            )
        })?;
        if !options.name_override.trim().is_empty() && options.name_override.trim() != manifest.name
        {
            return Err(format!(
                "`--as` cannot rename a native H-Agent plugin (manifest name is {:?}); \
                 edit plugin.json or copy it under another directory",
                manifest.name
            ));
        }
        return Ok(Plan {
            kind: SourceKind::Native,
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            description: manifest.description.clone(),
            homepage: manifest.homepage.clone(),
            skills: Vec::new(),
            experts: Vec::new(),
            mcp: Vec::new(),
            hooks: Vec::new(),
            context: None,
            generated_context: None,
            excluded_tools: Vec::new(),
            mcp_tool_filters: Vec::new(),
            commands: Vec::new(),
            dsh_runtime: Vec::new(),
            dsh_client: None,
            vendor_runtime: None,
            skipped: Vec::new(),
            warnings: Vec::new(),
            // Native plugins bring their own runtime and need no adapter.
            partial: false,
        });
    }

    let gemini = read_json_file(&source.join("gemini-extension.json"))?;
    let qwen_manifest = read_json_file(&source.join("qwen-extension.json"))?;
    let claude_manifest = read_json_file(&source.join(".claude-plugin").join("plugin.json"))?;
    let codex_manifest = read_json_file(&source.join(".codex-plugin").join("plugin.json"))?;
    let cursor_manifest = read_json_file(&source.join(".cursor-plugin").join("plugin.json"))?;
    let copilot_manifest =
        read_json_file(&source.join(".github").join("plugin").join("plugin.json"))?;
    let kimi_manifest = read_json_file(&source.join("kimi.plugin.json"))?.or(read_json_file(
        &source.join(".kimi-plugin").join("plugin.json"),
    )?);
    let goose_document = find_goose_document(source);
    let kiro_agent_document = find_kiro_agent_document(source);
    let kiro_owned = kiro_source_manifest(source);
    let goose_owned = goose_source_manifest(source, goose_document.as_ref());
    let openhands_owned = openhands_source_manifest(source);
    let generic_owned = generic_agent_source_manifest(source);
    let package_json = read_json_file(&source.join("package.json"))?;
    let opencode_config = read_jsonc_file(&source.join("opencode.json"))?
        .or(read_jsonc_file(&source.join("opencode.jsonc"))?)
        .or(read_json_file(
            &source.join(".opencode").join("opencode.json"),
        )?)
        .or(read_json_file(
            &source.join(".opencode").join("opencode.jsonc"),
        )?);
    let dsh_bundle = package_json
        .as_ref()
        .and_then(Value::as_object)
        .and_then(|package| package.get("dsh"))
        .is_some_and(|dsh| {
            dsh.get("bundle").is_some()
                || dsh.get("client").is_some()
                || dsh.get("server").is_some()
        });
    let cline_package = package_json
        .as_ref()
        .and_then(Value::as_object)
        .is_some_and(|package| package.get("cline").is_some())
        || source.join(".cline").exists()
        || source.join(".clinerules").exists();
    let package_map = package_json.as_ref().and_then(Value::as_object);
    let opencode_manifest = opencode_config
        .as_ref()
        .and_then(Value::as_object)
        .map(|map| {
            let mut merged = package_map.cloned().unwrap_or_default();
            for (key, value) in map {
                merged.insert(key.clone(), value.clone());
            }
            merged
        });
    let auto_map: Option<Map<String, Value>> = package_map.cloned();
    let vscode_manifest = package_map.filter(|map| is_vscode_ai_extension(map));
    let jetbrains_xml = find_jetbrains_plugin_xml(source);
    let jetbrains_owned = jetbrains_xml
        .as_ref()
        .map(|(_, xml)| jetbrains_plugin_manifest(xml));
    let dify_document = find_dify_document(source);
    let dify_owned = dify_document
        .as_ref()
        .map(|(_, document)| dify_app_manifest(document));
    let coze_document = find_coze_document(source);
    let coze_owned = coze_document
        .as_ref()
        .map(|(_, document)| coze_app_manifest(document));
    let qwen_owned = qwen_manifest.as_ref().and_then(Value::as_object);
    let kimi_owned = kimi_manifest.as_ref().and_then(Value::as_object);
    let kiro_agent_owned = kiro_agent_document
        .as_ref()
        .map(|(_, document)| kiro_agent_manifest(document));

    let (kind, manifest): (SourceKind, Option<&Map<String, Value>>) = if let Some(map) = qwen_owned
    {
        (SourceKind::QwenCode, Some(map))
    } else if let Some(map) = gemini.as_ref().and_then(Value::as_object) {
        (SourceKind::GeminiCli, Some(map))
    } else if let Some(map) = kimi_owned {
        (SourceKind::KimiCode, Some(map))
    } else if let Some(map) = claude_manifest.as_ref().and_then(Value::as_object) {
        (SourceKind::ClaudeCode, Some(map))
    } else if let Some(map) = cursor_manifest.as_ref().and_then(Value::as_object) {
        (SourceKind::Cursor, Some(map))
    } else if dsh_bundle {
        (
            SourceKind::Dsh,
            package_json.as_ref().and_then(Value::as_object),
        )
    } else if let Some(map) = root_plugin {
        (SourceKind::AgentPlugins, Some(map))
    } else if let Some(map) = codex_manifest.as_ref().and_then(Value::as_object) {
        (SourceKind::Codex, Some(map))
    } else if let Some(map) = copilot_manifest.as_ref().and_then(Value::as_object) {
        (SourceKind::Copilot, Some(map))
    } else if let Some(map) = opencode_manifest.as_ref() {
        (SourceKind::OpenCode, Some(map))
    } else if cline_package {
        (SourceKind::Cline, package_map)
    } else if let Some(map) = kiro_owned.as_ref() {
        (SourceKind::Kiro, Some(map))
    } else if let Some(map) = goose_owned.as_ref() {
        (SourceKind::Goose, Some(map))
    } else if let Some(map) = openhands_owned.as_ref() {
        (SourceKind::OpenHands, Some(map))
    } else if let Some(map) = kiro_agent_owned.as_ref() {
        (SourceKind::Kiro, Some(map))
    } else if let Some(map) = vscode_manifest {
        (SourceKind::Vscode, Some(map))
    } else if looks_like_windsurf_autodiscovery(source) {
        (SourceKind::Windsurf, auto_map.as_ref())
    } else if looks_like_continue_autodiscovery(source) {
        (SourceKind::Continue, auto_map.as_ref())
    } else if looks_like_roo_autodiscovery(source) {
        (SourceKind::RooCode, auto_map.as_ref())
    } else if looks_like_copilot_autodiscovery(source) {
        (SourceKind::Copilot, auto_map.as_ref())
    } else if looks_like_opencode_autodiscovery(source) {
        (SourceKind::OpenCode, auto_map.as_ref())
    } else if looks_like_claude_autodiscovery(source) {
        (SourceKind::ClaudeCode, package_map)
    } else if let Some(map) = jetbrains_owned.as_ref() {
        (SourceKind::JetBrains, Some(map))
    } else if let Some(map) = dify_owned.as_ref() {
        (SourceKind::Dify, Some(map))
    } else if let Some(map) = coze_owned.as_ref() {
        (SourceKind::Coze, Some(map))
    } else if let Some(map) = generic_owned.as_ref() {
        (SourceKind::GenericAgent, Some(map))
    } else {
        return Err(format!(
            "{} is not a recognized plugin package (looked for native plugin.json, \
             qwen-extension.json, gemini-extension.json, kimi.plugin.json, \
             .claude-plugin/plugin.json, .codex-plugin/plugin.json, \
             .cursor-plugin/plugin.json, .github/plugin/plugin.json, root plugin.json, \
             opencode.json, .kiro agents/steering/skills, Goose recipes, OpenHands \
             microagents/skills, VS Code extension package.json, package.json with \
             dsh.bundle or cline.plugins, META-INF/plugin.xml, Dify app/workflow YAML, \
             Coze bot/workflow JSON, and Cursor, OpenCode, Windsurf, Continue, Roo Code, \
             Copilot, Qwen Code, Kimi Code, Kiro, Goose, OpenHands or Claude component folders)",
            source.display()
        ));
    };

    let dir_name = source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("plugin");
    let raw_name = manifest
        .and_then(|map| map.get("name"))
        .and_then(Value::as_str)
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(dir_name);
    let name = if options.name_override.trim().is_empty() {
        sanitize_plugin_name(raw_name)
    } else {
        let chosen = options.name_override.trim().to_string();
        if !h_agent_plugin::is_valid_name(&chosen) {
            return Err(format!(
                "{chosen:?} is not a legal plugin name; use ^[a-z0-9][a-z0-9._-]{{0,63}}$"
            ));
        }
        chosen
    };
    if !h_agent_plugin::is_valid_name(&name) {
        return Err(format!(
            "cannot derive a legal H-Agent plugin name from {raw_name:?}"
        ));
    }
    let version = manifest
        .and_then(|map| map.get("version"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("0.0.0")
        .to_string();
    let description = manifest
        .and_then(|map| map.get("description"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("Plugin imported from another coding agent")
        .to_string();
    let homepage = manifest
        .and_then(|map| map.get("homepage"))
        .and_then(Value::as_str)
        .filter(|value| value.starts_with("http://") || value.starts_with("https://"))
        .unwrap_or("")
        .to_string();

    let installed_root = options.plugin_root.join(&name);
    let mut plan = Plan {
        kind,
        name: name.clone(),
        version,
        description,
        homepage,
        skills: Vec::new(),
        experts: Vec::new(),
        mcp: Vec::new(),
        hooks: Vec::new(),
        context: None,
        generated_context: None,
        excluded_tools: Vec::new(),
        mcp_tool_filters: Vec::new(),
        commands: Vec::new(),
        dsh_runtime: Vec::new(),
        dsh_client: None,
        vendor_runtime: None,
        skipped: Vec::new(),
        warnings: Vec::new(),
        partial: false,
    };

    collect_skills(source, kind, manifest, &name, &mut plan)?;
    collect_commands(source, kind, manifest, &name, &installed_root, &mut plan)?;
    collect_agents(source, kind, manifest, &name, &installed_root, &mut plan)?;
    collect_context(source, kind, manifest, &mut plan);
    collect_mcp(source, kind, manifest, &installed_root, &mut plan)?;
    collect_hooks(source, kind, manifest, &installed_root, &mut plan)?;
    if kind == SourceKind::GeminiCli || kind == SourceKind::QwenCode {
        collect_gemini_filters(manifest, &mut plan);
    }
    if kind == SourceKind::Dsh {
        collect_dsh_runtime(source, package_json.as_ref(), &mut plan)?;
    }
    if kind == SourceKind::OpenCode {
        collect_opencode_config(manifest, &installed_root, &mut plan)?;
        collect_opencode_runtime(source, manifest, &mut plan)?;
    }
    if kind == SourceKind::Cline {
        collect_cline_runtime(source, package_json.as_ref(), &mut plan)?;
    }
    if kind == SourceKind::RooCode {
        collect_roomodes(source, &mut plan)?;
    }
    if kind == SourceKind::Continue {
        collect_continue_config(source, &installed_root, &mut plan)?;
    }
    match kind {
        SourceKind::Kiro => {
            collect_kiro_source(source, kiro_agent_document.as_ref(), &mut plan)?;
        }
        SourceKind::Goose => {
            collect_goose_source(source, goose_document.as_ref(), &mut plan)?;
        }
        SourceKind::OpenHands => collect_openhands_source(source, &mut plan)?,
        SourceKind::Vscode => collect_vscode_extension(source, manifest, &mut plan)?,
        SourceKind::JetBrains => collect_jetbrains_plugin(&jetbrains_xml, &mut plan),
        SourceKind::Dify => {
            if let Some((_, document)) = dify_document.as_ref() {
                collect_dify_app(document, &mut plan);
            }
        }
        SourceKind::Coze => {
            if let Some((_, document)) = coze_document.as_ref() {
                collect_coze_app(document, &mut plan);
            }
        }
        _ => {}
    }
    if kind == SourceKind::KimiCode {
        plan.partial = true;
        plan.warnings.push(
            "Kimi Code Python tools and host APIs are not migrated; declarative skills, commands, agents, MCP and hooks were imported".to_string(),
        );
    }
    if kind == SourceKind::Kiro {
        plan.partial = true;
        plan.warnings.push(
            "Kiro host UI and permission semantics are not migrated; agents, steering, skills, hooks and MCP were imported".to_string(),
        );
    }
    if kind == SourceKind::QwenCode {
        if manifest
            .and_then(|map| map.get("channels"))
            .and_then(Value::as_array)
            .is_some_and(|items| !items.is_empty())
        {
            plan.partial = true;
            plan.warnings.push(
                "Qwen Code extension channels are not migrated; use H-Agent's own channels"
                    .to_string(),
            );
        }
        if manifest
            .and_then(|map| map.get("settings"))
            .and_then(Value::as_array)
            .is_some_and(|items| {
                items.iter().any(|item| {
                    item.get("envVar").is_some_and(|value| !value.is_null())
                        || item.get("settings").is_some()
                })
            })
        {
            plan.partial = true;
            plan.warnings.push(
                "Qwen Code extension settings/env vars must be configured in H-Agent manually"
                    .to_string(),
            );
        }
    }
    if manifest.and_then(|map| map.get("apps")).is_some() {
        plan.warnings
            .push("plugin `apps` references already-registered external MCP apps; those are not copied automatically".to_string());
    }

    if plan.skills.is_empty()
        && plan.experts.is_empty()
        && plan.mcp.is_empty()
        && plan.hooks.is_empty()
        && plan.context.is_none()
        && plan.commands.is_empty()
        && plan.dsh_runtime.is_empty()
        && plan.dsh_client.is_none()
        && plan.vendor_runtime.is_none()
        && plan.generated_context.is_none()
    {
        return Err(format!(
            "{} declares the {} layout but has no importable skills, commands, agents, context, hooks, MCP servers or runtime modules",
            source.display(),
            kind.id()
        ));
    }
    Ok(plan)
}

fn append_generated_context(plan: &mut Plan, text: &str) {
    if text.trim().is_empty() {
        return;
    }
    match &mut plan.generated_context {
        Some(existing) => {
            if !existing.ends_with('\n') {
                existing.push('\n');
            }
            existing.push('\n');
            existing.push_str(text.trim());
            existing.push('\n');
        }
        None => plan.generated_context = Some(format!("{}\n", text.trim())),
    }
    plan.context = Some("h-agent-context.md".to_string());
}

fn push_generated_skill(plan: &mut Plan, slug: &str, description: String, body: String) {
    let raw_slug = sanitize_slug(slug);
    if raw_slug.is_empty() || body.trim().is_empty() {
        return;
    }
    let mut names: BTreeSet<String> = plan.skills.iter().map(|s| s.install_name.clone()).collect();
    let install_name = unique_skill_name(&plan.name, &format!("skill-{raw_slug}"), &mut names);
    plan.skills.push(SkillPlan {
        install_name,
        payload: SkillPayload::Generated {
            description,
            body: body.trim().to_string(),
        },
    });
}

fn safe_relative_entry(root: &Path, raw: &str) -> Option<String> {
    let path = Path::new(raw.trim());
    if path.as_os_str().is_empty() || path.is_absolute() {
        return None;
    }
    if path.components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return None;
    }
    if !root.join(path).is_file() {
        return None;
    }
    Some(path.to_string_lossy().replace('\\', "/"))
}

fn first_nonempty<'a>(values: impl IntoIterator<Item = &'a str>) -> &'a str {
    for value in values {
        if !value.trim().is_empty() {
            return value.trim();
        }
    }
    ""
}

fn is_vscode_ai_extension(map: &Map<String, Value>) -> bool {
    let Some(contributes) = map.get("contributes").and_then(Value::as_object) else {
        return false;
    };
    let has_tools = contributes
        .get("languageModelTools")
        .and_then(Value::as_array)
        .is_some_and(|items| !items.is_empty());
    let has_participants = contributes
        .get("chatParticipants")
        .and_then(Value::as_array)
        .is_some_and(|items| !items.is_empty());
    let has_skills = contributes.get("chatSkills").is_some();
    has_tools || has_participants || has_skills
}

fn collect_vscode_extension(
    source: &Path,
    manifest: Option<&Map<String, Value>>,
    plan: &mut Plan,
) -> Result<(), String> {
    let Some(map) = manifest else {
        return Ok(());
    };
    let contributes = map.get("contributes").and_then(Value::as_object);
    let mut declared_tools: Vec<Value> = Vec::new();
    let mut context = String::from("# Imported VS Code extension\n\n");
    let display = map
        .get("displayName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(&plan.name);
    context.push_str(&format!(
        "- Extension: {display} (`{}` {})\n",
        plan.name, plan.version
    ));
    if !plan.description.trim().is_empty() {
        context.push_str(&format!("- Description: {}\n", plan.description.trim()));
    }

    if let Some(Value::Array(tools)) = contributes.and_then(|c| c.get("languageModelTools")) {
        let mut lines = Vec::new();
        for item in tools {
            let Some(object) = item.as_object() else {
                continue;
            };
            let name = first_nonempty([
                object.get("name").and_then(Value::as_str).unwrap_or(""),
                object
                    .get("toolReferenceName")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            ]);
            if name.is_empty() {
                continue;
            }
            let description = first_nonempty([
                object
                    .get("modelDescription")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                object
                    .get("userDescription")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                object
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                object
                    .get("displayName")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            ]);
            let description = if description.is_empty() {
                format!("VS Code language model tool {name}")
            } else {
                description.to_string()
            };
            let input_schema = object
                .get("inputSchema")
                .filter(|schema| schema.is_object())
                .cloned()
                .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
            declared_tools.push(json!({
                "name": name,
                "description": description,
                "inputSchema": input_schema,
            }));
            lines.push(format!("- `{name}`: {description}"));
        }
        if !lines.is_empty() {
            context.push_str("\n## Language model tools\n\n");
            context.push_str(&lines.join("\n"));
            context.push('\n');
        }
    }

    if let Some(Value::Array(participants)) = contributes.and_then(|c| c.get("chatParticipants")) {
        let mut lines = Vec::new();
        for item in participants {
            let Some(object) = item.as_object() else {
                continue;
            };
            let id = object.get("id").and_then(Value::as_str).unwrap_or("");
            let name = object
                .get("name")
                .and_then(Value::as_str)
                .or_else(|| object.get("fullName").and_then(Value::as_str))
                .unwrap_or(id);
            let description = object
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !name.trim().is_empty() {
                lines.push(format!("- `{name}` ({id}): {description}"));
            }
        }
        if !lines.is_empty() {
            context.push_str("\n## Chat participants\n\n");
            context.push_str(&lines.join("\n"));
            context.push('\n');
        }
    }

    if let Some(Value::Array(commands)) = contributes.and_then(|c| c.get("commands")) {
        let mut lines = Vec::new();
        for item in commands {
            let Some(object) = item.as_object() else {
                continue;
            };
            let command = object.get("command").and_then(Value::as_str).unwrap_or("");
            if command.is_empty() {
                continue;
            }
            let title = object.get("title").and_then(Value::as_str).unwrap_or("");
            let category = object.get("category").and_then(Value::as_str).unwrap_or("");
            let description = object
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            let title = if category.is_empty() {
                title.to_string()
            } else {
                format!("{category}: {title}")
            };
            lines.push(format!("- `{command}` — {title}; {description}"));
        }
        if !lines.is_empty() {
            context.push_str("\n## Contributed commands\n\n");
            context.push_str(&lines.join("\n"));
            context.push('\n');
        }
    }
    if let Some(Value::Array(skills)) = contributes.and_then(|c| c.get("chatSkills")) {
        let mut lines = Vec::new();
        for item in skills {
            match item {
                Value::String(path) => lines.push(format!("- `{path}`")),
                Value::Object(object) => {
                    let path = object
                        .get("path")
                        .or_else(|| object.get("root"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let name = object.get("name").and_then(Value::as_str).unwrap_or("");
                    if !path.is_empty() || !name.is_empty() {
                        lines.push(format!("- {name} `{path}`"));
                    }
                }
                _ => {}
            }
        }
        if !lines.is_empty() {
            context.push_str("\n## Declared chat skills\n\n");
            context.push_str(&lines.join("\n"));
            context.push('\n');
        }
    }
    append_generated_context(plan, &context);

    let raw_entry = map
        .get("main")
        .and_then(Value::as_str)
        .or_else(|| map.get("browser").and_then(Value::as_str))
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let entry = raw_entry.and_then(|raw| safe_relative_entry(source, raw));
    if let Some(entry) = entry {
        let mut options = BTreeMap::new();
        if !declared_tools.is_empty() {
            options.insert("declaredTools".to_string(), Value::Array(declared_tools));
        }
        plan.vendor_runtime = Some(VendorRuntimePlan {
            kind: "vscode".to_string(),
            entries: vec![entry],
            options,
        });
        plan.warnings.push(
            "VS Code extension runs in the Node host compatibility shim: `vscode.lm` tools, \
             commands and basic workspace/chat stubs are available, while the VS Code UI, \
             editors, webviews and other host APIs are not emulated"
                .to_string(),
        );
    } else if raw_entry.is_some() {
        plan.warnings.push(format!(
            "VS Code extension entry {:?} was not found inside the package; only declarative metadata was imported",
            raw_entry.unwrap_or_default()
        ));
    } else if !declared_tools.is_empty() {
        plan.warnings.push(
            "VS Code extension declares language model tools but has no `main`/`browser` entry; \
             the tool list is reference-only and cannot be invoked"
                .to_string(),
        );
    }
    plan.partial = true;
    Ok(())
}

fn kiro_source_manifest(source: &Path) -> Option<Map<String, Value>> {
    let relevant = [
        ".kiro/agents",
        ".kiro/steering",
        ".kiro/skills",
        ".kiro/hooks",
        ".kiro/settings/mcp.json",
    ];
    if !any_exists(source, &relevant) {
        return None;
    }
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("kiro-agent");
    let mut manifest = Map::new();
    manifest.insert("name".into(), Value::String(name.to_string()));
    manifest.insert("version".into(), Value::String("0.0.0".into()));
    manifest.insert(
        "description".into(),
        Value::String("Kiro custom agents, steering, skills, hooks and MCP servers".into()),
    );
    if source.join("AGENTS.md").is_file() {
        manifest.insert("context".into(), Value::String("AGENTS.md".into()));
    }
    let mut servers = Map::new();
    let agents_dir = source.join(".kiro").join("agents");
    if let Ok(entries) = fs::read_dir(&agents_dir) {
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            })
            .collect();
        files.sort();
        for file in files {
            if let Some(document) = read_json_file(&file).ok().flatten() {
                if let Some(map) = document.as_object() {
                    if let Some(Value::Object(agent_servers)) = map.get("mcpServers") {
                        for (key, value) in agent_servers {
                            servers.entry(key.clone()).or_insert_with(|| value.clone());
                        }
                    }
                }
            }
        }
    }
    if !servers.is_empty() {
        manifest.insert("mcpServers".into(), Value::Object(servers));
    }
    Some(manifest)
}

fn is_kiro_agent_document(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    if map.contains_key("bot_id") || map.contains_key("prompt_info") {
        return false;
    }
    let has_name = map
        .get("name")
        .and_then(Value::as_str)
        .is_some_and(|name| !name.trim().is_empty());
    if !has_name {
        return false;
    }
    let has_description = map
        .get("description")
        .and_then(Value::as_str)
        .is_some_and(|value| !value.trim().is_empty());
    let kiro_signal = map.contains_key("mcpServers")
        || map.contains_key("resources")
        || map.contains_key("welcomeMessage")
        || map.contains_key("includeMcpJson")
        || map.contains_key("permissions")
        || map.get("hooks").is_some_and(|hooks| {
            hooks.as_array().is_some_and(|items| {
                items.iter().any(|item| {
                    item.as_object()
                        .is_some_and(|object| object.contains_key("trigger"))
                })
            })
        });
    has_description && kiro_signal
}

fn find_kiro_agent_document(source: &Path) -> Option<(PathBuf, Value)> {
    for path in collect_document_candidates(source) {
        if path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase())
            != Some("json".to_string())
        {
            continue;
        }
        let Some(text) = read_text_limited(&path, 8 * 1024 * 1024) else {
            continue;
        };
        if let Ok(value) = serde_json::from_str::<Value>(&text) {
            if is_kiro_agent_document(&value) {
                return Some((path, value));
            }
        }
    }
    None
}

fn kiro_agent_manifest(document: &Value) -> Map<String, Value> {
    let map = document.as_object();
    let name = map
        .and_then(|object| object.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("kiro-agent");
    let description = map
        .and_then(|object| object.get("description"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("Kiro custom agent");
    let version = map
        .and_then(|object| object.get("version"))
        .map(value_scalar_text)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "0.0.0".to_string());
    let mut manifest = Map::new();
    manifest.insert("name".into(), Value::String(name.to_string()));
    manifest.insert("version".into(), Value::String(version));
    manifest.insert("description".into(), Value::String(description.to_string()));
    if let Some(servers) = map.and_then(|object| object.get("mcpServers")) {
        manifest.insert("mcpServers".into(), servers.clone());
    }
    let hooks = convert_kiro_hooks(document);
    if hooks.as_object().is_some_and(|object| !object.is_empty()) {
        manifest.insert("hooks".into(), hooks);
    }
    manifest
}

fn convert_kiro_hooks(document: &Value) -> Value {
    let entries = document
        .get("hooks")
        .and_then(Value::as_array)
        .map(|items| items.as_slice())
        .or_else(|| document.as_array().map(|items| items.as_slice()))
        .unwrap_or(&[]);
    let mut events: Map<String, Value> = Map::new();
    for entry in entries {
        let Some(object) = entry.as_object() else {
            continue;
        };
        let Some(trigger) = object.get("trigger").and_then(Value::as_str) else {
            continue;
        };
        let event = match trigger
            .to_ascii_lowercase()
            .replace(['_', '-'], "")
            .as_str()
        {
            "pretooluse" => "PreToolUse",
            "posttooluse" => "PostToolUse",
            "promptsubmit" | "userpromptsubmit" => "UserPromptSubmit",
            _ => continue,
        };
        let Some(action) = object.get("action").and_then(Value::as_object) else {
            continue;
        };
        let action_type = action
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("command");
        if action_type != "command" {
            continue;
        }
        let Some(command) = action.get("command").and_then(Value::as_str) else {
            continue;
        };
        let mut hook = Map::new();
        hook.insert("type".into(), Value::String("command".into()));
        hook.insert("command".into(), Value::String(command.to_string()));
        let mut group = Map::new();
        if let Some(matcher) = object.get("matcher").and_then(Value::as_str) {
            group.insert("matcher".into(), Value::String(matcher.to_string()));
        }
        group.insert("hooks".into(), Value::Array(vec![Value::Object(hook)]));
        if let Some(items) = events
            .entry(event.to_string())
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
        {
            items.push(Value::Object(group));
        }
    }
    Value::Object(events)
}

fn collect_kiro_source(
    source: &Path,
    agent_document: Option<&(PathBuf, Value)>,
    plan: &mut Plan,
) -> Result<(), String> {
    if let Some((path, document)) = agent_document {
        let fallback = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("agent");
        push_kiro_agent(plan, document, fallback);
    }
    let agents_dir = source.join(".kiro").join("agents");
    if agents_dir.is_dir() {
        let mut files: Vec<PathBuf> = fs::read_dir(&agents_dir)
            .map_err(|err| format!("read {}: {err}", agents_dir.display()))?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            })
            .collect();
        files.sort();
        for file in files {
            let Some(document) = read_json_file(&file)? else {
                continue;
            };
            let fallback = file
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("agent");
            push_kiro_agent(plan, &document, fallback);
        }
    }
    Ok(())
}

fn push_kiro_agent(plan: &mut Plan, document: &Value, fallback_name: &str) {
    let Some(map) = document.as_object() else {
        return;
    };
    let raw_name = map
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(fallback_name)
        .to_string();
    let description = map
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("Kiro custom agent {raw_name}"));
    let mut body = String::new();
    body.push_str(&format!("# Kiro agent: {raw_name}\n\n{description}\n"));
    if let Some(welcome) = map
        .get("welcomeMessage")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
    {
        body.push_str(&format!("\n## Welcome message\n\n{}\n", welcome.trim()));
    }
    if let Some(Value::Array(resources)) = map.get("resources") {
        let items: Vec<String> = resources
            .iter()
            .filter_map(|item| {
                item.as_str().map(str::to_string).or_else(|| {
                    item.get("source")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
            })
            .collect();
        if !items.is_empty() {
            body.push_str("\n## Resources\n");
            for item in items {
                body.push_str(&format!("\n- `{item}`"));
            }
            body.push('\n');
        }
    }
    if let Some(Value::Array(tools)) = map.get("tools") {
        let names: Vec<String> = tools
            .iter()
            .filter_map(|item| item.as_str().map(str::to_string))
            .collect();
        if !names.is_empty() {
            body.push_str(&format!("\n## Declared tools\n\n{}\n", names.join(", ")));
        }
    }
    if let Some(servers) = map.get("mcpServers").and_then(Value::as_object) {
        if !servers.is_empty() {
            let names: Vec<&str> = servers.keys().map(String::as_str).collect();
            body.push_str(&format!("\n## MCP servers\n\n{}\n", names.join(", ")));
        }
    }
    let mut expert_names: BTreeSet<String> = plan
        .experts
        .iter()
        .map(|expert| expert.install_name.clone())
        .collect();
    let expert_slug = unique_skill_name(
        &sanitize_expert_slug(&plan.name),
        &format!("agent-{}", sanitize_expert_slug(&raw_name)),
        &mut expert_names,
    );
    let mut front = String::new();
    front.push_str("---\n");
    front.push_str(&format!("name: {}\n", yaml_scalar(&raw_name)));
    front.push_str(&format!("slug: {expert_slug}\n"));
    front.push_str(&format!("description: {}\n", yaml_scalar(&description)));
    front.push_str("enabled: true\n");
    if let Some(model) = map
        .get("model")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
    {
        front.push_str(&format!("model: {}\n", yaml_scalar(model)));
    }
    front.push_str("---\n\n");
    front.push_str(&body);
    plan.experts.push(ExpertPlan {
        install_name: expert_slug.clone(),
        markdown: front,
    });
    let mut skill_names: BTreeSet<String> = plan
        .skills
        .iter()
        .map(|skill| skill.install_name.clone())
        .collect();
    let install_name = unique_skill_name(
        &plan.name.clone(),
        &format!("agent-{}", sanitize_slug(&raw_name)),
        &mut skill_names,
    );
    let skill_body = format!(
        "Imported Kiro agent role `{raw_name}` is installed as a native H-Agent expert `{expert_slug}`.\n\n\
         Call the `subagent` tool with `persona: \"{expert_slug}\"` to delegate to this role.\n\n---\n\n{body}"
    );
    plan.skills.push(SkillPlan {
        install_name,
        payload: SkillPayload::Generated {
            description,
            body: skill_body,
        },
    });
}

fn is_goose_recipe(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    let recipe = map.get("recipe").and_then(Value::as_object).unwrap_or(map);
    let has_title = recipe
        .get("title")
        .and_then(Value::as_str)
        .is_some_and(|title| !title.trim().is_empty());
    let has_body = ["instructions", "prompt"].iter().any(|key| {
        recipe
            .get(*key)
            .and_then(Value::as_str)
            .is_some_and(|text| !text.trim().is_empty())
    });
    has_title && has_body
}

fn parse_goose_document(path: &Path) -> Option<Value> {
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .unwrap_or_default();
    let value = if ext == "json" {
        read_json_file(path).ok().flatten()?
    } else if ext == "yaml" || ext == "yml" {
        let text = read_text_limited(path, 8 * 1024 * 1024)?;
        parse_yaml_subset(&text).ok()?
    } else {
        return None;
    };
    is_goose_recipe(&value).then_some(value)
}

fn find_goose_document(source: &Path) -> Option<(PathBuf, Value)> {
    for path in collect_document_candidates(source) {
        if let Some(value) = parse_goose_document(&path) {
            return Some((path, value));
        }
    }
    None
}

fn goose_recipe_map(value: &Value) -> Option<&Map<String, Value>> {
    let map = value.as_object()?;
    Some(map.get("recipe").and_then(Value::as_object).unwrap_or(map))
}

fn goose_extensions_to_servers(recipe: &Map<String, Value>) -> Map<String, Value> {
    let mut servers = Map::new();
    let Some(Value::Array(extensions)) = recipe.get("extensions") else {
        return servers;
    };
    for (index, item) in extensions.iter().enumerate() {
        let Some(extension) = item.as_object() else {
            continue;
        };
        let name = extension
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("extension-{}", index + 1));
        let kind = extension
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("stdio")
            .to_ascii_lowercase();
        if kind == "builtin" {
            continue;
        }
        let mut spec = Map::new();
        if matches!(kind.as_str(), "stdio" | "command" | "local") {
            let command = extension
                .get("cmd")
                .or_else(|| extension.get("command"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if command.trim().is_empty() {
                continue;
            }
            spec.insert("type".into(), Value::String("stdio".into()));
            spec.insert("command".into(), Value::String(command.to_string()));
            if let Some(args) = extension.get("args").and_then(Value::as_array) {
                spec.insert("args".into(), Value::Array(args.clone()));
            }
            if let Some(env) = extension.get("env") {
                spec.insert("env".into(), env.clone());
            }
            if let Some(seconds) = extension.get("timeout").and_then(Value::as_u64) {
                spec.insert("timeoutMs".into(), Value::Number((seconds * 1000).into()));
            }
        } else if matches!(
            kind.as_str(),
            "sse" | "http" | "remote" | "streamable_http" | "streamable-http"
        ) {
            let url = extension
                .get("uri")
                .or_else(|| extension.get("url"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if url.trim().is_empty() {
                continue;
            }
            let transport = if kind == "sse" { "sse" } else { "http" };
            spec.insert("type".into(), Value::String(transport.into()));
            spec.insert("url".into(), Value::String(url.to_string()));
            if let Some(headers) = extension.get("headers") {
                spec.insert("headers".into(), headers.clone());
            }
        } else {
            continue;
        }
        servers.insert(name, Value::Object(spec));
    }
    servers
}

fn goose_source_manifest(
    source: &Path,
    document: Option<&(PathBuf, Value)>,
) -> Option<Map<String, Value>> {
    if let Some((_, value)) = document {
        let recipe = goose_recipe_map(value)?;
        let title = recipe
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("goose-recipe");
        let description = recipe
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("Goose recipe");
        let version = recipe
            .get("version")
            .map(value_scalar_text)
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "0.0.0".to_string());
        let mut manifest = Map::new();
        manifest.insert("name".into(), Value::String(title.to_string()));
        manifest.insert("version".into(), Value::String(version));
        manifest.insert("description".into(), Value::String(description.to_string()));
        let servers = goose_extensions_to_servers(recipe);
        if !servers.is_empty() {
            manifest.insert("mcpServers".into(), Value::Object(servers));
        }
        return Some(manifest);
    }
    let recipes_dir = source.join(".goose").join("recipes");
    if !(recipes_dir.is_dir() || source.join(".goosehints").is_file()) {
        return None;
    }
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("goose-recipes");
    let mut manifest = Map::new();
    manifest.insert("name".into(), Value::String(name.to_string()));
    manifest.insert("version".into(), Value::String("0.0.0".into()));
    manifest.insert(
        "description".into(),
        Value::String("Goose recipes and project hints".into()),
    );
    Some(manifest)
}

fn collect_goose_source(
    source: &Path,
    document: Option<&(PathBuf, Value)>,
    plan: &mut Plan,
) -> Result<(), String> {
    let mut recipes: Vec<(String, Value)> = Vec::new();
    if let Some((path, value)) = document {
        let label = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("recipe")
            .to_string();
        recipes.push((label, value.clone()));
    }
    let recipes_dir = source.join(".goose").join("recipes");
    if recipes_dir.is_dir() {
        let mut files: Vec<PathBuf> = fs::read_dir(&recipes_dir)
            .map_err(|err| format!("read {}: {err}", recipes_dir.display()))?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        matches!(ext.to_ascii_lowercase().as_str(), "yaml" | "yml" | "json")
                    })
            })
            .collect();
        files.sort();
        for file in files {
            if let Some(value) = parse_goose_document(&file) {
                let label = file
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or("recipe")
                    .to_string();
                recipes.push((label, value));
            }
        }
    }
    let mut names: BTreeSet<String> = plan
        .skills
        .iter()
        .map(|skill| skill.install_name.clone())
        .collect();
    let mut builtin_count = 0usize;
    for (fallback, value) in recipes {
        let Some(recipe) = goose_recipe_map(&value) else {
            continue;
        };
        let title = recipe
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(&fallback)
            .to_string();
        let description = recipe
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("Goose recipe")
            .to_string();
        if let Some(Value::Array(extensions)) = recipe.get("extensions") {
            builtin_count += extensions
                .iter()
                .filter(|item| {
                    item.get("type")
                        .and_then(Value::as_str)
                        .is_some_and(|kind| kind.eq_ignore_ascii_case("builtin"))
                })
                .count();
        }
        let mut body = format!("# {title}\n\n{description}\n");
        if let Some(instructions) = recipe.get("instructions").and_then(Value::as_str) {
            if !instructions.trim().is_empty() {
                body.push_str(&format!("\n## Instructions\n\n{}\n", instructions.trim()));
            }
        }
        if let Some(prompt) = recipe.get("prompt").and_then(Value::as_str) {
            if !prompt.trim().is_empty() {
                body.push_str(&format!("\n## Initial prompt\n\n{}\n", prompt.trim()));
            }
        }
        if let Some(Value::Array(activities)) = recipe.get("activities") {
            let items: Vec<String> = activities
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect();
            if !items.is_empty() {
                body.push_str("\n## Activities\n");
                for item in items {
                    body.push_str(&format!("\n- {item}"));
                }
                body.push('\n');
            }
        }
        if let Some(Value::Array(parameters)) = recipe.get("parameters") {
            let mut lines = Vec::new();
            for parameter in parameters {
                let Some(object) = parameter.as_object() else {
                    continue;
                };
                let key = object
                    .get("key")
                    .and_then(Value::as_str)
                    .unwrap_or("parameter");
                let requirement = object
                    .get("requirement")
                    .and_then(Value::as_str)
                    .unwrap_or("optional");
                let input_type = object
                    .get("input_type")
                    .and_then(Value::as_str)
                    .unwrap_or("string");
                let note = object
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                lines.push(format!("- `{key}` ({input_type}, {requirement}): {note}"));
            }
            if !lines.is_empty() {
                body.push_str("\n## Parameters\n\n");
                body.push_str(&lines.join("\n"));
                body.push('\n');
            }
        }
        if let Some(Value::Array(sub_recipes)) = recipe.get("sub_recipes") {
            let items: Vec<String> = sub_recipes
                .iter()
                .filter_map(|item| {
                    let object = item.as_object()?;
                    let name = object.get("name").and_then(Value::as_str)?;
                    let path = object.get("path").and_then(Value::as_str)?;
                    Some(format!("- `{name}` -> `{path}`"))
                })
                .collect();
            if !items.is_empty() {
                body.push_str("\n## Sub-recipes\n\n");
                body.push_str(&items.join("\n"));
                body.push('\n');
            }
        }
        let install_name = unique_skill_name(
            &plan.name.clone(),
            &format!("recipe-{}", sanitize_slug(&title)),
            &mut names,
        );
        plan.skills.push(SkillPlan {
            install_name,
            payload: SkillPayload::Generated { description, body },
        });
    }
    if builtin_count > 0 {
        plan.partial = true;
        plan.warnings.push(format!(
            "{builtin_count} Goose built-in extension(s) were not migrated; H-Agent uses its own built-in tools"
        ));
    }
    Ok(())
}

fn openhands_source_manifest(source: &Path) -> Option<Map<String, Value>> {
    let relevant = [
        ".openhands",
        ".microagents",
        ".openhands/mcp.json",
        ".openhands/hooks.json",
    ];
    if !any_exists(source, &relevant) {
        return None;
    }
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("openhands-plugin");
    let mut manifest = Map::new();
    manifest.insert("name".into(), Value::String(name.to_string()));
    manifest.insert("version".into(), Value::String("0.0.0".into()));
    manifest.insert(
        "description".into(),
        Value::String("OpenHands microagents, skills, agents and hooks".into()),
    );
    for context in ["AGENTS.md", "CLAUDE.md", "GEMINI.md"] {
        if source.join(context).is_file() {
            manifest.insert("context".into(), Value::String(context.into()));
            break;
        }
    }
    Some(manifest)
}

fn generic_agent_source_manifest(source: &Path) -> Option<Map<String, Value>> {
    let context_files = ["AGENTS.md", "CLAUDE.md", "GEMINI.md", "QWEN.md"];
    let has_context = any_exists(source, &context_files);
    let has_skill = source.join("SKILL.md").is_file()
        || [
            "skills",
            ".agents/skills",
            ".agent/skills",
            ".claude/skills",
            ".cursor/skills",
            ".github/skills",
            ".qwen/skills",
            ".kimi/skills",
            ".kiro/skills",
            ".openhands/skills",
            ".trae/skills",
            ".qoder/skills",
            ".codebuddy/skills",
        ]
        .iter()
        .any(|path| source.join(path).is_dir());
    let has_components = any_exists(
        source,
        &[
            "commands",
            "prompts",
            "agents",
            "subagents",
            ".agents/commands",
            ".agents/agents",
            ".agents/mcp.json",
            ".claude/commands",
            ".claude/agents",
            ".agent/commands",
            ".agent/agents",
            ".agent/rules",
            ".agent/workflows",
            ".trae/rules",
            ".qoder/rules",
            ".codebuddy/rules",
            ".cursor/commands",
            ".qwen/commands",
            ".kimi/commands",
            ".openhands/agents",
            ".windsurf/workflows",
            ".continue/prompts",
            "mcp.json",
            ".mcp.json",
            "mcp_servers.json",
            "hooks.json",
            "hooks/hooks.json",
        ],
    );
    if !(has_context || has_skill || has_components) {
        return None;
    }
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("agent-package");
    let mut manifest = Map::new();
    manifest.insert("name".into(), Value::String(name.to_string()));
    manifest.insert("version".into(), Value::String("0.0.0".into()));
    manifest.insert(
        "description".into(),
        Value::String("Agent package imported from generic agent conventions".into()),
    );
    Some(manifest)
}

fn collect_openhands_source(source: &Path, plan: &mut Plan) -> Result<(), String> {
    let mut names: BTreeSet<String> = plan
        .skills
        .iter()
        .map(|skill| skill.install_name.clone())
        .collect();
    let mut converted = 0usize;
    for relative in [".openhands/microagents", ".microagents"] {
        let dir = source.join(relative);
        if !dir.is_dir() {
            continue;
        }
        let mut files = Vec::new();
        walk_files(&dir, 0, &mut files)?;
        files.sort();
        for file in files {
            if file
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown"))
                != Some(true)
            {
                continue;
            }
            let Ok(text) = fs::read_to_string(&file) else {
                continue;
            };
            let (fields, body) = split_frontmatter(&text);
            let body = body.trim();
            if body.is_empty() {
                continue;
            }
            let raw_name = fields
                .get("name")
                .cloned()
                .or_else(|| {
                    file.file_stem()
                        .and_then(|stem| stem.to_str())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| "microagent".to_string());
            let description = fields
                .get("description")
                .cloned()
                .unwrap_or_else(|| first_line_summary(body, "OpenHands microagent"));
            let mut skill_body = String::new();
            if let Some(triggers) = fields.get("triggers") {
                if !triggers.trim().is_empty() {
                    skill_body.push_str(&format!(
                        "OpenHands activates this microagent on triggers: {triggers}.\n\n"
                    ));
                }
            }
            skill_body.push_str(body);
            let install_name = unique_skill_name(
                &plan.name.clone(),
                &format!("microagent-{}", sanitize_slug(&raw_name)),
                &mut names,
            );
            plan.skills.push(SkillPlan {
                install_name,
                payload: SkillPayload::Generated {
                    description,
                    body: skill_body,
                },
            });
            converted += 1;
        }
    }
    if converted > 0 {
        plan.warnings.push(format!(
            "{converted} OpenHands microagent(s) were converted to H-Agent skills"
        ));
    }
    if source.join(".openhands").join("setup.sh").is_file() {
        plan.warnings.push(
            "OpenHands .openhands/setup.sh is not executed automatically; review it before use"
                .to_string(),
        );
        plan.partial = true;
    }
    Ok(())
}

fn find_jetbrains_plugin_xml(source: &Path) -> Option<(PathBuf, String)> {
    for relative in [
        "META-INF/plugin.xml",
        "plugin.xml",
        "src/main/resources/META-INF/plugin.xml",
        "resources/META-INF/plugin.xml",
    ] {
        let path = source.join(relative);
        if !path.is_file() {
            continue;
        }
        let Ok(metadata) = fs::metadata(&path) else {
            continue;
        };
        if metadata.len() > 4 * 1024 * 1024 {
            continue;
        }
        if let Ok(text) = fs::read_to_string(&path) {
            if text.contains("<idea-plugin")
                || text.contains("<idea-version")
                || text.contains("<id>")
            {
                return Some((path, text));
            }
        }
    }
    None
}

fn xml_tag_text(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let start = xml.find(&open)?;
    let after = &xml[start + open.len()..];
    let tag_end = after.find('>')?;
    let body_start = start + open.len() + tag_end + 1;
    let close = format!("</{tag}>");
    let body_end = xml[body_start..].find(&close)? + body_start;
    let raw = xml[body_start..body_end].trim();
    let raw = raw
        .strip_prefix("<![CDATA[")
        .and_then(|value| value.strip_suffix("]]>"))
        .unwrap_or(raw);
    Some(raw.trim().to_string())
}

fn xml_attr(tag_markup: &str, attr: &str) -> Option<String> {
    let double = format!("{attr}=\"");
    let single = format!("{attr}='");
    if let Some(start) = tag_markup.find(&double) {
        let rest = &tag_markup[start + double.len()..];
        let end = rest.find('"')?;
        return Some(rest[..end].to_string());
    }
    if let Some(start) = tag_markup.find(&single) {
        let rest = &tag_markup[start + single.len()..];
        let end = rest.find('\'')?;
        return Some(rest[..end].to_string());
    }
    None
}

fn jetbrains_plugin_manifest(xml: &str) -> Map<String, Value> {
    let mut map = Map::new();
    let id = xml_tag_text(xml, "id").unwrap_or_default();
    let name = xml_tag_text(xml, "name")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| id.clone());
    let version = xml_tag_text(xml, "version").unwrap_or_default();
    let description = xml_tag_text(xml, "description")
        .map(|value| strip_xml_tags(&value))
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "JetBrains plugin".to_string());
    let homepage = xml
        .find("<vendor")
        .map(|start| {
            let tail = &xml[start..];
            let end = tail.find('>').unwrap_or(tail.len());
            xml_attr(&tail[..end], "url").unwrap_or_default()
        })
        .filter(|url| url.starts_with("http://") || url.starts_with("https://"))
        .unwrap_or_default();
    map.insert(
        "name".to_string(),
        Value::String(if name.trim().is_empty() {
            "jetbrains-plugin".to_string()
        } else {
            name
        }),
    );
    map.insert("version".to_string(), Value::String(version));
    map.insert("description".to_string(), Value::String(description));
    map.insert("homepage".to_string(), Value::String(homepage));
    map
}

fn strip_xml_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_tag = false;
    for ch in text.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn collect_jetbrains_plugin(jetbrains_xml: &Option<(PathBuf, String)>, plan: &mut Plan) {
    let Some((_, xml)) = jetbrains_xml else {
        return;
    };
    let id = xml_tag_text(xml, "id").unwrap_or_default();
    let version = xml_tag_text(xml, "version").unwrap_or_default();
    let description = xml_tag_text(xml, "description")
        .map(|value| strip_xml_tags(&value))
        .unwrap_or_default();
    let vendor = {
        let text = xml_tag_text(xml, "vendor").unwrap_or_default();
        let url = xml
            .find("<vendor")
            .map(|start| {
                let tail = &xml[start..];
                let end = tail.find('>').unwrap_or(tail.len());
                xml_attr(&tail[..end], "url").unwrap_or_default()
            })
            .unwrap_or_default();
        if url.is_empty() {
            text
        } else {
            format!("{} ({url})", text.trim())
        }
    };
    let mut actions: Vec<(String, String, String)> = Vec::new();
    let mut search = xml.as_str();
    while let Some(pos) = search.find("<action") {
        let tail = &search[pos..];
        let after_name = &tail["<action".len()..];
        let first = after_name.chars().next();
        if first.is_some_and(|ch| !ch.is_whitespace() && ch != '>' && ch != '/') {
            search = after_name;
            continue;
        }
        let end = tail.find('>').unwrap_or(tail.len());
        let markup = &tail[..end];
        let action_id = xml_attr(markup, "id").unwrap_or_default();
        let text = xml_attr(markup, "text").unwrap_or_default();
        let desc = xml_attr(markup, "description").unwrap_or_default();
        if !action_id.is_empty() || !text.is_empty() {
            actions.push((action_id, text, desc));
        }
        search = &tail[end.min(tail.len())..];
        if end >= tail.len() {
            break;
        }
    }
    let mut context = format!("# Imported JetBrains plugin: {}\n\n", plan.name);
    if !id.is_empty() {
        context.push_str(&format!("- Plugin ID: `{id}`\n"));
    }
    if !version.is_empty() {
        context.push_str(&format!("- Version: `{version}`\n"));
    }
    if !vendor.trim().is_empty() {
        context.push_str(&format!("- Vendor: {}\n", vendor.trim()));
    }
    if !description.is_empty() {
        context.push_str(&format!("\n{description}\n"));
    }
    if !actions.is_empty() {
        context.push_str("\n## Actions (reference only)\n\n");
        for (action_id, text, desc) in actions.iter().take(200) {
            let label = if text.is_empty() { action_id } else { text };
            context.push_str(&format!("- **{label}**"));
            if !action_id.is_empty() {
                context.push_str(&format!(" (`{action_id}`)"));
            }
            if !desc.is_empty() {
                context.push_str(&format!(": {desc}"));
            }
            context.push('\n');
        }
    }
    context.push_str(
        "\n> JetBrains plugins are JVM bytecode inside the IntelliJ platform. H-Agent imports \
         this plugin's metadata and action index as reference context; its actions are not \
         executable outside the IDE.\n",
    );
    append_generated_context(plan, &context);
    plan.partial = true;
    plan.warnings.push(
        "JetBrains JVM bytecode and IDE actions cannot run in the Node adapter; imported plugin \
         metadata and action index as reference context"
            .to_string(),
    );
}

fn value_scalar_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.trim().to_string(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        _ => String::new(),
    }
}

fn collect_document_candidates(source: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut push_dir = |dir: &Path| {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                files.push(path);
            }
        }
    };
    push_dir(source);
    for sub in ["dsl", "workflows", "workflow", "export"] {
        let dir = source.join(sub);
        if dir.is_dir() {
            push_dir(&dir);
        }
    }
    files.sort();
    files
}

fn read_text_limited(path: &Path, limit: u64) -> Option<String> {
    let metadata = fs::metadata(path).ok()?;
    if metadata.len() > limit {
        return None;
    }
    fs::read_to_string(path).ok()
}

fn is_dify_document(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    if map.get("kind").and_then(Value::as_str) == Some("app") {
        return true;
    }
    map.get("app").and_then(Value::as_object).is_some()
        && map.get("workflow").and_then(Value::as_object).is_some()
}

fn find_dify_document(source: &Path) -> Option<(PathBuf, Value)> {
    for path in collect_document_candidates(source) {
        let ext = path
            .extension()
            .and_then(|value| value.to_str())
            .map(|value| value.to_ascii_lowercase())
            .unwrap_or_default();
        if ext != "yml" && ext != "yaml" {
            continue;
        }
        let Some(text) = read_text_limited(&path, 8 * 1024 * 1024) else {
            continue;
        };
        if let Ok(value) = parse_yaml_subset(&text) {
            if is_dify_document(&value) {
                return Some((path, value));
            }
        }
    }
    None
}

fn dify_app_manifest(document: &Value) -> Map<String, Value> {
    let app = document.get("app").and_then(Value::as_object);
    let name = app
        .and_then(|map| map.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("dify-app");
    let mode = app
        .and_then(|map| map.get("mode"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("app");
    let description = app
        .and_then(|map| map.get("description"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("Dify {mode} app"));
    let version = document
        .get("version")
        .map(value_scalar_text)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "0.0.0".to_string());
    let mut map = Map::new();
    map.insert("name".to_string(), Value::String(name.to_string()));
    map.insert("version".to_string(), Value::String(version));
    map.insert("description".to_string(), Value::String(description));
    map.insert("homepage".to_string(), Value::String(String::new()));
    map
}

fn is_coze_document(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    if map.contains_key("bot_id") || map.contains_key("prompt_info") {
        return true;
    }
    if let Some(nodes) = map.get("nodes").and_then(Value::as_array) {
        if nodes.iter().any(|node| {
            node.as_object().is_some_and(|object| {
                object.contains_key("nodeType")
                    || object.contains_key("type")
                    || object.contains_key("data")
            })
        }) {
            return true;
        }
    }
    false
}

fn find_coze_document(source: &Path) -> Option<(PathBuf, Value)> {
    for path in collect_document_candidates(source) {
        let ext = path
            .extension()
            .and_then(|value| value.to_str())
            .map(|value| value.to_ascii_lowercase())
            .unwrap_or_default();
        if ext != "json" {
            continue;
        }
        let Some(text) = read_text_limited(&path, 8 * 1024 * 1024) else {
            continue;
        };
        if let Ok(value) = serde_json::from_str::<Value>(&text) {
            if is_coze_document(&value) {
                return Some((path, value));
            }
        }
    }
    None
}

fn coze_app_manifest(document: &Value) -> Map<String, Value> {
    let root = document
        .get("bot")
        .and_then(Value::as_object)
        .or_else(|| document.as_object());
    let name = root
        .and_then(|map| map.get("name").or_else(|| map.get("bot_name")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("coze-app");
    let description = root
        .and_then(|map| map.get("description"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "Coze bot or workflow export".to_string());
    let version = root
        .and_then(|map| map.get("version"))
        .map(value_scalar_text)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "0.0.0".to_string());
    let mut map = Map::new();
    map.insert("name".to_string(), Value::String(name.to_string()));
    map.insert("version".to_string(), Value::String(version));
    map.insert("description".to_string(), Value::String(description));
    map.insert("homepage".to_string(), Value::String(String::new()));
    map
}

fn prompt_key_matches(key: &str) -> bool {
    let normalized: String = key
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_lowercase())
        .collect();
    matches!(
        normalized.as_str(),
        "prompt"
            | "prompttemplate"
            | "systemprompt"
            | "preprompt"
            | "instruction"
            | "instructions"
            | "openingstatement"
            | "persona"
            | "roleprompt"
    )
}

fn prompt_value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(prompt_value_text)
            .filter(|part| !part.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        Value::Object(map) => {
            if let Some(text) = map.get("text").and_then(Value::as_str) {
                if let Some(role) = map.get("role").and_then(Value::as_str) {
                    if !role.trim().is_empty() {
                        return format!("[{}]\n{}", role.trim(), text.trim());
                    }
                }
                return text.trim().to_string();
            }
            for key in ["prompt", "value", "content", "instruction"] {
                if let Some(text) = map.get(key).and_then(Value::as_str) {
                    if !text.trim().is_empty() {
                        return text.trim().to_string();
                    }
                }
            }
            map.values()
                .filter_map(|value| match value {
                    Value::String(text) => Some(text.trim().to_string()),
                    _ => None,
                })
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
        }
        _ => String::new(),
    }
}

fn truncate_at_char_boundary(text: &str, limit: usize) -> (&str, bool) {
    if text.len() <= limit {
        return (text, false);
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (&text[..end], true)
}

fn collect_declarative_prompts(
    value: &Value,
    prompts: &mut Vec<String>,
    seen: &mut BTreeSet<String>,
    budget: &mut usize,
    truncated: &mut bool,
) {
    match value {
        Value::Object(map) => {
            if let Some(key) = map.get("key").and_then(Value::as_str) {
                if prompt_key_matches(key) {
                    if let Some(prompt_value) = map.get("value") {
                        let text = prompt_value_text(prompt_value);
                        push_collected_prompt(&text, prompts, seen, budget, truncated);
                        return;
                    }
                }
            }
            for (key, child) in map {
                if prompt_key_matches(key) {
                    let text = prompt_value_text(child);
                    push_collected_prompt(&text, prompts, seen, budget, truncated);
                } else {
                    collect_declarative_prompts(child, prompts, seen, budget, truncated);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_declarative_prompts(item, prompts, seen, budget, truncated);
            }
        }
        _ => {}
    }
}

fn push_collected_prompt(
    raw: &str,
    prompts: &mut Vec<String>,
    seen: &mut BTreeSet<String>,
    budget: &mut usize,
    truncated: &mut bool,
) {
    let clean = raw.trim();
    if clean.is_empty() || !seen.insert(clean.to_string()) {
        return;
    }
    if *budget == 0 {
        *truncated = true;
        return;
    }
    let (piece, cut) = truncate_at_char_boundary(clean, *budget);
    if cut {
        *truncated = true;
    }
    let piece = piece.trim();
    if !piece.is_empty() {
        *budget -= piece.len();
        prompts.push(piece.to_string());
    }
}

fn document_node_outline(document: &Value) -> Vec<String> {
    let nodes = document
        .pointer("/workflow/graph/nodes")
        .and_then(Value::as_array)
        .or_else(|| {
            document
                .get("graph")
                .and_then(|graph| graph.get("nodes"))
                .and_then(Value::as_array)
        })
        .or_else(|| {
            document
                .get("workflow")
                .and_then(|workflow| workflow.get("nodes"))
                .and_then(Value::as_array)
        })
        .or_else(|| document.get("nodes").and_then(Value::as_array));
    let Some(nodes) = nodes else {
        return Vec::new();
    };
    let mut outline = Vec::new();
    for node in nodes {
        let Some(object) = node.as_object() else {
            continue;
        };
        let data = object
            .get("data")
            .and_then(Value::as_object)
            .unwrap_or(object);
        let node_type = first_nonempty([
            data.get("nodeType").and_then(Value::as_str).unwrap_or(""),
            data.get("type").and_then(Value::as_str).unwrap_or(""),
            object.get("type").and_then(Value::as_str).unwrap_or(""),
            object.get("nodeType").and_then(Value::as_str).unwrap_or(""),
        ]);
        let title = first_nonempty([
            data.get("title").and_then(Value::as_str).unwrap_or(""),
            data.get("name").and_then(Value::as_str).unwrap_or(""),
            data.get("desc").and_then(Value::as_str).unwrap_or(""),
            object.get("title").and_then(Value::as_str).unwrap_or(""),
            object.get("name").and_then(Value::as_str).unwrap_or(""),
        ]);
        if node_type.is_empty() && title.is_empty() {
            continue;
        }
        let label = if node_type.is_empty() {
            title.to_string()
        } else if title.is_empty() {
            node_type.to_string()
        } else {
            format!("{node_type} — {title}")
        };
        if !outline.contains(&label) {
            outline.push(label);
        }
    }
    outline
}

fn app_skill_body(
    vendor: &str,
    name: &str,
    description: &str,
    mode: Option<&str>,
    outline: &[String],
    prompts: &[String],
    truncated: bool,
) -> String {
    let mut body = format!("# Imported {vendor} app: {name}\n\n");
    if let Some(mode) = mode.filter(|value| !value.trim().is_empty()) {
        body.push_str(&format!("- Mode: `{}`\n", mode.trim()));
    }
    body.push_str(&format!("\n{description}\n\n"));
    body.push_str(&format!(
        "> Declarative import from {vendor}: the app's prompts and workflow outline are \
         preserved, but its hosted runtime, tools/plugins, knowledge bases, model references \
         and API credentials are not migrated. Follow the prompts below as the app's \
         instructions.\n"
    ));
    if !outline.is_empty() {
        body.push_str("\n## Workflow outline\n\n");
        for item in outline {
            body.push_str(&format!("- {item}\n"));
        }
    }
    if !prompts.is_empty() {
        body.push_str("\n## Prompts\n\n");
        for (index, prompt) in prompts.iter().enumerate() {
            body.push_str(&format!("### Prompt {}\n\n{prompt}\n\n", index + 1));
        }
    }
    if truncated {
        body.push_str(
            "\n_Some workflow prompts were truncated to keep the imported skill bounded._\n",
        );
    }
    body
}

fn collect_dify_app(document: &Value, plan: &mut Plan) {
    let app = document.get("app").and_then(Value::as_object);
    let name = app
        .and_then(|map| map.get("name"))
        .and_then(Value::as_str)
        .unwrap_or(&plan.name);
    let description = app
        .and_then(|map| map.get("description"))
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("Dify app");
    let mode = app.and_then(|map| map.get("mode")).and_then(Value::as_str);
    let outline = document_node_outline(document);
    let mut prompts = Vec::new();
    let mut seen = BTreeSet::new();
    let mut budget = 80_000usize;
    let mut truncated = false;
    collect_declarative_prompts(
        document,
        &mut prompts,
        &mut seen,
        &mut budget,
        &mut truncated,
    );
    let body = app_skill_body(
        "Dify",
        name,
        description,
        mode,
        &outline,
        &prompts,
        truncated,
    );
    let skill_description = format!("Dify app {name}: {}", description.trim());
    push_generated_skill(plan, "app", skill_description, body);
    plan.partial = true;
    plan.warnings.push(
        "Dify runtime, knowledge bases, tools and API credentials are not migrated; imported \
         app prompts and workflow outline as a generated skill"
            .to_string(),
    );
    if truncated {
        plan.warnings
            .push("Dify workflow prompts were truncated at the import size bound".to_string());
    }
}

fn collect_coze_app(document: &Value, plan: &mut Plan) {
    let root = document
        .get("bot")
        .and_then(Value::as_object)
        .or_else(|| document.as_object());
    let name = root
        .and_then(|map| map.get("name").or_else(|| map.get("bot_name")))
        .and_then(Value::as_str)
        .unwrap_or(&plan.name);
    let description = root
        .and_then(|map| map.get("description"))
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("Coze bot or workflow export");
    let root_type = root.and_then(|map| map.get("nodeType").and_then(Value::as_str));
    let outline = document_node_outline(document);
    let mut prompts = Vec::new();
    let mut seen = BTreeSet::new();
    let mut budget = 80_000usize;
    let mut truncated = false;
    collect_declarative_prompts(
        document,
        &mut prompts,
        &mut seen,
        &mut budget,
        &mut truncated,
    );
    let body = app_skill_body(
        "Coze",
        name,
        description,
        root_type,
        &outline,
        &prompts,
        truncated,
    );
    let skill_description = format!("Coze app {name}: {}", description.trim());
    push_generated_skill(plan, "app", skill_description, body);
    plan.partial = true;
    plan.warnings.push(
        "Coze runtime, plugins, workflows-as-services and API credentials are not migrated; \
         imported bot/workflow prompts and node outline as a generated skill"
            .to_string(),
    );
    if truncated {
        plan.warnings
            .push("Coze workflow prompts were truncated at the import size bound".to_string());
    }
}

fn any_exists(source: &Path, relatives: &[&str]) -> bool {
    relatives
        .iter()
        .any(|relative| source.join(relative).exists())
}

fn looks_like_claude_autodiscovery(source: &Path) -> bool {
    any_exists(
        source,
        &[
            "commands",
            "agents",
            "skills",
            "hooks/hooks.json",
            ".mcp.json",
            "mcp.json",
        ],
    )
}

fn looks_like_windsurf_autodiscovery(source: &Path) -> bool {
    any_exists(
        source,
        &[
            ".windsurf",
            ".devin",
            ".windsurfrules",
            ".devin/workflows",
            ".devin/skills",
        ],
    )
}

fn looks_like_continue_autodiscovery(source: &Path) -> bool {
    let root = source.join(".continue");
    root.is_dir()
        && any_exists(
            &root,
            &[
                "config.yaml",
                "config.yml",
                "config.json",
                "rules",
                "prompts",
                "skills",
                "mcpServers",
            ],
        )
}

fn looks_like_roo_autodiscovery(source: &Path) -> bool {
    any_exists(source, &[".roo", ".roomodes", ".roorules", ".roo/rules"])
}

fn looks_like_copilot_autodiscovery(source: &Path) -> bool {
    any_exists(
        source,
        &[
            ".github/prompts",
            ".github/agents",
            ".github/instructions",
            ".github/skills",
            ".github/copilot-instructions.md",
            "com.github.copilot",
            "copilot-instructions.md",
        ],
    )
}

fn looks_like_opencode_autodiscovery(source: &Path) -> bool {
    any_exists(
        source,
        &[
            ".opencode/commands",
            ".opencode/command",
            ".opencode/agents",
            ".opencode/agent",
            ".opencode/skills",
            ".opencode/plugins",
            ".opencode/plugin",
        ],
    )
}

fn collect_skills(
    source: &Path,
    kind: SourceKind,
    manifest: Option<&Map<String, Value>>,
    plugin: &str,
    plan: &mut Plan,
) -> Result<(), String> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(field) = manifest.and_then(|map| map.get("skills")) {
        match field {
            Value::String(text) => roots.push(source.join(text)),
            Value::Array(items) => {
                for item in items {
                    if let Some(text) = item.as_str() {
                        roots.push(source.join(text));
                    }
                }
            }
            _ => plan.warnings.push(
                "manifest `skills` must be a path string or list of path strings; ignored"
                    .to_string(),
            ),
        }
    } else {
        let default = source.join("skills");
        if default.exists() {
            roots.push(default);
        }
        if matches!(kind, SourceKind::KimiCode | SourceKind::GenericAgent)
            && source.join("SKILL.md").is_file()
        {
            roots.push(source.to_path_buf());
        }
        let extra: &[&str] = match kind {
            SourceKind::OpenCode => &[".opencode/skills"],
            SourceKind::Windsurf => &[".windsurf/skills", ".devin/skills"],
            SourceKind::Continue => &[".continue/skills"],
            SourceKind::RooCode => &[".roo/skills"],
            SourceKind::Cline => &[".cline/skills", ".claude/skills"],
            SourceKind::Copilot => &[".github/skills", "com.github.copilot/skills"],
            SourceKind::Kiro => &[".kiro/skills"],
            SourceKind::OpenHands => &[".openhands/skills", ".agents/skills"],
            SourceKind::Goose => &[".goose/skills"],
            SourceKind::QwenCode => &[".qwen/skills"],
            SourceKind::KimiCode => &[".kimi/skills"],
            SourceKind::GenericAgent => &[
                ".agents/skills",
                ".agent/skills",
                ".claude/skills",
                ".cursor/skills",
                ".github/skills",
                ".qwen/skills",
                ".kimi/skills",
                ".kiro/skills",
                ".openhands/skills",
                ".goose/skills",
                ".trae/skills",
                ".qoder/skills",
                ".codebuddy/skills",
            ],
            _ => &[],
        };
        for relative in extra {
            let path = source.join(relative);
            if path.exists() {
                roots.push(path);
            }
        }
    }

    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    let mut names: BTreeSet<String> = BTreeSet::new();
    for root in roots {
        let Ok(relative) = confined_relative(source, &root) else {
            plan.skipped.push(format!(
                "skills path {} escapes the plugin directory; skipped",
                root.display()
            ));
            continue;
        };
        let root = source.join(relative);
        if !root.exists() {
            plan.skipped.push(format!(
                "skills path {} does not exist; skipped",
                root.display()
            ));
            continue;
        }
        let mut candidates: Vec<PathBuf> = Vec::new();
        if root.join("SKILL.md").is_file() {
            candidates.push(root.clone());
        } else if root.is_dir() {
            let entries =
                fs::read_dir(&root).map_err(|err| format!("read {}: {err}", root.display()))?;
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() && path.join("SKILL.md").is_file() {
                    candidates.push(path);
                }
            }
        }
        for dir in candidates {
            let Ok(canonical) = dir.canonicalize() else {
                continue;
            };
            if !canonical.starts_with(source) {
                plan.skipped.push(format!(
                    "skill {} resolves outside the plugin directory; skipped",
                    dir.display()
                ));
                continue;
            }
            if !seen.insert(canonical) {
                continue;
            }
            let base = dir
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("skill");
            let install_name = unique_skill_name(plugin, &sanitize_slug(base), &mut names);
            plan.skills.push(SkillPlan {
                install_name,
                payload: SkillPayload::CopyDir(dir),
            });
        }
    }
    Ok(())
}

fn collect_manifest_paths(
    source: &Path,
    manifest: Option<&Map<String, Value>>,
    field: &str,
    default: &[&str],
    plan: &mut Plan,
) -> Vec<PathBuf> {
    let mut raw: Vec<String> = Vec::new();
    if let Some(value) = manifest.and_then(|map| map.get(field)) {
        match value {
            Value::String(text) => raw.push(text.clone()),
            Value::Array(items) => {
                for item in items {
                    if let Some(text) = item.as_str() {
                        raw.push(text.to_string());
                    }
                }
            }
            _ => plan.warnings.push(format!(
                "manifest `{field}` must be a path string or list of path strings; ignored"
            )),
        }
    } else {
        raw.extend(default.iter().map(|value| (*value).to_string()));
    }
    let mut roots = Vec::new();
    for item in raw {
        let candidate = source.join(&item);
        match confined_relative(source, &candidate) {
            Ok(relative) => {
                let full = source.join(relative);
                if full.exists() {
                    roots.push(full);
                } else if manifest.and_then(|map| map.get(field)).is_some() {
                    plan.skipped.push(format!(
                        "manifest {field} path {item} does not exist; skipped"
                    ));
                }
            }
            Err(_) => plan.skipped.push(format!(
                "manifest {field} path {item} escapes the plugin directory; skipped"
            )),
        }
    }
    roots
}

fn collect_commands(
    source: &Path,
    kind: SourceKind,
    manifest: Option<&Map<String, Value>>,
    plugin: &str,
    installed_root: &Path,
    plan: &mut Plan,
) -> Result<(), String> {
    let extra_defaults: &[&str] = match kind {
        SourceKind::OpenCode => &[".opencode/commands", ".opencode/command"],
        SourceKind::Windsurf => &[".windsurf/workflows", ".devin/workflows"],
        SourceKind::Continue => &[".continue/prompts"],
        SourceKind::RooCode => &[".roo/commands"],
        SourceKind::Cline => &[".cline/workflows", ".claude/commands"],
        SourceKind::Copilot => &[".github/prompts", "com.github.copilot/commands"],
        SourceKind::QwenCode => &[".qwen/commands"],
        SourceKind::KimiCode => &[".kimi/commands"],
        SourceKind::GenericAgent => &[
            "prompts",
            ".agents/commands",
            ".agent/commands",
            ".claude/commands",
            ".cursor/commands",
            ".qwen/commands",
            ".kimi/commands",
            ".windsurf/workflows",
            ".continue/prompts",
        ],
        _ => &[],
    };
    let defaults: Vec<&str> = std::iter::once("commands")
        .chain(extra_defaults.iter().copied())
        .collect();
    let roots = collect_manifest_paths(source, manifest, "commands", &defaults, plan);
    let mut names: BTreeSet<String> = plan.skills.iter().map(|s| s.install_name.clone()).collect();
    let mut seen_files: BTreeSet<PathBuf> = BTreeSet::new();
    for root in roots {
        let mut files = Vec::new();
        if root.is_file() {
            files.push(root.clone());
        } else if root.is_dir() {
            walk_files(&root, 0, &mut files)?;
        }
        files.sort();
        for file in files {
            let canonical = file.canonicalize().unwrap_or_else(|_| file.clone());
            if !seen_files.insert(canonical) {
                continue;
            }
            let ext = file
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let relative = if root.is_file() {
                PathBuf::from(file.file_name().unwrap_or_default())
            } else {
                file.strip_prefix(&root).unwrap_or(&file).to_path_buf()
            };
            let stem = relative.with_extension("");
            let command_name: Vec<&str> = stem
                .components()
                .filter_map(|component| match component {
                    Component::Normal(part) => part.to_str(),
                    _ => None,
                })
                .collect();
            if command_name.is_empty() {
                continue;
            }
            let slug = sanitize_slug(&command_name.join("-"));
            let (description, raw_body, extra) =
                if matches!(ext.as_str(), "md" | "mdc" | "markdown" | "txt") {
                    let text = fs::read_to_string(&file)
                        .map_err(|err| format!("read {}: {err}", file.display()))?;
                    let (fields, body) = split_frontmatter(&text);
                    let description = fields.get("description").cloned().unwrap_or_else(|| {
                        first_line_summary(&body, "Command imported from another agent")
                    });
                    let extra = CommandMeta {
                        argument_hint: fields
                            .get("argument-hint")
                            .or_else(|| fields.get("argumentHint"))
                            .cloned()
                            .filter(|value| !value.trim().is_empty()),
                        allowed_tools: frontmatter_tool_list(
                            &text,
                            fields.get("allowed-tools").map(String::as_str),
                            fields.get("allowedTools").map(String::as_str),
                        ),
                        model: fields
                            .get("model")
                            .cloned()
                            .filter(|value| !value.trim().is_empty()),
                    };
                    (description, body, extra)
                } else if ext == "toml" {
                    let text = fs::read_to_string(&file)
                        .map_err(|err| format!("read {}: {err}", file.display()))?;
                    let fields = parse_simple_toml(&text);
                    let Some(prompt) = fields.get("prompt").cloned() else {
                        plan.skipped.push(format!(
                            "command {} has no `prompt` field; skipped",
                            relative.display()
                        ));
                        continue;
                    };
                    let description = fields.get("description").cloned().unwrap_or_else(|| {
                        first_line_summary(&prompt, "Command imported from another agent")
                    });
                    (description, prompt, CommandMeta::default())
                } else {
                    continue;
                };
            let body = resolve_value(&raw_body, installed_root).value;
            if body.trim().is_empty() {
                plan.skipped.push(format!(
                    "command {} has an empty body; skipped",
                    relative.display()
                ));
                continue;
            }
            let install_name = unique_skill_name(plugin, &format!("cmd-{slug}"), &mut names);
            let tool_name = command_tool_name(&slug);
            let hint = extra
                .argument_hint
                .as_deref()
                .map(|hint| format!("Argument hint: `{hint}`.\n\n"))
                .unwrap_or_default();
            let model_note = extra
                .model
                .as_deref()
                .map(|model| {
                    format!("Requested model: `{model}` (the active session model is kept).\n\n")
                })
                .unwrap_or_default();
            let skill_body = format!(
                "Imported command `/{slug}` from another agent.\n\n{hint}{model_note}To run it, call the plugin tool \
                 `{plugin}.{tool_name}` and pass the user's raw arguments in its `arguments` field \
                 (use an empty string when the command takes no arguments). Follow the prompt returned \
                 by that tool as the command instructions; argument placeholders and inline shell \
                 pre-expansions are evaluated there."
            );
            plan.commands.push(ImportedCommand {
                name: slug.clone(),
                description: description.clone(),
                body,
                argument_hint: extra.argument_hint,
                allowed_tools: extra.allowed_tools,
                model: extra.model,
            });
            plan.skills.push(SkillPlan {
                install_name,
                payload: SkillPayload::Generated {
                    description,
                    body: skill_body,
                },
            });
        }
    }
    Ok(())
}

fn collect_agents(
    source: &Path,
    kind: SourceKind,
    manifest: Option<&Map<String, Value>>,
    plugin: &str,
    installed_root: &Path,
    plan: &mut Plan,
) -> Result<(), String> {
    let extra_defaults: &[&str] = match kind {
        SourceKind::OpenCode => &[".opencode/agents", ".opencode/agent"],
        SourceKind::Continue => &[".continue/agents"],
        SourceKind::RooCode => &[".roo/agents"],
        SourceKind::Cline => &[".cline/agents", ".claude/agents"],
        SourceKind::Copilot => &[".github/agents", "com.github.copilot/agents"],
        SourceKind::OpenHands => &[".openhands/agents", ".agents/agents"],
        SourceKind::QwenCode => &[".qwen/agents"],
        SourceKind::KimiCode => &[".kimi/agents"],
        SourceKind::GenericAgent => &[
            ".agents/agents",
            ".agent/agents",
            ".claude/agents",
            ".cursor/agents",
            ".continue/agents",
            ".qwen/agents",
            ".kimi/agents",
            ".openhands/agents",
        ],
        _ => &[],
    };
    let defaults: Vec<&str> = ["agents", "subagents"]
        .into_iter()
        .chain(extra_defaults.iter().copied())
        .collect();
    let roots = collect_manifest_paths(source, manifest, "agents", &defaults, plan);
    let mut names: BTreeSet<String> = plan.skills.iter().map(|s| s.install_name.clone()).collect();
    let mut expert_names: BTreeSet<String> = plan
        .experts
        .iter()
        .map(|e| e.install_name.clone())
        .collect();
    let mut seen_files: BTreeSet<PathBuf> = BTreeSet::new();
    let mut converted = 0usize;
    for root in roots {
        let mut files = Vec::new();
        if root.is_file() {
            files.push(root.clone());
        } else if root.is_dir() {
            walk_files(&root, 0, &mut files)?;
        }
        files.sort();
        for file in files {
            if file
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| matches!(ext.to_ascii_lowercase().as_str(), "md" | "mdc" | "markdown"))
                != Some(true)
            {
                continue;
            }
            let canonical = file.canonicalize().unwrap_or_else(|_| file.clone());
            if !seen_files.insert(canonical) {
                continue;
            }
            let text = fs::read_to_string(&file)
                .map_err(|err| format!("read {}: {err}", file.display()))?;
            let (fields, body) = split_frontmatter(&text);
            let body = resolve_value(&body, installed_root).value;
            if body.trim().is_empty() {
                plan.skipped.push(format!(
                    "agent {} has an empty body; skipped",
                    file.display()
                ));
                continue;
            }
            let raw = fields
                .get("name")
                .cloned()
                .or_else(|| {
                    file.file_stem()
                        .and_then(|s| s.to_str())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| "agent".to_string());
            let description = fields.get("description").cloned().unwrap_or_else(|| {
                first_line_summary(&body, "Subagent role imported from another agent")
            });
            let allowed_tools = frontmatter_tool_list(
                &text,
                fields.get("tools").map(String::as_str),
                fields
                    .get("allowed-tools")
                    .or_else(|| fields.get("allowedTools"))
                    .map(String::as_str),
            );
            let model = fields
                .get("model")
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty() && !value.eq_ignore_ascii_case("inherit"));
            let (mapped_tools, mapping_notes) = map_imported_agent_tools(&allowed_tools, &raw);
            for note in &mapping_notes {
                plan.warnings.push(format!("agent {raw:?}: {note}"));
            }

            // Install the role as a native expert under <dataDir>/experts. The
            // runtime's ExpertAwareSubagent/Team apply the tool allow-list and
            // model automatically when `persona` names this slug.
            let expert_suffix = sanitize_expert_slug(&raw);
            let expert_slug = unique_skill_name(
                &sanitize_expert_slug(plugin),
                &format!("agent-{expert_suffix}"),
                &mut expert_names,
            );
            let mut front = String::new();
            front.push_str("---\n");
            front.push_str(&format!("name: {}\n", yaml_scalar(&raw)));
            front.push_str(&format!("slug: {expert_slug}\n"));
            front.push_str(&format!("description: {}\n", yaml_scalar(&description)));
            front.push_str("enabled: true\n");
            if let Some(tools) = &mapped_tools {
                front.push_str(&format!("tools: {}\n", json_inline_list(tools)));
            }
            if let Some(model) = model.as_deref() {
                front.push_str(&format!("model: {}\n", yaml_scalar(model)));
            }
            front.push_str("---\n\n");
            front.push_str(&body);
            if !body.ends_with('\n') {
                front.push('\n');
            }
            plan.experts.push(ExpertPlan {
                install_name: expert_slug.clone(),
                markdown: front,
            });

            let mut constraint_notes = String::new();
            if let Some(tools) = &mapped_tools {
                constraint_notes.push_str(&format!(
                    "Runtime-enforced tool allow-list: {}.\n",
                    if tools.is_empty() {
                        "(none)".to_string()
                    } else {
                        tools.join(", ")
                    }
                ));
            }
            if let Some(model) = model.as_deref() {
                constraint_notes.push_str(&format!("Runtime-enforced model: {model}.\n"));
            }
            if !constraint_notes.is_empty() {
                constraint_notes.push('\n');
            }
            let skill_body = format!(
                "Imported agent role `{raw}` is installed as a native H-Agent expert `{expert_slug}`.\n\n\
                 {constraint_notes}To delegate work to this role, call the `subagent` tool with \
                 `persona: \"{expert_slug}\"`; the runtime applies the role brief, tool allow-list and \
                 model automatically (an explicit `tools` list can only narrow the role's list). \
                 Do not copy the role constraints into prose only.\n\n\
                 ---\n\n{body}"
            );
            let install_name = unique_skill_name(
                plugin,
                &format!("agent-{}", sanitize_slug(&raw)),
                &mut names,
            );
            plan.skills.push(SkillPlan {
                install_name,
                payload: SkillPayload::Generated {
                    description,
                    body: skill_body,
                },
            });
            converted += 1;
        }
    }
    if converted > 0 {
        plan.warnings.push(format!(
            "{converted} agent definition(s) were installed as native experts under \
             <dataDir>/experts with runtime-enforced tool allow-lists and model overrides; \
             they are invoked through `subagent(persona=\"<expert-slug>\")`"
        ));
    }
    Ok(())
}

/// Map external agent tool names to H-Agent's advertised tool names.
///
/// `None` means the source declared no restriction (or `*`), so the expert
/// inherits the caller's tool surface. `Some(vec![])` means the source listed
/// tools but none were recognised: fail closed rather than silently widening.
fn map_imported_agent_tools(raw: &[String], agent: &str) -> (Option<Vec<String>>, Vec<String>) {
    if raw.is_empty() {
        return (None, Vec::new());
    }
    let mut mapped: Vec<String> = Vec::new();
    let mut unknown: Vec<String> = Vec::new();
    let mut wildcard = false;
    for item in raw {
        let cleaned = item.trim().split('(').next().unwrap_or(item).trim();
        if cleaned.is_empty() {
            continue;
        }
        if cleaned == "*" {
            wildcard = true;
            continue;
        }
        let lower = cleaned.to_ascii_lowercase();
        let target = if lower.starts_with("mcp__") {
            Some(cleaned.to_string())
        } else {
            imported_tool_alias(&lower).map(str::to_string)
        };
        match target {
            Some(name) => {
                if !mapped.iter().any(|existing| existing == &name) {
                    mapped.push(name);
                }
            }
            None => unknown.push(cleaned.to_string()),
        }
    }
    let mut notes = Vec::new();
    if !unknown.is_empty() {
        notes.push(format!(
            "tool name(s) {} have no H-Agent equivalent and were omitted from the enforced allow-list",
            unknown.join(", ")
        ));
    }
    if wildcard {
        notes.push(
            "tools includes `*`; the role inherits the caller's full tool surface".to_string(),
        );
        return (None, notes);
    }
    if mapped.is_empty() {
        notes.push(
            "no listed tools map to H-Agent tools; the role is installed with an empty allow-list (no tools)"
                .to_string(),
        );
        return (Some(Vec::new()), notes);
    }
    if mapped.len() != raw.len() {
        notes.push(format!(
            "role {agent:?} tool allow-list mapped to: {}",
            mapped.join(", ")
        ));
    }
    (Some(mapped), notes)
}

fn imported_tool_alias(lower: &str) -> Option<&'static str> {
    Some(match lower {
        "read" | "read_file" | "readfile" | "view" | "view_file" | "fs_read" => "fs_read",
        "write" | "write_file" | "writefile" | "create_file" | "fs_write" => "fs_write",
        "edit" | "multiedit" | "multi_edit" | "str_replace" | "str_replace_editor" | "replace"
        | "replace_in_file" | "fs_edit" | "notebookedit" | "notebook_edit" => "fs_edit",
        "apply_patch" | "fs_apply_patch" => "fs_apply_patch",
        "glob" | "list_dir" | "list_files" | "find_files" | "fs_glob" => "fs_glob",
        "grep" | "search" | "search_file_content" | "ripgrep" | "fs_grep" => "fs_grep",
        "bash" | "shell" | "run_shell_command" | "terminal" | "exec" => "shell",
        "webfetch" | "web_fetch" | "fetch" | "read_webpage" => "web_fetch",
        "websearch" | "web_search" | "google_web_search" => "web_search",
        "task" | "agent" | "subagent" => "subagent",
        "skill" => "skill",
        "askuserquestion" | "ask_user" | "ask_user_question" => "ask_user_question",
        "todowrite" | "todo_write" | "todo" => "todo_write",
        "exitplanmode" | "exit_plan_mode" => "exit_plan_mode",
        "present" | "present_files" => "present",
        "computer" | "computer_use" => "computer",
        "repo_map" | "repomap" => "repo_map",
        "read_pdf" | "readpdf" => "read_pdf",
        "read_image" | "readimage" => "read_image",
        "office_read" | "officeread" => "office_read",
        "chart" => "chart",
        "data_query" | "dataquery" => "data_query",
        "data_inspect" | "datainspect" => "data_inspect",
        _ => return None,
    })
}

/// Slugs accept lowercase ASCII letters, digits and dashes only.
fn sanitize_expert_slug(raw: &str) -> String {
    let mut slug = String::new();
    let mut dash = false;
    for ch in raw.trim().to_ascii_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            slug.push(ch);
            dash = false;
        } else if !dash {
            slug.push('-');
            dash = true;
        }
    }
    let slug = slug.trim_matches('-').to_string();
    if slug.is_empty() {
        "agent".to_string()
    } else {
        slug
    }
}

fn json_inline_list(items: &[String]) -> String {
    let values: Vec<String> = items.iter().map(|item| yaml_scalar(item)).collect();
    format!("[{}]", values.join(", "))
}

fn push_generated_expert(
    plan: &mut Plan,
    raw: &str,
    description: &str,
    body: &str,
    allowed_tools: &[String],
    model: Option<&str>,
) {
    let mut expert_names: BTreeSet<String> = plan
        .experts
        .iter()
        .map(|e| e.install_name.clone())
        .collect();
    let expert_suffix = sanitize_expert_slug(raw);
    let expert_slug = unique_skill_name(
        &sanitize_expert_slug(&plan.name),
        &format!("agent-{expert_suffix}"),
        &mut expert_names,
    );
    let (mapped_tools, mapping_notes) = map_imported_agent_tools(allowed_tools, raw);
    for note in mapping_notes {
        plan.warnings.push(format!("agent {raw:?}: {note}"));
    }
    let mut front = String::new();
    front.push_str("---\n");
    front.push_str(&format!("name: {}\n", yaml_scalar(raw)));
    front.push_str(&format!("slug: {expert_slug}\n"));
    front.push_str(&format!("description: {}\n", yaml_scalar(description)));
    front.push_str("enabled: true\n");
    if let Some(tools) = &mapped_tools {
        front.push_str(&format!("tools: {}\n", json_inline_list(tools)));
    }
    if let Some(model) = model.filter(|value| !value.trim().is_empty()) {
        front.push_str(&format!("model: {}\n", yaml_scalar(model.trim())));
    }
    front.push_str("---\n\n");
    front.push_str(body.trim());
    front.push('\n');
    plan.experts.push(ExpertPlan {
        install_name: expert_slug,
        markdown: front,
    });
}

fn push_generated_command(
    plan: &mut Plan,
    raw_name: &str,
    description: String,
    body: String,
    argument_hint: Option<String>,
    allowed_tools: Vec<String>,
    model: Option<String>,
) {
    let slug = sanitize_slug(raw_name);
    if slug.is_empty() || body.trim().is_empty() {
        return;
    }
    let mut names: BTreeSet<String> = plan.skills.iter().map(|s| s.install_name.clone()).collect();
    let install_name = unique_skill_name(&plan.name, &format!("cmd-{slug}"), &mut names);
    let tool_name = command_tool_name(&slug);
    let hint = argument_hint
        .as_deref()
        .map(|hint| format!("Argument hint: `{hint}`.\n\n"))
        .unwrap_or_default();
    let model_note = model
        .as_deref()
        .map(|model| format!("Requested model: `{model}` (the active session model is kept).\n\n"))
        .unwrap_or_default();
    let skill_body = format!(
        "Imported command `/{slug}` from another agent.\n\n{hint}{model_note}To run it, call the plugin tool \
         `{}.{tool_name}` and pass the user's raw arguments in its `arguments` field \
         (use an empty string when the command takes no arguments). Follow the prompt returned \
         by that tool as the command instructions; argument placeholders and inline shell \
         pre-expansions are evaluated there.",
        plan.name
    );
    plan.commands.push(ImportedCommand {
        name: slug,
        description: description.clone(),
        body,
        argument_hint,
        allowed_tools,
        model,
    });
    plan.skills.push(SkillPlan {
        install_name,
        payload: SkillPayload::Generated {
            description,
            body: skill_body,
        },
    });
}

fn collect_opencode_config(
    manifest: Option<&Map<String, Value>>,
    installed_root: &Path,
    plan: &mut Plan,
) -> Result<(), String> {
    let Some(map) = manifest else {
        return Ok(());
    };
    if let Some(Value::Object(commands)) = map.get("command") {
        for (name, value) in commands {
            let Some(object) = value.as_object() else {
                plan.warnings.push(format!(
                    "OpenCode command {name:?} is not an object; ignored"
                ));
                continue;
            };
            let Some(body) = object.get("template").and_then(Value::as_str) else {
                plan.skipped.push(format!(
                    "OpenCode command {name:?} has no `template`; skipped"
                ));
                continue;
            };
            if body.trim().is_empty() {
                continue;
            }
            let description = object
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| first_line_summary(body, "Command imported from OpenCode"));
            let model = object
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_string);
            push_generated_command(
                plan,
                name,
                description,
                resolve_value(body, installed_root).value,
                None,
                Vec::new(),
                model,
            );
        }
    }
    if let Some(Value::Object(agents)) = map.get("agent") {
        for (name, value) in agents {
            let Some(object) = value.as_object() else {
                plan.warnings
                    .push(format!("OpenCode agent {name:?} is not an object; ignored"));
                continue;
            };
            let description = object
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("OpenCode agent {name}"));
            let body = object
                .get("prompt")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| {
                    object
                        .get("instructions")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .unwrap_or_else(|| description.clone());
            let model = object
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_string);
            let tools: Vec<String> = match object.get("tools") {
                Some(Value::Object(tools)) => tools
                    .iter()
                    .filter(|(_, enabled)| enabled.as_bool().unwrap_or(true))
                    .map(|(tool, _)| tool.clone())
                    .collect(),
                Some(Value::Array(tools)) => tools
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect(),
                _ => Vec::new(),
            };
            push_generated_expert(plan, name, &description, &body, &tools, model.as_deref());
        }
    }
    if let Some(Value::Object(servers)) = map.get("mcp") {
        let mut normalized = Map::new();
        for (name, spec) in servers {
            let Some(object) = spec.as_object() else {
                plan.skipped.push(format!(
                    "OpenCode MCP server {name:?} is not an object; skipped"
                ));
                continue;
            };
            if object.get("enabled").and_then(Value::as_bool) == Some(false) {
                plan.skipped
                    .push(format!("OpenCode MCP server {name:?} is disabled; skipped"));
                continue;
            }
            let kind = object
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let mut entry = Map::new();
            if kind == "remote" || object.get("url").is_some() {
                if let Some(url) = object.get("url").and_then(Value::as_str) {
                    entry.insert("url".to_string(), Value::String(url.to_string()));
                }
                if let Some(headers) = object.get("headers") {
                    entry.insert("headers".to_string(), headers.clone());
                }
            } else {
                match object.get("command") {
                    Some(Value::Array(parts)) => {
                        if let Some(command) = parts.first().and_then(Value::as_str) {
                            entry.insert("command".to_string(), Value::String(command.to_string()));
                            let args: Vec<Value> = parts.iter().skip(1).cloned().collect();
                            if !args.is_empty() {
                                entry.insert("args".to_string(), Value::Array(args));
                            }
                        }
                    }
                    Some(Value::String(command)) => {
                        entry.insert("command".to_string(), Value::String(command.clone()));
                        if let Some(args) = object.get("args") {
                            entry.insert("args".to_string(), args.clone());
                        }
                    }
                    _ => {}
                }
                if let Some(env) = object.get("environment").or_else(|| object.get("env")) {
                    entry.insert("env".to_string(), env.clone());
                }
            }
            if let Some(timeout) = object.get("timeout") {
                entry.insert("timeout".to_string(), timeout.clone());
            }
            normalized.insert(name.clone(), Value::Object(entry));
        }
        if !normalized.is_empty() {
            let mut document = Map::new();
            document.insert("mcpServers".to_string(), Value::Object(normalized));
            // Reuse the MCP collector by invoking it through a temporary
            // wrapper run: normalize each server directly instead.
            for (raw_name, spec) in extract_mcp_servers(&Value::Object(document)) {
                let Some(object) = spec.as_object() else {
                    continue;
                };
                match normalize_mcp_server(&raw_name, object, installed_root, installed_root) {
                    Ok(mut server) => {
                        let base = format!("{}-{}", plan.name, sanitize_slug(&raw_name));
                        let mut final_name = truncate_name(&base, 64);
                        let mut suffix = 2;
                        while plan.mcp.iter().any(|existing| existing.name == final_name) {
                            final_name = truncate_name(&format!("{base}-{suffix}"), 64);
                            suffix += 1;
                        }
                        server.name = final_name;
                        plan.mcp.push(server);
                    }
                    Err(reason) => plan
                        .skipped
                        .push(format!("OpenCode MCP server {raw_name:?}: {reason}")),
                }
            }
        }
    }
    Ok(())
}

fn collect_opencode_runtime(
    source: &Path,
    manifest: Option<&Map<String, Value>>,
    plan: &mut Plan,
) -> Result<(), String> {
    let mut entries: Vec<String> = Vec::new();
    let mut options: BTreeMap<String, Value> = BTreeMap::new();
    let mut push_entry = |candidate: &Path, option: Option<Value>, plan: &mut Plan| {
        let Ok(relative) = confined_relative(source, candidate) else {
            plan.skipped.push(format!(
                "OpenCode plugin path {} escapes the plugin directory; skipped",
                candidate.display()
            ));
            return;
        };
        let full = source.join(&relative);
        if !full.exists() {
            plan.skipped.push(format!(
                "OpenCode plugin path {} does not exist; skipped",
                candidate.display()
            ));
            return;
        }
        let rel = relative.to_string_lossy().replace('\\', "/");
        if !entries.contains(&rel) {
            entries.push(rel.clone());
        }
        if let Some(option) = option {
            options.insert(rel, option);
        }
    };
    if let Some(map) = manifest {
        if let Some(Value::Array(items)) = map.get("plugin").or_else(|| map.get("plugins")) {
            for item in items {
                match item {
                    Value::String(spec) => {
                        let trimmed = spec.trim();
                        if trimmed.starts_with('.')
                            || trimmed.starts_with('/')
                            || trimmed.starts_with("file:")
                        {
                            let path = trimmed.strip_prefix("file://").unwrap_or(trimmed);
                            push_entry(&source.join(path), None, plan);
                        } else {
                            plan.warnings.push(format!(
                                "OpenCode external plugin {trimmed:?} is installed by OpenCode's npm resolution; import that package separately"
                            ));
                        }
                    }
                    Value::Array(pair) => {
                        if let Some(spec) = pair.first().and_then(Value::as_str) {
                            let trimmed = spec.trim();
                            if trimmed.starts_with('.')
                                || trimmed.starts_with('/')
                                || trimmed.starts_with("file:")
                            {
                                let path = trimmed.strip_prefix("file://").unwrap_or(trimmed);
                                push_entry(&source.join(path), pair.get(1).cloned(), plan);
                            } else {
                                plan.warnings.push(format!(
                                    "OpenCode external plugin {trimmed:?} is installed by OpenCode's npm resolution; import that package separately"
                                ));
                            }
                        }
                    }
                    Value::Object(object) => {
                        if let Some(spec) = object.get("package").and_then(Value::as_str) {
                            plan.warnings.push(format!(
                                "OpenCode external plugin {spec:?} is installed by OpenCode's npm resolution; import that package separately"
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
        if map.get("plugin").is_none() && map.get("plugins").is_some() {
            plan.warnings
                .push("OpenCode config uses `plugins`; OpenCode 1.x expects `plugin`, treated as a compatibility alias".to_string());
        }
    }
    for dir in [".opencode/plugin", ".opencode/plugins"] {
        let root = source.join(dir);
        if !root.is_dir() {
            continue;
        }
        let mut candidates = Vec::new();
        if let Ok(entries) = fs::read_dir(&root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    let ext = path
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if matches!(ext.as_str(), "ts" | "js" | "mjs" | "tsx") {
                        candidates.push(path);
                    }
                } else if path.is_dir() {
                    for index in ["index.ts", "index.js", "index.mjs", "index.tsx"] {
                        let candidate = path.join(index);
                        if candidate.is_file() {
                            candidates.push(candidate);
                            break;
                        }
                    }
                }
            }
        }
        candidates.sort();
        for candidate in candidates {
            push_entry(&candidate, None, plan);
        }
    }
    if !entries.is_empty() {
        let existing = plan
            .vendor_runtime
            .take()
            .filter(|runtime| runtime.kind == "opencode");
        let mut merged_entries = existing.map(|runtime| runtime.entries).unwrap_or_default();
        for entry in entries {
            if !merged_entries.contains(&entry) {
                merged_entries.push(entry);
            }
        }
        plan.vendor_runtime = Some(VendorRuntimePlan {
            kind: "opencode".to_string(),
            entries: merged_entries,
            options,
        });
    }
    Ok(())
}

fn collect_cline_runtime(
    source: &Path,
    package_json: Option<&Value>,
    plan: &mut Plan,
) -> Result<(), String> {
    let mut entries: Vec<String> = Vec::new();
    let mut push_entry = |candidate: &Path, plan: &mut Plan| {
        let Ok(relative) = confined_relative(source, candidate) else {
            plan.skipped.push(format!(
                "Cline plugin path {} escapes the plugin directory; skipped",
                candidate.display()
            ));
            return;
        };
        let full = source.join(&relative);
        let resolved = if full.is_dir() {
            [
                "index.ts",
                "index.mts",
                "index.js",
                "index.mjs",
                "server.ts",
                "plugin.ts",
            ]
            .iter()
            .map(|name| full.join(name))
            .find(|path| path.is_file())
        } else if full.is_file() {
            Some(full)
        } else {
            None
        };
        let Some(resolved) = resolved else {
            plan.skipped.push(format!(
                "Cline plugin entry {} does not exist; skipped",
                candidate.display()
            ));
            return;
        };
        let rel = resolved
            .strip_prefix(source)
            .unwrap_or(&resolved)
            .to_string_lossy()
            .replace('\\', "/");
        if !entries.contains(&rel) {
            entries.push(rel);
        }
    };
    if let Some(package) = package_json.and_then(Value::as_object) {
        if let Some(cline) = package.get("cline") {
            let plugins = cline
                .as_object()
                .and_then(|object| object.get("plugins").or_else(|| object.get("plugin")))
                .or(Some(cline));
            match plugins {
                Some(Value::Array(items)) => {
                    for item in items {
                        if let Some(path) = item.as_str() {
                            push_entry(&source.join(path), plan);
                        } else if let Some(path) = item
                            .as_object()
                            .and_then(|object| object.get("path"))
                            .and_then(Value::as_str)
                        {
                            push_entry(&source.join(path), plan);
                        }
                    }
                }
                Some(Value::String(path)) => push_entry(&source.join(path), plan),
                Some(Value::Object(object)) => {
                    if let Some(path) = object.get("path").and_then(Value::as_str) {
                        push_entry(&source.join(path), plan);
                    }
                }
                _ => {}
            }
        }
    }
    let cline_dir = source.join(".cline").join("plugins");
    if cline_dir.is_dir() {
        if let Ok(read) = fs::read_dir(&cline_dir) {
            let mut paths: Vec<PathBuf> = read.flatten().map(|entry| entry.path()).collect();
            paths.sort();
            for path in paths {
                let extension = path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if path.is_dir()
                    || (path.is_file() && matches!(extension.as_str(), "ts" | "mts" | "js" | "mjs"))
                {
                    push_entry(&path, plan);
                }
            }
        }
    }
    if entries.is_empty() {
        if package_json
            .and_then(|package| package.get("cline"))
            .is_some()
        {
            plan.warnings.push(
                "Cline package declares no loadable plugin entry (expected cline.plugins paths or .cline/plugins); only declarative assets were imported"
                    .to_string(),
            );
        }
        return Ok(());
    }
    let existing = plan
        .vendor_runtime
        .take()
        .filter(|runtime| runtime.kind == "cline");
    let mut merged_entries = existing.map(|runtime| runtime.entries).unwrap_or_default();
    for entry in entries {
        if !merged_entries.contains(&entry) {
            merged_entries.push(entry);
        }
    }
    plan.vendor_runtime = Some(VendorRuntimePlan {
        kind: "cline".to_string(),
        entries: merged_entries,
        options: BTreeMap::new(),
    });
    Ok(())
}

fn collect_roomodes(source: &Path, plan: &mut Plan) -> Result<(), String> {
    let path = source.join(".roomodes");
    let Some(document) = read_jsonc_file(&path)? else {
        return Ok(());
    };
    let Some(modes) = document
        .as_object()
        .and_then(|object| object.get("customModes"))
        .and_then(Value::as_array)
    else {
        return Ok(());
    };
    for mode in modes {
        let Some(object) = mode.as_object() else {
            continue;
        };
        let raw = object
            .get("slug")
            .or_else(|| object.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("mode");
        let name = object.get("name").and_then(Value::as_str).unwrap_or(raw);
        let description = object
            .get("whenToUse")
            .or_else(|| object.get("description"))
            .and_then(Value::as_str)
            .unwrap_or("Roo Code custom mode");
        let mut body = object
            .get("roleDefinition")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if let Some(when) = object.get("whenToUse").and_then(Value::as_str) {
            if !when.trim().is_empty() {
                body.push_str(&format!("\n\nWhen to use: {}", when.trim()));
            }
        }
        if body.trim().is_empty() {
            body = description.to_string();
        }
        let tools: Vec<String> = match object.get("groups") {
            Some(Value::Array(groups)) => groups
                .iter()
                .filter_map(|group| match group {
                    Value::String(text) => Some(text.clone()),
                    Value::Array(parts) => {
                        parts.first().and_then(Value::as_str).map(str::to_string)
                    }
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        let model = object
            .get("model")
            .and_then(Value::as_str)
            .map(str::to_string);
        push_generated_expert(plan, name, description, &body, &tools, model.as_deref());
    }
    Ok(())
}

fn continue_config_documents(source: &Path) -> Vec<(String, Value)> {
    let root = source.join(".continue");
    let mut documents = Vec::new();
    let name = "config.json";
    let path = root.join(name);
    if path.is_file() {
        if let Ok(Some(value)) = read_json_file(&path) {
            documents.push((format!(".continue/{name}"), value));
        }
    }
    for name in ["config.yaml", "config.yml"] {
        let path = root.join(name);
        if path.is_file() {
            if let Ok(text) = fs::read_to_string(&path) {
                match parse_yaml_subset(&text) {
                    Ok(value) => documents.push((format!(".continue/{name}"), value)),
                    Err(reason) => documents.push((
                        format!(".continue/{name}"),
                        Value::Object({
                            let mut map = Map::new();
                            map.insert("_parse_error".to_string(), Value::String(reason));
                            map
                        }),
                    )),
                }
            }
        }
    }
    documents
}

fn collect_continue_config(
    source: &Path,
    installed_root: &Path,
    plan: &mut Plan,
) -> Result<(), String> {
    for (label, document) in continue_config_documents(source) {
        let Some(map) = document.as_object() else {
            continue;
        };
        if let Some(error) = map.get("_parse_error").and_then(Value::as_str) {
            plan.warnings.push(format!(
                "Continue config {label} could not be parsed ({error}); only component directories were imported"
            ));
            continue;
        }
        if let Some(Value::Array(prompts)) = map.get("prompts") {
            for prompt in prompts {
                let Some(object) = prompt.as_object() else {
                    continue;
                };
                let name = object.get("name").and_then(Value::as_str).unwrap_or("");
                let body = object.get("prompt").and_then(Value::as_str).unwrap_or("");
                if name.trim().is_empty() || body.trim().is_empty() {
                    continue;
                }
                let description = object
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| first_line_summary(body, "Command imported from Continue"));
                let model = object
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let allowed = string_list(object.get("allowedTools"));
                push_generated_command(
                    plan,
                    name,
                    description,
                    resolve_value(body, installed_root).value,
                    object
                        .get("argumentHint")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    allowed,
                    model,
                );
            }
        }
        if let Some(Value::Array(rules)) = map.get("rules") {
            let mut extra = Vec::new();
            for rule in rules {
                if let Some(text) = rule.as_str() {
                    if !text.trim().is_empty() {
                        extra.push(format!("## Inline rule\n\n{}\n", text.trim()));
                    }
                }
            }
            if !extra.is_empty() {
                let joined = format!("# Imported rules\n\n{}", extra.join("\n"));
                match &mut plan.generated_context {
                    Some(existing) => {
                        existing.push_str(&joined);
                    }
                    None => plan.generated_context = Some(joined),
                }
                plan.context = Some("h-agent-context.md".to_string());
            }
        }
        if let Some(Value::Array(agents)) = map.get("agents") {
            for agent in agents {
                let Some(object) = agent.as_object() else {
                    continue;
                };
                let name = object
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("agent");
                let description = object
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("Continue agent");
                let body = object
                    .get("prompt")
                    .or_else(|| object.get("systemPrompt"))
                    .and_then(Value::as_str)
                    .unwrap_or(description);
                let allowed =
                    string_list(object.get("tools").or_else(|| object.get("allowedTools")));
                let model = object.get("model").and_then(Value::as_str);
                push_generated_expert(plan, name, description, body, &allowed, model);
            }
        }
    }
    Ok(())
}

fn collect_context(
    source: &Path,
    kind: SourceKind,
    manifest: Option<&Map<String, Value>>,
    plan: &mut Plan,
) {
    let mut explicit: Option<String> = None;
    let mut inline_context = String::new();
    let candidates: Vec<String> = if matches!(kind, SourceKind::GeminiCli | SourceKind::QwenCode) {
        let mut names = Vec::new();
        if let Some(field) = manifest.and_then(|map| map.get("contextFileName")) {
            match field {
                Value::String(name) if !name.trim().is_empty() => names.push(name.clone()),
                Value::Array(items) => {
                    for item in items {
                        if let Some(name) = item.as_str().filter(|name| !name.trim().is_empty()) {
                            names.push(name.to_string());
                        }
                    }
                }
                _ => {}
            }
        }
        if names.is_empty() {
            let default = if kind == SourceKind::QwenCode {
                "QWEN.md"
            } else {
                "GEMINI.md"
            };
            if source.join(default).is_file() {
                names.push(default.to_string());
            }
            if source.join("AGENTS.md").is_file() {
                names.push("AGENTS.md".to_string());
            }
        }
        names
    } else if kind == SourceKind::GenericAgent {
        let mut names = Vec::new();
        for candidate in ["AGENTS.md", "CLAUDE.md", "GEMINI.md", "QWEN.md"] {
            if source.join(candidate).is_file() {
                names.push(candidate.to_string());
            }
        }
        names
    } else if kind == SourceKind::KimiCode {
        let mut names = Vec::new();
        if let Some(path) = manifest
            .and_then(|map| map.get("systemPromptPath"))
            .and_then(Value::as_str)
        {
            names.push(path.to_string());
        }
        names
    } else if let Some(name) = manifest
        .and_then(|map| map.get("context"))
        .and_then(Value::as_str)
    {
        vec![name.to_string()]
    } else {
        Vec::new()
    };
    for candidate in candidates {
        let path = source.join(&candidate);
        match confined_relative(source, &path) {
            Ok(relative) => {
                if path.is_file() && fs::metadata(&path).map(|m| m.len() > 0).unwrap_or(false) {
                    explicit = Some(relative.to_string_lossy().replace('\\', "/"));
                    break;
                }
                plan.warnings.push(format!(
                    "declared context file {} is missing or empty; not imported",
                    candidate
                ));
            }
            Err(_) => plan.warnings.push(format!(
                "declared context file {} escapes the plugin directory; ignored",
                candidate
            )),
        }
    }

    let mut rule_roots: Vec<PathBuf> = Vec::new();
    if let Some(field) = manifest.and_then(|map| map.get("rules")) {
        match field {
            Value::String(text) => rule_roots.push(source.join(text)),
            Value::Array(items) => {
                for item in items {
                    if let Some(text) = item.as_str() {
                        rule_roots.push(source.join(text));
                    }
                }
            }
            _ => {}
        }
    }
    if rule_roots.is_empty() {
        let defaults: &[&str] = match kind {
            SourceKind::Cursor => &["rules"],
            SourceKind::Windsurf => &[".windsurf/rules", ".devin/rules"],
            SourceKind::Continue => &[".continue/rules"],
            SourceKind::RooCode => &[".roo/rules"],
            SourceKind::Cline => &[".clinerules", ".cline/rules"],
            SourceKind::Copilot => &[".github/instructions", "com.github.copilot/instructions"],
            SourceKind::Kiro => &[".kiro/steering"],
            SourceKind::Goose => &[".goosehints"],
            SourceKind::GenericAgent => &[
                "rules",
                "AGENTS.md",
                "CLAUDE.md",
                "GEMINI.md",
                "QWEN.md",
                ".agent/rules",
                ".agent/workflows",
                ".agents/rules",
                ".claude/rules",
                ".trae/rules",
                ".qoder/rules",
                ".codebuddy/rules",
            ],
            _ => &[],
        };
        for relative in defaults {
            let path = source.join(relative);
            if path.exists() {
                rule_roots.push(path);
            }
        }
    }
    if matches!(
        kind,
        SourceKind::Cursor
            | SourceKind::Windsurf
            | SourceKind::Continue
            | SourceKind::RooCode
            | SourceKind::Cline
            | SourceKind::Copilot
    ) {
        let extra_files: &[&str] = match kind {
            SourceKind::Windsurf => &[".windsurfrules"],
            SourceKind::RooCode => &[".roorules"],
            SourceKind::Copilot => &[".github/copilot-instructions.md", "copilot-instructions.md"],
            _ => &[],
        };
        for relative in extra_files {
            let path = source.join(relative);
            if path.is_file() {
                rule_roots.push(path);
            }
        }
        let dirs = source.join(".roo");
        if kind == SourceKind::RooCode && dirs.is_dir() {
            if let Ok(entries) = fs::read_dir(&dirs) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir()
                        && path
                            .file_name()
                            .and_then(|name| name.to_str())
                            .is_some_and(|name| name.starts_with("rules-"))
                    {
                        rule_roots.push(path);
                    }
                }
            }
        }
    }

    let mut rules: Vec<(String, String)> = Vec::new();
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    for root in rule_roots {
        let Ok(relative_root) = confined_relative(source, &root) else {
            plan.skipped.push(format!(
                "rules path {} escapes the plugin directory; skipped",
                root.display()
            ));
            continue;
        };
        let root = source.join(relative_root);
        let mut files = Vec::new();
        if root.is_file() {
            files.push(root.clone());
        } else if root.is_dir() && walk_files(&root, 0, &mut files).is_err() {
            continue;
        }
        files.sort();
        for file in files {
            let extension = file
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let file_name = file
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            let is_named_rule = matches!(file_name, ".clinerules" | ".goosehints" | "AGENTS.md");
            if !is_named_rule && !matches!(extension.as_str(), "md" | "mdc" | "markdown") {
                continue;
            }
            let canonical = file.canonicalize().unwrap_or_else(|_| file.clone());
            if !seen.insert(canonical) {
                continue;
            }
            let Ok(text) = fs::read_to_string(&file) else {
                continue;
            };
            let (_, body) = split_frontmatter(&text);
            let body = body.trim();
            if body.is_empty() {
                continue;
            }
            let label = file
                .strip_prefix(source)
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/");
            if explicit.as_deref() == Some(label.as_str()) {
                continue;
            }
            rules.push((label, body.to_string()));
        }
    }

    if kind == SourceKind::KimiCode {
        let mut parts = Vec::new();
        if let Some(relative) = &explicit {
            if let Ok(text) = fs::read_to_string(source.join(relative)) {
                if !text.trim().is_empty() {
                    parts.push(text.trim().to_string());
                }
            }
        }
        if let Some(text) = manifest
            .and_then(|map| map.get("systemPrompt"))
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
        {
            parts.push(text.trim().to_string());
        }
        if !parts.is_empty() {
            inline_context = parts.join("\n\n");
            explicit = None;
        }
    }

    if rules.is_empty() {
        if inline_context.trim().is_empty() {
            plan.context = explicit;
        } else {
            plan.generated_context = Some(inline_context);
            plan.context = Some("h-agent-context.md".to_string());
        }
        return;
    }
    let mut combined = String::new();
    if !inline_context.trim().is_empty() {
        combined.push_str(inline_context.trim_end());
        combined.push_str("\n\n");
    }
    if let Some(relative) = &explicit {
        if let Ok(text) = fs::read_to_string(source.join(relative)) {
            combined.push_str(text.trim_end());
            combined.push_str("\n\n");
        }
    }
    combined.push_str("# Imported rules\n");
    for (label, body) in rules {
        combined.push_str(&format!("\n## {label}\n\n{body}\n"));
    }
    plan.generated_context = Some(combined);
    plan.context = Some("h-agent-context.md".to_string());
}

fn collect_mcp(
    source: &Path,
    kind: SourceKind,
    manifest: Option<&Map<String, Value>>,
    installed_root: &Path,
    plan: &mut Plan,
) -> Result<(), String> {
    let mut documents: Vec<(String, Value)> = Vec::new();
    if let Some(field) = manifest.and_then(|map| map.get("mcpServers")) {
        let mut specs: Vec<Value> = Vec::new();
        match field {
            Value::Array(items) => specs.extend(items.iter().cloned()),
            other => specs.push(other.clone()),
        }
        for spec in specs {
            match spec {
                Value::String(path) => {
                    let resolved = source.join(&path);
                    if let Ok(relative) = confined_relative(source, &resolved) {
                        let full = source.join(relative);
                        match read_json_file(&full)? {
                            Some(value) => documents.push((path.clone(), value)),
                            None => plan.skipped.push(format!(
                                "manifest mcpServers path {path} does not exist; skipped"
                            )),
                        }
                    } else {
                        plan.skipped.push(format!(
                            "manifest mcpServers path {path} escapes the plugin directory; skipped"
                        ));
                    }
                }
                Value::Object(_) => documents.push(("plugin.json mcpServers".to_string(), spec)),
                _ => plan.warnings.push(
                    "manifest `mcpServers` entry is neither a path nor an object; ignored"
                        .to_string(),
                ),
            }
        }
    }
    let mut filenames: Vec<&str> = vec!["mcp.json", ".mcp.json", "mcp_servers.json"];
    match kind {
        SourceKind::Windsurf | SourceKind::Cursor => {
            filenames.push("mcp_config.json");
            filenames.push(".cursor/mcp.json");
        }
        SourceKind::Copilot => {
            filenames.push(".github/mcp.json");
            filenames.push("com.github.copilot/mcp.json");
        }
        SourceKind::Cline => {
            filenames.push(".cline/mcp.json");
        }
        SourceKind::Kiro => {
            filenames.push(".kiro/settings/mcp.json");
        }
        SourceKind::OpenHands => {
            filenames.push(".openhands/mcp.json");
        }
        SourceKind::QwenCode => {
            filenames.push(".qwen/settings.json");
        }
        SourceKind::KimiCode => {
            filenames.push(".kimi/mcp.json");
        }
        SourceKind::GenericAgent => {
            filenames.push(".agents/mcp.json");
            filenames.push(".agent/mcp.json");
            filenames.push(".cursor/mcp.json");
        }
        _ => {}
    }
    for filename in filenames {
        let path = source.join(filename);
        if path.is_file() {
            if let Some(value) = read_json_file(&path)? {
                documents.push((filename.to_string(), value));
            }
        }
    }
    if kind == SourceKind::Continue {
        for (label, document) in continue_config_documents(source) {
            let Some(map) = document.as_object() else {
                continue;
            };
            if let Some(Value::Array(servers)) = map.get("mcpServers") {
                let mut converted = Map::new();
                for (index, server) in servers.iter().enumerate() {
                    let Some(object) = server.as_object() else {
                        continue;
                    };
                    let name = object
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("server-{}", index + 1));
                    converted.insert(name, server.clone());
                }
                if !converted.is_empty() {
                    let mut wrapper = Map::new();
                    wrapper.insert("mcpServers".to_string(), Value::Object(converted));
                    documents.push((label, Value::Object(wrapper)));
                }
            }
        }
        let dir = source.join(".continue").join("mcpServers");
        if dir.is_dir() {
            if let Ok(entries) = fs::read_dir(&dir) {
                let mut files: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
                files.sort();
                for file in files {
                    let extension = file
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if !matches!(extension.as_str(), "yaml" | "yml" | "json") {
                        continue;
                    }
                    let label = file
                        .strip_prefix(source)
                        .unwrap_or(&file)
                        .to_string_lossy()
                        .replace('\\', "/");
                    let value = if extension == "json" {
                        read_json_file(&file)?
                    } else {
                        fs::read_to_string(&file).ok().and_then(|text| {
                            parse_yaml_subset(&text).ok().map(|parsed| {
                                let direct = parsed.as_object().is_some_and(|map| {
                                    map.contains_key("command")
                                        || map.contains_key("url")
                                        || map.contains_key("type")
                                });
                                if direct {
                                    let name = file
                                        .file_stem()
                                        .and_then(|stem| stem.to_str())
                                        .unwrap_or("server")
                                        .to_string();
                                    let mut servers = Map::new();
                                    servers.insert(name, parsed);
                                    let mut wrapper = Map::new();
                                    wrapper
                                        .insert("mcpServers".to_string(), Value::Object(servers));
                                    Value::Object(wrapper)
                                } else {
                                    parsed
                                }
                            })
                        })
                    };
                    if let Some(value) = value {
                        documents.push((label, value));
                    }
                }
            }
        }
    }

    let mut seen_docs: BTreeSet<String> = BTreeSet::new();
    let mut names: BTreeSet<String> = plan.mcp.iter().map(|server| server.name.clone()).collect();
    for (label, document) in documents {
        let servers = extract_mcp_servers(&document);
        if servers.is_empty() {
            continue;
        }
        let key = serde_json::to_string(&document).unwrap_or_default();
        if !seen_docs.insert(key) {
            continue;
        }
        for (raw_name, spec) in servers {
            let Some(object) = spec.as_object() else {
                plan.skipped.push(format!(
                    "MCP server {raw_name:?} in {label} is not an object; skipped"
                ));
                continue;
            };
            match normalize_mcp_server(&raw_name, object, source, installed_root) {
                Ok(mut server) => {
                    let base = format!("{}-{}", plan.name, sanitize_slug(&raw_name));
                    let mut final_name = truncate_name(&base, 64);
                    let mut suffix = 2;
                    while names.contains(&final_name) {
                        final_name = truncate_name(&format!("{base}-{suffix}"), 64);
                        suffix += 1;
                    }
                    names.insert(final_name.clone());
                    let include = string_list(
                        object
                            .get("includeTools")
                            .or_else(|| object.get("include_tools")),
                    );
                    let exclude = string_list(
                        object
                            .get("excludeTools")
                            .or_else(|| object.get("exclude_tools")),
                    );
                    if !include.is_empty() || !exclude.is_empty() {
                        plan.mcp_tool_filters.push(McpToolFilter {
                            server: final_name.clone(),
                            include,
                            exclude,
                        });
                    }
                    server.name = final_name;
                    plan.mcp.push(server);
                }
                Err(reason) => plan
                    .skipped
                    .push(format!("MCP server {raw_name:?} from {label}: {reason}")),
            }
        }
    }
    Ok(())
}

fn extract_mcp_servers(document: &Value) -> Vec<(String, Value)> {
    let Some(map) = document.as_object() else {
        return Vec::new();
    };
    for key in ["mcpServers", "servers"] {
        if let Some(Value::Object(servers)) = map.get(key) {
            return servers
                .iter()
                .map(|(name, spec)| (name.clone(), spec.clone()))
                .collect();
        }
    }
    // Direct map form (for example the inline `mcpServers` object in a
    // manifest): every object value is a candidate server definition, so one
    // with only `httpUrl` is not silently dropped.
    map.iter()
        .filter(|(_, value)| value.is_object())
        .map(|(name, spec)| (name.clone(), spec.clone()))
        .collect()
}

fn normalize_mcp_server(
    raw_name: &str,
    spec: &Map<String, Value>,
    source: &Path,
    installed_root: &Path,
) -> Result<MCPServerConfig, String> {
    if raw_name.trim().is_empty() {
        return Err("server name is empty".to_string());
    }
    let kind = spec
        .get("type")
        .or_else(|| spec.get("transport"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if kind.contains("sse") {
        return Err(
            "SSE transport is not supported by H-Agent MCP; use a stdio or streamable HTTP server"
                .to_string(),
        );
    }
    if spec.get("cwd").is_some() {
        let cwd = spec.get("cwd").and_then(Value::as_str).unwrap_or("");
        let resolved = resolve_value(cwd, installed_root);
        let relative_to_plugin = matches!(cwd.trim(), "" | "." | "./" | ".\\");
        let points_at_root =
            Path::new(&resolved.value) == installed_root || Path::new(&resolved.value) == source;
        if !relative_to_plugin && !(resolved.cwd_ok && points_at_root) {
            return Err("`cwd` is not supported by H-Agent MCP server entries; rerun the command from the plugin root".to_string());
        }
    }
    let disabled = spec
        .get("disabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut timeout_ms = 0i32;
    for key in ["timeoutMs", "timeout_ms", "timeout"] {
        if let Some(number) = spec.get(key).and_then(Value::as_u64) {
            if number > 0 && number <= i32::MAX as u64 {
                timeout_ms = number as i32;
                break;
            }
        }
    }
    let url = spec
        .get("url")
        .or_else(|| spec.get("httpUrl"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let command_text = spec
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if url.is_empty() && command_text.is_empty() {
        return Err("needs `command` (stdio) or `url` (HTTP)".to_string());
    }
    let transport = if kind == "http" || kind == "streamable-http" || kind == "streamable_http" {
        "http".to_string()
    } else if kind == "stdio" {
        "stdio".to_string()
    } else if !url.is_empty() {
        "http".to_string()
    } else {
        "stdio".to_string()
    };
    if transport == "http" && url.is_empty() {
        return Err("HTTP transport needs `url`".to_string());
    }
    if transport == "stdio" && command_text.is_empty() {
        return Err("stdio transport needs `command`".to_string());
    }

    let resolved_url = resolve_value(&url, installed_root);
    if !resolved_url.cwd_ok {
        return Err(format!(
            "unresolved placeholder in url: {}",
            resolved_url.leftover
        ));
    }

    let mut command: Vec<String> = Vec::new();
    if transport == "stdio" {
        let resolved_command = resolve_value(&command_text, installed_root);
        if !resolved_command.cwd_ok {
            return Err(format!(
                "unresolved placeholder in command: {}",
                resolved_command.leftover
            ));
        }
        let mut parts = shell_split(&resolved_command.value);
        if parts.is_empty() {
            return Err("command is empty after splitting".to_string());
        }
        if let Some(args) = spec.get("args") {
            let Some(args) = args.as_array() else {
                return Err("`args` must be an array of strings".to_string());
            };
            for arg in args {
                let Some(text) = arg.as_str() else {
                    return Err("`args` must contain only strings".to_string());
                };
                let resolved = resolve_value(text, installed_root);
                if !resolved.cwd_ok {
                    return Err(format!(
                        "unresolved placeholder in args: {}",
                        resolved.leftover
                    ));
                }
                let mut value = resolved.value;
                if !value.starts_with('-') {
                    let candidate = Path::new(&value);
                    if candidate.is_relative() {
                        let joined = installed_root.join(candidate);
                        if joined.exists() {
                            value = joined.to_string_lossy().into_owned();
                        }
                    }
                }
                parts.push(value);
            }
        }
        if parts[0].starts_with('.') || parts[0].contains('/') || parts[0].contains('\\') {
            let candidate = Path::new(&parts[0]);
            if candidate.is_relative() {
                let joined = installed_root.join(candidate);
                if joined.exists() {
                    parts[0] = joined.to_string_lossy().into_owned();
                }
            }
        }
        command = parts;
    }

    let mut env: Vec<String> = Vec::new();
    if let Some(value) = spec.get("env") {
        let Some(env_map) = value.as_object() else {
            return Err("`env` must be an object of string values".to_string());
        };
        for (key, value) in env_map {
            if key.trim().is_empty() {
                return Err("`env` has an empty key".to_string());
            }
            let Some(raw) = value.as_str() else {
                return Err(format!("`env.{key}` must be a string"));
            };
            let resolved = resolve_value(raw, installed_root);
            if !resolved.cwd_ok {
                return Err(format!(
                    "unresolved placeholder in env.{key}: {}",
                    resolved.leftover
                ));
            }
            env.push(format!("{}={}", key.trim(), resolved.value));
        }
    }
    let mut headers = BTreeMap::new();
    if let Some(value) = spec.get("headers") {
        let Some(header_map) = value.as_object() else {
            return Err("`headers` must be an object of string values".to_string());
        };
        for (key, value) in header_map {
            let Some(raw) = value.as_str() else {
                return Err(format!("`headers.{key}` must be a string"));
            };
            let resolved = resolve_value(raw, installed_root);
            if !resolved.cwd_ok {
                return Err(format!(
                    "unresolved placeholder in headers.{key}: {}",
                    resolved.leftover
                ));
            }
            headers.insert(key.clone(), resolved.value);
        }
    }
    Ok(MCPServerConfig {
        name: String::new(),
        transport,
        command,
        env,
        url: resolved_url.value,
        headers,
        timeout_ms,
        oauth: None,
        disabled,
    })
}

fn resolve_mcp_conflicts(
    planned: &mut Vec<MCPServerConfig>,
    old_names: &[String],
    config: Option<&Value>,
) -> (Vec<MCPServerConfig>, Vec<String>) {
    let existing: BTreeSet<String> = config
        .and_then(|root| root.get("mcp"))
        .and_then(|mcp| mcp.get("servers"))
        .and_then(Value::as_array)
        .map(|servers| {
            servers
                .iter()
                .filter_map(|server| server.get("name").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let owned: BTreeSet<&str> = old_names.iter().map(String::as_str).collect();
    let mut kept = Vec::new();
    let mut skipped = Vec::new();
    for server in planned.drain(..) {
        if existing.contains(&server.name) && !owned.contains(server.name.as_str()) {
            skipped.push(format!(
                "MCP server {:?} already exists in config.json and was not installed by an earlier import; skipped (rename it manually if both are needed)",
                server.name
            ));
        } else {
            kept.push(server);
        }
    }
    (kept, skipped)
}

fn collect_gemini_filters(manifest: Option<&Map<String, Value>>, plan: &mut Plan) {
    let Some(value) = manifest.and_then(|map| map.get("excludeTools")) else {
        return;
    };
    let tools = string_list(Some(value));
    if tools.is_empty() {
        plan.warnings.push(
            "Gemini `excludeTools` must be an array of tool names or patterns; ignored".to_string(),
        );
        return;
    }
    for tool in tools {
        if !plan.excluded_tools.contains(&tool) {
            plan.excluded_tools.push(tool);
        }
    }
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    let Some(value) = value else {
        return Vec::new();
    };
    match value {
        Value::String(text) => text
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(str::to_string)
            .collect(),
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

fn collect_dsh_runtime(
    source: &Path,
    package: Option<&Value>,
    plan: &mut Plan,
) -> Result<(), String> {
    let Some(package) = package else {
        plan.partial = true;
        plan.warnings.push(
            "DSH package has no package.json; only declarative assets were imported".to_string(),
        );
        return Ok(());
    };
    let package_name = package
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let Some(dsh) = package.get("dsh") else {
        plan.partial = true;
        plan.warnings.push(
            "DSH package has no `dsh` manifest field; only declarative assets were imported"
                .to_string(),
        );
        return Ok(());
    };
    let mut docs: Vec<(String, Value)> = Vec::new();
    let mut direct: Vec<(String, String)> = Vec::new();
    match dsh.get("bundle") {
        Some(Value::Object(bundle)) => {
            if let Some(patch) = bundle.get("patch") {
                collect_patch_docs(source, "dsh.bundle.patch", patch, &mut docs, plan)?;
            } else if let Some(entry) = bundle
                .get("entry")
                .or_else(|| bundle.get("main"))
                .and_then(Value::as_str)
            {
                direct.push((package_name.clone(), entry.to_string()));
            } else {
                plan.warnings
                    .push("DSH `dsh.bundle` has neither `patch` nor `entry`; skipped".to_string());
            }
        }
        Some(Value::String(text)) => {
            let lower = text.to_ascii_lowercase();
            if lower.ends_with(".yml") || lower.ends_with(".yaml") {
                collect_patch_docs(
                    source,
                    "dsh.bundle",
                    &Value::String(text.clone()),
                    &mut docs,
                    plan,
                )?;
            } else {
                direct.push((package_name.clone(), text.clone()));
            }
        }
        Some(Value::Array(items)) => {
            let patch = Value::Array(items.clone());
            collect_patch_docs(source, "dsh.bundle", &patch, &mut docs, plan)?;
        }
        _ => {}
    }
    if let Some(server) = dsh.get("server").and_then(Value::as_str) {
        direct.push((format!("{package_name}-server"), server.to_string()));
    }
    if let Some(client) = dsh.get("client") {
        let client_package_name = if package_name.is_empty() {
            "dsh-client".to_string()
        } else {
            package_name.clone()
        };
        match resolve_dsh_client_bundle(source, package, client, plan) {
            Ok(Some((relative, sidecars))) => {
                plan.dsh_client = Some(DshClientPlan {
                    package_name: client_package_name,
                    relative,
                    sidecars,
                });
            }
            Ok(None) => {}
            Err(reason) => {
                plan.partial = true;
                plan.warnings
                    .push(format!("DSH client bundle was not imported: {reason}"));
            }
        }
    }
    if let Some(patch) = dsh.get("patch") {
        collect_patch_docs(source, "dsh.patch", patch, &mut docs, plan)?;
    }

    let mut entries: Vec<DshRuntimeEntry> = Vec::new();
    let mut disabled: BTreeSet<String> = BTreeSet::new();
    let mut counter = 0usize;
    for (label, document) in &docs {
        apply_dsh_patch_document(
            source,
            package,
            &package_name,
            label,
            document,
            &mut entries,
            &mut disabled,
            &mut counter,
            plan,
        );
    }
    for (id, spec) in direct {
        if disabled.contains(&id) {
            continue;
        }
        match resolve_dsh_module(source, package, &package_name, &spec) {
            Ok(path) => push_dsh_entry(
                source,
                DshRuntimeEntry {
                    id: if id.is_empty() {
                        format!("entry-{}", entries.len() + 1)
                    } else {
                        id
                    },
                    path,
                    config: json!({}),
                    disabled: None,
                },
                &mut entries,
                plan,
            ),
            Err(reason) => {
                plan.partial = true;
                plan.warnings.push(format!(
                    "DSH runtime entry {spec:?} was not imported: {reason}"
                ));
            }
        }
    }
    if entries.is_empty() {
        if plan.dsh_client.is_none() {
            if plan.skills.is_empty()
                && plan.mcp.is_empty()
                && plan.hooks.is_empty()
                && plan.context.is_none()
                && plan.commands.is_empty()
            {
                return Ok(());
            }
            plan.partial = true;
            plan.warnings.push(
                "DSH/Cordis bundle has no loadable runtime module entry that could be adapted; \
             only declarative assets were imported"
                    .to_string(),
            );
        }
    } else {
        plan.dsh_runtime = entries;
    }
    Ok(())
}

fn collect_patch_docs(
    source: &Path,
    label: &str,
    value: &Value,
    docs: &mut Vec<(String, Value)>,
    plan: &mut Plan,
) -> Result<(), String> {
    match value {
        Value::String(relative) => {
            let candidate = source.join(relative);
            let Ok(relative_confined) = confined_relative(source, &candidate) else {
                plan.partial = true;
                plan.warnings.push(format!(
                    "DSH patch path {relative:?} escapes the plugin directory; skipped"
                ));
                return Ok(());
            };
            let path = source.join(relative_confined);
            match fs::read_to_string(&path) {
                Ok(text) => match parse_yaml_subset(&text) {
                    Ok(document) => docs.push((relative.clone(), document)),
                    Err(reason) => {
                        plan.partial = true;
                        plan.skipped.push(format!(
                            "DSH patch {relative} could not be parsed: {reason}; skipped"
                        ));
                    }
                },
                Err(_) => {
                    plan.partial = true;
                    plan.warnings.push(format!(
                        "DSH {label} patch {relative:?} does not exist; skipped"
                    ));
                }
            }
        }
        Value::Array(items) => {
            let all_strings = items.iter().all(Value::is_string);
            if all_strings {
                for item in items {
                    collect_patch_docs(source, label, item, docs, plan)?;
                }
            } else {
                docs.push((label.to_string(), Value::Array(items.clone())));
            }
        }
        Value::Object(_) => docs.push((label.to_string(), value.clone())),
        _ => {
            plan.partial = true;
            plan.warnings
                .push(format!("DSH {label} has an unsupported value; skipped"));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn apply_dsh_patch_document(
    source: &Path,
    package: &Value,
    package_name: &str,
    label: &str,
    document: &Value,
    entries: &mut Vec<DshRuntimeEntry>,
    disabled: &mut BTreeSet<String>,
    counter: &mut usize,
    plan: &mut Plan,
) {
    let operations: Vec<&Value> = match document {
        Value::Array(items) => items.iter().collect(),
        Value::Object(_) => vec![document],
        _ => {
            plan.partial = true;
            plan.skipped.push(format!(
                "DSH patch {label} is not a sequence or map; skipped"
            ));
            return;
        }
    };
    for operation in operations {
        let Some(object) = operation.as_object() else {
            continue;
        };
        if let Some(insert) = object.get("insert") {
            let rows: Vec<&Value> = match insert {
                Value::Array(items) => items.iter().collect(),
                Value::Object(_) => vec![insert],
                _ => Vec::new(),
            };
            for row in rows {
                process_dsh_row(
                    source,
                    package,
                    package_name,
                    label,
                    row,
                    entries,
                    disabled,
                    counter,
                    plan,
                );
            }
            continue;
        }
        if let Some(disable) = object.get("disable").or_else(|| object.get("remove")) {
            for id in string_list(Some(disable)) {
                disabled.insert(id.clone());
                entries.retain(|entry| entry.id != id);
            }
            continue;
        }
        if object.contains_key("name") {
            process_dsh_row(
                source,
                package,
                package_name,
                label,
                operation,
                entries,
                disabled,
                counter,
                plan,
            );
        } else if !object.contains_key("id") {
            let known = object
                .keys()
                .any(|key| matches!(key.as_str(), "insert" | "disable" | "remove"));
            if !known && !object.is_empty() {
                plan.partial = true;
                plan.warnings.push(format!(
                    "DSH patch {label} has an unsupported operation ({}); skipped",
                    object.keys().cloned().collect::<Vec<_>>().join(", ")
                ));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn process_dsh_row(
    source: &Path,
    package: &Value,
    package_name: &str,
    label: &str,
    row: &Value,
    entries: &mut Vec<DshRuntimeEntry>,
    disabled: &mut BTreeSet<String>,
    counter: &mut usize,
    plan: &mut Plan,
) {
    let Some(object) = row.as_object() else {
        if let Some(spec) = row.as_str() {
            *counter += 1;
            let id = format!("entry-{}", *counter);
            match resolve_dsh_module(source, package, package_name, spec) {
                Ok(path) => push_dsh_entry(
                    source,
                    DshRuntimeEntry {
                        id,
                        path,
                        config: json!({}),
                        disabled: None,
                    },
                    entries,
                    plan,
                ),
                Err(reason) => {
                    plan.partial = true;
                    plan.warnings.push(format!(
                        "DSH runtime entry {spec:?} was not imported: {reason}"
                    ));
                }
            }
        }
        return;
    };
    *counter += 1;
    let id = object
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("entry-{}", *counter));
    let mut dynamic_disabled = None;
    if let Some(value) = object.get("disabled") {
        match value {
            Value::Bool(true) => {
                // Static disable: drop any earlier definition so a later
                // re-enable can insert the row again.
                disabled.insert(id.clone());
                entries.retain(|entry| entry.id != id);
                return;
            }
            Value::Bool(false) | Value::Null => {
                disabled.remove(&id);
            }
            _ => {
                // Dynamic/non-boolean `disabled` (for example `!!js ...` or a
                // `!!js/function`). Keep the row and let the runtime evaluate
                // it in the plugin context before mounting.
                disabled.remove(&id);
                dynamic_disabled = Some(value.clone());
            }
        }
    }
    let Some(spec) = object.get("name").and_then(Value::as_str) else {
        plan.skipped.push(format!(
            "DSH runtime entry {id:?} in {label} has no `name`; skipped"
        ));
        return;
    };
    let mut config = object.get("config").cloned().unwrap_or_else(|| json!({}));
    if config.is_null() {
        config = json!({});
    }
    match resolve_dsh_module(source, package, package_name, spec) {
        Ok(path) => {
            disabled.remove(&id);
            let entry = DshRuntimeEntry {
                id: id.clone(),
                path,
                config,
                disabled: dynamic_disabled,
            };
            push_dsh_entry(source, entry, entries, plan);
        }
        Err(reason) => {
            plan.partial = true;
            plan.warnings.push(format!(
                "DSH runtime entry {id:?} ({spec:?}) was not imported: {reason}"
            ));
        }
    }
}

fn push_dsh_entry(
    source: &Path,
    entry: DshRuntimeEntry,
    entries: &mut Vec<DshRuntimeEntry>,
    plan: &mut Plan,
) {
    let _ = source;
    if entries.iter().any(|existing| existing.id == entry.id) {
        plan.warnings.push(format!(
            "DSH runtime entry id {:?} appeared more than once; the later definition replaces the earlier one",
            entry.id
        ));
        entries.retain(|existing| existing.id != entry.id);
    }
    entries.push(entry);
}

fn exports_subpath_entry(exports: &Value, subpath: &str) -> Option<String> {
    let map = exports.as_object()?;
    let target = map.get(subpath)?;
    exports_entry(target)
}

fn collect_dsh_client_sidecars(source: &Path, bundle: &Path, plan: &mut Plan) -> Vec<String> {
    const MAX_SIDECARS: usize = 512;
    const MAX_SIDECAR_BYTES: u64 = 32 << 20;
    let Some(directory) = bundle.parent() else {
        return Vec::new();
    };
    let mut stack = vec![directory.to_path_buf()];
    let mut files = Vec::new();
    let mut total = 0u64;
    let mut truncated = false;
    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name == "node_modules" || name == ".git" || name.starts_with('.') {
                    continue;
                }
                stack.push(path);
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if path == bundle || name == "h-agent-dsh-bundle.js" || name == "h-agent-dsh-client.js"
            {
                continue;
            }
            let extension = path
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if !matches!(
                extension.as_str(),
                "js" | "mjs"
                    | "cjs"
                    | "css"
                    | "json"
                    | "wasm"
                    | "woff"
                    | "woff2"
                    | "ttf"
                    | "otf"
                    | "eot"
                    | "png"
                    | "jpg"
                    | "jpeg"
                    | "gif"
                    | "svg"
                    | "webp"
                    | "ico"
                    | "avif"
                    | "bmp"
                    | "mp3"
                    | "mp4"
                    | "webm"
            ) {
                continue;
            }
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.len() > crate::periphery::ui_plugins::MAX_ASSET_BYTES {
                plan.partial = true;
                plan.warnings.push(format!(
                    "DSH client sidecar {:?} is {} bytes, larger than the {} byte client asset limit; it was not copied",
                    path.strip_prefix(source).unwrap_or(&path),
                    metadata.len(),
                    crate::periphery::ui_plugins::MAX_ASSET_BYTES
                ));
                continue;
            }
            if files.len() >= MAX_SIDECARS
                || total.saturating_add(metadata.len()) > MAX_SIDECAR_BYTES
            {
                truncated = true;
                break;
            }
            let Ok(relative) = path.strip_prefix(directory) else {
                continue;
            };
            files.push(relative.to_string_lossy().replace('\\', "/"));
            total = total.saturating_add(metadata.len());
        }
        if truncated {
            break;
        }
    }
    if truncated {
        plan.partial = true;
        plan.warnings.push(format!(
            "DSH client sidecar tree was truncated at {} files / {} bytes; some lazy chunks or assets may be missing",
            MAX_SIDECARS, MAX_SIDECAR_BYTES
        ));
    }
    files.sort();
    files
}

fn resolve_dsh_client_bundle(
    source: &Path,
    package: &Value,
    client: &Value,
    plan: &mut Plan,
) -> Result<Option<(String, Vec<String>)>, String> {
    let mut candidate: Option<String> = None;
    if let Some(text) = client.as_str() {
        candidate = Some(text.trim().to_string());
    } else if let Some(object) = client.as_object() {
        if let Some(platform) = object.get("platform").and_then(Value::as_str) {
            let lower = platform.to_ascii_lowercase();
            if !matches!(lower.as_str(), "web" | "browser" | "universal") {
                plan.partial = true;
                plan.warnings.push(format!(
                    "DSH client platform {platform:?} is not web; browser UI was not imported"
                ));
                return Ok(None);
            }
        }
        if let Some(path) = object
            .get("entry")
            .or_else(|| object.get("main"))
            .and_then(Value::as_str)
        {
            if !path.trim().is_empty() {
                candidate = Some(path.trim().to_string());
            }
        }
    }
    if candidate.is_none() {
        candidate = package
            .get("exports")
            .and_then(|exports| exports_subpath_entry(exports, "./client"));
    }
    let Some(spec) = candidate.filter(|value| !value.trim().is_empty()) else {
        return Err(
            "package.json declares `dsh.client` but has no `exports[\"./client\"]` entry"
                .to_string(),
        );
    };
    let candidate_path = source.join(&spec);
    let relative = confined_relative(source, &candidate_path)
        .map_err(|_| format!("DSH client entry {spec:?} escapes the plugin directory"))?;
    let full = source.join(&relative);
    let file = resolve_file_candidate(&full)
        .ok_or_else(|| format!("DSH client bundle {spec:?} does not exist"))?;
    let canonical = file
        .canonicalize()
        .map_err(|err| format!("cannot resolve DSH client bundle {spec:?}: {err}"))?;
    if !canonical.starts_with(source) {
        return Err(format!(
            "DSH client bundle {spec:?} resolves outside the plugin directory"
        ));
    }
    let relative = canonical
        .strip_prefix(source)
        .map_err(|_| format!("DSH client bundle {spec:?} resolves outside the plugin directory"))?
        .to_string_lossy()
        .replace('\\', "/");
    if let Ok(metadata) = fs::metadata(&canonical) {
        if metadata.len() > crate::periphery::ui_plugins::MAX_ASSET_BYTES {
            plan.partial = true;
            plan.warnings.push(format!(
                "DSH client bundle {relative:?} is {} bytes, larger than the {} byte client asset limit; browser UI was not imported",
                metadata.len(),
                crate::periphery::ui_plugins::MAX_ASSET_BYTES
            ));
            return Ok(None);
        }
    }
    let sidecars = collect_dsh_client_sidecars(source, &canonical, plan);
    Ok(Some((relative, sidecars)))
}
fn resolve_dsh_module(
    source: &Path,
    package: &Value,
    package_name: &str,
    spec: &str,
) -> Result<String, String> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err("empty module name".to_string());
    }
    if spec.starts_with('.') || Path::new(spec).is_absolute() {
        let candidate = source.join(spec);
        let relative = confined_relative(source, &candidate)
            .map_err(|_| "relative module path escapes the plugin directory".to_string())?;
        let full = source.join(&relative);
        let file = resolve_file_candidate(&full)
            .ok_or_else(|| format!("module file {spec:?} does not exist"))?;
        let canonical = file
            .canonicalize()
            .map_err(|err| format!("cannot resolve {spec:?}: {err}"))?;
        if !canonical.starts_with(source) {
            return Err(format!(
                "module {spec:?} resolves outside the plugin directory"
            ));
        }
        let relative = canonical
            .strip_prefix(source)
            .map_err(|_| format!("module {spec:?} resolves outside the plugin directory"))?;
        return Ok(relative.to_string_lossy().replace('\\', "/"));
    }
    if spec == package_name || package_name.is_empty() {
        let file = package_entry_file(source, package)
            .ok_or_else(|| format!("package entry for {spec:?} could not be found"))?;
        let canonical = file
            .canonicalize()
            .map_err(|err| format!("cannot resolve package entry: {err}"))?;
        if !canonical.starts_with(source) {
            return Err("package entry resolves outside the plugin directory".to_string());
        }
        let relative = canonical
            .strip_prefix(source)
            .map_err(|_| "package entry resolves outside the plugin directory".to_string())?;
        return Ok(relative.to_string_lossy().replace('\\', "/"));
    }
    // A bundled dependency: resolve from the plugin's own node_modules only.
    let dep_dir = source.join("node_modules").join(spec);
    let dep_package_path = dep_dir.join("package.json");
    let dep_package = match read_json_file(&dep_package_path)? {
        Some(package) => package,
        None => {
            if let Some((_, relative)) = DSH_BUILTIN_HOST_MODULES
                .iter()
                .find(|(name, _)| *name == spec)
            {
                return Ok((*relative).to_string());
            }
            return Err(format!("module {spec:?} is not bundled under node_modules"));
        }
    };
    let file = package_entry_file(&dep_dir, &dep_package)
        .ok_or_else(|| format!("module {spec:?} has no resolvable entry file"))?;
    let canonical = file
        .canonicalize()
        .map_err(|err| format!("cannot resolve bundled module {spec:?}: {err}"))?;
    if !canonical.starts_with(source) {
        return Err(format!(
            "bundled module {spec:?} resolves outside the plugin directory"
        ));
    }
    let relative = canonical
        .strip_prefix(source)
        .map_err(|_| format!("bundled module {spec:?} resolves outside the plugin directory"))?;
    Ok(relative.to_string_lossy().replace('\\', "/"))
}

fn package_entry_file(package_dir: &Path, package: &Value) -> Option<PathBuf> {
    let mut candidates: Vec<String> = Vec::new();
    if let Some(exports) = package.get("exports") {
        if let Some(target) = exports_entry(exports) {
            candidates.push(target);
        }
    }
    for field in ["module", "main"] {
        if let Some(target) = package.get(field).and_then(Value::as_str) {
            if !candidates.iter().any(|existing| existing == target) {
                candidates.push(target.to_string());
            }
        }
    }
    for candidate in candidates {
        let path = package_dir.join(candidate);
        if let Some(file) = resolve_file_candidate(&path) {
            return Some(file);
        }
    }
    for fallback in [
        "index.js",
        "index.mjs",
        "index.cjs",
        "index.ts",
        "index.mts",
        "index.cts",
        "index.tsx",
    ] {
        let path = package_dir.join(fallback);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

fn exports_entry(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Array(items) => items.iter().find_map(exports_entry),
        Value::Object(map) => {
            if let Some(dot) = map.get(".") {
                if let Some(target) = exports_entry(dot) {
                    return Some(target);
                }
            }
            for key in ["import", "node", "default", "require", "module"] {
                if let Some(target) = map.get(key).and_then(exports_entry) {
                    return Some(target);
                }
            }
            None
        }
        _ => None,
    }
}

fn resolve_file_candidate(path: &Path) -> Option<PathBuf> {
    if path.is_file() {
        return Some(path.to_path_buf());
    }
    if path.is_dir() {
        let package_path = path.join("package.json");
        if let Ok(Some(value)) = read_json_file(&package_path) {
            if let Some(file) = package_entry_file(path, &value) {
                return Some(file);
            }
        }
        for fallback in [
            "index.js",
            "index.mjs",
            "index.cjs",
            "index.ts",
            "index.mts",
            "index.cts",
            "index.tsx",
        ] {
            let candidate = path.join(fallback);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        return None;
    }
    let raw = path.as_os_str();
    for extension in ["js", "mjs", "cjs", "ts", "mts", "cts", "tsx"] {
        let mut candidate = raw.to_os_string();
        candidate.push(".");
        candidate.push(extension);
        let candidate = PathBuf::from(candidate);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[derive(Debug, Clone)]
struct YamlLine {
    indent: usize,
    text: String,
}

fn parse_yaml_subset(text: &str) -> Result<Value, String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<YamlLine> = Vec::new();
    for raw in normalized.split('\n') {
        let stripped = strip_yaml_comment(raw).trim_end().to_string();
        let trimmed = stripped.trim();
        if trimmed.is_empty() || trimmed == "---" || trimmed == "..." {
            continue;
        }
        let indent = stripped.chars().take_while(|ch| *ch == ' ').count();
        if stripped[indent..].starts_with('\t') {
            return Err("tab indentation is not supported".to_string());
        }
        lines.push(YamlLine {
            indent,
            text: stripped[indent..].to_string(),
        });
    }
    if lines.is_empty() {
        return Ok(Value::Null);
    }
    let mut parser = YamlParser { lines, idx: 0 };
    let indent = parser.lines[0].indent;
    parser.parse_node(indent)
}

struct YamlParser {
    lines: Vec<YamlLine>,
    idx: usize,
}

impl YamlParser {
    fn parse_node(&mut self, indent: usize) -> Result<Value, String> {
        if self.idx >= self.lines.len() {
            return Ok(Value::Null);
        }
        let current = &self.lines[self.idx];
        if current.indent != indent {
            return Err(format!(
                "unexpected indentation at YAML line {}",
                self.idx + 1
            ));
        }
        if current.text == "-" || current.text.starts_with("- ") {
            self.parse_sequence(indent)
        } else {
            self.parse_mapping(indent)
        }
    }

    fn parse_sequence(&mut self, indent: usize) -> Result<Value, String> {
        let mut items = Vec::new();
        while self.idx < self.lines.len() {
            let line = self.lines[self.idx].clone();
            if line.indent != indent || !(line.text == "-" || line.text.starts_with("- ")) {
                break;
            }
            let after_dash = &line.text[1..];
            let spaces = after_dash.chars().take_while(|ch| *ch == ' ').count();
            let rest = after_dash[spaces..].to_string();
            let item_indent = indent + 1 + spaces;
            self.idx += 1;
            if rest.is_empty() {
                if self.idx < self.lines.len() && self.lines[self.idx].indent > indent {
                    let child_indent = self.lines[self.idx].indent;
                    items.push(self.parse_node(child_indent)?);
                } else {
                    items.push(Value::Null);
                }
                continue;
            }
            if let Some((key, raw_value)) = split_yaml_key(&rest) {
                let mut map = Map::new();
                let value = self.parse_mapping_value(&raw_value, item_indent)?;
                map.insert(key, value);
                if self.idx < self.lines.len() && self.lines[self.idx].indent == item_indent {
                    let continuation = self.lines[self.idx].indent;
                    self.parse_mapping_entries(continuation, &mut map)?;
                }
                items.push(Value::Object(map));
            } else {
                items.push(parse_yaml_scalar(&rest)?);
            }
        }
        Ok(Value::Array(items))
    }

    fn parse_mapping(&mut self, indent: usize) -> Result<Value, String> {
        let mut map = Map::new();
        self.parse_mapping_entries(indent, &mut map)?;
        Ok(Value::Object(map))
    }

    fn parse_mapping_entries(
        &mut self,
        indent: usize,
        map: &mut Map<String, Value>,
    ) -> Result<(), String> {
        while self.idx < self.lines.len() {
            let line = self.lines[self.idx].clone();
            if line.indent < indent {
                break;
            }
            if line.indent > indent {
                return Err(format!(
                    "unexpected indentation at YAML line {}",
                    self.idx + 1
                ));
            }
            if line.text == "-" || line.text.starts_with("- ") {
                break;
            }
            let Some((key, raw_value)) = split_yaml_key(&line.text) else {
                return Err(format!(
                    "expected `key: value` at YAML line {}",
                    self.idx + 1
                ));
            };
            self.idx += 1;
            let value = self.parse_mapping_value(&raw_value, indent)?;
            map.insert(key, value);
        }
        Ok(())
    }

    fn parse_mapping_value(
        &mut self,
        raw_value: &str,
        parent_indent: usize,
    ) -> Result<Value, String> {
        let raw = raw_value.trim();
        if raw.is_empty() {
            if self.idx < self.lines.len() && self.lines[self.idx].indent > parent_indent {
                let child_indent = self.lines[self.idx].indent;
                return self.parse_node(child_indent);
            }
            return Ok(Value::Null);
        }
        if raw.starts_with('|') || raw.starts_with('>') {
            let folded = raw.starts_with('>');
            let mut collected: Vec<String> = Vec::new();
            let mut base_indent: Option<usize> = None;
            while self.idx < self.lines.len() && self.lines[self.idx].indent > parent_indent {
                let line = &self.lines[self.idx];
                let base = *base_indent.get_or_insert(line.indent);
                let extra = line.indent.saturating_sub(base);
                collected.push(format!("{}{}", " ".repeat(extra), line.text));
                self.idx += 1;
            }
            let text = if folded {
                collected.join(" ")
            } else {
                format!("\n{}\n", collected.join("\n"))
            };
            return Ok(Value::String(text));
        }
        parse_yaml_scalar(raw)
    }
}

fn strip_yaml_comment(line: &str) -> String {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut out = String::with_capacity(line.len());
    let mut previous = '\0';
    for ch in line.chars() {
        if escaped {
            out.push(ch);
            escaped = false;
            previous = ch;
            continue;
        }
        if let Some(active) = quote {
            if ch == '\\' && active == '"' {
                escaped = true;
            } else if ch == active {
                quote = None;
            }
            out.push(ch);
            previous = ch;
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            out.push(ch);
        } else if ch == '#' && (previous == '\0' || previous.is_whitespace()) {
            break;
        } else {
            out.push(ch);
        }
        previous = ch;
    }
    out
}

fn split_yaml_key(text: &str) -> Option<(String, String)> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (index, ch) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(active) = quote {
            if ch == '\\' && active == '"' {
                escaped = true;
            } else if ch == active {
                quote = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            continue;
        }
        if ch == ':' {
            let before = text[..index].trim();
            let after = &text[index + 1..];
            if before.is_empty() {
                return None;
            }
            if after.chars().next().is_some_and(|ch| !ch.is_whitespace()) {
                continue;
            }
            let key = parse_yaml_scalar(before)
                .ok()
                .and_then(|value| match value {
                    Value::String(text) => Some(text),
                    _ => None,
                })
                .unwrap_or_else(|| before.to_string());
            return Some((key, after.trim_start().to_string()));
        }
    }
    None
}

fn parse_yaml_scalar(raw: &str) -> Result<Value, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(Value::Null);
    }
    if raw.starts_with("!!js") {
        return Ok(Value::String(raw.to_string()));
    }
    if raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2 {
        let inner = &raw[1..raw.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(ch);
            }
        }
        return Ok(Value::String(out));
    }
    if raw.starts_with('\'') && raw.ends_with('\'') && raw.len() >= 2 {
        return Ok(Value::String(raw[1..raw.len() - 1].replace("''", "'")));
    }
    if raw == "null" || raw == "~" || raw == "Null" || raw == "NULL" {
        return Ok(Value::Null);
    }
    if raw == "true" || raw == "True" || raw == "TRUE" {
        return Ok(Value::Bool(true));
    }
    if raw == "false" || raw == "False" || raw == "FALSE" {
        return Ok(Value::Bool(false));
    }
    if raw.starts_with('[') && raw.ends_with(']') {
        if let Ok(value) = serde_json::from_str::<Value>(raw) {
            return Ok(value);
        }
        let inner = &raw[1..raw.len() - 1];
        let mut items = Vec::new();
        if !inner.trim().is_empty() {
            for part in split_flow_parts(inner) {
                items.push(parse_yaml_scalar(part.trim())?);
            }
        }
        return Ok(Value::Array(items));
    }
    if raw.starts_with('{') && raw.ends_with('}') {
        if let Ok(value) = serde_json::from_str::<Value>(raw) {
            return Ok(value);
        }
        let inner = &raw[1..raw.len() - 1];
        let mut map = Map::new();
        if !inner.trim().is_empty() {
            for part in split_flow_parts(inner) {
                let Some((key, value)) = split_yaml_key(part.trim()) else {
                    return Err(format!("invalid YAML inline map entry {part:?}"));
                };
                map.insert(key, parse_yaml_scalar(&value)?);
            }
        }
        return Ok(Value::Object(map));
    }
    if let Ok(value) = raw.parse::<i64>() {
        return Ok(Value::Number(value.into()));
    }
    if let Ok(value) = raw.parse::<f64>() {
        if value.is_finite() && raw.contains('.') {
            if let Some(number) = serde_json::Number::from_f64(value) {
                return Ok(Value::Number(number));
            }
        }
    }
    Ok(Value::String(raw.to_string()))
}

fn split_flow_parts(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut depth = 0usize;
    let mut start = 0usize;
    for (index, ch) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(active) = quote {
            if ch == '\\' && active == '"' {
                escaped = true;
            } else if ch == active {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '[' | '{' | '(' => depth += 1,
            ']' | '}' | ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&text[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

fn collect_hooks(
    source: &Path,
    kind: SourceKind,
    manifest: Option<&Map<String, Value>>,
    installed_root: &Path,
    plan: &mut Plan,
) -> Result<(), String> {
    let mut documents: Vec<(String, Value)> = Vec::new();
    if let Some(field) = manifest.and_then(|map| map.get("hooks")) {
        match field {
            Value::String(relative) => {
                let full = source.join(relative);
                if let Ok(relative) = confined_relative(source, &full) {
                    if let Some(value) = read_json_file(&source.join(&relative))? {
                        documents.push((relative.to_string_lossy().into_owned(), value));
                    } else {
                        plan.skipped.push(format!(
                            "manifest hooks path {relative:?} does not exist; skipped"
                        ));
                    }
                } else {
                    plan.skipped.push(format!(
                        "manifest hooks path {relative:?} escapes the plugin directory; skipped"
                    ));
                }
            }
            Value::Object(_) => documents.push(("plugin.json hooks".to_string(), field.clone())),
            _ => plan
                .warnings
                .push("manifest `hooks` is neither a path nor an object; ignored".to_string()),
        }
    }
    let mut hook_files: Vec<&str> = vec!["hooks/hooks.json"];
    if kind == SourceKind::Copilot {
        hook_files.push(".github/hooks/hooks.json");
        hook_files.push("com.github.copilot/hooks/hooks.json");
    }
    if kind == SourceKind::Cursor {
        hook_files.push(".cursor/hooks.json");
    }
    if kind == SourceKind::OpenHands {
        hook_files.push(".openhands/hooks.json");
    }
    if kind == SourceKind::GenericAgent {
        hook_files.push("hooks.json");
        hook_files.push(".agents/hooks.json");
        hook_files.push(".agent/hooks.json");
    }
    for relative in hook_files {
        let path = source.join(relative);
        if path.is_file() {
            if let Some(value) = read_json_file(&path)? {
                documents.push((relative.to_string(), value));
            }
        }
    }
    if kind == SourceKind::Kiro {
        let hooks_dir = source.join(".kiro").join("hooks");
        if hooks_dir.is_dir() {
            let mut files: Vec<PathBuf> = fs::read_dir(&hooks_dir)
                .map_err(|err| format!("read {}: {err}", hooks_dir.display()))?
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
                })
                .collect();
            files.sort();
            for file in files {
                if let Some(document) = read_json_file(&file)? {
                    let converted = convert_kiro_hooks(&document);
                    if converted.as_object().is_some_and(|map| !map.is_empty()) {
                        let label = file
                            .strip_prefix(source)
                            .unwrap_or(&file)
                            .to_string_lossy()
                            .replace('\\', "/");
                        documents.push((label, converted));
                    }
                }
            }
        }
    }
    if documents.is_empty() {
        return Ok(());
    }
    let mut unsupported_events: BTreeSet<String> = BTreeSet::new();
    let mut skipped_unsupported_hooks = 0usize;
    let mut seen_docs: BTreeSet<String> = BTreeSet::new();
    for (label, document) in documents {
        let key = serde_json::to_string(&document).unwrap_or_default();
        if !seen_docs.insert(key) {
            continue;
        }
        let root = document
            .as_object()
            .and_then(|map| map.get("hooks"))
            .and_then(Value::as_object)
            .or_else(|| document.as_object());
        let Some(events) = root else {
            plan.skipped.push(format!(
                "hooks document {label} is not a JSON object; skipped"
            ));
            continue;
        };
        for (event, entries) in events {
            let normalized_event = event.to_ascii_lowercase().replace(['_', '-', '.', ':'], "");
            let phase = match normalized_event.as_str() {
                "pretooluse" | "beforetool" | "toolcallbefore" => "before_tool",
                "posttooluse" | "aftertool" | "toolcallafter" => "after_tool",
                "userpromptsubmit" | "beforesubmitprompt" | "beforeturn" | "promptsubmit" => {
                    "before_turn"
                }
                _ => {
                    unsupported_events.insert(event.clone());
                    continue;
                }
            };
            let Some(entries) = entries.as_array() else {
                plan.skipped.push(format!(
                    "hook event {event} in {label} is not an array; skipped"
                ));
                continue;
            };
            for entry in entries {
                let Some(group) = entry.as_object() else {
                    continue;
                };
                let matcher = group
                    .get("matcher")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let hooks_value = group.get("hooks");
                let hooks_list: Vec<&Value> = if let Some(Value::Array(items)) = hooks_value {
                    items.iter().collect()
                } else {
                    vec![entry]
                };
                for hook in hooks_list {
                    let Some(object) = hook.as_object() else {
                        continue;
                    };
                    let hook_type = object
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("command");
                    if hook_type != "command" {
                        skipped_unsupported_hooks += 1;
                        continue;
                    }
                    let Some(raw_command) = object.get("command").and_then(Value::as_str) else {
                        skipped_unsupported_hooks += 1;
                        continue;
                    };
                    let resolved = resolve_value(raw_command, installed_root);
                    if !resolved.cwd_ok {
                        plan.skipped.push(format!(
                            "hook {event} command has unresolved placeholder {}; skipped",
                            resolved.leftover
                        ));
                        continue;
                    }
                    plan.hooks.push(HookRecord {
                        event: event.clone(),
                        phase: phase.to_string(),
                        matcher: if phase == "before_turn" {
                            None
                        } else {
                            matcher.clone()
                        },
                        command: resolved.value,
                    });
                }
            }
        }
    }
    for event in unsupported_events {
        plan.skipped.push(format!(
            "hook event {event} has no matching H-Agent plugin hook phase; skipped"
        ));
    }
    if skipped_unsupported_hooks > 0 {
        plan.skipped.push(format!(
            "{skipped_unsupported_hooks} non-command hook entry(ies) are not supported; skipped"
        ));
    }
    Ok(())
}

struct ResolvedValue {
    value: String,
    leftover: String,
    cwd_ok: bool,
}

fn resolve_value(value: &str, installed_root: &Path) -> ResolvedValue {
    let root = installed_root.to_string_lossy().into_owned();
    let separator = if cfg!(windows) { "\\" } else { "/" };
    let mut output = value.replace("${/}", separator);
    for token in [
        "${CLAUDE_PLUGIN_ROOT}",
        "${CODEX_PLUGIN_ROOT}",
        "${DSH_PLUGIN_ROOT}",
        "${extensionPath}",
        "${PLUGIN_ROOT}",
        "$CLAUDE_PLUGIN_ROOT",
        "$CODEX_PLUGIN_ROOT",
        "${extensionPath}",
    ] {
        output = output.replace(token, &root);
    }
    // Codex/Agent Plugins placeholders are resolved relative to the package
    // root too. Unknown `${...}` expressions are not guessed: they usually name
    // interactive user_config values this importer cannot invent.
    let leftover = first_placeholder(&output);
    let cwd_ok = leftover.is_empty();
    ResolvedValue {
        value: output,
        leftover,
        cwd_ok,
    }
}

fn first_placeholder(text: &str) -> String {
    let Some(start) = text.find("${") else {
        return String::new();
    };
    let rest = &text[start + 2..];
    let Some(end) = rest.find('}') else {
        return text[start..].to_string();
    };
    text[start..start + 2 + end + 1].to_string()
}

fn shell_split(command: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for ch in command.chars() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                } else if ch.is_whitespace() {
                    if !current.is_empty() {
                        parts.push(std::mem::take(&mut current));
                    }
                } else {
                    current.push(ch);
                }
            }
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

fn split_frontmatter(text: &str) -> (BTreeMap<String, String>, String) {
    let cleaned = text
        .strip_prefix('\u{feff}')
        .unwrap_or(text)
        .replace("\r\n", "\n");
    let mut fields = BTreeMap::new();
    let rest = if let Some(after) = cleaned.strip_prefix("---\n") {
        match after.find("\n---\n") {
            Some(end) => {
                let block = &after[..end];
                for line in block.lines() {
                    if let Some((key, value)) = line.split_once(':') {
                        let key = key.trim();
                        if key.is_empty() || key.starts_with('#') || key.starts_with(' ') {
                            continue;
                        }
                        fields.insert(key.to_string(), unquote(value.trim()));
                    }
                }
                after[end + "\n---\n".len()..].to_string()
            }
            None if after.ends_with("\n---") => {
                let block = &after[..after.len() - "\n---".len()];
                for line in block.lines() {
                    if let Some((key, value)) = line.split_once(':') {
                        let key = key.trim();
                        if key.is_empty() || key.starts_with('#') || key.starts_with(' ') {
                            continue;
                        }
                        fields.insert(key.to_string(), unquote(value.trim()));
                    }
                }
                String::new()
            }
            None => cleaned,
        }
    } else {
        cleaned
    };
    (fields, rest)
}

#[derive(Debug, Default)]
struct CommandMeta {
    argument_hint: Option<String>,
    allowed_tools: Vec<String>,
    model: Option<String>,
}

fn command_tool_name(slug: &str) -> String {
    let mut name = String::from("command_");
    for ch in slug.chars() {
        if ch.is_ascii_alphanumeric() {
            name.push(ch.to_ascii_lowercase());
        } else {
            name.push('_');
        }
    }
    while name.ends_with('_') {
        name.pop();
    }
    if name == "command_" {
        name.push_str("item");
    }
    name
}

/// Read a list-valued frontmatter field (`allowed-tools: [Read, Write]`,
/// comma/space separated, or a YAML `- item` block). The plain key/value
/// frontmatter map cannot represent lists, so command/agent metadata is read
/// from the raw block without changing the parser used by ordinary skills.
fn frontmatter_tool_list(text: &str, first: Option<&str>, second: Option<&str>) -> Vec<String> {
    let cleaned = text
        .strip_prefix('\u{feff}')
        .unwrap_or(text)
        .replace("\r\n", "\n");
    let Some(after) = cleaned.strip_prefix("---\n") else {
        return parse_tool_list(first.or(second).unwrap_or(""));
    };
    let block = match after.find("\n---\n") {
        Some(end) => &after[..end],
        None => match after.rfind("\n---") {
            Some(end) => &after[..end],
            None => return parse_tool_list(first.or(second).unwrap_or("")),
        },
    };
    let mut items = Vec::new();
    let mut collecting = false;
    for line in block.lines() {
        let indented = line.starts_with(' ') || line.starts_with('\t');
        if !indented {
            let trimmed = line.trim();
            if let Some((key, value)) = trimmed.split_once(':') {
                collecting = matches!(key.trim(), "allowed-tools" | "allowedTools");
                if collecting {
                    items.extend(parse_tool_list(value));
                }
                continue;
            }
        }
        if collecting {
            let trimmed = line.trim();
            if let Some(item) = trimmed.strip_prefix('-') {
                let item = unquote(item.trim()).trim().to_string();
                if !item.is_empty() {
                    items.push(item);
                }
            }
        }
    }
    if items.is_empty() {
        if let Some(raw) = first.or(second) {
            items = parse_tool_list(raw);
        }
    }
    let mut seen = BTreeSet::new();
    items
        .into_iter()
        .filter(|item| !item.is_empty() && seen.insert(item.clone()))
        .collect()
}

fn parse_tool_list(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let inner = trimmed
        .strip_prefix('[')
        .and_then(|text| text.strip_suffix(']'))
        .unwrap_or(trimmed);
    let mut items = Vec::new();
    for part in inner.split([',', '\n']) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        // Some frontmatters separate tool specs with spaces instead of commas.
        if part.contains(char::is_whitespace) && !part.contains('(') {
            for word in part.split_whitespace() {
                let item = unquote(word).trim().to_string();
                if !item.is_empty() {
                    items.push(item);
                }
            }
        } else {
            let item = unquote(part).trim().to_string();
            if !item.is_empty() {
                items.push(item);
            }
        }
    }
    items
}

fn unquote(value: &str) -> String {
    if value.len() >= 2 {
        let bytes = value.as_bytes();
        if (bytes[0] == b'"' && bytes[value.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[value.len() - 1] == b'\'')
        {
            return value[1..value.len() - 1].to_string();
        }
    }
    value.to_string()
}

fn parse_simple_toml(text: &str) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    let normalized = text.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    let mut index = 0usize;
    while index < lines.len() {
        let line = lines[index].trim();
        index += 1;
        if line.is_empty() || line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        let Some((key, raw_value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_string();
        let raw_value = raw_value.trim();
        let (triple, literal) = if raw_value.starts_with("\"\"\"") {
            (Some("\"\"\""), false)
        } else if raw_value.starts_with("'''") {
            (Some("'''"), true)
        } else {
            (None, false)
        };
        if let Some(delimiter) = triple {
            let mut body = raw_value.trim_start_matches(delimiter).to_string();
            if let Some(end) = body.find(delimiter) {
                body.truncate(end);
                fields.insert(key, if literal { body } else { unescape_toml(&body) });
                continue;
            }
            let mut collected = String::new();
            if !body.is_empty() {
                collected.push_str(&body);
                collected.push('\n');
            }
            while index < lines.len() {
                let next = lines[index];
                index += 1;
                if let Some(end) = next.find(delimiter) {
                    collected.push_str(&next[..end]);
                    break;
                }
                collected.push_str(next);
                collected.push('\n');
            }
            let value = collected
                .trim_start_matches('\n')
                .trim_end_matches('\n')
                .to_string();
            fields.insert(
                key,
                if literal {
                    value
                } else {
                    unescape_toml(&value)
                },
            );
        } else if raw_value.starts_with('"') && raw_value.ends_with('"') && raw_value.len() >= 2 {
            fields.insert(key, unescape_toml(&raw_value[1..raw_value.len() - 1]));
        } else if raw_value.starts_with('\'') && raw_value.ends_with('\'') && raw_value.len() >= 2 {
            fields.insert(key, raw_value[1..raw_value.len() - 1].to_string());
        } else {
            fields.insert(key, raw_value.to_string());
        }
    }
    fields
}

fn unescape_toml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn first_line_summary(body: &str, fallback: &str) -> String {
    for line in body.lines() {
        let trimmed = line.trim().trim_start_matches('#').trim();
        if !trimmed.is_empty() && !trimmed.starts_with("```") {
            return truncate_chars(trimmed, 120);
        }
    }
    fallback.to_string()
}

fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(limit.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn is_simple_component(name: &str) -> bool {
    if name.is_empty() || name.contains('/') || name.contains('\\') {
        return false;
    }
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

fn sanitize_plugin_name(raw: &str) -> String {
    let mut name = raw
        .trim()
        .trim_start_matches('@')
        .replace(['/', '\\'], "-")
        .to_ascii_lowercase();
    name = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '-'
            }
        })
        .collect();
    while name.contains("--") {
        name = name.replace("--", "-");
    }
    name = name.trim_matches(['-', '.', '_']).to_string();
    if name.is_empty() {
        return "plugin".to_string();
    }
    if name.as_bytes()[0].is_ascii_digit() || name.as_bytes()[0].is_ascii_lowercase() {
        truncate_name(&name, 64)
    } else {
        format!("p-{}", truncate_name(&name, 62))
    }
}

fn sanitize_slug(raw: &str) -> String {
    let mut slug: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|ch| {
            if ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '.' || ch == '_' || ch == '-'
            {
                ch
            } else {
                '-'
            }
        })
        .collect();
    while slug.contains("--") {
        slug = slug.replace("--", "-");
    }
    let slug = slug.trim_matches(['-', '.', '_']).to_string();
    if slug.is_empty() {
        "item".to_string()
    } else {
        slug
    }
}

fn truncate_name(name: &str, max: usize) -> String {
    if name.len() <= max {
        return name.to_string();
    }
    let cut = name[..max].trim_end_matches(['-', '.', '_']).to_string();
    if cut.is_empty() {
        "plugin".to_string()
    } else {
        cut
    }
}

fn unique_skill_name(plugin: &str, suffix: &str, names: &mut BTreeSet<String>) -> String {
    let base = truncate_name(&format!("{plugin}-{suffix}"), 64);
    let mut candidate = base.clone();
    let mut counter = 2;
    while !names.insert(candidate.clone()) {
        let extra = format!("-{counter}");
        let prefix_len = 64usize.saturating_sub(extra.len());
        candidate = format!("{}{}", truncate_name(&base, prefix_len), extra);
        counter += 1;
    }
    candidate
}

fn read_record(target: &Path) -> Option<ImportRecord> {
    let raw = fs::read(target.join(MARKER)).ok()?;
    serde_json::from_slice(&raw).ok()
}

/// Local directory an import record says `plugin_dir` was installed from.
/// `None` when the directory was not installed by `h-agent plugin import` or
/// its record is unreadable.
pub(crate) fn recorded_source(plugin_dir: &Path) -> Option<PathBuf> {
    read_record(plugin_dir).map(|record| PathBuf::from(record.source_path))
}

/// Whether a recorded source can be passed back to [`import_plugin`]: a
/// local directory/archive or a remote npm/git/URL plugin spec.
pub(crate) fn is_supported_recorded_source(source: &Path) -> bool {
    is_supported_import_source(source)
        || remote_source_from_spec(&source.to_string_lossy()).is_some()
}

fn read_json_file(path: &Path) -> Result<Option<Value>, String> {
    match fs::read(path) {
        Ok(bytes) => {
            if bytes.iter().all(|byte| byte.is_ascii_whitespace()) {
                return Ok(None);
            }
            serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|err| format!("{} is not valid JSON: {err}", path.display()))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("read {}: {err}", path.display())),
    }
}

fn read_jsonc_file(path: &Path) -> Result<Option<Value>, String> {
    match fs::read(path) {
        Ok(bytes) => {
            if bytes.iter().all(|byte| byte.is_ascii_whitespace()) {
                return Ok(None);
            }
            let text = String::from_utf8_lossy(&bytes);
            let stripped = strip_jsonc(&text);
            serde_json::from_str(&stripped)
                .map(Some)
                .map_err(|err| format!("{} is not valid JSON/JSONC: {err}", path.display()))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("read {}: {err}", path.display())),
    }
}

/// Remove JSONC comments and trailing commas outside of string literals.
fn strip_jsonc(input: &str) -> String {
    let mut without_comments = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    while let Some(ch) = chars.next() {
        if in_string {
            without_comments.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
            without_comments.push(ch);
            continue;
        }
        if ch == '/' && chars.peek() == Some(&'/') {
            for next in chars.by_ref() {
                if next == '\n' {
                    without_comments.push('\n');
                    break;
                }
            }
            continue;
        }
        if ch == '/' && chars.peek() == Some(&'*') {
            chars.next();
            let mut previous = '\0';
            for next in chars.by_ref() {
                if previous == '*' && next == '/' {
                    break;
                }
                previous = next;
            }
            continue;
        }
        without_comments.push(ch);
    }
    let mut output = String::with_capacity(without_comments.len());
    let mut chars = without_comments.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    while let Some(ch) = chars.next() {
        if in_string {
            output.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
            output.push(ch);
            continue;
        }
        if ch == ',' {
            let lookahead = chars.clone();
            let mut trailing = false;
            for next in lookahead {
                if next.is_whitespace() {
                    continue;
                }
                trailing = next == '}' || next == ']';
                break;
            }
            if !trailing {
                output.push(ch);
            }
            continue;
        }
        output.push(ch);
    }
    output
}

fn confined_relative(root: &Path, path: &Path) -> Result<PathBuf, ()> {
    let relative = if let Ok(relative) = path.strip_prefix(root) {
        relative.to_path_buf()
    } else {
        path.to_path_buf()
    };
    if relative.is_absolute() {
        return Err(());
    }
    let mut clean = PathBuf::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return Err(()),
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(());
    }
    Ok(clean)
}

#[derive(Default)]
struct CopyStats {
    files: usize,
    bytes: u64,
}

fn copy_tree(
    source: &Path,
    target: &Path,
    stats: &mut CopyStats,
    skip_git: bool,
) -> Result<(), String> {
    fs::create_dir_all(target).map_err(|err| format!("create {}: {err}", target.display()))?;
    let entries =
        fs::read_dir(source).map_err(|err| format!("read {}: {err}", source.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("read {}: {err}", source.display()))?;
        let name = entry.file_name();
        if skip_git && name == ".git" {
            continue;
        }
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|err| format!("inspect {}: {err}", path.display()))?;
        if file_type.is_symlink() {
            return Err(format!(
                "{} is a symbolic link; the importer copies only regular files and directories",
                path.display()
            ));
        }
        let destination = target.join(&name);
        if file_type.is_dir() {
            copy_tree(&path, &destination, stats, skip_git)?;
        } else if file_type.is_file() {
            stats.files += 1;
            let size = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
            stats.bytes += size;
            if stats.files > MAX_SOURCE_FILES {
                return Err(format!(
                    "plugin has more than {MAX_SOURCE_FILES} files; the importer refuses to copy an unbounded tree"
                ));
            }
            if stats.bytes > MAX_SOURCE_BYTES {
                return Err(format!(
                    "plugin is larger than {} MiB; the importer refuses to copy an unbounded tree",
                    MAX_SOURCE_BYTES / (1024 * 1024)
                ));
            }
            fs::copy(&path, &destination).map_err(|err| {
                format!(
                    "copy {} -> {}: {err}",
                    path.display(),
                    destination.display()
                )
            })?;
        }
    }
    Ok(())
}

fn walk_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if depth > MAX_SCAN_DEPTH {
        return Ok(());
    }
    let entries = fs::read_dir(dir).map_err(|err| format!("read {}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("read {}: {err}", dir.display()))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|err| format!("inspect {}: {err}", path.display()))?;
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            walk_files(&path, depth + 1, out)?;
        } else if file_type.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

fn move_path(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(err) => Err(format!(
            "move {} -> {}: {err}",
            from.display(),
            to.display()
        )),
    }
}

fn servers_array(root: &mut Value) -> Result<&mut Vec<Value>, String> {
    let object = root
        .as_object_mut()
        .ok_or_else(|| "config.json is not an object".to_string())?;
    let mcp = object.entry("mcp".to_string()).or_insert_with(|| json!({}));
    let Some(mcp) = mcp.as_object_mut() else {
        return Err("config.json: mcp is not an object".to_string());
    };
    let servers = mcp
        .entry("servers".to_string())
        .or_insert_with(|| json!([]));
    servers
        .as_array_mut()
        .ok_or_else(|| "config.json: mcp.servers is not an array".to_string())
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-plugin-import-{}-{label}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn write(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("parent dir");
        }
        fs::write(path, content).expect("write fixture file");
    }

    fn options(source: &Path, root: &Path) -> ImportOptions {
        ImportOptions {
            source: source.to_path_buf(),
            plugin_root: root.join("plugins"),
            data_dir: root.join("data"),
            config_path: root.join("config.json"),
            name_override: String::new(),
            force: false,
            dry_run: false,
        }
    }

    fn read_json(path: &Path) -> Value {
        serde_json::from_slice(&fs::read(path).expect("read json")).expect("parse json")
    }

    #[test]
    fn claude_code_layout_imports_skills_commands_agents_hooks_and_mcp() {
        let root = scratch("claude");
        let source = root.join("source");
        write(
            &source.join(".claude-plugin/plugin.json"),
            r#"{"name":"Review Kit","version":"1.2.3","description":"Review helper"}"#,
        );
        write(
            &source.join("skills/review/SKILL.md"),
            "---\nname: review\ndescription: Review code\n---\n\nReview the diff.\n",
        );
        write(
            &source.join("commands/fix.md"),
            "---\ndescription: Fix issues\nargument-hint: [files...]\nallowed-tools: [Read, Bash(git:*)]\nmodel: sonnet\n---\nUse $ARGUMENTS to fix the code.\n",
        );
        write(
            &source.join("agents/helper.md"),
            "---\nname: Helper\ndescription: Helper agent\ntools: Read, Grep\nmodel: opus\n---\nYou are a careful helper.\n",
        );
        write(&source.join("scripts/check.js"), "console.log('ok');\n");
        write(
            &source.join("hooks/hooks.json"),
            r#"{
              "hooks": {
                "PreToolUse": [
                  {"matcher": "Bash", "hooks": [
                    {"type": "command", "command": "node \"${CLAUDE_PLUGIN_ROOT}/scripts/check.js\""}
                  ]}
                ],
                "Stop": [
                  {"hooks": [{"type": "command", "command": "echo done"}]}
                ]
              }
            }"#,
        );
        write(
            &source.join(".mcp.json"),
            r#"{
              "mcpServers": {
                "docs": {
                  "command": "node",
                  "args": ["${CLAUDE_PLUGIN_ROOT}/server.js"],
                  "env": {"PLUGIN_ROOT": "${CLAUDE_PLUGIN_ROOT}"},
                  "timeout": 5000
                },
                "legacy": {"type": "sse", "url": "https://legacy.example/sse"}
              }
            }"#,
        );

        let mut dry = options(&source, &root);
        dry.dry_run = true;
        let preview = import_plugin(&dry).expect("dry run plan");
        assert_eq!(preview.source, "claude-code");
        assert_eq!(preview.name, "review-kit");
        assert_eq!(preview.version, "1.2.3");
        assert!(preview.dry_run);
        assert!(!preview.partial);
        assert_eq!(
            preview.skills,
            vec![
                "review-kit-review",
                "review-kit-cmd-fix",
                "review-kit-agent-helper"
            ]
        );
        assert_eq!(preview.mcp_servers, vec!["review-kit-docs"]);
        assert_eq!(preview.hooks, vec!["PreToolUse -> before_tool"]);
        assert!(preview.skipped.iter().any(|item| item.contains("SSE")));
        assert!(preview.skipped.iter().any(|item| item.contains("Stop")));
        assert!(
            !preview
                .warnings
                .iter()
                .any(|item| item.contains("$ARGUMENTS") && item.contains("manually")),
            "commands with arguments are executable through the adapter now: {:?}",
            preview.warnings
        );
        assert!(
            preview
                .warnings
                .iter()
                .any(|item| item.contains("native experts") && item.contains("enforced")),
            "agent semantics warning: {:?}",
            preview.warnings
        );
        assert!(
            !root.join("plugins").exists(),
            "dry run must not write plugins"
        );
        assert!(!root.join("data").exists(), "dry run must not write skills");
        assert!(
            !root.join("config.json").exists(),
            "dry run must not patch config"
        );

        let opts = options(&source, &root);
        let report = import_plugin(&opts).expect("import");
        assert_eq!(report.source, "claude-code");
        let target = root.join("plugins").join(&report.name);
        let manifest = h_agent_plugin::manifest::read(&target).expect("imported manifest");
        assert_eq!(manifest.name, "review-kit");
        assert_eq!(manifest.runtime, h_agent_plugin::manifest::Runtime::Node);
        assert_eq!(manifest.entry, "adapter.mjs");
        assert!(target.join("adapter.mjs").is_file());
        assert!(target.join(MARKER).is_file());
        assert!(manifest.permissions.contains(&"read_tool".to_string()));
        assert!(!manifest.permissions.contains(&"read_prompt".to_string()));
        let raw_manifest: serde_json::Value = serde_json::from_slice(
            &std::fs::read(target.join("plugin.json")).expect("manifest bytes"),
        )
        .expect("manifest json");
        let commands = raw_manifest["commands"]
            .as_array()
            .expect("commands metadata");
        assert_eq!(commands[0]["name"], serde_json::json!("fix"));
        assert_eq!(commands[0]["tool"], serde_json::json!("command_fix"));
        assert_eq!(commands[0]["argumentHint"], serde_json::json!("[files...]"));

        let skills_root = root.join("data").join("skills");
        assert!(skills_root
            .join("review-kit-review")
            .join("SKILL.md")
            .is_file());
        let command_skill =
            fs::read_to_string(skills_root.join("review-kit-cmd-fix").join("SKILL.md"))
                .expect("command skill");
        assert!(command_skill.contains("description: Fix issues"));
        assert!(command_skill.contains("review-kit.command_fix"));
        assert!(command_skill.contains("Argument hint: `[files...]`"));
        assert!(command_skill.contains("Requested model: `sonnet`"));
        assert!(!command_skill.contains("Use $ARGUMENTS to fix the code."));
        let agent_skill =
            fs::read_to_string(skills_root.join("review-kit-agent-helper").join("SKILL.md"))
                .expect("agent skill");
        assert!(agent_skill.contains("You are a careful helper."));
        assert!(agent_skill.contains("native H-Agent expert `review-kit-agent-helper`"));
        assert!(agent_skill.contains("Runtime-enforced tool allow-list: fs_read, fs_grep"));
        assert!(agent_skill.contains("Runtime-enforced model: opus"));
        assert!(agent_skill.contains("persona: \"review-kit-agent-helper\""));
        let expert_file = fs::read_to_string(root.join("data/experts/review-kit-agent-helper.md"))
            .expect("agent role installed as a native expert");
        assert!(expert_file.contains("slug: review-kit-agent-helper"));
        assert!(expert_file.contains("tools: [fs_read, fs_grep]"));
        assert!(expert_file.contains("model: opus"));
        assert!(expert_file.contains("You are a careful helper."));
        assert_eq!(report.experts, vec!["review-kit-agent-helper"]);

        let marker = read_json(&target.join(MARKER));
        assert_eq!(marker["source"], "claude-code");
        assert_eq!(marker["skills"].as_array().map(Vec::len), Some(3));
        assert_eq!(marker["experts"], json!(["review-kit-agent-helper"]));
        assert_eq!(marker["commands"][0]["name"], "fix");
        assert_eq!(marker["commands"][0]["argumentHint"], "[files...]");
        assert_eq!(marker["commands"][0]["model"], "sonnet");
        assert_eq!(
            marker["commands"][0]["allowedTools"],
            json!(["Read", "Bash(git:*)"])
        );
        assert!(marker["commands"][0]["body"]
            .as_str()
            .expect("command body")
            .contains("Use $ARGUMENTS to fix the code."));
        let manifest_permissions = manifest.permissions.clone();
        for permission in ["spawn", "filesystem", "network"] {
            assert!(
                manifest_permissions.contains(&permission.to_string()),
                "commands need {permission}: {manifest_permissions:?}"
            );
        }
        let hook_command = marker["hooks"][0]["command"]
            .as_str()
            .expect("hook command");
        assert!(hook_command.contains(&target.to_string_lossy().into_owned()));
        assert!(hook_command.contains("scripts/check.js"));

        let config = read_json(&opts.config_path);
        let servers = config["mcp"]["servers"].as_array().expect("mcp servers");
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0]["name"], "review-kit-docs");
        assert_eq!(servers[0]["command"][0], "node");
        let server_script = servers[0]["command"][1].as_str().expect("server arg");
        assert!(server_script.ends_with("server.js"));
        assert!(server_script.starts_with(&target.to_string_lossy().into_owned()));
        assert_eq!(
            servers[0]["env"][0],
            format!("PLUGIN_ROOT={}", target.to_string_lossy())
        );
        assert_eq!(servers[0]["timeoutMs"], 5000);
        assert!(h_agent_config::Config::load(&opts.config_path).is_ok());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn agent_plugins_and_codex_layouts_import_context_and_http_mcp() {
        let root = scratch("agentplugins");
        let source = root.join("source");
        write(
            &source.join("plugin.json"),
            r#"{
              "name": "Support Kit",
              "version": "0.9.0",
              "description": "Support helper",
              "homepage": "https://example.com/support",
              "skills": "custom-skills",
              "commands": "./ops/run.md",
              "agents": "./roles",
              "context": "context.md",
              "mcpServers": {
                "docs": {
                  "type": "http",
                  "url": "https://mcp.example/v1",
                  "headers": {"X-Token": "abc"}
                }
              },
              "hooks": {
                "PostToolUse": [
                  {"matcher": "Write", "hooks": [
                    {"type": "command", "command": "node ${CLAUDE_PLUGIN_ROOT}/hook.js"}
                  ]}
                ]
              }
            }"#,
        );
        write(&source.join("context.md"), "Always answer with sources.\n");
        write(&source.join("hook.js"), "// hook\n");
        write(
            &source.join("custom-skills/triage/SKILL.md"),
            "---\nname: triage\ndescription: Triage\n---\n\nTriage steps.\n",
        );
        write(
            &source.join("ops/run.md"),
            "---\ndescription: Run playbook\n---\nFollow the runbook.\n",
        );
        write(
            &source.join("roles/ops.md"),
            "---\nname: Ops\ndescription: Ops role\n---\nOperate carefully.\n",
        );
        let opts = options(&source, &root);
        let report = import_plugin(&opts).expect("import");
        assert_eq!(report.source, "agent-plugins");
        assert_eq!(report.name, "support-kit");
        assert_eq!(report.context.as_deref(), Some("context.md"));
        assert_eq!(
            report.skills,
            vec![
                "support-kit-triage",
                "support-kit-cmd-run",
                "support-kit-agent-ops"
            ]
        );
        assert_eq!(report.mcp_servers, vec!["support-kit-docs"]);
        assert_eq!(report.hooks, vec!["PostToolUse -> after_tool"]);
        let target = root.join("plugins").join(&report.name);
        let manifest = h_agent_plugin::manifest::read(&target).expect("manifest");
        assert_eq!(manifest.homepage, "https://example.com/support");
        for permission in ["read_prompt", "read_tool", "filesystem", "spawn", "network"] {
            assert!(
                manifest.permissions.contains(&permission.to_string()),
                "missing permission {permission}"
            );
        }
        let config = read_json(&opts.config_path);
        let server = &config["mcp"]["servers"][0];
        assert_eq!(server["transport"], "http");
        assert_eq!(server["url"], "https://mcp.example/v1");
        assert_eq!(server["headers"]["X-Token"], "abc");
        let _ = fs::remove_dir_all(&root);

        let root = scratch("codex");
        let source = root.join("source");
        write(
            &source.join(".codex-plugin/plugin.json"),
            r#"{"name":"codex-demo","version":"1.0.0","description":"Codex demo"}"#,
        );
        write(
            &source.join("skills/demo/SKILL.md"),
            "---\nname: demo\ndescription: Demo\n---\n\nDemo skill.\n",
        );
        write(
            &source.join("mcp.json"),
            r#"{"mcpServers":{"web":{"url":"https://web.example/mcp"}}}"#,
        );
        let report = import_plugin(&options(&source, &root)).expect("codex import");
        assert_eq!(report.source, "codex");
        assert_eq!(report.skills, vec!["codex-demo-demo"]);
        assert_eq!(report.mcp_servers, vec!["codex-demo-web"]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gemini_extension_imports_toml_commands_context_and_http_url() {
        let root = scratch("gemini");
        let source = root.join("source");
        write(
            &source.join("gemini-extension.json"),
            r#"{
              "name": "Gem Demo",
              "version": "0.4.0",
              "description": "Gemini extension",
              "contextFileName": "CONTEXT.md",
              "excludeTools": ["run_shell_command"],
              "mcpServers": {
                "local": {
                  "command": "node",
                  "args": ["${extensionPath}/server.js"],
                  "cwd": "${extensionPath}",
                  "includeTools": ["read_*", "list_*"],
                  "excludeTools": ["write_file"]
                },
                "remote": {
                  "httpUrl": "https://gem.example/mcp",
                  "headers": {"Authorization": "Bearer ${/}token"},
                  "excludeTools": ["delete_*"]
                }
              }
            }"#,
        );
        write(&source.join("CONTEXT.md"), "Gemini context prompt.\n");
        write(&source.join("server.js"), "// server\n");
        write(
            &source.join("commands/hello.toml"),
            "description = \"Say hello\"\nprompt = \"\"\"\nHello from ${extensionPath}\n\"\"\"\n",
        );
        let opts = options(&source, &root);
        let report = import_plugin(&opts).expect("gemini import");
        assert_eq!(report.source, "gemini-cli");
        assert_eq!(report.name, "gem-demo");
        assert_eq!(report.context.as_deref(), Some("CONTEXT.md"));
        assert_eq!(report.skills, vec!["gem-demo-cmd-hello"]);
        assert_eq!(
            report.mcp_servers,
            vec!["gem-demo-local", "gem-demo-remote"],
            "skipped: {:?}",
            report.skipped
        );
        assert!(
            !report
                .warnings
                .iter()
                .any(|item| item.contains("excludeTools")),
            "excludeTools is enforced by the adapter, not just a warning: {:?}",
            report.warnings
        );
        let target = root.join("plugins").join(&report.name);
        let command_skill =
            fs::read_to_string(root.join("data/skills/gem-demo-cmd-hello/SKILL.md"))
                .expect("toml command skill");
        assert!(command_skill.contains("description: Say hello"));
        assert!(command_skill.contains("gem-demo.command_hello"));
        let marker = read_json(&target.join(MARKER));
        assert_eq!(marker["excludeTools"], json!(["run_shell_command"]));
        assert_eq!(marker["commands"][0]["name"], "hello");
        assert!(marker["commands"][0]["body"]
            .as_str()
            .expect("command body")
            .contains(&target.to_string_lossy().into_owned()));
        let filters = marker["mcpToolFilters"].as_array().expect("mcp filters");
        assert_eq!(filters.len(), 2);
        assert_eq!(filters[0]["server"], "gem-demo-local");
        assert_eq!(filters[0]["include"], json!(["read_*", "list_*"]));
        assert_eq!(filters[0]["exclude"], json!(["write_file"]));
        assert_eq!(filters[1]["server"], "gem-demo-remote");
        assert_eq!(filters[1]["exclude"], json!(["delete_*"]));
        let manifest = h_agent_plugin::manifest::read(&target).expect("gemini manifest");
        assert!(manifest.permissions.contains(&"read_tool".to_string()));
        let config = read_json(&opts.config_path);
        let servers = config["mcp"]["servers"].as_array().expect("servers");
        assert_eq!(servers.len(), 2);
        assert_eq!(servers[0]["transport"], "stdio");
        assert!(servers[0]["command"][1]
            .as_str()
            .expect("arg")
            .starts_with(&target.to_string_lossy().into_owned()));
        assert_eq!(servers[1]["transport"], "http");
        assert_eq!(servers[1]["url"], "https://gem.example/mcp");
        assert_eq!(
            servers[1]["headers"]["Authorization"],
            format!("Bearer {}token", if cfg!(windows) { "\\" } else { "/" })
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn dsh_bundle_imports_declarative_assets_and_runtime_entries() {
        let root = scratch("dsh");
        let source = root.join("source");
        write(
            &source.join("package.json"),
            r#"{
              "name": "@acme/dsh-notes",
              "version": "2.0.0",
              "description": "DSH notes bundle",
              "dsh": {"bundle": {"patch": "./dsh.patch.yml"}}
            }"#,
        );
        write(
            &source.join("dsh.patch.yml"),
            "- insert:\n    - id: notes-tools\n      name: \"./lib/notes.mjs\"\n      config:\n        label: note-tool\n        retries: 2\n        features:\n          - alpha\n          - beta\n    - id: disabled-entry\n      name: \"./lib/missing.mjs\"\n      disabled: true\n",
        );
        write(
            &source.join("lib/notes.mjs"),
            "export const inject = ['tools'];\nexport function apply(ctx, config) {\n  ctx.tools.register({\n    name: 'dsh_note',\n    description: 'DSH note',\n    parameters: { type: 'object', properties: { text: { type: 'string' } } },\n    execute: async (args) => `note:${config.label}:${args.text}`,\n  });\n}\n",
        );
        write(
            &source.join("skills/notes/SKILL.md"),
            "---\nname: notes\ndescription: Notes\n---\n\nTake notes.\n",
        );
        write(
            &source.join("commands/summarize.md"),
            "---\ndescription: Summarize\n---\nSummarize $ARGUMENTS.\n",
        );
        let opts = options(&source, &root);
        let report = import_plugin(&opts).expect("dsh import");
        assert_eq!(report.source, "dsh");
        assert_eq!(report.name, "acme-dsh-notes");
        assert!(
            !report.partial,
            "clean runtime entry should import cleanly: {:?}",
            report.warnings
        );
        assert_eq!(
            report.skills,
            vec!["acme-dsh-notes-notes", "acme-dsh-notes-cmd-summarize"]
        );
        let copied_skill =
            fs::read_to_string(root.join("data/skills/acme-dsh-notes-notes/SKILL.md"))
                .expect("copied skill");
        assert!(copied_skill.contains("name: acme-dsh-notes-notes"));
        assert!(copied_skill.contains("description: Notes"));
        assert!(copied_skill.contains("Take notes."));
        let target = root.join("plugins").join(&report.name);
        for relative in [
            "adapter.mjs",
            "cordis_runtime.mjs",
            "node_modules/@deepseek-ai/dsh-tools/index.mjs",
            "node_modules/@deepseek-ai/cordis/index.mjs",
            "node_modules/@deepseek-ai/schemastery/index.mjs",
            "node_modules/cordis/index.mjs",
            "node_modules/schemastery/index.mjs",
        ] {
            assert!(target.join(relative).is_file(), "missing {relative}");
        }
        let marker = read_json(&target.join(MARKER));
        let entries = marker["dshRuntime"]
            .as_array()
            .expect("dsh runtime entries");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["id"], "notes-tools");
        assert_eq!(entries[0]["path"], "lib/notes.mjs");
        assert_eq!(entries[0]["config"]["label"], "note-tool");
        assert_eq!(entries[0]["config"]["retries"], 2);
        assert_eq!(entries[0]["config"]["features"], json!(["alpha", "beta"]));
        let manifest = h_agent_plugin::manifest::read(&target).expect("dsh manifest");
        for permission in ["read_prompt", "read_tool", "filesystem", "spawn", "network"] {
            assert!(
                manifest.permissions.contains(&permission.to_string()),
                "DSH runtime needs {permission}: {:?}",
                manifest.permissions
            );
        }
        let _ = fs::remove_dir_all(&root);

        // A bundle that points at a module file which is not shipped stays
        // importable for its declarative parts, but is reported as partial.
        let root = scratch("dsh-missing-module");
        let source = root.join("source");
        write(
            &source.join("package.json"),
            r#"{"name":"dsh-missing","version":"1.0.0","dsh":{"bundle":"./lib/missing.js"}}"#,
        );
        write(
            &source.join("skills/notes/SKILL.md"),
            "---\nname: notes\ndescription: Notes\n---\n\nTake notes.\n",
        );
        let report = import_plugin(&options(&source, &root)).expect("broken runtime import");
        assert!(report.partial);
        assert!(
            report
                .warnings
                .iter()
                .any(|item| item.contains("Cordis") && item.contains("loadable")),
            "warnings: {:?}",
            report.warnings
        );
        assert!(!root.join("plugins/dsh-missing/cordis_runtime.mjs").exists());
        let _ = fs::remove_dir_all(&root);

        // Runtime-only bundles (`dsh.server`, no skills/MCP/context) are now
        // importable and get the out-of-process Cordis adapter.
        let root = scratch("dsh-runtime-only");
        let source = root.join("source");
        write(
            &source.join("package.json"),
            r#"{"name":"dsh-only","version":"1.0.0","dsh":{"server":"./index.js"}}"#,
        );
        write(&source.join("index.js"), "export function apply() {}\n");
        let report = import_plugin(&options(&source, &root)).expect("runtime-only import");
        assert_eq!(report.name, "dsh-only");
        assert!(!report.partial);
        assert!(report.skills.is_empty());
        let target = root.join("plugins/dsh-only");
        assert!(target.join("adapter.mjs").is_file());
        assert!(target.join("cordis_runtime.mjs").is_file());
        let marker = read_json(&target.join(MARKER));
        assert_eq!(
            marker["dshRuntime"][0]["path"], "index.js",
            "direct server entry: {}",
            marker["dshRuntime"]
        );
        let _ = fs::remove_dir_all(&root);

        // Dynamic `!!js` config rows are carried into the runtime config verbatim
        // and evaluated by `cordis_runtime.mjs` when the entry mounts.
        let root = scratch("dsh-dynamic");
        let source = root.join("source");
        write(
            &source.join("package.json"),
            r#"{"name":"dsh-dynamic","version":"1.0.0","dsh":{"bundle":{"patch":"./patch.yml"}}}"#,
        );
        write(
            &source.join("patch.yml"),
            "- insert:\n    - id: dynamic\n      name: \"./index.js\"\n      config:\n        token: !!js ctx.token\n",
        );
        write(&source.join("index.js"), "export function apply() {}\n");
        let report = import_plugin(&options(&source, &root)).expect("dynamic config import");
        assert!(!report.partial, "warnings: {:?}", report.warnings);
        assert!(report.skipped.is_empty(), "skipped: {:?}", report.skipped);
        let target = root.join("plugins/dsh-dynamic");
        assert!(target.join("adapter.mjs").is_file());
        assert!(target.join("cordis_runtime.mjs").is_file());
        let marker = read_json(&target.join(MARKER));
        assert_eq!(
            marker["dshRuntime"][0]["config"]["token"], "!!js ctx.token",
            "dynamic config should be preserved: {}",
            marker["dshRuntime"]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn skill_frontmatter_rewrite_handles_mixed_line_endings() {
        let input = "---\nname: dsh-helper\ndescription: DSH helper\n---\n\nHelp.\r\n";
        let out = rewrite_skill_frontmatter_name(input, "acme-dsh-helper");
        assert_eq!(out.matches("name:").count(), 1, "{out}");
        assert!(out.contains("name: acme-dsh-helper"), "{out}");
        assert!(out.contains("description: DSH helper"), "{out}");
        assert!(out.contains("Help."), "{out}");
    }

    #[test]
    fn native_plugin_copies_as_is_and_rejects_rename() {
        let root = scratch("native");
        let source = root.join("source");
        write(
            &source.join("plugin.json"),
            r#"{
              "name": "native-demo",
              "version": "1.0.0",
              "description": "Native plugin",
              "runtime": "node",
              "entry": "index.mjs",
              "permissions": ["read_prompt"]
            }"#,
        );
        write(&source.join("index.mjs"), "// plugin entry\n");
        let mut opts = options(&source, &root);
        opts.name_override = "other".to_string();
        let err = import_plugin(&opts).expect_err("native rename must fail");
        assert!(err.contains("--as"), "{err}");
        opts.name_override.clear();
        let report = import_plugin(&opts).expect("native import");
        assert_eq!(report.source, "h-agent");
        assert_eq!(report.name, "native-demo");
        assert!(!report.partial);
        assert!(report.skills.is_empty());
        let target = root.join("plugins/native-demo");
        assert!(target.join("index.mjs").is_file());
        assert!(target.join(MARKER).is_file());
        let manifest = h_agent_plugin::manifest::read(&target).expect("native manifest");
        assert_eq!(manifest.permissions, vec!["read_prompt"]);
        assert!(h_agent_plugin::is_valid_name(&report.name));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn force_replacement_rolls_back_when_config_patch_fails() {
        let root = scratch("rollback");
        let source = root.join("source");
        write(
            &source.join("plugin.json"),
            r#"{"name":"tool","version":"1.0.0","description":"Tool","mcpServers":{"srv":{"url":"https://one.example/mcp"}}}"#,
        );
        write(
            &source.join("commands/hello.md"),
            "---\ndescription: Hello v1\n---\nBody v1.\n",
        );
        let opts = options(&source, &root);
        import_plugin(&opts).expect("first import");
        let target = root.join("plugins/tool");
        let skill = root.join("data/skills/tool-cmd-hello/SKILL.md");
        assert!(fs::read_to_string(&skill)
            .expect("v1 skill")
            .contains("description: Hello v1"));
        assert!(read_json(&target.join(MARKER))["commands"][0]["body"]
            .as_str()
            .expect("v1 command body")
            .contains("Body v1."));
        fs::write(target.join("keep.txt"), "old file\n").expect("marker file for old install");

        let err = import_plugin(&options(&source, &root)).expect_err("re-import without force");
        assert!(err.contains("--force"), "{err}");

        // A second version with a changed skill and an MCP server, imported
        // while config.json cannot be patched, must leave v1 intact.
        write(
            &source.join("plugin.json"),
            r#"{"name":"tool","version":"2.0.0","description":"Tool","mcpServers":{"srv":{"url":"https://two.example/mcp"}}}"#,
        );
        write(
            &source.join("commands/hello.md"),
            "---\ndescription: Hello v2\n---\nBody v2.\n",
        );
        write(&opts.config_path, r#"{"mcp":{"servers":"broken"}}"#);
        let err = import_plugin(&ImportOptions {
            force: true,
            ..options(&source, &root)
        })
        .expect_err("config patch failure");
        assert!(err.contains("not an array"), "{err}");
        assert!(
            target.join("keep.txt").is_file(),
            "old plugin directory restored"
        );
        assert!(fs::read_to_string(&skill)
            .expect("restored skill")
            .contains("description: Hello v1"));
        assert!(read_json(&target.join(MARKER))["commands"][0]["body"]
            .as_str()
            .expect("restored command body")
            .contains("Body v1."));
        assert_eq!(
            read_json(&target.join(MARKER))["version"],
            "1.0.0",
            "marker stays at the old version"
        );
        let leftovers: Vec<_> = fs::read_dir(root.join("plugins"))
            .expect("plugins dir")
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "staging leftovers: {leftovers:?}");

        // With a valid config the forced replacement succeeds and rewrites the
        // marker, skill and MCP server in place.
        write(&opts.config_path, "{}");
        let report = import_plugin(&ImportOptions {
            force: true,
            ..options(&source, &root)
        })
        .expect("force import");
        assert_eq!(report.version, "2.0.0");
        assert!(fs::read_to_string(&skill)
            .expect("v2 skill")
            .contains("description: Hello v2"));
        assert!(read_json(&target.join(MARKER))["commands"][0]["body"]
            .as_str()
            .expect("v2 command body")
            .contains("Body v2."));
        assert!(!target.join("keep.txt").exists());
        let config = read_json(&opts.config_path);
        let server = &config["mcp"]["servers"][0];
        assert_eq!(server["name"], "tool-srv");
        assert_eq!(server["url"], "https://two.example/mcp");

        // A later version that drops the command removes the skill owned by
        // the previous import instead of leaving an orphan behind.
        fs::remove_file(source.join("commands/hello.md")).expect("drop command");
        let report = import_plugin(&ImportOptions {
            force: true,
            ..options(&source, &root)
        })
        .expect("force import removing skill");
        assert!(report.skills.is_empty());
        assert!(!skill.exists(), "stale owned skill must be removed");
        assert_eq!(
            read_json(&target.join(MARKER))["skills"]
                .as_array()
                .map(Vec::len),
            Some(0)
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn skill_ownership_and_path_escapes_are_refused_without_side_effects() {
        let root = scratch("ownership");
        let source = root.join("source");
        write(
            &source.join("plugin.json"),
            r#"{"name":"mine","version":"1.0.0","description":"Mine","skills":"../outside","mcpServers":{"bad":{"command":"node","args":["${user_config.token}"]}}}"#,
        );
        write(
            &source.join("commands/manual.md"),
            "---\ndescription: Manual\n---\nBody.\n",
        );
        write(&source.join("README.md"), "readme\n");
        // A hand-written skill already occupies the name the importer wants.
        write(
            &root.join("data/skills/mine-cmd-manual/SKILL.md"),
            "---\nname: mine-cmd-manual\ndescription: Hand written\n---\n\nKeep me.\n",
        );
        let opts = options(&source, &root);
        let err = import_plugin(&opts).expect_err("skill collision must fail");
        assert!(err.contains("not installed by an earlier import"), "{err}");
        assert!(!root.join("plugins/mine").exists());
        assert!(!opts.config_path.exists());
        assert!(
            fs::read_to_string(root.join("data/skills/mine-cmd-manual/SKILL.md"))
                .expect("hand-written skill")
                .contains("Keep me.")
        );

        // Remove the colliding skill: the import now succeeds and reports both
        // the escaping skills path and the unresolved MCP placeholder.
        fs::remove_dir_all(root.join("data/skills/mine-cmd-manual")).expect("remove collision");
        let report = import_plugin(&opts).expect("import after collision removed");
        assert_eq!(report.name, "mine");
        assert_eq!(report.skills, vec!["mine-cmd-manual"]);
        assert!(
            report.mcp_servers.is_empty(),
            "placeholder server must be skipped"
        );
        assert!(report
            .skipped
            .iter()
            .any(|item| item.contains("escapes the plugin directory")));
        assert!(report
            .skipped
            .iter()
            .any(|item| item.contains("${user_config.token}")));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn dsh_client_bundle_becomes_native_ui_adapter_and_preserves_dynamic_disabled() {
        let root = scratch("dsh-client");
        let source = root.join("source");
        write(
            &source.join("package.json"),
            r#"{
              "name": "@acme/dsh-ui",
              "version": "1.2.3",
              "description": "DSH React UI bundle",
              "type": "module",
              "exports": {
                ".": "./lib/index.js",
                "./client": {"types": "./lib/client.d.ts", "default": "./lib/client.js"}
              },
              "dsh": {"client": {"platform": "web", "inject": ["slots"]}}
            }"#,
        );
        write(&source.join("lib/index.js"), "export function apply() {}\n");
        write(&source.join("lib/chunk.js"), "export const value = 1;\n");
        let bundle = "window.__ModuleLoader__.load({id:\"@acme/dsh-ui\",factory:function(require){var module={exports:{}};module.exports={apply:function(){}};return module.exports;},meta:function(){return {stylesheets:{\"demo.css\":{text:function(){return \".demo{}\";}}}};}});\n";
        write(&source.join("lib/client.js"), bundle);
        let report = import_plugin(&options(&source, &root)).expect("client import");
        assert!(
            !report.partial,
            "client-only bundle should import cleanly: {:?}",
            report.warnings
        );
        assert!(report.skipped.is_empty(), "skipped: {:?}", report.skipped);
        let target = root.join("plugins").join(&report.name);
        let manifest = read_json(&target.join("plugin.json"));
        assert_eq!(
            manifest["contributes"]["client"]["entry"],
            json!("h-agent-dsh-client.js"),
            "manifest: {manifest}"
        );
        let adapter = fs::read_to_string(target.join("client/h-agent-dsh-client.js"))
            .expect("client adapter");
        assert!(
            adapter.contains("\"@acme/dsh-ui\""),
            "package name not injected"
        );
        assert!(adapter.contains("\"loader\""), "bundle mode not injected");
        assert!(
            !adapter.contains("__HA_DSH_"),
            "adapter placeholders remain"
        );
        assert_eq!(
            fs::read_to_string(target.join("client/h-agent-dsh-bundle.js")).expect("bundle copy"),
            bundle
        );
        assert!(
            target.join("client/chunk.js").is_file(),
            "sibling client chunk was not staged"
        );
        let _ = fs::remove_dir_all(&root);

        // Dynamic `disabled` conditions are kept on the runtime entry instead
        // of being treated as statically disabled at import time.
        let root = scratch("dsh-client-dynamic-disabled");
        let source = root.join("source");
        write(
            &source.join("package.json"),
            r#"{"name":"@acme/dyn","version":"1.0.0","dsh":{"bundle":{"patch":"./patch.yml"}}}"#,
        );
        write(
            &source.join("patch.yml"),
            "- insert:\n    - id: computed\n      name: \"./index.js\"\n      disabled: \"!!js ctx.feature\"\n    - id: static\n      name: \"./index.js\"\n      disabled: true\n",
        );
        write(&source.join("index.js"), "export function apply() {}\n");
        let report = import_plugin(&options(&source, &root)).expect("dynamic disabled import");
        assert!(!report.partial, "warnings: {:?}", report.warnings);
        let target = root.join("plugins").join(&report.name);
        let marker = read_json(&target.join(MARKER));
        let entries = marker["dshRuntime"].as_array().expect("entries");
        assert_eq!(entries.len(), 1, "static disabled row omitted: {entries:?}");
        assert_eq!(entries[0]["id"], "computed");
        assert_eq!(entries[0]["disabled"], "!!js ctx.feature");
        let _ = fs::remove_dir_all(&root);

        // ESM client builds with bare imports are rewritten to generated shims
        // backed by the adapter's module table, so import succeeds fully.
        let root = scratch("dsh-client-esm-bare");
        let source = root.join("source");
        write(
            &source.join("package.json"),
            r#"{"name":"@acme/esm-ui","version":"1.0.0","type":"module","exports":{".":"./index.js","./client":"./client.js"},"dsh":{"client":{"platform":"web"}}}"#,
        );
        write(&source.join("index.js"), "export function apply() {}\n");
        write(
            &source.join("client.js"),
            "import { jsx } from 'react/jsx-runtime';\nexport function apply() {}\n",
        );
        let report = import_plugin(&options(&source, &root)).expect("esm client import");
        assert!(
            !report.partial,
            "bare ESM imports should be bridged: {:?}",
            report.warnings
        );
        let client_dir = root.join("plugins").join(&report.name).join("client");
        let bundle = fs::read_to_string(client_dir.join("h-agent-dsh-bundle.js")).expect("bundle");
        assert!(bundle.contains("./h-agent-dsh-shims/"), "bundle: {bundle}");
        assert!(client_dir.join("h-agent-dsh-shims").is_dir());
        let _ = fs::remove_dir_all(&root);

        // A web client declaration without a resolvable bundle is partial.
        let root = scratch("dsh-client-missing");
        let source = root.join("source");
        write(
            &source.join("package.json"),
            r#"{"name":"@acme/no-client","version":"1.0.0","dsh":{"client":{"platform":"web"}}}"#,
        );
        write(&source.join("index.js"), "export function apply() {}\n");
        write(
            &source.join("skills/notes/SKILL.md"),
            "---\nname: notes\ndescription: Notes\n---\n\nTake notes.\n",
        );
        let report = import_plugin(&options(&source, &root)).expect("missing client import");
        assert!(report.partial);
        assert!(
            report
                .warnings
                .iter()
                .any(|warning| warning.contains("exports[\"./client\"]")),
            "warnings: {:?}",
            report.warnings
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn remote_specs_and_esm_namespace_rewriter_cover_bridge_boundaries() {
        match remote_source_from_spec(
            "npm:@acme/plugin@1.2.3?registry=https%3A%2F%2Fregistry.example.com",
        ) {
            Some(RemoteSource::Npm {
                name,
                selector,
                registry,
            }) => {
                assert_eq!(name, "@acme/plugin");
                assert_eq!(selector, "1.2.3");
                assert_eq!(registry.as_deref(), Some("https://registry.example.com"));
            }
            other => panic!("unexpected npm parse: {other:?}"),
        }
        match remote_source_from_spec("github:acme/plugin#v2") {
            Some(RemoteSource::Git { url, reference }) => {
                assert_eq!(url, "https://github.com/acme/plugin.git");
                assert_eq!(reference.as_deref(), Some("v2"));
            }
            other => panic!("unexpected git parse: {other:?}"),
        }
        match remote_source_from_spec("https://example.com/plugin.tgz?download=1") {
            Some(RemoteSource::Archive { url }) => {
                assert_eq!(url, "https://example.com/plugin.tgz?download=1");
            }
            other => panic!("unexpected archive parse: {other:?}"),
        }
        assert!(matches!(
            remote_source_from_spec("demo-pkg@latest"),
            Some(RemoteSource::Npm { .. })
        ));
        assert!(remote_source_from_spec("./local-plugin").is_none());
        assert!(remote_source_from_spec("C:/local-plugin").is_none());
        assert!(is_supported_recorded_source(Path::new("npm:demo-pkg")));
        assert!(!is_supported_recorded_source(Path::new("relative/local")));

        let mut requests = EsmRequests::new();
        let rewritten = rewrite_esm_source(
            "import * as UI from '@acme/ui';\nimport * as React from 'react';\nconst a = UI.Button;\nconst b = React.createElement;\nconst c = UI['Panel'];\n",
            "chunks/main.js",
            &mut requests,
        );
        assert!(rewritten.contains("../h-agent-dsh-shims/"));
        let ui_names: Vec<_> = requests
            .get("@acme/ui")
            .expect("ui names")
            .iter()
            .cloned()
            .collect();
        assert_eq!(ui_names, vec!["Button".to_string(), "Panel".to_string()]);
        assert!(requests.get("@acme/ui").expect("ui names").len() == 2);
        assert!(requests
            .get("react")
            .expect("react names")
            .contains("createElement"));
    }
}
