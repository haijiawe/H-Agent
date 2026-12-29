use super::*;
use std::path::Path;

#[test]
fn team_run_arguments_carry_a_default_lease_and_the_resume_flag() {
    let root = std::env::temp_dir().join("agent-control-team-args");
    let cancel = root.join("teams").join("demo.cancel");
    let args = team_run_args(&root, "reviewers", "demo", Some(2), true, &cancel);
    assert!(args
        .windows(2)
        .any(|pair| pair[0] == "--lease-ms" && pair[1] == "300000"));
    assert!(args.contains(&"--resume".to_string()));
    assert!(args
        .windows(2)
        .any(|pair| pair[0] == "--max-parallel" && pair[1] == "2"));
    assert!(!args.iter().any(|arg| arg.is_empty()));
}

#[test]
fn a_log_file_is_created_below_the_data_dir() {
    let root = std::env::temp_dir().join(format!("agent-control-{}", std::process::id()));
    let control = Control {
        data_dir: root.clone(),
        program: PathBuf::from("h-agent"),
        model: String::new(),
        workspace: PathBuf::new(),
        packs: None,
        plugin_root: root.join("plugins"),
        config_path: None,
        plugin_hosts: Mutex::new(HashMap::new()),
        plugin_isolation: false,
        teams: Mutex::new(HashMap::new()),
        prompts: Mutex::new(Vec::new()),
    };
    let (path, _file) = control.log_file("teams", "demo").expect("log file");
    assert!(path.ends_with(Path::new("reports").join("teams").join("demo.log")));
    assert!(path.is_file());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn plugin_switch_edits_config_json_and_reports_enabled_in_the_catalog() {
    let root = std::env::temp_dir().join(format!(
        "agent-control-plugin-switch-{}-{}",
        std::process::id(),
        h_agent_core::new_id().unwrap_or_else(|_| "test".into())
    ));
    let plugin_root = root.join("plugins");
    let plugin_dir = plugin_root.join("panel");
    fs::create_dir_all(&plugin_dir).expect("plugin dir");
    fs::write(
        plugin_dir.join("plugin.json"),
        r#"{
              "name": "panel",
              "version": "1.2.0",
              "description": "a panel",
              "runtime": "node",
              "entry": "index.js"
            }"#,
    )
    .expect("manifest");
    fs::write(plugin_dir.join("index.js"), "// stub\n").expect("entry");
    let config_path = root.join("config.json");
    fs::write(
        &config_path,
        r#"{"debug":false,"plugins":{"enabled":["other"]}}"#,
    )
    .expect("config");

    let control = Control {
        data_dir: root.clone(),
        program: PathBuf::from("h-agent"),
        model: String::new(),
        workspace: PathBuf::new(),
        packs: None,
        plugin_root,
        config_path: Some(config_path.clone()),
        plugin_hosts: Mutex::new(HashMap::new()),
        plugin_isolation: false,
        teams: Mutex::new(HashMap::new()),
        prompts: Mutex::new(Vec::new()),
    };

    let listed = control.plugins().expect("catalog");
    let panel = crate::plugin_catalog::find(&listed, "panel").expect("panel listed");
    assert!(!panel.enabled);

    let before = crate::capabilities_epoch::current();
    let reply = control
        .set_plugin_enabled("panel", true, false)
        .expect("enable");
    assert!(reply.enabled);
    assert_eq!(reply.name, "panel");
    assert!(crate::capabilities_epoch::current() > before);

    let saved: serde_json::Value =
        serde_json::from_slice(&fs::read(&config_path).expect("read config")).expect("json");
    assert_eq!(
        saved["plugins"]["enabled"],
        serde_json::json!(["other", "panel"])
    );
    assert_eq!(saved["debug"], serde_json::json!(false));
    let listed = control.plugins().expect("catalog");
    assert!(
        crate::plugin_catalog::find(&listed, "panel")
            .expect("panel listed")
            .enabled
    );

    // Enabling an already enabled plugin is idempotent.
    control
        .set_plugin_enabled("panel", true, false)
        .expect("enable again");
    let saved: serde_json::Value =
        serde_json::from_slice(&fs::read(&config_path).expect("read config")).expect("json");
    assert_eq!(
        saved["plugins"]["enabled"],
        serde_json::json!(["other", "panel"])
    );

    let reply = control
        .set_plugin_enabled("panel", false, false)
        .expect("disable");
    assert!(!reply.enabled);
    let saved: serde_json::Value =
        serde_json::from_slice(&fs::read(&config_path).expect("read config")).expect("json");
    assert_eq!(saved["plugins"]["enabled"], serde_json::json!(["other"]));
    let listed = control.plugins().expect("catalog");
    assert!(
        !crate::plugin_catalog::find(&listed, "panel")
            .expect("panel listed")
            .enabled
    );

    assert!(matches!(
        control.set_plugin_enabled("files", false, false),
        Err(Problem::Invalid(_))
    ));
    assert!(matches!(
        control.set_plugin_enabled("ghost", true, false),
        Err(NOT_FOUND)
    ));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn enabling_native_ui_requires_explicit_high_trust_confirmation() {
    let root = std::env::temp_dir().join(format!(
        "agent-control-native-ui-{}-{}",
        std::process::id(),
        h_agent_core::new_id().unwrap_or_else(|_| "test".into())
    ));
    let plugin_root = root.join("plugins");
    let plugin_dir = plugin_root.join("nativeui");
    fs::create_dir_all(plugin_dir.join("client")).expect("plugin dirs");
    fs::write(
        plugin_dir.join("plugin.json"),
        r#"{
              "name": "nativeui",
              "version": "1.0.0",
              "description": "native UI plugin",
              "runtime": "node",
              "entry": "index.js",
              "contributes": {"client": {"entry": "index.js"}}
            }"#,
    )
    .expect("manifest");
    fs::write(plugin_dir.join("index.js"), "// stub\n").expect("entry");
    fs::write(plugin_dir.join("client/index.js"), "export default {};\n").expect("client");
    let config_path = root.join("config.json");
    fs::write(&config_path, r#"{"plugins":{"enabled":[]}}"#).expect("config");

    let control = Control {
        data_dir: root.clone(),
        program: PathBuf::from("h-agent"),
        model: String::new(),
        workspace: PathBuf::new(),
        packs: None,
        plugin_root: plugin_root.clone(),
        config_path: Some(config_path.clone()),
        plugin_hosts: Mutex::new(HashMap::new()),
        plugin_isolation: false,
        teams: Mutex::new(HashMap::new()),
        prompts: Mutex::new(Vec::new()),
    };

    let refused = control
        .set_plugin_enabled("nativeui", true, false)
        .expect_err("native UI requires explicit confirmation");
    assert!(
        matches!(&refused, Problem::Invalid(message) if message.contains("trustNativeUi")),
        "{refused:?}"
    );
    let saved: serde_json::Value =
        serde_json::from_slice(&fs::read(&config_path).expect("read config")).expect("json");
    assert_eq!(saved["plugins"]["enabled"], serde_json::json!([]));

    let reply = control
        .set_plugin_enabled("nativeui", true, true)
        .expect("trusted enable");
    assert!(reply.enabled);
    let saved: serde_json::Value =
        serde_json::from_slice(&fs::read(&config_path).expect("read config")).expect("json");
    assert_eq!(saved["plugins"]["enabled"], serde_json::json!(["nativeui"]));

    // Disabling is always allowed without the trust flag.
    control
        .set_plugin_enabled("nativeui", false, false)
        .expect("disable");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn remove_plugin_deletes_the_package_clears_the_switch_and_bumps_the_epoch() {
    let root = std::env::temp_dir().join(format!(
        "agent-control-plugin-remove-{}-{}",
        std::process::id(),
        h_agent_core::new_id().unwrap_or_else(|_| "test".into())
    ));
    let plugin_root = root.join("plugins");
    for name in ["panel", "keep"] {
        let dir = plugin_root.join(name);
        fs::create_dir_all(&dir).expect("plugin dir");
        fs::write(
            dir.join("plugin.json"),
            format!(
                r#"{{
                      "name": "{name}",
                      "version": "1.0.0",
                      "description": "a {name} plugin",
                      "runtime": "node",
                      "entry": "index.js"
                    }}"#
            ),
        )
        .expect("manifest");
        fs::write(dir.join("index.js"), "// stub\n").expect("entry");
    }
    let config_path = root.join("config.json");
    fs::write(
        &config_path,
        r#"{"debug":false,"plugins":{"enabled":["panel","keep"]}}"#,
    )
    .expect("config");

    let control = Control {
        data_dir: root.clone(),
        program: PathBuf::from("h-agent"),
        model: String::new(),
        workspace: PathBuf::new(),
        packs: None,
        plugin_root: plugin_root.clone(),
        config_path: Some(config_path.clone()),
        plugin_hosts: Mutex::new(HashMap::new()),
        plugin_isolation: false,
        teams: Mutex::new(HashMap::new()),
        prompts: Mutex::new(Vec::new()),
    };

    // Path-like names are refused before the catalog or disk is touched.
    assert!(matches!(
        control.remove_plugin("../panel"),
        Err(Problem::Invalid(_))
    ));
    assert!(matches!(
        control.remove_plugin(""),
        Err(Problem::Invalid(_))
    ));

    let before = crate::capabilities_epoch::current();
    let reply = control.remove_plugin("panel").expect("remove");
    assert!(!reply.enabled);
    assert_eq!(reply.name, "panel");
    assert!(crate::capabilities_epoch::current() > before);
    assert!(
        !plugin_root.join("panel").exists(),
        "package was not deleted"
    );
    assert!(
        plugin_root.join("keep/plugin.json").is_file(),
        "sibling plugin was deleted"
    );
    let saved: serde_json::Value =
        serde_json::from_slice(&fs::read(&config_path).expect("read config")).expect("json");
    assert_eq!(saved["plugins"]["enabled"], serde_json::json!(["keep"]));
    assert_eq!(saved["debug"], serde_json::json!(false));
    let listed = control.plugins().expect("catalog");
    assert!(crate::plugin_catalog::find(&listed, "panel").is_none());
    assert!(crate::plugin_catalog::find(&listed, "keep").is_some());

    assert!(matches!(
        control.remove_plugin("files"),
        Err(Problem::Invalid(_))
    ));
    assert!(matches!(control.remove_plugin("ghost"), Err(NOT_FOUND)));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn plugin_import_dry_run_install_and_update_from_recorded_source() {
    let root = std::env::temp_dir().join(format!(
        "agent-control-plugin-import-{}-{}",
        std::process::id(),
        h_agent_core::new_id().unwrap_or_else(|_| "test".into())
    ));
    let plugin_root = root.join("plugins");
    let data_dir = root.join("data");
    fs::create_dir_all(&data_dir).expect("data dir");
    let source = root.join("src/demo");
    fs::create_dir_all(&source).expect("source dir");
    let manifest = |version: &str| {
        format!(
            r#"{{
                  "name": "demo",
                  "version": "{version}",
                  "description": "Demo plugin",
                  "runtime": "node",
                  "entry": "index.mjs"
                }}"#
        )
    };
    fs::write(source.join("plugin.json"), manifest("1.0.0")).expect("manifest");
    fs::write(source.join("index.mjs"), "// demo entry\n").expect("entry");

    let control = Control {
        data_dir: data_dir.clone(),
        program: PathBuf::from("h-agent"),
        model: String::new(),
        workspace: PathBuf::new(),
        packs: None,
        plugin_root: plugin_root.clone(),
        config_path: Some(root.join("config.json")),
        plugin_hosts: Mutex::new(HashMap::new()),
        plugin_isolation: false,
        teams: Mutex::new(HashMap::new()),
        prompts: Mutex::new(Vec::new()),
    };
    let request = |path: &std::path::Path, force: bool, dry_run: bool| PluginImportRequest {
        path: path.to_string_lossy().into_owned(),
        name: String::new(),
        force,
        dry_run,
        trust_native_ui: false,
    };

    // Dry run reports the identity, writes nothing and leaves the epoch alone.
    let before = crate::capabilities_epoch::current();
    let local_before = crate::capabilities_epoch::bumps_on_this_thread();
    let preview = control
        .import_plugin(&request(&source, false, true))
        .expect("preview");
    assert_eq!(preview.name, "demo");
    assert_eq!(preview.version, "1.0.0");
    assert_eq!(preview.description, "Demo plugin");
    assert!(preview.dry_run);
    assert!(!plugin_root.join("demo").exists());
    assert_eq!(
        crate::capabilities_epoch::bumps_on_this_thread(),
        local_before,
        "a dry run must not bump the capability epoch"
    );
    assert!(control
        .plugins()
        .expect("catalog")
        .plugins
        .iter()
        .all(|plugin| plugin.id != "demo"));

    // A real import installs the package plus its import record, bumps the
    // epoch and makes the catalog list it as a process plugin.
    let installed = control
        .import_plugin(&request(&source, false, false))
        .expect("install");
    assert_eq!(installed.name, "demo");
    assert_eq!(installed.version, "1.0.0");
    assert!(!installed.dry_run);
    assert!(plugin_root.join("demo/plugin.json").is_file());
    assert!(plugin_root.join("demo/.h-agent-import.json").is_file());
    assert!(crate::capabilities_epoch::current() > before);
    assert!(control
        .plugins()
        .expect("catalog")
        .plugins
        .iter()
        .any(|plugin| plugin.id == "demo" && plugin.source == "process"));

    // Importing over the same package without force is a conflict.
    assert!(matches!(
        control.import_plugin(&request(&source, false, true)),
        Err(Problem::Conflict(_))
    ));

    // Updating re-imports from the recorded source and picks up the new version.
    fs::write(source.join("plugin.json"), manifest("2.0.0")).expect("manifest v2");
    let updated = control.update_plugin("demo", false).expect("update");
    assert_eq!(updated.name, "demo");
    assert_eq!(updated.version, "2.0.0");
    let listed = control.plugins().expect("catalog");
    let demo = listed
        .plugins
        .iter()
        .find(|plugin| plugin.id == "demo")
        .expect("demo listed");
    assert_eq!(demo.version, "2.0.0");

    // Hand-made packages have no import record; built-ins and unknown names
    // are refused by the same update entry point.
    let handmade = plugin_root.join("handmade");
    fs::create_dir_all(&handmade).expect("handmade dir");
    fs::write(
            handmade.join("plugin.json"),
            r#"{"name":"handmade","version":"0.1.0","description":"Hand made","runtime":"node","entry":"index.js"}"#,
        )
        .expect("handmade manifest");
    fs::write(handmade.join("index.js"), "// handmade\n").expect("handmade entry");
    assert!(matches!(
        control.update_plugin("handmade", false),
        Err(Problem::Invalid(_))
    ));
    assert!(matches!(
        control.update_plugin("files", false),
        Err(Problem::Invalid(_))
    ));
    assert!(matches!(
        control.update_plugin("ghost", false),
        Err(NOT_FOUND)
    ));
    assert!(matches!(
        control.import_plugin(&PluginImportRequest {
            path: "  ".into(),
            ..PluginImportRequest::default()
        }),
        Err(Problem::Invalid(_))
    ));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn reload_plugins_rescans_packs_bumps_the_epoch_and_reports_the_catalog() {
    let root = std::env::temp_dir().join(format!(
        "agent-control-reload-{}-{}",
        std::process::id(),
        h_agent_core::new_id().unwrap_or_else(|_| "test".into())
    ));
    let plugin_root = root.join("plugins");
    let plugin_dir = plugin_root.join("panel");
    fs::create_dir_all(plugin_dir.join("ui")).expect("plugin dir");
    fs::write(
        plugin_dir.join("plugin.json"),
        r#"{
              "name": "panel",
              "version": "1.2.0",
              "description": "a panel",
              "runtime": "node",
              "entry": "index.js",
              "contributes": { "ui": { "entry": "index.html", "title": "面板" } }
            }"#,
    )
    .expect("manifest");
    fs::write(plugin_dir.join("ui/index.html"), "<h1>panel</h1>").expect("ui");

    let set = h_agent_workbench::builtin().expect("builtin packs");
    let control = Control {
        data_dir: root.clone(),
        program: PathBuf::from("h-agent"),
        model: String::new(),
        workspace: PathBuf::new(),
        packs: Some(std::sync::Arc::new(crate::workbenches::Packs::fixed(set))),
        plugin_root,
        config_path: None,
        plugin_hosts: Mutex::new(HashMap::new()),
        plugin_isolation: false,
        teams: Mutex::new(HashMap::new()),
        prompts: Mutex::new(Vec::new()),
    };

    let before = crate::capabilities_epoch::current();
    let listed = control.plugins().expect("catalog");
    let panel = crate::plugin_catalog::find(&listed, "panel").expect("external plugin listed");
    assert_eq!(panel.source, "process");
    assert_eq!(panel.ui.as_ref().map(|ui| ui.title.as_str()), Some("面板"));
    assert!(listed.notes.is_empty());

    let creator = control.workbench_detail("creator").expect("creator detail");
    let dev = creator
        .plugin_details
        .iter()
        .find(|entry| entry.id == "plugin-dev")
        .expect("plugin-dev detail");
    assert_eq!(dev.source, "builtin");
    assert_eq!(dev.status, "ready");

    let reloaded = control.reload_plugins().expect("reload");
    let after = crate::capabilities_epoch::current();
    assert!(
        after > before,
        "epoch {after} did not advance from {before}"
    );
    assert!(reloaded
        .notes
        .iter()
        .any(|note| note.contains("已重新扫描插件") && note.contains("下一轮对话自动生效")));
    assert!(crate::plugin_catalog::find(&reloaded, "panel").is_some());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mode_plugin_editor_reads_validates_and_saves_plugins_json() {
    let root = std::env::temp_dir().join(format!(
        "agent-control-mode-plugins-{}-{}",
        std::process::id(),
        h_agent_core::new_id().unwrap_or_else(|_| "test".into())
    ));
    let plugin_root = root.join("plugins");
    let plugin_dir = plugin_root.join("panel");
    fs::create_dir_all(plugin_dir.join("ui")).expect("plugin dir");
    fs::write(
        plugin_dir.join("plugin.json"),
        r#"{
              "name": "panel",
              "version": "1.2.0",
              "description": "a panel",
              "runtime": "node",
              "entry": "index.js",
              "permissions": ["network", "read_env"],
              "contributes": { "ui": { "entry": "index.html", "title": "面板" } }
            }"#,
    )
    .expect("manifest");
    fs::write(plugin_dir.join("ui/index.html"), "<h1>panel</h1>").expect("ui");

    let draft = h_agent_workbench::Draft {
        slug: "plugmode".to_string(),
        name: "Plug Mode".to_string(),
        description: "uses a plugin".to_string(),
        emoji: "P".to_string(),
        dock: "files".to_string(),
        tabs: vec!["files".to_string()],
        tools: vec!["*".to_string()],
        deny: Vec::new(),
        mcp: Vec::new(),
        search: false,
        core: Vec::new(),
        skills: Vec::new(),
        experts: Vec::new(),
        plugins: vec!["panel".to_string(), "ghost".to_string()],
        model: String::new(),
        prompt: "You are a test mode.".to_string(),
    };
    let workbench_root = root.join("workbenches");
    h_agent_workbench::save(&workbench_root, &draft).expect("saved workbench");
    let overlaid = h_agent_workbench::builtin()
        .expect("builtin packs")
        .overlay(h_agent_workbench::scan(&workbench_root).expect("scan user packs"));
    let control = Control {
        data_dir: root.clone(),
        program: PathBuf::from("h-agent"),
        model: String::new(),
        workspace: PathBuf::new(),
        packs: Some(std::sync::Arc::new(crate::workbenches::Packs::fixed(
            overlaid,
        ))),
        plugin_root,
        config_path: None,
        plugin_hosts: Mutex::new(HashMap::new()),
        plugin_isolation: false,
        teams: Mutex::new(HashMap::new()),
        prompts: Mutex::new(Vec::new()),
    };

    let before = crate::capabilities_epoch::current();
    let view = control.workbench_plugins("plugmode").expect("plugin view");
    assert_eq!(view.slug, "plugmode");
    assert!(
        view.path.ends_with("plugmode\\plugins.json")
            || view.path.ends_with("plugmode/plugins.json")
    );
    assert_eq!(view.plugins.len(), 2);
    let panel = view
        .plugins
        .iter()
        .find(|entry| entry.id == "panel")
        .expect("panel");
    assert_eq!(panel.status, "ready");
    assert_eq!(panel.version, "1.2.0");
    assert_eq!(panel.declared_permissions, vec!["network", "read_env"]);
    assert_eq!(panel.permissions, None);
    assert_eq!(panel.config, serde_json::json!({}));
    assert!(panel.env.is_empty());
    let ghost = view
        .plugins
        .iter()
        .find(|entry| entry.id == "ghost")
        .expect("ghost");
    assert_eq!(ghost.status, "missing");
    assert!(ghost.declared_permissions.is_empty());

    let saved = control
        .save_workbench_plugins(
            "plugmode",
            &WorkbenchPluginsDraft {
                plugins: vec![
                    WorkbenchPluginConfigDraft {
                        id: "panel".to_string(),
                        config: serde_json::json!({ "title": "面板", "days": 3 }),
                        env: BTreeMap::from([("PANEL_KEY".to_string(), "secret".to_string())]),
                        permissions: Some(vec!["network".to_string()]),
                    },
                    WorkbenchPluginConfigDraft {
                        id: "ghost".to_string(),
                        config: serde_json::json!({}),
                        env: BTreeMap::new(),
                        permissions: None,
                    },
                ],
            },
        )
        .expect("saved plugin config");
    let after = crate::capabilities_epoch::current();
    assert!(after > before, "saving plugins.json must advance the epoch");
    let panel = saved
        .plugins
        .iter()
        .find(|entry| entry.id == "panel")
        .expect("panel");
    assert_eq!(panel.permissions, Some(vec!["network".to_string()]));
    assert_eq!(
        panel.config,
        serde_json::json!({ "title": "面板", "days": 3 })
    );
    assert_eq!(
        panel.env.get("PANEL_KEY").map(String::as_str),
        Some("secret")
    );

    let entries = h_agent_runtime::wiring::plugin_support::load_mode_config(
        &root,
        control
            .packs
            .as_ref()
            .unwrap()
            .set()
            .get("plugmode")
            .unwrap(),
    )
    .expect("saved config reloads");
    assert!(
        !entries.contains_key("ghost"),
        "an empty plugin entry is omitted"
    );
    assert_eq!(entries["panel"].config["days"], 3);

    let cleared = control
        .save_workbench_plugins(
            "plugmode",
            &WorkbenchPluginsDraft {
                plugins: vec![WorkbenchPluginConfigDraft {
                    id: "panel".to_string(),
                    config: serde_json::json!({}),
                    env: BTreeMap::new(),
                    permissions: None,
                }],
            },
        )
        .expect("cleared plugin config");
    assert_eq!(
        cleared
            .plugins
            .iter()
            .find(|entry| entry.id == "panel")
            .unwrap()
            .config,
        serde_json::json!({})
    );
    assert!(!root.join("workbenches/plugmode/plugins.json").exists());
    assert!(matches!(
        control.save_workbench_plugins(
            "plugmode",
            &WorkbenchPluginsDraft {
                plugins: vec![
                    WorkbenchPluginConfigDraft {
                        id: "panel".to_string(),
                        config: serde_json::json!({}),
                        env: BTreeMap::from([("X".to_string(), "1".to_string())]),
                        permissions: None,
                    },
                    WorkbenchPluginConfigDraft {
                        id: "panel".to_string(),
                        config: serde_json::json!({}),
                        env: BTreeMap::from([("Y".to_string(), "2".to_string())]),
                        permissions: None,
                    },
                ],
            },
        ),
        Err(Problem::Invalid(_))
    ));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn plugin_call_runs_an_installed_process_tool_and_refuses_unknown_plugins() {
    let root = std::env::temp_dir().join(format!(
        "agent-control-plugin-call-{}-{}",
        std::process::id(),
        h_agent_core::new_id().unwrap_or_else(|_| "test".into())
    ));
    let plugin_root = root.join("plugins");
    let plugin_dir = plugin_root.join("echo");
    fs::create_dir_all(&plugin_dir).unwrap();
    fs::write(
        plugin_dir.join("plugin.json"),
        r#"{
              "name": "echo",
              "version": "1.0.0",
              "description": "echoes tool arguments",
              "runtime": "node",
              "entry": "index.js"
            }"#,
    )
    .unwrap();
    fs::write(
            plugin_dir.join("index.js"),
            r#"
let buffer = '';
const reply = (id, result) => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, result }) + '\n');
process.stdin.setEncoding('utf8');
process.stdin.on('data', (chunk) => {
  buffer += chunk;
  let index = buffer.indexOf('\n');
  while (index >= 0) {
    const line = buffer.slice(0, index).trim();
    buffer = buffer.slice(index + 1);
    index = buffer.indexOf('\n');
    if (!line) continue;
    const message = JSON.parse(line);
    if (message.method === 'initialize') {
      reply(message.id, { protocolVersion: message.params.protocolVersion, name: 'echo', version: '1.0.0', capabilities: { tools: true } });
    } else if (message.method === 'tools/call') {
      reply(message.id, { output: 'hello ' + String(message.params.arguments.name || ''), isError: false });
    } else if (message.id !== undefined) {
      reply(message.id, {});
    }
  }
});
"#,
        )
        .unwrap();

    let control = Control {
        data_dir: root.clone(),
        program: PathBuf::from("h-agent"),
        model: String::new(),
        workspace: PathBuf::new(),
        packs: None,
        plugin_root,
        config_path: None,
        plugin_hosts: Mutex::new(HashMap::new()),
        plugin_isolation: false,
        teams: Mutex::new(HashMap::new()),
        prompts: Mutex::new(Vec::new()),
    };

    let reply = control
        .call_plugin(
            "echo",
            &PluginCallRequest {
                tool: "hello".to_string(),
                arguments: serde_json::json!({ "name": "world" }),
            },
        )
        .unwrap();
    assert_eq!(reply.output, "hello world");
    assert!(!reply.is_error);

    // Same plugin name, same entry path: changing the installed package
    // must replace the cached child on the next call.
    let entry_path = plugin_dir.join("index.js");
    let updated_source = fs::read_to_string(&entry_path)
        .unwrap()
        .replace("'hello '", "'updated hello '");
    fs::write(&entry_path, updated_source).unwrap();
    let updated = control
        .call_plugin(
            "echo",
            &PluginCallRequest {
                tool: "hello".to_string(),
                arguments: serde_json::json!({ "name": "world" }),
            },
        )
        .unwrap();
    assert_eq!(updated.output, "updated hello world");

    assert!(matches!(
        control.call_plugin(
            "missing",
            &PluginCallRequest {
                tool: "hello".to_string(),
                arguments: serde_json::json!({}),
            },
        ),
        Err(NOT_FOUND)
    ));
    assert!(matches!(
        control.call_plugin(
            "echo",
            &PluginCallRequest {
                tool: String::new(),
                arguments: serde_json::json!({}),
            },
        ),
        Err(Problem::Invalid(_))
    ));
    let _ = fs::remove_dir_all(&root);
}
