//! Source-layout detection and its diagnostics.
//!
//! Import used to decide the source layout inside one long `if/else` chain, so
//! the priority between overlapping markers lived in control flow and was hard
//! to inspect or test. The probes live in [`DetectionProbe`], the priority and
//! selection criteria live in [`DETECTION_RULES`], and `plan_import` only asks
//! [`detect_source`] for the first matching rule. The selected rule and any
//! lower-priority markers present in the same package are recorded as
//! compatibility evidence, which makes multi-marker packages explainable.

use super::*;

type Manifest = Map<String, Value>;
type RuleSelect = for<'a> fn(&'a DetectionProbe) -> Option<Option<&'a Manifest>>;

/// One source-layout rule. Order in [`DETECTION_RULES`] is priority: the first
/// rule whose selector matches owns the package, preserving the importer's
/// historical precedence while making it declarative and testable.
pub(super) struct DetectionRule {
    /// Stable id shown in compatibility diagnostics and used by tests.
    pub(super) id: &'static str,
    pub(super) kind: SourceKind,
    /// Human-readable probe criterion shown to the operator.
    pub(super) criterion: &'static str,
    select: RuleSelect,
}

impl DetectionRule {
    fn matches(&self, probe: &DetectionProbe) -> bool {
        (self.select)(probe).is_some()
    }
}

pub(super) const DETECTION_RULES: &[DetectionRule] = &[
    DetectionRule {
        id: "qwen-extension",
        kind: SourceKind::QwenCode,
        criterion: "qwen-extension.json is a JSON object",
        select: select_qwen,
    },
    DetectionRule {
        id: "gemini-extension",
        kind: SourceKind::GeminiCli,
        criterion: "gemini-extension.json is a JSON object",
        select: select_gemini,
    },
    DetectionRule {
        id: "kimi-extension",
        kind: SourceKind::KimiCode,
        criterion: "kimi.plugin.json or .kimi-plugin/plugin.json is a JSON object",
        select: select_kimi,
    },
    DetectionRule {
        id: "claude-plugin",
        kind: SourceKind::ClaudeCode,
        criterion: ".claude-plugin/plugin.json is a JSON object",
        select: select_claude_plugin,
    },
    DetectionRule {
        id: "cursor-plugin",
        kind: SourceKind::Cursor,
        criterion: ".cursor-plugin/plugin.json is a JSON object",
        select: select_cursor_plugin,
    },
    DetectionRule {
        id: "dsh-bundle",
        kind: SourceKind::Dsh,
        criterion: "package.json declares dsh.bundle, dsh.client or dsh.server",
        select: select_dsh_bundle,
    },
    DetectionRule {
        id: "agent-plugin",
        kind: SourceKind::AgentPlugins,
        criterion: "root plugin.json is a JSON object without native runtime/entry fields",
        select: select_root_plugin,
    },
    DetectionRule {
        id: "codex-plugin",
        kind: SourceKind::Codex,
        criterion: ".codex-plugin/plugin.json is a JSON object",
        select: select_codex_plugin,
    },
    DetectionRule {
        id: "copilot-plugin",
        kind: SourceKind::Copilot,
        criterion: ".github/plugin/plugin.json is a JSON object",
        select: select_copilot_plugin,
    },
    DetectionRule {
        id: "opencode-config",
        kind: SourceKind::OpenCode,
        criterion: "opencode.json(c) or .opencode/opencode.json(c) is a JSON object",
        select: select_opencode_config,
    },
    DetectionRule {
        id: "cline-package",
        kind: SourceKind::Cline,
        criterion: "package.json declares cline or .cline/.clinerules exists",
        select: select_cline_package,
    },
    DetectionRule {
        id: "kiro-source",
        kind: SourceKind::Kiro,
        criterion: "Kiro source manifest was found",
        select: select_kiro_source,
    },
    DetectionRule {
        id: "goose-source",
        kind: SourceKind::Goose,
        criterion: "Goose recipe or document was found",
        select: select_goose_source,
    },
    DetectionRule {
        id: "openhands-source",
        kind: SourceKind::OpenHands,
        criterion: "OpenHands microagents or skills were found",
        select: select_openhands_source,
    },
    DetectionRule {
        id: "kiro-agent",
        kind: SourceKind::Kiro,
        criterion: "Kiro agent document was found",
        select: select_kiro_agent,
    },
    DetectionRule {
        id: "vscode-extension",
        kind: SourceKind::Vscode,
        criterion: "package.json is a VS Code AI extension",
        select: select_vscode_extension,
    },
    DetectionRule {
        id: "windsurf-autodiscovery",
        kind: SourceKind::Windsurf,
        criterion: ".windsurf, .devin or .windsurfrules markers were found",
        select: select_windsurf_autodiscovery,
    },
    DetectionRule {
        id: "continue-autodiscovery",
        kind: SourceKind::Continue,
        criterion: ".continue config, rules, prompts, skills or mcpServers were found",
        select: select_continue_autodiscovery,
    },
    DetectionRule {
        id: "roo-autodiscovery",
        kind: SourceKind::RooCode,
        criterion: ".roo, .roomodes or .roorules markers were found",
        select: select_roo_autodiscovery,
    },
    DetectionRule {
        id: "copilot-autodiscovery",
        kind: SourceKind::Copilot,
        criterion:
            ".github prompts/agents/instructions/skills or Copilot instruction files were found",
        select: select_copilot_autodiscovery,
    },
    DetectionRule {
        id: "opencode-autodiscovery",
        kind: SourceKind::OpenCode,
        criterion: ".opencode commands, agents, skills or plugins were found",
        select: select_opencode_autodiscovery,
    },
    DetectionRule {
        id: "claude-autodiscovery",
        kind: SourceKind::ClaudeCode,
        criterion: "commands, agents, skills, hooks or MCP markers were found",
        select: select_claude_autodiscovery,
    },
    DetectionRule {
        id: "jetbrains-plugin",
        kind: SourceKind::JetBrains,
        criterion: "META-INF/plugin.xml was found",
        select: select_jetbrains_plugin,
    },
    DetectionRule {
        id: "dify-app",
        kind: SourceKind::Dify,
        criterion: "Dify app or workflow YAML was found",
        select: select_dify_app,
    },
    DetectionRule {
        id: "coze-app",
        kind: SourceKind::Coze,
        criterion: "Coze bot or workflow JSON was found",
        select: select_coze_app,
    },
    DetectionRule {
        id: "generic-agent",
        kind: SourceKind::GenericAgent,
        criterion: "generic agent manifest markers were found",
        select: select_generic_agent,
    },
];

