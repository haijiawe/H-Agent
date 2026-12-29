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
        trust_native_ui: false,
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
    let raw_manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(target.join("plugin.json")).expect("manifest bytes"))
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
    let command_skill = fs::read_to_string(skills_root.join("review-kit-cmd-fix").join("SKILL.md"))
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
    let command_skill = fs::read_to_string(root.join("data/skills/gem-demo-cmd-hello/SKILL.md"))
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
    assert_eq!(report.compatibility.level, "subset");
    assert_eq!(report.compatibility.version_source, "manifest:package.json");
    assert_eq!(report.compatibility.partial, report.partial);
    assert!(
        report
            .compatibility
            .evidence
            .iter()
            .any(|item| item == "layout:dsh")
            && report
                .compatibility
                .evidence
                .iter()
                .any(|item| item == "dsh:bundle")
            && report
                .compatibility
                .evidence
                .iter()
                .any(|item| item.starts_with("assets:skills")),
        "dsh evidence: {:?}",
        report.compatibility.evidence
    );
    assert!(
        report
            .compatibility
            .gaps
            .iter()
            .any(|gap| gap.contains("unknown Cordis services")),
        "dsh gaps: {:?}",
        report.compatibility.gaps
    );
    assert!(
        report
            .compatibility
            .gaps
            .iter()
            .any(|gap| gap.contains("mixed bundle")),
        "a DSH runtime + skills/commands package is mixed: {:?}",
        report.compatibility.gaps
    );
    assert_eq!(
        report.skills,
        vec!["acme-dsh-notes-notes", "acme-dsh-notes-cmd-summarize"]
    );
    let copied_skill = fs::read_to_string(root.join("data/skills/acme-dsh-notes-notes/SKILL.md"))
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
    assert_eq!(report.compatibility.level, "subset");
    assert!(
        report
            .compatibility
            .gaps
            .iter()
            .any(|gap| gap.contains("unknown Cordis services")),
        "runtime-only DSH still declares the subset boundary: {:?}",
        report.compatibility.gaps
    );
    assert!(
        !report
            .compatibility
            .gaps
            .iter()
            .any(|gap| gap.contains("mixed bundle")),
        "runtime-only package is not mixed: {:?}",
        report.compatibility.gaps
    );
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
fn dry_run_is_strictly_read_only_and_refuses_sources_that_need_unpacking() {
    let root = scratch("dry-readonly");
    let source = root.join("export.json");
    write(&source, r#"{"name":"x","version":"1.0.0"}"#);
    let mut opts = options(&source, &root);
    opts.dry_run = true;
    let err = import_plugin(&opts).expect_err("a file source cannot be previewed read-only");
    assert!(err.contains("dry run is read-only"), "{err}");
    assert!(
        !root.join("data").exists(),
        "dry run must not create the data dir just to stage an export file"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn uninstall_note_names_retained_assets_and_alias_reinstall_leaves_them_alone() {
    let root = scratch("retained-assets");
    let source = root.join("source");
    write(
        &source.join("plugin.json"),
        r#"{"name":"keep-kit","version":"1.0.0","description":"Keeps assets"}"#,
    );
    write(
        &source.join("commands/hello.md"),
        "---\ndescription: Hello\n---\nBody.\n",
    );
    let report = import_plugin(&options(&source, &root)).expect("first import");
    let target = root.join("plugins/keep-kit");
    let skill = root.join("data/skills/keep-kit-cmd-hello/SKILL.md");
    assert_eq!(report.skills, vec!["keep-kit-cmd-hello"]);
    assert!(skill.is_file());

    let note = retained_assets_note(&target).expect("import marker names external assets");
    assert!(note.contains("keep-kit-cmd-hello"), "{note}");
    assert!(note.contains("--as"), "{note}");

    // Simulating the contract-preserving uninstall: only the package directory
    // goes away; the skill and its content stay.
    fs::remove_dir_all(&target).expect("remove plugin directory");
    assert!(skill.is_file());
    let err = import_plugin(&options(&source, &root))
        .expect_err("same-name reinstall must not silently claim the retained skill");
    assert!(err.contains("not installed by an earlier import"), "{err}");

    // A same-name alias install is the documented way to coexist.
    let mut alias = options(&source, &root);
    alias.name_override = "keep-kit-alt".to_string();
    let alt = import_plugin(&alias).expect("alias install");
    assert_eq!(alt.name, "keep-kit-alt");
    assert!(alt
        .skills
        .iter()
        .all(|name| name.starts_with("keep-kit-alt")));
    assert!(
        fs::read_to_string(&skill)
            .expect("retained skill")
            .contains("description: Hello"),
        "the retained skill must not be overwritten or deleted"
    );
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
    let refused = import_plugin(&options(&source, &root))
        .expect_err("a DSH client becomes native UI and needs explicit confirmation");
    assert!(refused.contains("trust-native-ui"), "{refused}");
    assert!(!root.join("plugins/acme-dsh-ui").exists());
    let mut trusted = options(&source, &root);
    trusted.trust_native_ui = true;
    let report = import_plugin(&trusted).expect("client import");
    assert!(report.native_ui);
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
    let adapter =
        fs::read_to_string(target.join("client/h-agent-dsh-client.js")).expect("client adapter");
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
    let mut esm = options(&source, &root);
    esm.trust_native_ui = true;
    let report = import_plugin(&esm).expect("esm client import");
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

#[test]
fn npm_manifest_decodes_sha512_and_sha256_sri_digests() {
    let tarball = b"tarball bytes for digest test";
    let sha512 = ring::digest::digest(&ring::digest::SHA512, tarball);
    let sha256 = ring::digest::digest(&ring::digest::SHA256, tarball);
    let integrity = format!(
        "sha256-{} sha512-{}",
        h_agent_core::codec::base64_encode_padded(sha256.as_ref()),
        h_agent_core::codec::base64_encode_padded(sha512.as_ref())
    );
    let manifest = serde_json::json!({
        "dist-tags": { "latest": "1.2.3" },
        "versions": {
            "1.2.3": {
                "dist": {
                    "tarball": "https://registry.example/demo-pkg-1.2.3.tgz",
                    "integrity": integrity
                }
            }
        }
    });
    let (version, url, digests) =
        parse_npm_manifest(manifest.to_string().as_bytes(), "latest").expect("manifest");
    assert_eq!(version, "1.2.3");
    assert_eq!(url, "https://registry.example/demo-pkg-1.2.3.tgz");
    assert_eq!(
        digests.sha512.as_deref(),
        Some(hex_encode(sha512.as_ref()).as_str())
    );
    assert_eq!(
        digests.sha256.as_deref(),
        Some(hex_encode(sha256.as_ref()).as_str())
    );
    assert_eq!(sha512_hex(tarball), hex_encode(sha512.as_ref()));
    assert!(digests.shasum.is_none());
    assert!(!digests.is_empty());
}

#[test]
fn npm_manifest_without_any_supported_digest_is_visibly_empty() {
    let manifest = serde_json::json!({
        "dist-tags": { "latest": "1.0.0" },
        "versions": {
            "1.0.0": {
                "dist": {
                    "tarball": "https://registry.example/demo-pkg-1.0.0.tgz",
                    "integrity": "blake3-AAAA"
                }
            }
        }
    });
    let (_, _, digests) = parse_npm_manifest(manifest.to_string().as_bytes(), "latest")
        .expect("manifest with unsupported digest still parses");
    assert!(digests.is_empty());
}

#[test]
fn compatibility_report_explains_native_and_declarative_packages() {
    let root = scratch("compat-native");
    let source = root.join("source");
    write(
        &source.join("plugin.json"),
        r#"{
              "name": "native-v1",
              "version": "1.4.0",
              "description": "native v1 package",
              "runtime": "node",
              "entry": "index.js"
            }"#,
    );
    write(&source.join("index.js"), "// native v1 entry\n");
    let report = import_plugin(&options(&source, &root)).expect("native import");
    assert_eq!(report.compatibility.level, "native");
    assert_eq!(report.compatibility.version_source, "manifest:plugin.json");
    assert!(!report.compatibility.partial);
    assert!(report.compatibility.gaps.is_empty());
    assert!(report
        .compatibility
        .evidence
        .iter()
        .any(|item| item == "native:v1 runtime manifest"));
    let _ = fs::remove_dir_all(&root);

    let root = scratch("compat-declarative");
    let source = root.join("source");
    write(
        &source.join(".claude-plugin/plugin.json"),
        r#"{"name":"review-kit","version":"2.1.0","description":"declarative kit"}"#,
    );
    write(
        &source.join("skills/review/SKILL.md"),
        "---\nname: review\ndescription: Review code\n---\n\nReview the diff.\n",
    );
    let report = import_plugin(&options(&source, &root)).expect("declarative import");
    assert_eq!(report.compatibility.level, "declarative");
    assert_eq!(
        report.compatibility.version_source,
        "manifest:.claude-plugin/plugin.json"
    );
    assert!(!report.compatibility.partial);
    assert!(report.compatibility.gaps.is_empty());
    assert!(report
        .compatibility
        .evidence
        .iter()
        .any(|item| item == "layout:claude-code"));
    assert!(report
        .compatibility
        .evidence
        .iter()
        .any(|item| item == "assets:skills(1)"));
    let _ = fs::remove_dir_all(&root);
}

fn detection_outcome(
    label: &str,
    files: &[(&str, &str)],
) -> (SourceKind, &'static str, Vec<String>) {
    use super::detect::{detect_source, matching_rules, DetectionProbe};

    let root = scratch(label);
    let source = root.join("source");
    for (relative, content) in files {
        write(&source.join(relative), content);
    }
    let root_manifest = read_json_file(&source.join("plugin.json")).expect("root manifest");
    let probe = DetectionProbe::scan(&source, root_manifest).expect("scan detection probe");
    let detected = detect_source(&probe).expect("fixture must match a source layout");
    let outcome = (
        detected.kind,
        detected.rule.id,
        matching_rules(&probe)
            .into_iter()
            .map(|rule| rule.id.to_string())
            .collect(),
    );
    let _ = fs::remove_dir_all(&root);
    outcome
}

#[test]
fn detection_rule_table_preserves_priority_for_multi_marker_packages() {
    let qwen = ("qwen-extension.json", r#"{"name":"qwen"}"#);
    let gemini = ("gemini-extension.json", r#"{"name":"gemini"}"#);
    let kimi = ("kimi.plugin.json", r#"{"name":"kimi"}"#);
    let claude = (".claude-plugin/plugin.json", r#"{"name":"claude"}"#);
    let cursor = (".cursor-plugin/plugin.json", r#"{"name":"cursor"}"#);
    let root_plugin = ("plugin.json", r#"{"name":"portable"}"#);
    let codex = (".codex-plugin/plugin.json", r#"{"name":"codex"}"#);
    let copilot = (".github/plugin/plugin.json", r#"{"name":"copilot"}"#);
    let opencode = ("opencode.json", r#"{"name":"opencode"}"#);
    let cline = (".clinerules", "always review diff\n");

    let (kind, rule, matched) = detection_outcome(
        "detect-qwen-priority",
        &[
            qwen,
            gemini,
            kimi,
            claude,
            cursor,
            root_plugin,
            codex,
            copilot,
            opencode,
            cline,
        ],
    );
    assert_eq!(kind, SourceKind::QwenCode);
    assert_eq!(rule, "qwen-extension");
    for id in [
        "qwen-extension",
        "gemini-extension",
        "kimi-extension",
        "claude-plugin",
        "cursor-plugin",
        "agent-plugin",
        "codex-plugin",
        "copilot-plugin",
        "opencode-config",
        "cline-package",
    ] {
        assert!(
            matched.iter().any(|item| item == id),
            "missing {id}: {matched:?}"
        );
    }

    let (kind, rule, _) = detection_outcome(
        "detect-gemini-priority",
        &[
            gemini,
            kimi,
            claude,
            cursor,
            root_plugin,
            codex,
            copilot,
            opencode,
            cline,
        ],
    );
    assert_eq!((kind, rule), (SourceKind::GeminiCli, "gemini-extension"));

    let (kind, rule, _) = detection_outcome(
        "detect-kimi-priority",
        &[
            kimi,
            claude,
            cursor,
            root_plugin,
            codex,
            copilot,
            opencode,
            cline,
        ],
    );
    assert_eq!((kind, rule), (SourceKind::KimiCode, "kimi-extension"));

    let (kind, rule, _) = detection_outcome(
        "detect-claude-priority",
        &[claude, cursor, root_plugin, codex, copilot, opencode, cline],
    );
    assert_eq!((kind, rule), (SourceKind::ClaudeCode, "claude-plugin"));

    let (kind, rule, _) = detection_outcome(
        "detect-cursor-priority",
        &[cursor, root_plugin, codex, copilot, opencode, cline],
    );
    assert_eq!((kind, rule), (SourceKind::Cursor, "cursor-plugin"));

    let (kind, rule, _) = detection_outcome(
        "detect-dsh-priority",
        &[
            (
                "package.json",
                r#"{"name":"bundle","dsh":{"bundle":{"ignored":true}}}"#,
            ),
            root_plugin,
            codex,
            copilot,
            opencode,
            cline,
        ],
    );
    assert_eq!((kind, rule), (SourceKind::Dsh, "dsh-bundle"));

    let (kind, rule, _) = detection_outcome(
        "detect-agent-plugin-priority",
        &[root_plugin, codex, copilot, opencode, cline],
    );
    assert_eq!((kind, rule), (SourceKind::AgentPlugins, "agent-plugin"));

    let (kind, rule, _) =
        detection_outcome("detect-codex-priority", &[codex, copilot, opencode, cline]);
    assert_eq!((kind, rule), (SourceKind::Codex, "codex-plugin"));

    let (kind, rule, _) = detection_outcome(
        "detect-copilot-plugin-priority",
        &[copilot, opencode, cline],
    );
    assert_eq!((kind, rule), (SourceKind::Copilot, "copilot-plugin"));

    let (kind, rule, _) = detection_outcome("detect-opencode-priority", &[opencode, cline]);
    assert_eq!((kind, rule), (SourceKind::OpenCode, "opencode-config"));

    let (kind, rule, _) = detection_outcome(
        "detect-cline-priority",
        &[cline, (".kiro/steering/review.md", "review rules\n")],
    );
    assert_eq!((kind, rule), (SourceKind::Cline, "cline-package"));
}

#[test]
fn detection_rule_table_keeps_autodiscovery_and_document_precedence() {
    let windsurf = (".windsurfrules", "Use small diffs\n");
    let continue_cfg = (".continue/config.yaml", "name: demo\n");
    let roo = (".roomodes", "{}\n");
    let copilot = (".github/copilot-instructions.md", "Review carefully\n");
    let opencode = (".opencode/commands/review.md", "Review $ARGUMENTS\n");
    let claude = ("commands/review.md", "Review $ARGUMENTS\n");

    let (kind, rule, matched) = detection_outcome(
        "detect-autodiscovery-order",
        &[windsurf, continue_cfg, roo, copilot, opencode, claude],
    );
    assert_eq!(
        (kind, rule),
        (SourceKind::Windsurf, "windsurf-autodiscovery")
    );
    for id in [
        "windsurf-autodiscovery",
        "continue-autodiscovery",
        "roo-autodiscovery",
        "copilot-autodiscovery",
        "opencode-autodiscovery",
        "claude-autodiscovery",
    ] {
        assert!(
            matched.iter().any(|item| item == id),
            "missing {id}: {matched:?}"
        );
    }

    let (kind, rule, _) = detection_outcome(
        "detect-continue-order",
        &[continue_cfg, roo, copilot, opencode, claude],
    );
    assert_eq!(
        (kind, rule),
        (SourceKind::Continue, "continue-autodiscovery")
    );

    let (kind, rule, _) = detection_outcome("detect-roo-order", &[roo, copilot, opencode, claude]);
    assert_eq!((kind, rule), (SourceKind::RooCode, "roo-autodiscovery"));

    let (kind, rule, _) =
        detection_outcome("detect-copilot-auto-order", &[copilot, opencode, claude]);
    assert_eq!((kind, rule), (SourceKind::Copilot, "copilot-autodiscovery"));

    let (kind, rule, _) = detection_outcome("detect-opencode-auto-order", &[opencode, claude]);
    assert_eq!(
        (kind, rule),
        (SourceKind::OpenCode, "opencode-autodiscovery")
    );

    let (kind, rule, _) = detection_outcome("detect-claude-auto-order", &[claude]);
    assert_eq!(
        (kind, rule),
        (SourceKind::ClaudeCode, "claude-autodiscovery")
    );

    let vscode = (
        "package.json",
        r#"{"name":"vscode-demo","contributes":{"languageModelTools":[{"name":"demo"}]}}"#,
    );
    let (kind, rule, _) = detection_outcome("detect-vscode-before-windsurf", &[vscode, windsurf]);
    assert_eq!((kind, rule), (SourceKind::Vscode, "vscode-extension"));

    let (kind, rule, _) = detection_outcome(
        "detect-kiro-before-windsurf",
        &[(".kiro/steering/review.md", "review rules\n"), windsurf],
    );
    assert_eq!((kind, rule), (SourceKind::Kiro, "kiro-source"));

    let (kind, rule, _) = detection_outcome(
        "detect-goose-before-windsurf",
        &[(".goosehints", "Use the repo style\n"), windsurf],
    );
    assert_eq!((kind, rule), (SourceKind::Goose, "goose-source"));

    let (kind, rule, _) = detection_outcome(
        "detect-openhands-before-windsurf",
        &[(".microagents/review.md", "Review diffs\n"), windsurf],
    );
    assert_eq!((kind, rule), (SourceKind::OpenHands, "openhands-source"));

    let (kind, rule, _) = detection_outcome(
        "detect-dify-before-coze-and-generic",
        &[
            ("app.yaml", "kind: app\nname: demo\n"),
            ("bot.json", r#"{"bot_id":"demo"}"#),
            ("AGENTS.md", "Follow conventions\n"),
        ],
    );
    assert_eq!((kind, rule), (SourceKind::Dify, "dify-app"));
}

#[test]
fn compatibility_report_records_detected_rule_and_lower_priority_matches() {
    let root = scratch("compat-multi-marker");
    let source = root.join("source");
    write(
        &source.join("qwen-extension.json"),
        r#"{
              "name": "combo",
              "version": "1.2.3",
              "channels": [{"name": "preview"}]
            }"#,
    );
    write(
        &source.join("gemini-extension.json"),
        r#"{"name":"combo","version":"0.1.0"}"#,
    );
    write(
        &source.join(".claude-plugin/plugin.json"),
        r#"{"name":"combo","version":"0.2.0"}"#,
    );
    write(
        &source.join("skills/review/SKILL.md"),
        "---\nname: review\ndescription: Review code\n---\n\nReview the diff.\n",
    );

    let mut preview = options(&source, &root);
    preview.dry_run = true;
    let report = import_plugin(&preview).expect("multi-marker dry-run plan");
    assert_eq!(report.source, "qwen-code");
    assert_eq!(report.name, "combo");
    assert_eq!(report.version, "1.2.3");
    assert_eq!(report.skills, vec!["combo-review"]);
    assert!(
        report.partial,
        "Qwen channels are a documented partial import"
    );
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains("channels are not migrated")),
        "Qwen adaptation diagnostics must stay visible: {:?}",
        report.warnings
    );
    let compatibility = &report.compatibility;
    assert!(compatibility
        .evidence
        .iter()
        .any(|item| item.starts_with("rule:qwen-extension (")));
    let also = compatibility
        .evidence
        .iter()
        .find(|item| item.starts_with("rule:also-matches("))
        .expect("lower-priority matches should be recorded");
    assert!(also.contains("gemini-extension"), "{also}");
    assert!(also.contains("claude-plugin"), "{also}");
    assert!(
        !also.contains("qwen-extension"),
        "selected rule is not repeated in also-matches: {also}"
    );
    assert!(compatibility
        .gaps
        .iter()
        .any(|gap| gap.contains("channels are not migrated")));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn interrupted_commit_is_recovered_without_losing_unrelated_config_updates() {
    let root = scratch("txn-recover");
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
    import_plugin(&opts).expect("v1 import");
    let target = root.join("plugins/tool");
    let skill_dir = root.join("data/skills/tool-cmd-hello");
    assert!(
        !transaction_path(&opts.data_dir).exists(),
        "a successful import must remove its transaction journal"
    );
    let old_plugin_fp = fingerprint_path(&target).unwrap();
    let old_skill_fp = fingerprint_path(&skill_dir).unwrap();
    let config_before = read_json(&opts.config_path);
    let old_server = config_before["mcp"]["servers"][0].clone();
    let mut new_server = old_server.clone();
    new_server["url"] = json!("https://two.example/mcp");
    let mut other_server = old_server.clone();
    other_server["name"] = json!("other");
    other_server["url"] = json!("https://other.example/mcp");

    let stamp = "test-crash";
    let plugin_staged = tmp_asset_path(&root.join("plugins"), "tool", stamp, false);
    write(
        &plugin_staged.join("plugin.json"),
        r#"{"name":"tool","version":"2.0.0","description":"Tool","runtime":"node","entry":"index.mjs","permissions":[]}"#,
    );
    let new_plugin_fp = fingerprint_path(&plugin_staged).unwrap();
    let plugin_backup = tmp_asset_path(&root.join("plugins"), "tool", stamp, true);
    let skill_staged = tmp_asset_path(&root.join("data/skills"), "tool-cmd-hello", stamp, false);
    write(
        &skill_staged.join("SKILL.md"),
        "---\nname: tool-cmd-hello\ndescription: Hello v2\n---\nBody v2.\n",
    );
    let new_skill_fp = fingerprint_path(&skill_staged).unwrap();
    let skill_backup = tmp_asset_path(&root.join("data/skills"), "tool-cmd-hello", stamp, true);

    // Simulate a crash partway through commit: plugin fully replaced, skill
    // old moved aside while its staged copy is still waiting, and config already
    // contains the new server plus an unrelated server a user added.
    move_path(&target, &plugin_backup).expect("move old plugin");
    move_path(&plugin_staged, &target).expect("install staged plugin");
    move_path(&skill_dir, &skill_backup).expect("move old skill");
    let config_after = json!({"mcp": {"servers": [new_server.clone(), other_server.clone()]}});
    write(
        &opts.config_path,
        &serde_json::to_string_pretty(&config_after).expect("config json"),
    );

    let entries = vec![
        TransactionEntry::new(
            AssetKind::Dir,
            target.clone(),
            Some(plugin_staged.clone()),
            plugin_backup.clone(),
            old_plugin_fp,
            new_plugin_fp,
        ),
        TransactionEntry::new(
            AssetKind::Dir,
            skill_dir.clone(),
            Some(skill_staged.clone()),
            skill_backup.clone(),
            old_skill_fp,
            new_skill_fp,
        ),
    ];
    let config = TransactionConfig {
        path: absolute_path(&opts.config_path),
        servers: vec![McpChange {
            name: "tool-srv".to_string(),
            before: vec![old_server],
            before_index: Some(0),
            after: vec![new_server],
        }],
    };
    let transaction =
        ImportTransaction::prepared(stamp.to_string(), "tool".to_string(), entries, Some(config));
    write_transaction(&opts.data_dir, &transaction).expect("write prepared journal");

    recover_pending_import(&opts.data_dir).expect("recover prepared transaction");
    assert!(fs::read_to_string(target.join(MARKER))
        .expect("restored marker")
        .contains("1.0.0"));
    assert!(!plugin_backup.exists());
    assert!(!plugin_staged.exists());
    assert!(fs::read_to_string(skill_dir.join("SKILL.md"))
        .expect("restored skill")
        .contains("Hello v1"));
    assert!(!skill_backup.exists());
    assert!(!skill_staged.exists());
    let recovered = read_json(&opts.config_path);
    let servers = recovered["mcp"]["servers"].as_array().expect("servers");
    assert_eq!(
        servers.len(),
        2,
        "unrelated user server preserved: {servers:?}"
    );
    assert_eq!(servers[0]["url"], "https://one.example/mcp");
    assert_eq!(servers[1]["name"], "other");
    assert_eq!(servers[1]["url"], "https://other.example/mcp");
    assert!(!transaction_path(&opts.data_dir).exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn recovery_preserves_user_changes_and_keeps_journal_for_operator() {
    let root = scratch("txn-conflict");
    let source = root.join("source");
    write(
        &source.join("plugin.json"),
        r#"{"name":"tool","version":"1.0.0","description":"Tool","mcpServers":{"srv":{"url":"https://one.example/mcp"}}}"#,
    );
    let opts = options(&source, &root);
    import_plugin(&opts).expect("v1 import");
    let target = root.join("plugins/tool");
    let old_plugin_fp = fingerprint_path(&target).unwrap();
    let old_server = read_json(&opts.config_path)["mcp"]["servers"][0].clone();
    let mut new_server = old_server.clone();
    new_server["url"] = json!("https://two.example/mcp");

    let stamp = "test-conflict";
    let plugin_staged = tmp_asset_path(&root.join("plugins"), "tool", stamp, false);
    write(&plugin_staged.join("new.txt"), "new version\n");
    let new_plugin_fp = fingerprint_path(&plugin_staged).unwrap();
    let plugin_backup = tmp_asset_path(&root.join("plugins"), "tool", stamp, true);
    move_path(&target, &plugin_backup).expect("move old plugin");
    move_path(&plugin_staged, &target).expect("install staged plugin");
    write(&target.join("user.txt"), "user edit after crash\n");

    let mut user_server = old_server.clone();
    user_server["url"] = json!("https://user.example/mcp");
    write(
        &opts.config_path,
        &serde_json::to_string_pretty(&json!({"mcp": {"servers": [user_server.clone()]}}))
            .expect("config json"),
    );
    let entries = vec![TransactionEntry::new(
        AssetKind::Dir,
        target.clone(),
        Some(plugin_staged),
        plugin_backup.clone(),
        old_plugin_fp,
        new_plugin_fp,
    )];
    let config = TransactionConfig {
        path: absolute_path(&opts.config_path),
        servers: vec![McpChange {
            name: "tool-srv".to_string(),
            before: vec![old_server],
            before_index: Some(0),
            after: vec![new_server],
        }],
    };
    let transaction =
        ImportTransaction::prepared(stamp.to_string(), "tool".to_string(), entries, Some(config));
    write_transaction(&opts.data_dir, &transaction).expect("write prepared journal");

    let err = recover_pending_import(&opts.data_dir).expect_err("conflict must be reported");
    assert!(err.contains("preserved user-modified"), "{err}");
    assert!(err.contains("kept the newer value"), "{err}");
    assert!(
        target.join("user.txt").is_file(),
        "user edit at the target must not be deleted"
    );
    assert!(
        plugin_backup.exists(),
        "previous version stays available for manual recovery"
    );
    assert_eq!(
        read_json(&opts.config_path)["mcp"]["servers"][0]["url"],
        "https://user.example/mcp",
        "user config update must win over rollback"
    );
    assert!(
        transaction_path(&opts.data_dir).exists(),
        "journal stays until the operator resolves the conflict"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn recovery_resumes_idempotently_after_being_interrupted_mid_rollback() {
    let root = scratch("txn-resume");
    let source = root.join("source");
    write(
        &source.join("plugin.json"),
        r#"{"name":"tool","version":"1.0.0","description":"Tool"}"#,
    );
    write(
        &source.join("commands/hello.md"),
        "---\ndescription: Hello v1\n---\nBody v1.\n",
    );
    let opts = options(&source, &root);
    import_plugin(&opts).expect("v1 import");
    let target = root.join("plugins/tool");
    let skill_dir = root.join("data/skills/tool-cmd-hello");
    let old_plugin_fp = fingerprint_path(&target).unwrap();
    let old_skill_fp = fingerprint_path(&skill_dir).unwrap();

    let stamp = "test-resume";
    let plugin_staged = tmp_asset_path(&root.join("plugins"), "tool", stamp, false);
    write(&plugin_staged.join("new.txt"), "new version\n");
    let new_plugin_fp = fingerprint_path(&plugin_staged).unwrap();
    let plugin_backup = tmp_asset_path(&root.join("plugins"), "tool", stamp, true);
    move_path(&target, &plugin_backup).expect("move old plugin");
    move_path(&plugin_staged, &target).expect("install staged plugin");

    // This skill entry is already in its restored state (old at final, no
    // backup) except for a leftover staged directory; a previous recovery was
    // interrupted after restoring it.
    let skill_staged = tmp_asset_path(&root.join("data/skills"), "tool-cmd-hello", stamp, false);
    write(
        &skill_staged.join("SKILL.md"),
        "---\nname: tool-cmd-hello\n---\nNew.\n",
    );
    let new_skill_fp = fingerprint_path(&skill_staged).unwrap();
    let skill_backup = tmp_asset_path(&root.join("data/skills"), "tool-cmd-hello", stamp, true);
    let entries = vec![
        TransactionEntry::new(
            AssetKind::Dir,
            target.clone(),
            Some(plugin_staged),
            plugin_backup.clone(),
            old_plugin_fp.clone(),
            new_plugin_fp,
        ),
        TransactionEntry::new(
            AssetKind::Dir,
            skill_dir.clone(),
            Some(skill_staged.clone()),
            skill_backup,
            old_skill_fp.clone(),
            new_skill_fp,
        ),
    ];
    let transaction =
        ImportTransaction::prepared(stamp.to_string(), "tool".to_string(), entries, None);
    write_transaction(&opts.data_dir, &transaction).expect("write prepared journal");

    recover_pending_import(&opts.data_dir).expect("first recovery resumes");
    assert_eq!(fingerprint_path(&target).unwrap(), old_plugin_fp);
    assert_eq!(fingerprint_path(&skill_dir).unwrap(), old_skill_fp);
    assert!(!plugin_backup.exists());
    assert!(!skill_staged.exists());
    assert!(!transaction_path(&opts.data_dir).exists());
    recover_pending_import(&opts.data_dir).expect("second recovery is a no-op");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn lock_in_revalidation_rejects_concurrent_target_and_mcp_updates() {
    let root = scratch("revalidate");
    let target = root.join("asset");
    write(&target, "old\n");
    let old_fp = fingerprint_path(&target).unwrap();
    let entry = TransactionEntry::new(
        AssetKind::File,
        target.clone(),
        None,
        root.join("backup"),
        old_fp,
        None,
    );
    write(&target, "user edit while staging\n");
    let err = revalidate_targets(&[entry]).expect_err("changed target must abort commit");
    assert!(
        err.contains("changed while the import was staging"),
        "{err}"
    );
    assert!(fs::read_to_string(&target).unwrap().contains("user edit"));

    let old_server =
        json!({"name": "tool-srv", "transport": "http", "url": "https://one.example/mcp"});
    let other_server =
        json!({"name": "other", "transport": "http", "url": "https://other.example/mcp"});
    let names: BTreeSet<String> = ["tool-srv".to_string()].into_iter().collect();
    let planned: BTreeMap<String, Vec<Value>> =
        [("tool-srv".to_string(), vec![old_server.clone()])]
            .into_iter()
            .collect();
    let unrelated = json!({"mcp": {"servers": [old_server.clone(), other_server]}});
    revalidate_mcp_servers(&unrelated, &names, &planned, &opts_config(&root))
        .expect("unrelated concurrent MCP server must not block the import");
    let changed = json!({"mcp": {"servers": [{"name": "tool-srv", "transport": "http", "url": "https://concurrent.example/mcp"}]}});
    let err = revalidate_mcp_servers(&changed, &names, &planned, &opts_config(&root))
        .expect_err("changed MCP server must abort commit");
    assert!(
        err.contains("changed while the import was staging"),
        "{err}"
    );
    let _ = fs::remove_dir_all(&root);
}

fn opts_config(root: &Path) -> PathBuf {
    root.join("config.json")
}

#[test]
fn concurrent_same_name_imports_are_serialized_and_leave_one_consistent_install() {
    use std::sync::{Arc, Barrier};

    let root = scratch("concurrent");
    let source = root.join("source");
    write(
        &source.join("plugin.json"),
        r#"{"name":"tool","version":"1.0.0","description":"Tool","mcpServers":{"srv":{"url":"https://one.example/mcp"}}}"#,
    );
    write(
        &source.join("commands/hello.md"),
        "---\ndescription: Hello\n---\nBody.\n",
    );
    let barrier = Arc::new(Barrier::new(2));
    let handles: Vec<_> = (0..2)
        .map(|_| {
            let opts = options(&source, &root);
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                import_plugin(&opts)
            })
        })
        .collect();
    let results: Vec<_> = handles
        .into_iter()
        .map(|handle| handle.join().expect("import thread"))
        .collect();
    let successes = results.iter().filter(|result| result.is_ok()).count();
    assert_eq!(
        successes, 1,
        "the import lock must let exactly one same-name import install: {results:?}"
    );
    let failure = results
        .iter()
        .find_map(|result| result.as_ref().err())
        .expect("losing import error");
    assert!(
        failure.contains("--force") || failure.contains("already exists"),
        "{failure}"
    );
    let target = root.join("plugins/tool");
    assert!(read_json(&target.join(MARKER))["version"] == "1.0.0");
    assert!(root.join("data/skills/tool-cmd-hello/SKILL.md").is_file());
    let config = read_json(&root.join("config.json"));
    assert_eq!(
        config["mcp"]["servers"].as_array().map(Vec::len),
        Some(1),
        "config must contain one server: {config}"
    );
    assert!(
        !transaction_path(&root.join("data")).exists(),
        "successful import must leave no journal"
    );
    let leftovers: Vec<_> = ["plugins", "data/skills", "data/experts"]
        .into_iter()
        .filter_map(|dir| fs::read_dir(root.join(dir)).ok())
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".tmp") || name.contains("txn"))
        .collect();
    assert!(leftovers.is_empty(), "staging leftovers: {leftovers:?}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn native_ui_requires_explicit_high_trust_and_dry_run_reports_it() {
    let root = scratch("native-ui-trust");
    let source = root.join("source");
    write(
        &source.join("plugin.json"),
        r#"{
          "name":"native-ui-demo",
          "version":"1.0.0",
          "description":"Native UI plugin",
          "runtime":"node",
          "entry":"index.js",
          "contributes":{"client":{"entry":"index.js"}}
        }"#,
    );
    write(&source.join("index.js"), "// host entry\n");
    write(&source.join("client/index.js"), "export default {};\n");

    let mut preview = options(&source, &root);
    preview.dry_run = true;
    let report = import_plugin(&preview).expect("dry run");
    assert!(report.dry_run);
    assert!(
        report.native_ui,
        "dry run must report the native UI contribution"
    );
    assert!(!root.join("plugins/native-ui-demo").exists());

    let refused = import_plugin(&options(&source, &root))
        .expect_err("real import of a native UI must require explicit confirmation");
    assert!(refused.contains("trust-native-ui"), "{refused}");
    assert!(refused.contains("iframe sandbox"), "{refused}");
    assert!(
        !root.join("plugins/native-ui-demo").exists(),
        "refused import must write nothing"
    );

    let mut trusted = options(&source, &root);
    trusted.trust_native_ui = true;
    let installed = import_plugin(&trusted).expect("trusted import");
    assert!(installed.native_ui);
    assert!(root
        .join("plugins/native-ui-demo/client/index.js")
        .is_file());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn dry_run_previews_package_files_and_prompt_assets_without_writing() {
    let root = scratch("dry-run-preview");
    let source = root.join("source");
    write(
        &source.join(".cursor-plugin/plugin.json"),
        r#"{"name":"Rule Kit","version":"1.0.0","description":"Rule helper"}"#,
    );
    write(
        &source.join("rules/style.mdc"),
        "---\ndescription: Style rule\n---\n\nAlways use tabs.\n",
    );
    write(
        &source.join("skills/review/SKILL.md"),
        "---\nname: review\ndescription: Review code\n---\n\nReview carefully.\n",
    );
    write(
        &source.join("commands/fix.md"),
        "---\ndescription: Fix issues\n---\nFix $ARGUMENTS now.\n",
    );
    write(&source.join(".git/config"), "[core]\n");

    let mut preview = options(&source, &root);
    preview.dry_run = true;
    let report = import_plugin(&preview).expect("dry run");
    assert!(!root.join("plugins/rule-kit").exists());
    assert!(!report.files_truncated);
    assert_eq!(
        report.files,
        vec![
            ".cursor-plugin/plugin.json",
            "commands/fix.md",
            "rules/style.mdc",
            "skills/review/SKILL.md",
        ]
    );
    assert!(!report.prompts_truncated);
    let context = report
        .prompts
        .iter()
        .find(|prompt| prompt.kind == "context")
        .expect("context prompt preview");
    assert_eq!(context.source, "generated");
    assert!(
        context.text.contains("Always use tabs."),
        "{:?}",
        context.text
    );
    let skill = report
        .prompts
        .iter()
        .find(|prompt| prompt.kind == "skill")
        .expect("skill prompt preview");
    assert_eq!(skill.name, "rule-kit-review");
    assert!(skill.text.contains("Review carefully."), "{:?}", skill.text);
    assert!(report
        .prompts
        .iter()
        .any(|prompt| prompt.kind == "command" && prompt.text.contains("Fix $ARGUMENTS now.")));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn dry_run_marks_clipped_prompt_previews() {
    let root = scratch("dry-run-prompt-clip");
    let source = root.join("source");
    write(
        &source.join(".cursor-plugin/plugin.json"),
        r#"{"name":"Big Rule","version":"1.0.0","description":"Big rule helper"}"#,
    );
    let long_rule = "x".repeat(4500);
    write(
        &source.join("rules/big.mdc"),
        &format!("---\ndescription: Big rule\n---\n\n{long_rule}\n"),
    );

    let mut preview = options(&source, &root);
    preview.dry_run = true;
    let report = import_plugin(&preview).expect("dry run");
    assert!(report.prompts_truncated);
    let context = report
        .prompts
        .iter()
        .find(|prompt| prompt.kind == "context")
        .expect("context prompt preview");
    assert!(context.truncated);
    assert_eq!(context.text.chars().count(), 4000);
    let _ = fs::remove_dir_all(&root);
}
