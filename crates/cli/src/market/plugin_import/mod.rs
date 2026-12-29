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

const ADAPTER_TEMPLATE: &str = include_str!("../../../templates/plugin/compat_adapter.mjs");
const DSH_RUNTIME_TEMPLATE: &str = include_str!("../../../templates/plugin/cordis_runtime.mjs");
const DSH_TSX_TEMPLATE: &str = include_str!("../../../templates/plugin/cordis_tsx.mjs");
const DSH_TS_LOADER_TEMPLATE: &str = include_str!("../../../templates/plugin/cordis_ts_loader.mjs");
const DSH_SUCRASE_TEMPLATE: &str = include_str!("../../../templates/plugin/sucrase.bundle.cjs");
const DSH_CLIENT_TEMPLATE: &str = include_str!("../../../templates/plugin/dsh_client_adapter.mjs");
const VENDOR_RUNTIME_TEMPLATE: &str = include_str!("../../../templates/plugin/vendor_runtime.mjs");
const VSCODE_SHIM_CJS: &str = include_str!("../../../templates/plugin/vscode_shim.cjs");
const VSCODE_SHIM_ESM: &str = include_str!("../../../templates/plugin/vscode_shim.mjs");
const DSH_SHIM_TOOLS: &str = include_str!("../../../templates/plugin/dsh_shims/dsh_tools.mjs");
const DSH_SHIM_CORDIS: &str = include_str!("../../../templates/plugin/dsh_shims/dsh_cordis.mjs");
const DSH_SHIM_SCHEMASTERY: &str =
    include_str!("../../../templates/plugin/dsh_shims/dsh_schemastery.mjs");
const DSH_SHIM_ERROR: &str = include_str!("../../../templates/plugin/dsh_shims/dsh_error.mjs");
const DSH_SHIM_TYPERT_PROTOCOL: &str =
    include_str!("../../../templates/plugin/dsh_shims/dsh_typert_protocol.mjs");
const DSH_SHIM_FS_ENV: &str = include_str!("../../../templates/plugin/dsh_shims/dsh_fs_env.mjs");
const DSH_SHIM_FS_EXEC_HOST: &str =
    include_str!("../../../templates/plugin/dsh_shims/dsh_fs_exec_host.mjs");
const DSH_SHIM_ENVIRONMENT: &str =
    include_str!("../../../templates/plugin/dsh_shims/dsh_environment.mjs");
const DSH_SHIM_ENVIRONMENT_SSH_CONFIG: &str =
    include_str!("../../../templates/plugin/dsh_shims/dsh_environment_ssh_config.mjs");
const DSH_SHIM_TOOL_ENVIRONMENT: &str =
    include_str!("../../../templates/plugin/dsh_shims/dsh_tool_environment.mjs");
const DSH_SHIM_EXEC_HOST: &str =
    include_str!("../../../templates/plugin/dsh_shims/dsh_exec_host.mjs");
const DSH_SHIM_EXEC_HOST_SSH_CONFIG: &str =
    include_str!("../../../templates/plugin/dsh_shims/dsh_exec_host_ssh_config.mjs");
const DSH_SHIM_TOOL_EXEC_HOST: &str =
    include_str!("../../../templates/plugin/dsh_shims/dsh_tool_exec_host.mjs");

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
    /// Explicit confirmation that a package's native UI module may run in the
    /// host page realm. Native UI is not confined by the iframe sandbox, so a
    /// real import refuses one unless the operator acknowledged the risk.
    pub trust_native_ui: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct CompatibilityReport {
    /// `native`, `declarative`, `compatible`, `subset` or `reference`.
    pub level: String,
    /// Concrete layout/manifest/assets the detector matched.
    pub evidence: Vec<String>,
    /// Capabilities intentionally not migrated or only partially supported.
    pub gaps: Vec<String>,
    /// Where the imported version string came from.
    pub version_source: String,
    /// True when some declared capability is knowingly degraded.
    pub partial: bool,
}