pub(super) struct DetectionProbe {
    pub(super) package_json: Option<Value>,
    pub(super) kiro_agent_document: Option<(PathBuf, Value)>,
    pub(super) goose_document: Option<(PathBuf, Value)>,
    pub(super) dify_document: Option<(PathBuf, Value)>,
    pub(super) coze_document: Option<(PathBuf, Value)>,
    pub(super) jetbrains_xml: Option<(PathBuf, String)>,
    qwen: Option<Manifest>,
    gemini: Option<Manifest>,
    kimi: Option<Manifest>,
    claude: Option<Manifest>,
    cursor: Option<Manifest>,
    codex: Option<Manifest>,
    copilot: Option<Manifest>,
    root_plugin: Option<Manifest>,
    package: Option<Manifest>,
    opencode: Option<Manifest>,
    vscode: Option<Manifest>,
    kiro_owned: Option<Manifest>,
    goose_owned: Option<Manifest>,
    openhands_owned: Option<Manifest>,
    kiro_agent_owned: Option<Manifest>,
    jetbrains_owned: Option<Manifest>,
    dify_owned: Option<Manifest>,
    coze_owned: Option<Manifest>,
    generic_owned: Option<Manifest>,
    dsh_bundle: bool,
    cline_package: bool,
    windsurf_auto: bool,
    continue_auto: bool,
    roo_auto: bool,
    copilot_auto: bool,
    opencode_auto: bool,
    claude_auto: bool,
}

impl DetectionProbe {
    /// Read the package once and precompute every probe the rule table needs.
    /// The original root manifest is handed in because `plan_import` already
    /// read it to check for a native plugin before calling the table.
    pub(super) fn scan(source: &Path, root_manifest: Option<Value>) -> Result<Self, String> {
        let root_plugin = root_manifest.as_ref().and_then(Value::as_object).cloned();
        let gemini_manifest = read_json_file(&source.join("gemini-extension.json"))?;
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
        let opencode = opencode_config
            .as_ref()
            .and_then(Value::as_object)
            .map(|map| {
                let mut merged = package_map.cloned().unwrap_or_default();
                for (key, value) in map {
                    merged.insert(key.clone(), value.clone());
                }
                merged
            });
        let vscode = package_map
            .filter(|map| is_vscode_ai_extension(map))
            .cloned();
        let package = package_map.cloned();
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
        let qwen = qwen_manifest.as_ref().and_then(Value::as_object).cloned();
        let kimi = kimi_manifest.as_ref().and_then(Value::as_object).cloned();
        let kiro_agent_owned = kiro_agent_document
            .as_ref()
            .map(|(_, document)| kiro_agent_manifest(document));
        Ok(Self {
            package_json,
            kiro_agent_document,
            goose_document,
            dify_document,
            coze_document,
            jetbrains_xml,
            qwen,
            gemini: gemini_manifest.as_ref().and_then(Value::as_object).cloned(),
            kimi,
            claude: claude_manifest.as_ref().and_then(Value::as_object).cloned(),
            cursor: cursor_manifest.as_ref().and_then(Value::as_object).cloned(),
            codex: codex_manifest.as_ref().and_then(Value::as_object).cloned(),
            copilot: copilot_manifest
                .as_ref()
                .and_then(Value::as_object)
                .cloned(),
            root_plugin,
            package,
            opencode,
            vscode,
            kiro_owned,
            goose_owned,
            openhands_owned,
            kiro_agent_owned,
            jetbrains_owned,
            dify_owned,
            coze_owned,
            generic_owned,
            dsh_bundle,
            cline_package,
            windsurf_auto: looks_like_windsurf_autodiscovery(source),
            continue_auto: looks_like_continue_autodiscovery(source),
            roo_auto: looks_like_roo_autodiscovery(source),
            copilot_auto: looks_like_copilot_autodiscovery(source),
            opencode_auto: looks_like_opencode_autodiscovery(source),
            claude_auto: looks_like_claude_autodiscovery(source),
        })
    }
}

pub(super) struct DetectedSource<'a> {
    pub(super) kind: SourceKind,
    pub(super) manifest: Option<&'a Manifest>,
    pub(super) rule: &'static DetectionRule,
}

/// First matching rule in table priority order.
pub(super) fn detect_source(probe: &DetectionProbe) -> Option<DetectedSource<'_>> {
    DETECTION_RULES.iter().find_map(|rule| {
        (rule.select)(probe).map(|manifest| DetectedSource {
            kind: rule.kind,
            manifest,
            rule,
        })
    })
}

/// Rules that also match the same package, in priority order, including the
/// selected one. Used for multi-marker diagnostics.
pub(super) fn matching_rules(probe: &DetectionProbe) -> Vec<&'static DetectionRule> {
    DETECTION_RULES
        .iter()
        .filter(|rule| rule.matches(probe))
        .collect()
}

fn select_qwen(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.qwen.as_ref().map(Some)
}

fn select_gemini(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.gemini.as_ref().map(Some)
}

fn select_kimi(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.kimi.as_ref().map(Some)
}

fn select_claude_plugin(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.claude.as_ref().map(Some)
}

fn select_cursor_plugin(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.cursor.as_ref().map(Some)
}

fn select_dsh_bundle(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.dsh_bundle.then_some(probe.package.as_ref())
}

fn select_root_plugin(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.root_plugin.as_ref().map(Some)
}

fn select_codex_plugin(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.codex.as_ref().map(Some)
}

fn select_copilot_plugin(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.copilot.as_ref().map(Some)
}

fn select_opencode_config(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.opencode.as_ref().map(Some)
}

fn select_cline_package(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.cline_package.then_some(probe.package.as_ref())
}

fn select_kiro_source(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.kiro_owned.as_ref().map(Some)
}

fn select_goose_source(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.goose_owned.as_ref().map(Some)
}

fn select_openhands_source(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.openhands_owned.as_ref().map(Some)
}

fn select_kiro_agent(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.kiro_agent_owned.as_ref().map(Some)
}

fn select_vscode_extension(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.vscode.as_ref().map(Some)
}

fn select_windsurf_autodiscovery(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.windsurf_auto.then_some(probe.package.as_ref())
}

fn select_continue_autodiscovery(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.continue_auto.then_some(probe.package.as_ref())
}

fn select_roo_autodiscovery(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.roo_auto.then_some(probe.package.as_ref())
}

fn select_copilot_autodiscovery(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.copilot_auto.then_some(probe.package.as_ref())
}

fn select_opencode_autodiscovery(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.opencode_auto.then_some(probe.package.as_ref())
}

fn select_claude_autodiscovery(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.claude_auto.then_some(probe.package.as_ref())
}

fn select_jetbrains_plugin(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.jetbrains_owned.as_ref().map(Some)
}

fn select_dify_app(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.dify_owned.as_ref().map(Some)
}

fn select_coze_app(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.coze_owned.as_ref().map(Some)
}

fn select_generic_agent(probe: &DetectionProbe) -> Option<Option<&Manifest>> {
    probe.generic_owned.as_ref().map(Some)
}