/// One prompt-bearing asset shown during pre-install inspection: the context
/// prompt, a skill's `SKILL.md`, a command template, or an imported expert.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PromptPreview {
    /// `context`, `skill`, `command` or `expert`.
    pub kind: String,
    pub name: String,
    /// Relative source path inside the package, or `generated`.
    pub source: String,
    pub text: String,
    /// True when `text` was clipped to the preview budget.
    pub truncated: bool,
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
    /// True when the package contributes a native same-origin UI module
    /// (`contributes.client`) that runs in the host page rather than in a
    /// sandboxed iframe.
    pub native_ui: bool,
    /// Permissions the staged plugin manifest declares, in manifest order.
    pub permissions: Vec<String>,
    /// Package files that will be copied into the plugin directory (`.git`
    /// excluded), sorted and bounded for preview.
    pub files: Vec<String>,
    pub files_truncated: bool,
    /// Bounded previews of prompt-bearing assets the import will carry.
    pub prompts: Vec<PromptPreview>,
    pub prompts_truncated: bool,
    pub skills: Vec<String>,
    pub experts: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub hooks: Vec<String>,
    pub context: Option<String>,
    pub skipped: Vec<String>,
    pub warnings: Vec<String>,
    /// Explainable compatibility verdict: detection evidence, adaptation level,
    /// gaps and version provenance for native, DSH, declarative and mixed packages.
    pub compatibility: CompatibilityReport,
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
    /// True when the imported package will expose a native client module. For
    /// native packages this probes `contributes.client`; for DSH-compatible
    /// packages a generated client adapter is written.
    native_ui: bool,
    vendor_runtime: Option<VendorRuntimePlan>,
    skipped: Vec<String>,
    warnings: Vec<String>,
    partial: bool,
    version_source: String,
    detection: Vec<String>,
}

impl Plan {
    /// A plan with only the identity fields filled in; importers append their
    /// collected skills, tools and runtime entries afterwards.
    fn empty(
        kind: SourceKind,
        name: String,
        version: String,
        description: String,
        homepage: String,
    ) -> Self {
        Self {
            kind,
            name,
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
            native_ui: false,
            vendor_runtime: None,
            skipped: Vec::new(),
            warnings: Vec::new(),
            partial: false,
            version_source: "unknown".to_string(),
            detection: Vec::new(),
        }
    }

    fn push_detection(&mut self, item: impl Into<String>) {
        let item = item.into();
        if !item.trim().is_empty() && !self.detection.contains(&item) {
            self.detection.push(item);
        }
    }

    fn compatibility(&self) -> CompatibilityReport {
        use SourceKind::*;
        let level = if self.kind == Native {
            "native"
        } else if self.kind == JetBrains {
            "reference"
        } else if self.kind == Dsh || self.kind == Vscode || self.partial {
            "subset"
        } else if self.vendor_runtime.is_some() {
            "compatible"
        } else {
            "declarative"
        }
        .to_string();
        let mut gaps = self.warnings.clone();
        let mut add_gap = |gap: &str| {
            if !gaps.iter().any(|existing| existing == gap) {
                gaps.push(gap.to_string());
            }
        };
        if self.kind == Dsh {
            if !self.dsh_runtime.is_empty() || self.dsh_client.is_some() {
                add_gap(
                    "DSH/Cordis runtime is a compatibility subset; unknown Cordis services degrade to inert proxies and are not fully supported",
                );
            }
            let mixed = !self.skills.is_empty()
                || !self.experts.is_empty()
                || !self.mcp.is_empty()
                || !self.hooks.is_empty()
                || !self.commands.is_empty()
                || self.context.is_some()
                || self.dsh_client.is_some();
            if (!self.dsh_runtime.is_empty() && mixed)
                || (self.dsh_runtime.is_empty() && self.dsh_client.is_some() && mixed)
            {
                add_gap(
                    "mixed bundle: declarative assets were imported natively, while the DSH runtime/client part remains a compatibility subset",
                );
            }
            if self.dsh_client.is_some() {
                add_gap(
                    "DSH Web client uses the native slot adapter; unmapped slots and unknown @deepseek-ai modules degrade to inert proxies",
                );
            }
        }
        if self.kind == Vscode {
            add_gap(
                "VS Code extension host APIs are limited to the vscode.lm tool shim; editor, UI and webview APIs are not emulated",
            );
        }
        if let Some(vendor) = &self.vendor_runtime {
            if vendor.kind != "vscode" {
                add_gap(
                    "vendor runtime runs in a compatibility shim; host-only APIs outside the supported runtime subset are ignored with warnings",
                );
            }
        }
        CompatibilityReport {
            level,
            evidence: self.detection.clone(),
            gaps,
            version_source: self.version_source.clone(),
            partial: self.partial,
        }
    }

    fn record_surface_evidence(&mut self) {
        if !self.skills.is_empty() {
            self.push_detection(format!("assets:skills({})", self.skills.len()));
        }
        if !self.experts.is_empty() {
            self.push_detection(format!("assets:experts({})", self.experts.len()));
        }
        if !self.commands.is_empty() {
            self.push_detection(format!("assets:commands({})", self.commands.len()));
        }
        if !self.mcp.is_empty() {
            self.push_detection(format!("assets:mcp({})", self.mcp.len()));
        }
        if !self.hooks.is_empty() {
            self.push_detection(format!("assets:hooks({})", self.hooks.len()));
        }
        if self.context.is_some() {
            self.push_detection("assets:context");
        }
        if !self.dsh_runtime.is_empty() {
            self.push_detection(format!("runtime:dsh-entries({})", self.dsh_runtime.len()));
        }
        if self.dsh_client.is_some() {
            self.push_detection("runtime:dsh-client");
        }
        if let Some(vendor) = &self.vendor_runtime {
            self.push_detection(format!("runtime:{}", vendor.kind));
        }
    }
}

/// Import `options.source` and return what was planned or installed.
///
/// `options.source` may be a plugin directory, or a local `.tar` / `.tar.gz` /
/// `.tgz` archive. Archives are unpacked into a temporary directory under the
/// data dir; the import record still points at the archive so `update` re-reads
/// the same local artifact.
///
/// A dry run is strictly read-only: only directory sources are accepted,
/// because archives, VSIX files, single export files and remote sources all
/// need an unpacked scratch directory before they can be planned. Those forms
/// are refused with a clear message instead of writing a temporary file and
/// deleting it afterwards.
pub fn import_plugin(options: &ImportOptions) -> Result<ImportReport, String> {
    if options.dry_run && !options.source.is_dir() {
        return Err(format!(
            "dry run is read-only and can preview only a directory source; {} needs unpacking or downloading first, so run without --dry-run to import it",
            options.source.display()
        ));
    }
    // Real imports serialize planning, conflict checks and the commit under one
    // lock, so two same-name imports cannot both pass the pre-check and then
    // overwrite each other. A dry run takes no lock file because it must not
    // create anything.
    let _lock = if options.dry_run {
        None
    } else {
        Some(lock_import(&options.data_dir)?)
    };
    if !options.dry_run {
        recover_pending_import(&options.data_dir)?;
    }
    let (source, recorded_source, scratch) = prepare_import_source(options)?;
    let _scratch = scratch.map(ScratchArchive);
    import_plugin_from(options, &source, &recorded_source)
}

fn lock_import(data_dir: &Path) -> Result<std::fs::File, String> {
    fs::create_dir_all(data_dir)
        .map_err(|error| format!("create {}: {error}", data_dir.display()))?;
    let path = data_dir.join(".plugin-import.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|error| format!("open {}: {error}", path.display()))?;
    file.lock()
        .map_err(|error| format!("lock {}: {error}", path.display()))?;
    Ok(file)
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

mod collect_assets;
mod collect_dsh;
mod detect;
mod documents;
mod hooks;
mod mcp;
mod parsing;
mod plan;
mod remote;
mod shims;
mod staging;
mod transaction;
mod util;
mod yaml;

use collect_assets::*;
use collect_dsh::*;
use detect::*;
use documents::*;
use hooks::*;
use mcp::*;
use parsing::*;
use plan::*;
use remote::*;
use shims::*;
pub use staging::native_ui_trust_error;
use staging::*;
use transaction::*;
use util::*;
use yaml::*;

fn read_record(target: &Path) -> Option<ImportRecord> {
    let raw = fs::read(target.join(MARKER)).ok()?;
    serde_json::from_slice(&raw).ok()
}

/// One line naming the external assets an imported package owns outside its
/// own directory. Uninstalling the package keeps those assets (the contract
/// forbids deleting user data), but the marker that recorded ownership goes
/// with the package directory, so the operator must be told what stayed behind
/// and what to do about a same-name reinstall.
pub(crate) fn retained_assets_note(plugin_dir: &Path) -> Option<String> {
    let record = read_record(plugin_dir)?;
    let mut groups: Vec<String> = Vec::new();
    if !record.skills.is_empty() {
        groups.push(format!("skills=[{}]", record.skills.join(", ")));
    }
    if !record.experts.is_empty() {
        groups.push(format!("experts=[{}]", record.experts.join(", ")));
    }
    if !record.mcp_servers.is_empty() {
        groups.push(format!("mcpServers=[{}]", record.mcp_servers.join(", ")));
    }
    if groups.is_empty() {
        return None;
    }
    Some(format!(
        "保留的导入资产未删除：{}；这些资产不会再被自动认领或删除，同名重装前请先移动/移除冲突资产，或用 --as <name> 以别名安装",
        groups.join(", ")
    ))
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

#[cfg(test)]
mod tests;
